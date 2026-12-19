//! ZIP archives: making one from files and folders, and extracting one where nothing in it can
//! reach outside or over anything.
//!
//! Both work in a hidden staging item in `into` and move only a complete result to a free name
//! (`rename_new`, trying the next name if something took it). An error or a cancel removes the
//! staging item.
//!
//! `compress` writes `<name>.zip`, or `Archive.zip` for several items. Names, dates and whether a
//! file is executable are kept; owners and extended attributes are not. Links and special files
//! inside a folder are left out, and named in the result.
//!
//! `extract` puts a lone item in `into` under its own name, and several in a folder named after
//! the archive. It looks at every entry before writing any and refuses the whole archive for: an
//! absolute path, `..`, `.`, an empty part, a backslash or NUL; a name there twice (letter case
//! aside) or a file used as a folder; a link or special file; encryption or a compression method
//! other than Stored and DEFLATE; or more than `MAX_ENTRIES`, the free space, or 200 times its
//! own size past the first GiB. What an entry really holds is checked again as it is written.
//! The archive's quarantine goes to all that came out of it, so Gatekeeper still asks about a
//! downloaded app.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions, read_dir};
use std::io::{self, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

use super::fs::{self, CopyProgress};
use super::names;

/// Bytes moved at a time while reading or writing entries; cancel is checked between chunks.
const CHUNK: usize = 64 * 1024;
/// Most entries an archive may hold.
const MAX_ENTRIES: usize = 1_000_000;
/// Deepest archive path Rune accepts, in components.
const MAX_DEPTH: usize = 128;
/// Longest decoded entry name, in bytes.
const MAX_NAME_BYTES: usize = 4096;
/// Longest single path component, in bytes (the usual filesystem limit).
const MAX_COMPONENT_BYTES: usize = 255;
/// An archive may expand to this, or to `MAX_EXPANSION` times its own size if that is more.
const FREE_EXPANSION: u64 = 1024 * 1024 * 1024;
const MAX_EXPANSION: u64 = 200;
/// How many free names to try before giving up.
const NAME_TRIES: u32 = 10_000;
/// How many staging names to try before giving up.
const TEMP_TRIES: u32 = 1_000;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled")
}

fn bad(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn check_cancel(job: &dyn CopyProgress) -> io::Result<()> {
    if job.cancelled() {
        Err(cancelled())
    } else {
        Ok(())
    }
}

fn zip_io(err: ZipError) -> io::Error {
    match err {
        ZipError::Io(err) => err,
        ZipError::InvalidArchive(_) => bad(format!("The archive is damaged: {err}")),
        ZipError::UnsupportedArchive(_) | ZipError::CompressionMethodNotSupported(_) => {
            io::Error::new(
                io::ErrorKind::Unsupported,
                format!("The archive isn’t supported: {err}"),
            )
        }
        ZipError::FileNotFound => io::Error::new(io::ErrorKind::NotFound, err),
        ZipError::InvalidPassword
        | ZipError::DecompressedSizeLimitExceeded { .. }
        | ZipError::DecompressedSizeUnknown => io::Error::new(io::ErrorKind::InvalidInput, err),
        other => io::Error::other(other),
    }
}

fn temp_name(prefix: &str) -> String {
    let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!(".{prefix}-{}-{n}-{nanos}.tmp", std::process::id())
}

fn zip_candidate(base: &str, n: u32) -> String {
    if n == 1 {
        format!("{base}.zip")
    } else {
        format!("{base} {n}.zip")
    }
}

/// Moves the fully written staging item to the first free `candidate(n)` in `into`, never
/// replacing anything (`AlreadyExists` from `rename_new` means try the next name).
fn rename_fresh(
    staged: &Path,
    into: &Path,
    candidate: impl Fn(u32) -> String,
) -> io::Result<PathBuf> {
    for n in 1..=NAME_TRIES {
        let dest = into.join(candidate(n));
        match fs::rename_new(staged, &dest) {
            Ok(()) => return Ok(dest),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Couldn’t find a free name for the result.",
    ))
}

/// Opens the file at `path`. `links` refuses a symlink swapped in after the caller's lstat:
/// `O_NOFOLLOW` as the item itself, `O_NOFOLLOW_ANY` anywhere on the way to it too.
fn open_regular(path: &Path, links: libc::c_int) -> io::Result<File> {
    // O_NONBLOCK keeps a FIFO swapped in from blocking the open; the check below refuses it.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(links | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(invalid("Only a regular file can be opened here."));
    }
    Ok(file)
}

fn is_folder(path: &Path) -> io::Result<bool> {
    let meta = std::fs::metadata(path)?;
    Ok(meta.is_dir())
}

// Compression

struct TopItem {
    /// With no symlink on the way, so one found while reading was swapped in.
    path: PathBuf,
    name: String,
    is_dir: bool,
}

/// Adds `items` to a new ZIP in folder `into` and returns its path and what was left out.
pub fn compress(
    items: &[PathBuf],
    into: &Path,
    job: &mut dyn CopyProgress,
) -> io::Result<(PathBuf, Vec<PathBuf>)> {
    check_cancel(job)?;
    let plan = plan_items(items)?;
    if !is_folder(into)? {
        return Err(invalid("The place to save the archive isn’t a folder."));
    }
    for top in &plan {
        if top.is_dir && fs::contains(&top.path, into) {
            return Err(invalid("A folder can’t be compressed into itself."));
        }
    }
    let base = archive_base(&plan);
    let (staged, file) = create_staged_file(into)?;
    let result = write_archive(file, &plan, job).and_then(|left_out| {
        let path = rename_fresh(&staged, into, |n| zip_candidate(&base, n))?;
        Ok((path, left_out))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    result
}

fn plan_items(items: &[PathBuf]) -> io::Result<Vec<TopItem>> {
    if items.is_empty() {
        return Err(invalid("Nothing to compress."));
    }
    let mut plan = Vec::with_capacity(items.len());
    let mut seen = HashSet::new();
    for item in items {
        let meta = std::fs::symlink_metadata(item)?;
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            return Err(invalid("Symbolic links can’t be compressed."));
        }
        let is_dir = meta.is_dir();
        if !is_dir && !meta.is_file() {
            return Err(invalid("Only files and folders can be compressed."));
        }
        let Some(file_name) = item.file_name() else {
            return Err(invalid("That item can’t be compressed."));
        };
        let name = archive_leaf(file_name)?;
        if !seen.insert(names::folded(&name)) {
            return Err(invalid(format!(
                "Two items would both be called “{name}” in the archive."
            )));
        }
        plan.push(TopItem {
            path: item
                .parent()
                .unwrap_or(Path::new("/"))
                .canonicalize()?
                .join(file_name),
            name,
            is_dir,
        });
    }
    Ok(plan)
}

fn archive_base(plan: &[TopItem]) -> String {
    match plan {
        [one] => {
            let (stem, _) = names::split_ext(&one.name, one.is_dir);
            let base = if stem.is_empty() { &one.name } else { stem };
            if base.chars().all(char::is_whitespace) {
                "Archive".to_string()
            } else {
                base.to_string()
            }
        }
        _ => "Archive".to_string(),
    }
}

/// A leaf or nested name as it will be stored in the archive: valid UTF-8, a legal leaf name,
/// and no backslash (Rune refuses backslashes when extracting, so never writes one).
fn archive_leaf(name: &std::ffi::OsStr) -> io::Result<String> {
    let Some(name) = name.to_str() else {
        return Err(invalid(
            "An item’s name isn’t valid text, so it can’t go in a ZIP archive.",
        ));
    };
    names::check_leaf(name).map_err(|why| invalid(why.to_string()))?;
    if name.contains('\\') {
        return Err(invalid(
            "An item’s name contains “\\”, so it can’t go in a ZIP archive.",
        ));
    }
    Ok(name.to_string())
}

fn create_staged_file(into: &Path) -> io::Result<(PathBuf, File)> {
    for _ in 0..TEMP_TRIES {
        let path = into.join(temp_name("rune-archive"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Couldn’t create a temporary file for the archive.",
    ))
}

fn options(meta: &std::fs::Metadata) -> SimpleFileOptions {
    let (method, mode) = match meta {
        _ if meta.is_dir() => (CompressionMethod::Stored, 0o755),
        _ if meta.mode() & 0o100 != 0 => (CompressionMethod::Deflated, 0o755),
        _ => (CompressionMethod::Deflated, 0o644),
    };
    let options = SimpleFileOptions::default()
        .compression_method(method)
        .unix_permissions(mode)
        // Short of 4 GiB, since what won't compress comes out a little larger.
        .large_file(meta.len() >= 4_000_000_000);
    match zip_date(meta.mtime()) {
        Some(date) => options.last_modified_time(date),
        None => options,
    }
}

/// A ZIP holds dates as local time, from 1980 on and to two seconds.
fn zip_date(unix: i64) -> Option<DateTime> {
    // SAFETY: an all-zero `tm` is valid, and both pointers are live for the call.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&unix, &mut tm);
        tm
    };
    let part = |n: i32| u8::try_from(n).ok();
    let year = u16::try_from(tm.tm_year + 1900).ok()?;
    let (month, day) = (part(tm.tm_mon + 1)?, part(tm.tm_mday)?);
    let (hour, minute, second) = (part(tm.tm_hour)?, part(tm.tm_min)?, part(tm.tm_sec)?);
    DateTime::from_date_and_time(year, month, day, hour, minute, second).ok()
}

fn unix_date(date: DateTime) -> Option<SystemTime> {
    // SAFETY: as in `zip_date`.
    let unix = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        tm.tm_year = i32::from(date.year()) - 1900;
        tm.tm_mon = i32::from(date.month()) - 1;
        tm.tm_mday = date.day().into();
        tm.tm_hour = date.hour().into();
        tm.tm_min = date.minute().into();
        tm.tm_sec = date.second().into();
        tm.tm_isdst = -1;
        libc::mktime(&mut tm)
    };
    Some(UNIX_EPOCH + Duration::from_secs(u64::try_from(unix).ok()?))
}

fn write_archive(
    file: File,
    plan: &[TopItem],
    job: &mut dyn CopyProgress,
) -> io::Result<Vec<PathBuf>> {
    let mut left_out = Vec::new();
    let mut zip = ZipWriter::new(file);
    let mut buf = [0u8; CHUNK];
    for top in plan {
        check_cancel(job)?;
        if top.is_dir {
            let mut folders = VecDeque::from([(top.path.clone(), top.name.clone())]);
            while let Some((folder, rel)) = folders.pop_front() {
                check_cancel(job)?;
                let opened = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_DIRECTORY)
                    .open(&folder)?;
                zip.add_directory(rel.clone(), options(&opened.metadata()?))
                    .map_err(zip_io)?;
                let mut children: Vec<_> = read_dir(&folder)?.collect::<io::Result<_>>()?;
                children.sort_by_key(|entry| entry.file_name());
                for child in children {
                    check_cancel(job)?;
                    let path = child.path();
                    let name = archive_leaf(&child.file_name())?;
                    let rel_child = format!("{rel}/{name}");
                    let meta = std::fs::symlink_metadata(&path)?;
                    if meta.is_dir() {
                        folders.push_back((path, rel_child));
                    } else if meta.is_file() {
                        add_file(&mut zip, &path, &rel_child, job, &mut buf)?;
                    } else {
                        left_out.push(path);
                    }
                }
            }
        } else {
            add_file(&mut zip, &top.path, &top.name, job, &mut buf)?;
        }
    }
    zip.finish().map_err(zip_io)?;
    Ok(left_out)
}

fn add_file(
    zip: &mut ZipWriter<File>,
    path: &Path,
    rel: &str,
    job: &mut dyn CopyProgress,
    buf: &mut [u8],
) -> io::Result<()> {
    check_cancel(job)?;
    let mut input = open_regular(path, libc::O_NOFOLLOW_ANY)?;
    let options = options(&input.metadata()?);
    zip.start_file(rel, options).map_err(zip_io)?;
    loop {
        check_cancel(job)?;
        let n = input.read(buf)?;
        if n == 0 {
            break;
        }
        zip.write_all(&buf[..n])?;
        job.bytes(n as u64);
    }
    job.item();
    Ok(())
}

// Extraction

/// One validated archive entry. Everything is checked in a first pass over all entries so a
/// hostile archive is refused before anything is written, then the second pass extracts it.
struct Entry {
    at: usize,
    components: Vec<String>,
    is_dir: bool,
    size: u64,
    executable: bool,
    modified: Option<SystemTime>,
}

struct ParsedName {
    components: Vec<String>,
    is_dir: bool,
}

fn parse_entry_name(name: &str) -> io::Result<ParsedName> {
    let unsafe_name = || bad(format!("This archive has an unsafe item name: “{name}”."));
    if name.is_empty() || name.len() > MAX_NAME_BYTES || name.contains('\0') || name.contains('\\')
    {
        return Err(unsafe_name());
    }
    let is_dir = name.ends_with('/');
    let body = if is_dir {
        &name[..name.len() - 1]
    } else {
        name
    };
    if body.is_empty() {
        return Err(unsafe_name());
    }
    let mut components = Vec::new();
    for part in body.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.len() > MAX_COMPONENT_BYTES {
            return Err(unsafe_name());
        }
        components.push(part.to_string());
    }
    if components.len() > MAX_DEPTH {
        return Err(unsafe_name());
    }
    Ok(ParsedName { components, is_dir })
}

fn entry_key(components: &[String]) -> String {
    let mut key = String::new();
    for (i, component) in components.iter().enumerate() {
        if i > 0 {
            key.push('\0');
        }
        key.push_str(&names::folded(component));
    }
    key
}

fn rel_path(components: &[String]) -> PathBuf {
    let mut path = PathBuf::new();
    for component in components {
        path.push(component);
    }
    path
}

/// Extracts ZIP file `item` into folder `into` and returns what it put there.
pub fn extract(item: &Path, into: &Path, job: &mut dyn CopyProgress) -> io::Result<PathBuf> {
    check_cancel(job)?;
    let meta = std::fs::symlink_metadata(item)?;
    if !meta.file_type().is_file() {
        return Err(invalid("Only a ZIP file can be extracted."));
    }
    if !is_folder(into)? {
        return Err(invalid("The place to extract into isn’t a folder."));
    }
    let staged = create_staging_dir(into)?;
    let result = extract_into(&staged, item, into, job).and_then(|()| {
        if let Some(mark) = quarantine(item)? {
            set_quarantine(&staged, &mark)?;
        }
        let mut made = read_dir(&staged)?.collect::<io::Result<Vec<_>>>()?;
        let (from, name, is_dir) = match (made.pop(), made.is_empty()) {
            (Some(one), true) => {
                let name = one.file_name().to_string_lossy().into_owned();
                (one.path(), name, one.file_type()?.is_dir())
            }
            _ => (staged.clone(), archive_folder_name(item), true),
        };
        rename_fresh(&from, into, |n| match n {
            1 => name.clone(),
            n => names::keep_both_name(&name, is_dir, n),
        })
    });
    if staged.exists() {
        let _ = fs::remove_all(&staged);
    }
    result
}

const QUARANTINE: &std::ffi::CStr = c"com.apple.quarantine";

fn c_path(path: &Path) -> io::Result<std::ffi::CString> {
    Ok(std::ffi::CString::new(path.as_os_str().as_bytes())?)
}

/// The mark macOS leaves on a downloaded file.
fn quarantine(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let (path, mut mark) = (c_path(path)?, vec![0u8; 1024]);
    // SAFETY: both strings are NUL-terminated and the buffer is as long as it says.
    let len = unsafe {
        let (name, to) = (QUARANTINE.as_ptr(), mark.as_mut_ptr().cast());
        libc::getxattr(path.as_ptr(), name, to, mark.len(), 0, 0)
    };
    if let Ok(len) = usize::try_from(len) {
        mark.truncate(len);
        return Ok(Some(mark));
    }
    match io::Error::last_os_error() {
        err if matches!(err.raw_os_error(), Some(libc::ENOATTR | libc::ENOTSUP)) => Ok(None),
        err => Err(err),
    }
}

/// Marks `path` and everything below it.
fn set_quarantine(path: &Path, mark: &[u8]) -> io::Result<()> {
    let raw = c_path(path)?;
    // SAFETY: both strings are NUL-terminated and `mark` is as long as it says.
    let failed = unsafe {
        let name = QUARANTINE.as_ptr();
        libc::setxattr(raw.as_ptr(), name, mark.as_ptr().cast(), mark.len(), 0, 0) != 0
    };
    if failed {
        return Err(io::Error::last_os_error());
    }
    if fs::is_dir(path) {
        for child in read_dir(path)? {
            set_quarantine(&child?.path(), mark)?;
        }
    }
    Ok(())
}

/// Bytes the user can still write on the volume of `folder`.
fn free_space(folder: &Path) -> io::Result<u64> {
    let folder = c_path(folder)?;
    // SAFETY: an all-zero `statfs` is valid, and both pointers are live for the call.
    let stat = unsafe {
        let mut stat: libc::statfs = std::mem::zeroed();
        if libc::statfs(folder.as_ptr(), &mut stat) != 0 {
            return Err(io::Error::last_os_error());
        }
        stat
    };
    Ok(stat.f_bavail.saturating_mul(u64::from(stat.f_bsize)))
}

fn archive_folder_name(item: &Path) -> String {
    let leaf = item.file_name().map_or_else(
        || "Archive".to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let name = match leaf.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty() && !ext.is_empty() && ext.eq_ignore_ascii_case("zip") =>
        {
            stem.to_string()
        }
        _ => leaf,
    };
    // `..zip` and `...zip` leave `.` and `..`.
    if name.trim_matches([' ', '.']).is_empty() {
        "Archive".to_string()
    } else {
        name
    }
}

fn create_staging_dir(into: &Path) -> io::Result<PathBuf> {
    for _ in 0..TEMP_TRIES {
        let path = into.join(temp_name("rune-extract"));
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Couldn’t create a temporary folder for extracting.",
    ))
}

fn extract_into(
    stage: &Path,
    item: &Path,
    into: &Path,
    job: &mut dyn CopyProgress,
) -> io::Result<()> {
    let file = open_regular(item, libc::O_NOFOLLOW)?;
    let archive_len = file.metadata()?.len();
    let mut archive = ZipArchive::new(file).map_err(zip_io)?;
    // The crate keeps only the last of them.
    if archive.has_duplicate_names() {
        return Err(bad("This archive has two items with the same name."));
    }
    let count = archive.len();
    if count > MAX_ENTRIES {
        return Err(bad(format!(
            "This archive has more than {MAX_ENTRIES} items, which is too many."
        )));
    }
    let entries = validate_entries(&mut archive, archive_len, job)?;
    if entries.iter().map(|e| e.size).sum::<u64>() > free_space(into)? {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            "There isn’t enough free space for what it holds.",
        ));
    }
    extract_entries(&mut archive, &entries, stage, job)
}

fn validate_entries<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    archive_len: u64,
    job: &mut dyn CopyProgress,
) -> io::Result<Vec<Entry>> {
    let count = archive.len();
    let mut entries = Vec::with_capacity(count);
    let mut total_declared = 0u64;
    for i in 0..count {
        check_cancel(job)?;
        let entry = archive.by_index(i).map_err(zip_io)?;
        // Finder writes UTF-8 without the flag that says so.
        let name = match std::str::from_utf8(entry.name_raw()) {
            Ok(name) => name.to_string(),
            Err(_) => entry.name().map_err(zip_io)?.into_owned(),
        };
        let parsed = parse_entry_name(&name)?;
        let unix_mode = entry.unix_mode().map(|mode| mode & (libc::S_IFMT as u32));
        if entry.is_symlink() || unix_mode == Some(libc::S_IFLNK as u32) {
            return Err(bad(format!(
                "This archive contains a symbolic link (“{name}”), which Rune won’t extract."
            )));
        }
        if entry.is_dir() != parsed.is_dir {
            return Err(bad(format!(
                "This archive item has a misleading type: “{name}”."
            )));
        }
        match unix_mode {
            None | Some(0) => {}
            Some(kind) if parsed.is_dir && kind == libc::S_IFDIR as u32 => {}
            Some(kind) if !parsed.is_dir && kind == libc::S_IFREG as u32 => {}
            Some(_) if parsed.is_dir => {
                return Err(bad(format!(
                    "This archive has a folder entry with the wrong type: “{name}”."
                )));
            }
            Some(_) => {
                return Err(bad(format!(
                    "This archive contains a special file (“{name}”), which Rune won’t extract."
                )));
            }
        }
        if entry.encrypted() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Encrypted archives can’t be extracted.",
            ));
        }
        if !matches!(
            entry.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        ) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("This archive uses a compression method Rune doesn’t support (“{name}”)."),
            ));
        }
        let size = entry.size();
        if parsed.is_dir {
            if size != 0 {
                return Err(bad(format!(
                    "A folder entry in this archive holds data (“{name}”)."
                )));
            }
        } else {
            total_declared = total_declared.saturating_add(size);
        }
        entries.push(Entry {
            components: parsed.components,
            is_dir: parsed.is_dir,
            size,
            at: i,
            executable: entry.unix_mode().is_some_and(|mode| mode & 0o100 != 0),
            modified: entry.last_modified().and_then(unix_date),
        });
    }
    if total_declared > FREE_EXPANSION.max(archive_len.saturating_mul(MAX_EXPANSION)) {
        return Err(bad(
            "This archive expands far beyond its compressed size, so Rune won’t extract it.",
        ));
    }
    // Finder keeps what a ZIP has no place for in a second tree of `._` files, of no use here.
    let second = |e: &Entry| e.components[0] == "__MACOSX";
    let sidecar = |e: &Entry| e.is_dir || e.components.last().is_some_and(|n| n.starts_with("._"));
    if !entries.iter().all(second) && entries.iter().filter(|e| second(e)).all(sidecar) {
        entries.retain(|e| !second(e));
    }
    check_structure(&entries)?;
    Ok(entries)
}

/// Refuses duplicate names (as a Mac volume compares them) and a file used as a folder.
fn check_structure(entries: &[Entry]) -> io::Result<()> {
    let mut kinds: HashMap<String, bool> = HashMap::with_capacity(entries.len());
    for entry in entries {
        let key = entry_key(&entry.components);
        if kinds.insert(key, entry.is_dir).is_some() {
            let name = entry.components.join("/");
            return Err(bad(format!(
                "This archive has more than one item named “{name}”."
            )));
        }
    }
    for entry in entries {
        let mut prefix = String::new();
        for (i, component) in entry.components.iter().enumerate() {
            if i > 0 {
                prefix.push('\0');
            }
            prefix.push_str(&names::folded(component));
            if i + 1 < entry.components.len() && kinds.get(&prefix) == Some(&false) {
                let name = entry.components.join("/");
                return Err(bad(format!(
                    "“{name}” is inside another item that is a file, not a folder."
                )));
            }
        }
    }
    Ok(())
}

fn extract_entries<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    entries: &[Entry],
    stage: &Path,
    job: &mut dyn CopyProgress,
) -> io::Result<()> {
    let mut buf = vec![0u8; CHUNK];
    for entry in entries {
        check_cancel(job)?;
        let mut entry_file = archive.by_index(entry.at).map_err(zip_io)?;
        let relative = rel_path(&entry.components);
        let dest = stage.join(&relative);
        if entry.is_dir {
            create_folder(stage, &entry.components)?;
            continue;
        }
        create_parents(stage, &entry.components)?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
            .map_err(|err| {
                if err.kind() == io::ErrorKind::AlreadyExists {
                    bad(format!(
                        "“{}” clashes with another item in this archive.",
                        entry.components.join("/")
                    ))
                } else {
                    err
                }
            })?;
        copy_entry(&mut entry_file, &mut output, job, entry.size, &mut buf)?;
        if entry.executable {
            // The archive's other mode bits (setuid among them) stay behind.
            let mode = output.metadata()?.mode();
            let mode = mode | (mode & 0o444) >> 2;
            output.set_permissions(std::fs::Permissions::from_mode(mode & 0o777))?;
        }
        if let Some(modified) = entry.modified {
            output.set_modified(modified)?;
        }
        job.item();
    }
    Ok(())
}

fn create_folder(stage: &Path, components: &[String]) -> io::Result<()> {
    let mut path = stage.to_path_buf();
    for component in components {
        path.push(component);
        match std::fs::create_dir(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                let meta = std::fs::symlink_metadata(&path)?;
                if !meta.is_dir() {
                    return Err(bad(format!(
                        "“{}” clashes with a file in this archive.",
                        components.join("/")
                    )));
                }
            }
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn create_parents(stage: &Path, components: &[String]) -> io::Result<()> {
    if components.len() <= 1 {
        return Ok(());
    }
    create_folder(stage, &components[..components.len() - 1])
}

/// Copies one entry to `writer` in chunks, checking cancel before each chunk, refusing more
/// bytes than `expected`, and requiring that all of them arrive.
fn copy_entry<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    job: &mut dyn CopyProgress,
    expected: u64,
    buf: &mut [u8],
) -> io::Result<()> {
    let mut written = 0u64;
    loop {
        check_cancel(job)?;
        let n = reader.read(buf)?;
        if n == 0 {
            break;
        }
        let n = n as u64;
        written += n;
        if written > expected {
            return Err(bad(
                "This archive item holds more data than it says it does.",
            ));
        }
        writer.write_all(&buf[..n as usize])?;
        job.bytes(n);
    }
    if written != expected {
        return Err(bad("This archive item is shorter than it says it is."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::atomic::AtomicBool;

    impl CopyProgress for AtomicBool {
        fn bytes(&mut self, _: u64) {}
        fn item(&mut self) {}
        fn cancelled(&self) -> bool {
            self.load(Ordering::Relaxed)
        }
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> TempDir {
            let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "rune-archive-test-{label}-{}-{n}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir(&path).unwrap();
            TempDir { path }
        }

        fn join(&self, rel: impl AsRef<Path>) -> PathBuf {
            self.path.join(rel)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn leftover_temp(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".rune-"))
            .collect();
        names.sort();
        names
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn snapshot(root: &Path) -> Vec<(String, Option<Vec<u8>>)> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Option<Vec<u8>>)>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap())
                .collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    out.push((rel, None));
                    walk(root, &path, out);
                } else {
                    assert!(meta.is_file(), "snapshot found a non-regular file");
                    out.push((rel, Some(std::fs::read(&path).unwrap())));
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out
    }

    struct TestEntry<'a> {
        name: &'a str,
        data: &'a [u8],
        mode: Option<u32>,
        stored: bool,
    }

    fn build_zip(path: &Path, entries: &[TestEntry<'_>]) {
        let file = File::create(path).unwrap();
        let mut zip = ZipWriter::new(file);
        for entry in entries {
            let mut options = SimpleFileOptions::default()
                .compression_method(if entry.stored {
                    CompressionMethod::Stored
                } else {
                    CompressionMethod::Deflated
                })
                .large_file(false);
            if let Some(mode) = entry.mode {
                options = options.external_attributes(mode << 16);
            }
            if entry.name.ends_with('/') {
                zip.add_directory(entry.name.trim_end_matches('/'), options)
                    .unwrap();
            } else {
                zip.start_file(entry.name, options).unwrap();
                zip.write_all(entry.data).unwrap();
            }
        }
        zip.finish().unwrap();
    }

    #[test]
    fn roundtrip_files_folders_and_empty_folders() {
        let tmp = TempDir::new("roundtrip");
        let src = tmp.join("tree");
        write_file(&src.join("alpha.txt"), b"hello archive\n");
        write_file(&src.join("sub/beta.bin"), &[0, 1, 2, 255, 0, 7]);
        write_file(&src.join("sub/café 日本.txt"), "unicode".as_bytes());
        std::fs::create_dir_all(src.join("sub/deep/empty")).unwrap();
        let out = tmp.join("zips");
        std::fs::create_dir(&out).unwrap();
        let mut cancel = AtomicBool::new(false);

        let (archive, _) = compress(std::slice::from_ref(&src), &out, &mut cancel).unwrap();
        assert_eq!(archive, out.join("tree.zip"));
        assert!(archive.is_file());
        assert_eq!(leftover_temp(&out), Vec::<String>::new());

        let restore = tmp.join("restore");
        std::fs::create_dir(&restore).unwrap();
        let folder = extract(&archive, &restore, &mut cancel).unwrap();
        assert_eq!(folder, restore.join("tree"));
        assert_eq!(snapshot(&folder), snapshot(&src));
        assert_eq!(leftover_temp(&restore), Vec::<String>::new());
        assert_eq!(leftover_temp(&out), Vec::<String>::new());
    }

    #[test]
    fn roundtrip_single_file_and_multiple_items() {
        let tmp = TempDir::new("multi");
        let src = tmp.join("src");
        write_file(&src.join("notes.txt"), b"one");
        write_file(&src.join("other.txt"), b"two");
        let out = tmp.join("out");
        std::fs::create_dir(&out).unwrap();
        let mut cancel = AtomicBool::new(false);

        let (one, _) = compress(
            std::slice::from_ref(&src.join("notes.txt")),
            &out,
            &mut cancel,
        )
        .unwrap();
        assert_eq!(one, out.join("notes.zip"));
        let restore = tmp.join("restore-one");
        std::fs::create_dir(&restore).unwrap();
        let folder = extract(&one, &restore, &mut cancel).unwrap();
        assert_eq!(folder, restore.join("notes.txt"));
        assert_eq!(std::fs::read(folder).unwrap(), b"one");

        let (many, _) = compress(
            &[src.join("notes.txt"), src.join("other.txt")],
            &out,
            &mut cancel,
        )
        .unwrap();
        assert_eq!(many, out.join("Archive.zip"));
        let restore = tmp.join("restore-many");
        std::fs::create_dir(&restore).unwrap();
        let folder = extract(&many, &restore, &mut cancel).unwrap();
        assert_eq!(folder, restore.join("Archive"));
        assert_eq!(std::fs::read(folder.join("notes.txt")).unwrap(), b"one");
        assert_eq!(std::fs::read(folder.join("other.txt")).unwrap(), b"two");
    }

    #[test]
    fn fresh_names_never_overwrite_existing_items() {
        let tmp = TempDir::new("fresh");
        let src = tmp.join("docs");
        write_file(&src.join("a.txt"), b"new");
        let out = tmp.join("out");
        write_file(&out.join("docs.zip"), b"old archive");
        let mut cancel = AtomicBool::new(false);

        let (archive, _) = compress(std::slice::from_ref(&src), &out, &mut cancel).unwrap();
        assert_eq!(archive, out.join("docs 2.zip"));
        assert_eq!(std::fs::read(out.join("docs.zip")).unwrap(), b"old archive");

        let restore = tmp.join("restore");
        write_file(&restore.join("docs/keep.txt"), b"keep me");
        let folder = extract(&archive, &restore, &mut cancel).unwrap();
        assert_eq!(folder, restore.join("docs 2"));
        assert_eq!(
            std::fs::read(restore.join("docs/keep.txt")).unwrap(),
            b"keep me"
        );
        assert_eq!(std::fs::read(folder.join("a.txt")).unwrap(), b"new");
    }

    #[test]
    fn extraction_keeps_other_files_in_destination_and_leaves_no_temp() {
        let tmp = TempDir::new("neighbours");
        let zip = tmp.join("pack.zip");
        build_zip(
            &zip,
            &[
                TestEntry {
                    name: "one.txt",
                    data: b"1",
                    mode: None,
                    stored: true,
                },
                TestEntry {
                    name: "dir/two.txt",
                    data: b"2",
                    mode: Some(0o100644),
                    stored: false,
                },
            ],
        );
        let into = tmp.join("into");
        write_file(&into.join("existing.txt"), b"safe");
        let mut cancel = AtomicBool::new(false);
        let folder = extract(&zip, &into, &mut cancel).unwrap();
        assert_eq!(folder, into.join("pack"));
        assert_eq!(std::fs::read(into.join("existing.txt")).unwrap(), b"safe");
        assert_eq!(std::fs::read(folder.join("one.txt")).unwrap(), b"1");
        assert_eq!(std::fs::read(folder.join("dir/two.txt")).unwrap(), b"2");
        assert_eq!(leftover_temp(&into), Vec::<String>::new());
    }

    #[test]
    fn refuses_traversal_and_absolute_names_without_writing_outside() {
        let names = [
            "../evil.txt",
            "a/../../evil.txt",
            "/tmp/evil-absolute.txt",
            "a/./b.txt",
            "..",
            "a//b.txt",
            "..\\evil.txt",
        ];
        for (i, name) in names.iter().enumerate() {
            let tmp = TempDir::new(&format!("traversal-{i}"));
            let zip = tmp.join("bad.zip");
            build_zip(
                &zip,
                &[TestEntry {
                    name,
                    data: b"bad",
                    mode: None,
                    stored: true,
                }],
            );
            let into = tmp.join("into");
            std::fs::create_dir(&into).unwrap();
            let mut cancel = AtomicBool::new(false);
            let result = extract(&zip, &into, &mut cancel);
            assert!(result.is_err(), "name {name:?} should be refused");
            assert_eq!(leftover_temp(&into), Vec::<String>::new());
            assert!(!tmp.join("evil.txt").exists());
            assert!(!into.join("evil.txt").exists());
        }
    }

    #[test]
    fn refuses_symlink_entries() {
        let tmp = TempDir::new("symlink");
        let zip = tmp.join("bad.zip");
        build_zip(
            &zip,
            &[
                TestEntry {
                    name: "ok.txt",
                    data: b"fine",
                    mode: None,
                    stored: true,
                },
                TestEntry {
                    name: "link",
                    data: b"/etc/passwd",
                    mode: Some(0o120777),
                    stored: true,
                },
            ],
        );
        let into = tmp.join("into");
        std::fs::create_dir(&into).unwrap();
        let mut cancel = AtomicBool::new(false);
        assert!(extract(&zip, &into, &mut cancel).is_err());
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
    }

    #[test]
    fn refuses_special_files() {
        // FIFO, socket, block device and character device type bits.
        for (i, mode) in [0o010644u32, 0o140755, 0o060644, 0o020644]
            .into_iter()
            .enumerate()
        {
            let tmp = TempDir::new(&format!("special-{i}"));
            let zip = tmp.join("bad.zip");
            build_zip(
                &zip,
                &[TestEntry {
                    name: "thing",
                    data: b"x",
                    mode: Some(mode),
                    stored: true,
                }],
            );
            let into = tmp.join("into");
            std::fs::create_dir(&into).unwrap();
            let mut cancel = AtomicBool::new(false);
            assert!(extract(&zip, &into, &mut cancel).is_err(), "mode {mode:o}");
            assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
        }
    }

    #[test]
    fn refuses_duplicate_names_and_file_used_as_folder() {
        // Case-only duplicates and a file/dir conflict are both refused before writing.
        let tmp = TempDir::new("dupcases");
        let zip = tmp.join("bad.zip");
        build_zip(
            &zip,
            &[
                TestEntry {
                    name: "Dup.txt",
                    data: b"one",
                    mode: None,
                    stored: true,
                },
                TestEntry {
                    name: "dup.txt",
                    data: b"two",
                    mode: None,
                    stored: true,
                },
            ],
        );
        let into = tmp.join("into");
        std::fs::create_dir(&into).unwrap();
        let mut cancel = AtomicBool::new(false);
        assert!(extract(&zip, &into, &mut cancel).is_err());
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);

        let zip = tmp.join("conflict.zip");
        build_zip(
            &zip,
            &[
                TestEntry {
                    name: "a",
                    data: b"file",
                    mode: None,
                    stored: true,
                },
                TestEntry {
                    name: "a/b.txt",
                    data: b"child",
                    mode: None,
                    stored: true,
                },
            ],
        );
        assert!(extract(&zip, &into, &mut cancel).is_err());
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
    }

    #[test]
    fn refuses_unreasonable_expansion() {
        let tmp = TempDir::new("bomb");
        let zip = tmp.join("bomb.zip");
        let zeros = vec![0u8; 2 * 1024 * 1024];
        let entry = TestEntry {
            name: "zeros.bin",
            data: &zeros,
            mode: None,
            stored: false,
        };
        build_zip(&zip, &[entry]);
        let into = tmp.join("into");
        std::fs::create_dir(&into).unwrap();
        let mut cancel = AtomicBool::new(false);
        // A small file may be as compressible as it likes.
        let out = extract(&zip, &into, &mut cancel).unwrap();
        assert_eq!(std::fs::metadata(&out).unwrap().len(), zeros.len() as u64);
        std::fs::remove_file(out).unwrap();

        // The same archive saying it holds 2 GiB: past what a file this size may expand to.
        let mut bytes = std::fs::read(&zip).unwrap();
        let says = (zeros.len() as u32).to_le_bytes();
        let places: Vec<_> = (0..bytes.len() - 4)
            .filter(|&i| bytes[i..i + 4] == says)
            .collect();
        assert!(!places.is_empty());
        for at in places {
            bytes[at..at + 4].copy_from_slice(&(2u32 << 30).to_le_bytes());
        }
        std::fs::write(&zip, &bytes).unwrap();
        let err = extract(&zip, &into, &mut cancel).unwrap_err();
        assert!(err.to_string().contains("far beyond"), "{err}");
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
    }

    #[test]
    fn keeps_dates_and_what_is_executable_and_nothing_stronger() {
        let tmp = TempDir::new("meta");
        let run = tmp.join("src/run.sh");
        write_file(&run, b"#!/bin/sh");
        write_file(&tmp.join("src/plain.txt"), b"x");
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o4755)).unwrap();
        let then = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        File::options()
            .write(true)
            .open(&run)
            .unwrap()
            .set_modified(then)
            .unwrap();
        let mut cancel = AtomicBool::new(false);
        let (zip, _) = compress(&[tmp.join("src")], &tmp.path, &mut cancel).unwrap();
        let out = extract(&zip, &tmp.path, &mut cancel).unwrap();
        assert_eq!(out, tmp.join("src 2"));
        let meta = |name: &str| std::fs::metadata(out.join(name)).unwrap();
        assert_eq!(meta("run.sh").mode() & 0o7100, 0o100);
        assert_eq!(meta("plain.txt").mode() & 0o7111, 0);
        assert_eq!(meta("run.sh").modified().unwrap(), then);
    }

    #[test]
    fn finders_archives_keep_their_names_and_lose_their_second_tree() {
        // `ditto` writes what Finder's Compress does.
        let tmp = TempDir::new("finder");
        let src = tmp.join("ação");
        write_file(&src.join("é.txt"), b"x");
        let zip = tmp.join("made.zip");
        let mark = c"com.example.mark";
        let path = c_path(&src.join("é.txt")).unwrap();
        // SAFETY: NUL-terminated strings and a one-byte value.
        assert_eq!(0, unsafe {
            libc::setxattr(path.as_ptr(), mark.as_ptr(), b"1".as_ptr().cast(), 1, 0, 0)
        });
        let made = std::process::Command::new("/usr/bin/ditto")
            .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
            .args([&src, &zip])
            .status();
        assert!(made.unwrap().success());
        let into = tmp.join("into");
        std::fs::create_dir(&into).unwrap();
        let out = extract(&zip, &into, &mut AtomicBool::new(false)).unwrap();
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 1);
        assert_eq!(snapshot(&out), snapshot(&src));
    }

    #[test]
    fn a_downloaded_archive_passes_its_quarantine_on() {
        let tmp = TempDir::new("quarantine");
        write_file(&tmp.join("App.app/Contents/MacOS/app"), b"x");
        let mut cancel = AtomicBool::new(false);
        let (zip, _) = compress(&[tmp.join("App.app")], &tmp.path, &mut cancel).unwrap();
        let mark = b"0081;00000000;Test;";
        set_quarantine(&zip, mark).unwrap();
        let into = tmp.join("into");
        std::fs::create_dir(&into).unwrap();
        let out = extract(&zip, &into, &mut cancel).unwrap();
        for path in [out.clone(), out.join("Contents/MacOS/app")] {
            assert_eq!(
                quarantine(&path).unwrap().as_deref(),
                Some(&mark[..]),
                "{path:?}"
            );
        }
        assert_eq!(quarantine(&into).unwrap(), None);
    }

    #[test]
    fn refuses_truncated_and_non_zip_files() {
        let tmp = TempDir::new("truncated");
        let not_zip = tmp.join("fake.zip");
        write_file(&not_zip, b"this is not a zip file");
        let into = tmp.join("into");
        std::fs::create_dir(&into).unwrap();
        let mut cancel = AtomicBool::new(false);
        let err = extract(&not_zip, &into, &mut cancel).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);

        let good = tmp.join("good.zip");
        build_zip(
            &good,
            &[TestEntry {
                name: "a.txt",
                data: b"hello",
                mode: None,
                stored: false,
            }],
        );
        let bytes = std::fs::read(&good).unwrap();
        let truncated = tmp.join("truncated.zip");
        write_file(&truncated, &bytes[..bytes.len() / 2]);
        assert!(extract(&truncated, &into, &mut cancel).is_err());
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
    }

    #[test]
    fn refuses_corrupted_crc_and_cleans_up() {
        let tmp = TempDir::new("crc");
        let zip = tmp.join("crc.zip");
        build_zip(
            &zip,
            &[TestEntry {
                name: "a.txt",
                data: b"hello-crc-world",
                mode: None,
                stored: true,
            }],
        );
        let mut bytes = std::fs::read(&zip).unwrap();
        let at = bytes
            .windows(b"hello-crc-world".len())
            .position(|w| w == b"hello-crc-world")
            .unwrap();
        bytes[at] ^= 0xff;
        std::fs::write(&zip, bytes).unwrap();
        let into = tmp.join("into");
        std::fs::create_dir(&into).unwrap();
        let mut cancel = AtomicBool::new(false);
        assert!(extract(&zip, &into, &mut cancel).is_err());
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
    }

    #[test]
    fn entry_name_rules() {
        for bad_name in [
            "",
            "/",
            "/etc/passwd",
            "../x",
            "a/../b",
            "./a",
            "a//b",
            "a\\b",
            "a\0b",
            &format!("{}/x", "a".repeat(256)),
            &format!(
                "{}/x",
                (0..MAX_DEPTH + 1)
                    .map(|_| "d")
                    .collect::<Vec<_>>()
                    .join("/")
            ),
            &format!("{}.txt", "a".repeat(MAX_NAME_BYTES)),
        ] {
            assert!(
                parse_entry_name(bad_name).is_err(),
                "should refuse {bad_name:?}"
            );
        }
        let ok = parse_entry_name("a/b/c.txt").unwrap();
        assert_eq!(ok.components, ["a", "b", "c.txt"]);
        assert!(!ok.is_dir);
        let dir = parse_entry_name("a/b/").unwrap();
        assert_eq!(dir.components, ["a", "b"]);
        assert!(dir.is_dir);
    }

    #[test]
    fn a_folder_swapped_for_a_link_while_it_is_read_lets_nothing_in() {
        struct Swap(PathBuf, PathBuf, PathBuf, bool);
        impl CopyProgress for Swap {
            fn bytes(&mut self, _: u64) {
                if !std::mem::replace(&mut self.3, true) {
                    std::fs::rename(&self.0, &self.1).unwrap();
                    std::os::unix::fs::symlink(&self.2, &self.0).unwrap();
                }
            }
            fn item(&mut self) {}
            fn cancelled(&self) -> bool {
                false
            }
        }
        let tmp = TempDir::new("swap");
        let (src, out) = (tmp.join("src"), tmp.join("out"));
        write_file(&src.join("a.txt"), b"public");
        write_file(&src.join("sub/b.txt"), b"inside");
        write_file(&tmp.join("outside/sub/secret.txt"), b"SECRET");
        std::fs::create_dir(&out).unwrap();
        let mut job = Swap(src.clone(), tmp.join("was"), tmp.join("outside"), false);
        assert!(compress(std::slice::from_ref(&src), &out, &mut job).is_err());
        assert!(job.3);
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
    }

    #[test]
    fn refuses_a_name_written_twice() {
        let tmp = TempDir::new("twice");
        let zip = tmp.join("twice.zip");
        let entry = |name, data| TestEntry {
            name,
            data,
            mode: None,
            stored: true,
        };
        build_zip(&zip, &[entry("dup1.txt", b"one"), entry("dup2.txt", b"two")]);
        let mut bytes = std::fs::read(&zip).unwrap();
        for at in 0..bytes.len() - 4 {
            if &bytes[at..at + 4] == b"dup2" {
                bytes[at + 3] = b'1';
            }
        }
        std::fs::write(&zip, bytes).unwrap();
        let into = tmp.join("into");
        std::fs::create_dir(&into).unwrap();
        assert!(extract(&zip, &into, &mut AtomicBool::new(false)).is_err());
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
    }

    #[test]
    fn odd_archive_names_and_a_folder_called_macosx_survive() {
        let tmp = TempDir::new("odd");
        write_file(&tmp.join("__MACOSX/note.txt"), b"keep me");
        write_file(&tmp.join("b.txt"), b"b");
        let items = [tmp.join("__MACOSX"), tmp.join("b.txt")];
        for (i, leaf) in ["..zip", "...zip"].into_iter().enumerate() {
            let out = tmp.join(&format!("out{i}"));
            std::fs::create_dir(&out).unwrap();
            let mut job = AtomicBool::new(false);
            let (made, _) = compress(&items, &out, &mut job).unwrap();
            let zip = out.join(leaf);
            std::fs::rename(made, &zip).unwrap();
            let folder = extract(&zip, &out, &mut job).unwrap();
            assert_eq!(folder, out.join("Archive"));
            let note = std::fs::read(folder.join("__MACOSX/note.txt")).unwrap();
            assert_eq!(note, b"keep me");
        }
    }

    #[test]
    fn compress_skips_nested_symlinks_and_special_files() {
        let tmp = TempDir::new("skipnested");
        let src = tmp.join("src");
        write_file(&src.join("real.txt"), b"real");
        let outside = tmp.join("outside.txt");
        write_file(&outside, b"outside secret");
        std::os::unix::fs::symlink(&outside, src.join("link")).unwrap();
        let fifo = src.join("pipe");
        let c_path = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
        // SAFETY: valid NUL-terminated path.
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(rc, 0);
        let out = tmp.join("out");
        std::fs::create_dir(&out).unwrap();
        let mut cancel = AtomicBool::new(false);

        let (archive, left_out) = compress(std::slice::from_ref(&src), &out, &mut cancel).unwrap();
        let real = src.canonicalize().unwrap();
        assert_eq!(left_out, [real.join("link"), real.join("pipe")]);
        let file = File::open(&archive).unwrap();
        let mut zip = ZipArchive::new(file).unwrap();
        let mut names: Vec<String> = (0..zip.len())
            .map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["src/", "src/real.txt"]);
        let mut content = String::new();
        zip.by_name("src/real.txt")
            .unwrap()
            .read_to_string(&mut content)
            .unwrap();
        assert_eq!(content, "real");
        assert!(!content.contains("outside"));
    }

    #[test]
    fn compress_errors_clean_up_staging() {
        let tmp = TempDir::new("compress-errors");
        let out = tmp.join("out");
        std::fs::create_dir(&out).unwrap();
        let mut cancel = AtomicBool::new(false);

        // Top-level symlink refused before staging.
        let target = tmp.join("target.txt");
        write_file(&target, b"target");
        let link = tmp.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(compress(std::slice::from_ref(&link), &out, &mut cancel).is_err());
        assert_eq!(leftover_temp(&out), Vec::<String>::new());

        // Folder cannot go into itself.
        let folder = tmp.join("folder");
        write_file(&folder.join("a.txt"), b"a");
        assert!(compress(std::slice::from_ref(&folder), &folder, &mut cancel).is_err());
        assert_eq!(leftover_temp(&folder), Vec::<String>::new());

        // A nested backslash name fails while staged, and the staging file is removed.
        let weird = tmp.join("weird");
        write_file(&weird.join("bad\\name.txt"), b"x");
        assert!(compress(std::slice::from_ref(&weird), &out, &mut cancel).is_err());
        assert_eq!(leftover_temp(&out), Vec::<String>::new());

        // Duplicate top-level names refused.
        write_file(&tmp.join("one/name.txt"), b"1");
        write_file(&tmp.join("two/name.txt"), b"2");
        assert!(
            compress(
                &[tmp.join("one/name.txt"), tmp.join("two/name.txt")],
                &out,
                &mut cancel
            )
            .is_err()
        );
        assert_eq!(leftover_temp(&out), Vec::<String>::new());

        // Empty item list refused.
        assert!(compress(&[], &out, &mut cancel).is_err());
        assert_eq!(leftover_temp(&out), Vec::<String>::new());
    }

    #[test]
    fn cancel_before_start_leaves_no_staging() {
        let tmp = TempDir::new("cancel");
        let src = tmp.join("src");
        write_file(&src.join("a.txt"), b"a");
        let out = tmp.join("out");
        std::fs::create_dir(&out).unwrap();
        let mut cancel = AtomicBool::new(true);
        let err = compress(std::slice::from_ref(&src), &out, &mut cancel).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);

        let zip = tmp.join("good.zip");
        build_zip(
            &zip,
            &[TestEntry {
                name: "a.txt",
                data: b"a",
                mode: None,
                stored: true,
            }],
        );
        let into = tmp.join("into");
        std::fs::create_dir(&into).unwrap();
        let err = extract(&zip, &into, &mut cancel).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
    }

    #[test]
    fn cancel_in_the_middle_removes_what_was_extracted() {
        /// Stops once some bytes are out.
        struct Stop(u64);
        impl CopyProgress for Stop {
            fn bytes(&mut self, bytes: u64) {
                self.0 += bytes;
            }
            fn item(&mut self) {}
            fn cancelled(&self) -> bool {
                self.0 > 0
            }
        }
        let tmp = TempDir::new("cancel-middle");
        let zip = tmp.join("big.zip");
        let data: Vec<u8> = (0..4 * CHUNK).map(|i| (i % 251) as u8).collect();
        let entry = TestEntry {
            name: "big.bin",
            data: &data,
            mode: None,
            stored: true,
        };
        build_zip(&zip, &[entry]);
        let into = tmp.join("into");
        std::fs::create_dir(&into).unwrap();
        let mut stop = Stop(0);
        let err = extract(&zip, &into, &mut stop).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(stop.0 < data.len() as u64);
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
    }

    #[test]
    fn copy_entry_refuses_lying_sizes() {
        let mut cancel = AtomicBool::new(false);
        let mut buf = [0u8; 64];
        let mut output = Vec::new();
        // Says 10 bytes, gives 100: refuses once past 10.
        let err = copy_entry(
            Cursor::new(vec![0u8; 100]),
            &mut output,
            &mut cancel,
            10,
            &mut buf,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        // Says 100 bytes, gives 10: refuses the short entry.
        let err = copy_entry(
            Cursor::new(vec![0u8; 10]),
            &mut output,
            &mut cancel,
            100,
            &mut buf,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
