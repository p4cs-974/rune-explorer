//! Archive operations: make a ZIP from files and folders, and safely expand a ZIP into a fresh
//! folder.
//!
//! Both functions work through the same rules:
//! - Nothing existing is ever overwritten. Work happens in a hidden staging item beside the
//!   destination (`into`), and only a complete result is moved to a fresh, unique name with
//!   `rename_new` (retrying the next name if something took it). On error or cancel the staging
//!   item is removed and `ErrorKind::Interrupted` is returned for a cancel.
//!
//! `compress`:
//! - Writes `into/<name>.zip` (then `<name> 2.zip`, …); one item gives its stem (`a.txt` →
//!   `a.zip`, folder `docs` → `docs.zip`), several items give `Archive.zip`.
//! - Files are DEFLATE-compressed with 0644 mode bits and folders stored with 0755 bits;
//!   source permissions, owners and timestamps aren’t copied into the archive.
//! - Folders are walked without following symlinks. Symlinks and special files nested inside a
//!   folder are skipped; a top-level item that is a symlink or special file is an error, as is
//!   putting a folder inside itself.
//!
//! `extract`:
//! - Creates a fresh unique folder named after the archive inside `into` (then `name 2`, …) and
//!   puts the archive’s entries inside it. Returns that folder.
//! - Refuses unsafe or ambiguous entries before writing anything: absolute paths, `..` or `.`
//!   components, empty components, backslashes, NULs, overlong names or deep paths, duplicate
//!   names (case-insensitively), a file used as a folder, symlinks, special files (FIFO, socket,
//!   device and any other Unix type), directory entries with data, encrypted entries, and
//!   compression methods other than Stored and DEFLATE.
//! - Refuses unreasonable expansion: more than 100,000 entries, an entry over 4 GiB, a total
//!   over 8 GiB, a single entry over 200× its compressed size once it is over 1 MiB, or a total
//!   over 200× the archive’s size once it is over 64 MiB. Limits are checked against declared
//!   sizes first and again against bytes actually written, so a lying header can’t get past them.
//! - Writes only regular files (with `create_new`, never through an existing path) and folders
//!   inside the staging folder, never applies archive mode bits, and validates CRCs through the
//!   ZIP reader as each entry is read.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions, read_dir};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::fs;
use super::names;

/// Bytes moved at a time while reading or writing entries; cancel is checked between chunks.
const CHUNK: usize = 64 * 1024;
/// Most entries an archive may hold.
const MAX_ENTRIES: usize = 100_000;
/// Deepest archive path Rune accepts, in components.
const MAX_DEPTH: usize = 128;
/// Longest decoded entry name, in bytes.
const MAX_NAME_BYTES: usize = 4096;
/// Longest single path component, in bytes (the usual filesystem limit).
const MAX_COMPONENT_BYTES: usize = 255;
/// Largest single extracted file.
const MAX_ENTRY_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Largest total extracted size.
const MAX_TOTAL_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Files above the floor may not expand more than this many times their compressed size.
const MAX_EXPANSION_RATIO: u64 = 200;
/// Small files are exempt from the per-entry ratio so tiny, very compressible files still work.
const EXPANSION_ENTRY_FLOOR: u64 = 1024 * 1024;
/// Archives are exempt from the total ratio up to this size for the same reason.
const EXPANSION_TOTAL_FLOOR: u64 = 64 * 1024 * 1024;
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

fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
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

fn folder_candidate(base: &str, n: u32) -> String {
    if n == 1 {
        base.to_string()
    } else {
        format!("{base} {n}")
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

fn open_regular(path: &Path) -> io::Result<File> {
    // O_NOFOLLOW refuses a symlink swapped in after the caller's lstat; O_NONBLOCK keeps a FIFO
    // swapped in from blocking the open, and the metadata check then refuses it.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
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
    path: PathBuf,
    name: String,
    is_dir: bool,
}

/// Adds `items` to a new ZIP in folder `into` and returns its path. See the module docs for
/// naming, limits and safety rules.
pub fn compress(items: &[PathBuf], into: &Path, cancel: &AtomicBool) -> io::Result<PathBuf> {
    check_cancel(cancel)?;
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
    let result = write_archive(file, &plan, cancel)
        .and_then(|()| rename_fresh(&staged, into, |n| zip_candidate(&base, n)));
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
        if !seen.insert(name.to_lowercase()) {
            return Err(invalid(format!(
                "Two items would both be called “{name}” in the archive."
            )));
        }
        plan.push(TopItem {
            path: item.clone(),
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

fn file_options(len: u64) -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o644)
        .large_file(len > u64::from(u32::MAX))
}

fn dir_options() -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .unix_permissions(0o755)
}

fn write_archive(file: File, plan: &[TopItem], cancel: &AtomicBool) -> io::Result<()> {
    let mut zip = ZipWriter::new(file);
    let mut buf = [0u8; CHUNK];
    for top in plan {
        check_cancel(cancel)?;
        if top.is_dir {
            let mut folders = VecDeque::from([(top.path.clone(), top.name.clone())]);
            while let Some((folder, rel)) = folders.pop_front() {
                check_cancel(cancel)?;
                zip.add_directory(rel.clone(), dir_options())
                    .map_err(zip_io)?;
                let mut children: Vec<_> = read_dir(&folder)?.collect::<io::Result<_>>()?;
                children.sort_by_key(|entry| entry.file_name());
                for child in children {
                    check_cancel(cancel)?;
                    let path = child.path();
                    let name = archive_leaf(&child.file_name())?;
                    let rel_child = format!("{rel}/{name}");
                    let meta = std::fs::symlink_metadata(&path)?;
                    if meta.is_dir() {
                        folders.push_back((path, rel_child));
                    } else if meta.is_file() {
                        add_file(&mut zip, &path, &rel_child, cancel, &mut buf)?;
                    }
                    // Symlinks and special files nested in a folder are left out, never followed.
                }
            }
        } else {
            add_file(&mut zip, &top.path, &top.name, cancel, &mut buf)?;
        }
    }
    let file = zip.finish().map_err(zip_io)?;
    drop(file);
    Ok(())
}

fn add_file(
    zip: &mut ZipWriter<File>,
    path: &Path,
    rel: &str,
    cancel: &AtomicBool,
    buf: &mut [u8],
) -> io::Result<()> {
    check_cancel(cancel)?;
    let mut input = open_regular(path)?;
    let len = input.metadata()?.len();
    zip.start_file(rel, file_options(len)).map_err(zip_io)?;
    loop {
        check_cancel(cancel)?;
        let n = input.read(buf)?;
        if n == 0 {
            break;
        }
        zip.write_all(&buf[..n])?;
    }
    Ok(())
}

// Extraction

/// One validated archive entry. Everything is checked in a first pass over all entries so a
/// hostile archive is refused before anything is written, then the second pass extracts it.
struct Entry {
    components: Vec<String>,
    is_dir: bool,
    size: u64,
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
        key.push_str(&component.to_lowercase());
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

/// Expands ZIP file `item` into a new, uniquely named folder inside `into` and returns that
/// folder. See the module docs for what is refused and how limits and cleanup work.
pub fn extract(item: &Path, into: &Path, cancel: &AtomicBool) -> io::Result<PathBuf> {
    check_cancel(cancel)?;
    let meta = std::fs::symlink_metadata(item)?;
    if !meta.file_type().is_file() {
        return Err(invalid("Only a ZIP file can be extracted."));
    }
    if !is_folder(into)? {
        return Err(invalid("The place to extract into isn’t a folder."));
    }
    let base = archive_folder_name(item);
    let staged = create_staging_dir(into)?;
    let result = extract_into(&staged, item, cancel)
        .and_then(|()| rename_fresh(&staged, into, |n| folder_candidate(&base, n)));
    if result.is_err() {
        let _ = fs::remove_all(&staged);
    }
    result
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
    if name.trim().is_empty() {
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

fn extract_into(stage: &Path, item: &Path, cancel: &AtomicBool) -> io::Result<()> {
    let file = open_regular(item)?;
    let archive_len = file.metadata()?.len();
    let mut archive = ZipArchive::new(file).map_err(zip_io)?;
    let count = archive.len();
    if count > MAX_ENTRIES {
        return Err(bad(format!(
            "This archive has more than {MAX_ENTRIES} items, which is too many."
        )));
    }
    let entries = validate_entries(&mut archive, archive_len, cancel)?;
    extract_entries(&mut archive, &entries, stage, cancel)
}

fn validate_entries<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    archive_len: u64,
    cancel: &AtomicBool,
) -> io::Result<Vec<Entry>> {
    let count = archive.len();
    let mut entries = Vec::with_capacity(count);
    let mut total_declared = 0u64;
    for i in 0..count {
        check_cancel(cancel)?;
        let entry = archive.by_index(i).map_err(zip_io)?;
        let name = entry.name().map_err(zip_io)?.into_owned();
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
            if size > MAX_ENTRY_BYTES {
                return Err(bad(format!(
                    "“{name}” is larger than Rune will extract from an archive."
                )));
            }
            let allowed = EXPANSION_ENTRY_FLOOR
                .max(entry.compressed_size().saturating_mul(MAX_EXPANSION_RATIO));
            if size > allowed {
                return Err(bad(format!(
                    "“{name}” expands far beyond its compressed size, so Rune won’t extract it."
                )));
            }
            total_declared = total_declared
                .checked_add(size)
                .ok_or_else(|| bad("This archive expands to more data than Rune allows."))?;
            if total_declared > MAX_TOTAL_BYTES {
                return Err(bad("This archive expands to more data than Rune allows."));
            }
        }
        entries.push(Entry {
            components: parsed.components,
            is_dir: parsed.is_dir,
            size,
        });
    }
    let total_allowed = EXPANSION_TOTAL_FLOOR.max(archive_len.saturating_mul(MAX_EXPANSION_RATIO));
    if total_declared > total_allowed {
        return Err(bad(
            "This archive expands far beyond its compressed size, so Rune won’t extract it.",
        ));
    }
    check_structure(&entries)?;
    Ok(entries)
}

/// Refuses duplicate names (ignoring ASCII/Unicode case) and a file used as a folder.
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
            prefix.push_str(&component.to_lowercase());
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
    cancel: &AtomicBool,
) -> io::Result<()> {
    let mut remaining = MAX_TOTAL_BYTES;
    let mut buf = vec![0u8; CHUNK];
    for (i, entry) in entries.iter().enumerate() {
        check_cancel(cancel)?;
        let mut entry_file = archive.by_index(i).map_err(zip_io)?;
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
        copy_entry(
            &mut entry_file,
            &mut output,
            cancel,
            entry.size,
            &mut remaining,
            &mut buf,
        )?;
        output.flush()?;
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
/// bytes than `expected` or more than `remaining` across the archive, and requiring the whole
/// declared size to arrive. Decrements `remaining` as bytes are written.
fn copy_entry<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    cancel: &AtomicBool,
    expected: u64,
    remaining: &mut u64,
    buf: &mut [u8],
) -> io::Result<()> {
    let mut written = 0u64;
    loop {
        check_cancel(cancel)?;
        let n = reader.read(buf)?;
        if n == 0 {
            break;
        }
        let n = n as u64;
        written = written
            .checked_add(n)
            .ok_or_else(|| bad("This archive expands to more data than it says it holds."))?;
        if written > expected {
            return Err(bad(
                "This archive item holds more data than it says it does.",
            ));
        }
        if n > *remaining {
            return Err(bad("This archive expands to more data than Rune allows."));
        }
        writer.write_all(&buf[..n as usize])?;
        *remaining -= n;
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
    use std::time::{SystemTime, UNIX_EPOCH};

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
        let cancel = AtomicBool::new(false);

        let archive = compress(std::slice::from_ref(&src), &out, &cancel).unwrap();
        assert_eq!(archive, out.join("tree.zip"));
        assert!(archive.is_file());
        assert_eq!(leftover_temp(&out), Vec::<String>::new());

        let restore = tmp.join("restore");
        std::fs::create_dir(&restore).unwrap();
        let folder = extract(&archive, &restore, &cancel).unwrap();
        assert_eq!(folder, restore.join("tree"));
        assert_eq!(snapshot(&folder.join("tree")), snapshot(&src));
        assert!(folder.join("tree/sub/deep/empty").is_dir());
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
        let cancel = AtomicBool::new(false);

        let one = compress(std::slice::from_ref(&src.join("notes.txt")), &out, &cancel).unwrap();
        assert_eq!(one, out.join("notes.zip"));
        let restore = tmp.join("restore-one");
        std::fs::create_dir(&restore).unwrap();
        let folder = extract(&one, &restore, &cancel).unwrap();
        assert_eq!(folder, restore.join("notes"));
        assert_eq!(std::fs::read(folder.join("notes.txt")).unwrap(), b"one");

        let many = compress(
            &[src.join("notes.txt"), src.join("other.txt")],
            &out,
            &cancel,
        )
        .unwrap();
        assert_eq!(many, out.join("Archive.zip"));
        let restore = tmp.join("restore-many");
        std::fs::create_dir(&restore).unwrap();
        let folder = extract(&many, &restore, &cancel).unwrap();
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
        let cancel = AtomicBool::new(false);

        let archive = compress(std::slice::from_ref(&src), &out, &cancel).unwrap();
        assert_eq!(archive, out.join("docs 2.zip"));
        assert_eq!(std::fs::read(out.join("docs.zip")).unwrap(), b"old archive");

        let restore = tmp.join("restore");
        write_file(&restore.join("docs 2/keep.txt"), b"keep me");
        let folder = extract(&archive, &restore, &cancel).unwrap();
        assert_eq!(folder, restore.join("docs 2 2"));
        assert_eq!(
            std::fs::read(restore.join("docs 2/keep.txt")).unwrap(),
            b"keep me"
        );
        assert_eq!(std::fs::read(folder.join("docs/a.txt")).unwrap(), b"new");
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
        let cancel = AtomicBool::new(false);
        let folder = extract(&zip, &into, &cancel).unwrap();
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
            let cancel = AtomicBool::new(false);
            let result = extract(&zip, &into, &cancel);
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
        let cancel = AtomicBool::new(false);
        assert!(extract(&zip, &into, &cancel).is_err());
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
            let cancel = AtomicBool::new(false);
            assert!(extract(&zip, &into, &cancel).is_err(), "mode {mode:o}");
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
        let cancel = AtomicBool::new(false);
        assert!(extract(&zip, &into, &cancel).is_err());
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
        assert!(extract(&zip, &into, &cancel).is_err());
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
    }

    #[test]
    fn refuses_unreasonable_expansion() {
        let tmp = TempDir::new("bomb");
        let zip = tmp.join("bomb.zip");
        // 2 MiB of zeros compresses to a tiny DEFLATE stream: more than 200x, over the floor.
        let zeros = vec![0u8; 2 * 1024 * 1024];
        build_zip(
            &zip,
            &[TestEntry {
                name: "zeros.bin",
                data: &zeros,
                mode: None,
                stored: false,
            }],
        );
        assert!(
            std::fs::metadata(&zip).unwrap().len() < 64 * 1024,
            "test archive should be tiny"
        );
        let into = tmp.join("into");
        std::fs::create_dir(&into).unwrap();
        let cancel = AtomicBool::new(false);
        let err = extract(&zip, &into, &cancel).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
    }

    #[test]
    fn refuses_truncated_and_non_zip_files() {
        let tmp = TempDir::new("truncated");
        let not_zip = tmp.join("fake.zip");
        write_file(&not_zip, b"this is not a zip file");
        let into = tmp.join("into");
        std::fs::create_dir(&into).unwrap();
        let cancel = AtomicBool::new(false);
        let err = extract(&not_zip, &into, &cancel).unwrap_err();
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
        assert!(extract(&truncated, &into, &cancel).is_err());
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
        let cancel = AtomicBool::new(false);
        assert!(extract(&zip, &into, &cancel).is_err());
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
        let cancel = AtomicBool::new(false);

        let archive = compress(std::slice::from_ref(&src), &out, &cancel).unwrap();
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
        let cancel = AtomicBool::new(false);

        // Top-level symlink refused before staging.
        let target = tmp.join("target.txt");
        write_file(&target, b"target");
        let link = tmp.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(compress(std::slice::from_ref(&link), &out, &cancel).is_err());
        assert_eq!(leftover_temp(&out), Vec::<String>::new());

        // Folder cannot go into itself.
        let folder = tmp.join("folder");
        write_file(&folder.join("a.txt"), b"a");
        assert!(compress(std::slice::from_ref(&folder), &folder, &cancel).is_err());
        assert_eq!(leftover_temp(&folder), Vec::<String>::new());

        // A nested backslash name fails while staged, and the staging file is removed.
        let weird = tmp.join("weird");
        write_file(&weird.join("bad\\name.txt"), b"x");
        assert!(compress(std::slice::from_ref(&weird), &out, &cancel).is_err());
        assert_eq!(leftover_temp(&out), Vec::<String>::new());

        // Duplicate top-level names refused.
        write_file(&tmp.join("one/name.txt"), b"1");
        write_file(&tmp.join("two/name.txt"), b"2");
        assert!(
            compress(
                &[tmp.join("one/name.txt"), tmp.join("two/name.txt")],
                &out,
                &cancel
            )
            .is_err()
        );
        assert_eq!(leftover_temp(&out), Vec::<String>::new());

        // Empty item list refused.
        assert!(compress(&[], &out, &cancel).is_err());
        assert_eq!(leftover_temp(&out), Vec::<String>::new());
    }

    #[test]
    fn cancel_before_start_leaves_no_staging() {
        let tmp = TempDir::new("cancel");
        let src = tmp.join("src");
        write_file(&src.join("a.txt"), b"a");
        let out = tmp.join("out");
        std::fs::create_dir(&out).unwrap();
        let cancel = AtomicBool::new(true);
        let err = compress(std::slice::from_ref(&src), &out, &cancel).unwrap_err();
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
        let err = extract(&zip, &into, &cancel).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
    }

    #[test]
    fn cancel_mid_copy_stops_at_next_chunk() {
        struct CancelAfter<'a> {
            data: Vec<u8>,
            pos: usize,
            cancel: &'a AtomicBool,
        }
        impl Read for CancelAfter<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.pos >= self.data.len() {
                    return Ok(0);
                }
                let take = buf.len().min(self.data.len() - self.pos).min(16);
                buf[..take].copy_from_slice(&self.data[self.pos..self.pos + take]);
                self.pos += take;
                self.cancel.store(true, Ordering::Relaxed);
                Ok(take)
            }
        }
        let cancel = AtomicBool::new(false);
        let reader = CancelAfter {
            data: vec![7u8; 1024],
            pos: 0,
            cancel: &cancel,
        };
        let mut output = Vec::new();
        let mut remaining = MAX_TOTAL_BYTES;
        let mut buf = [0u8; 64];
        let err =
            copy_entry(reader, &mut output, &cancel, 1024, &mut remaining, &mut buf).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(output.len() < 1024);
    }

    #[test]
    fn copy_entry_refuses_lying_sizes() {
        let cancel = AtomicBool::new(false);
        let mut buf = [0u8; 64];
        let mut remaining = 100u64;
        let mut output = Vec::new();
        // Says 10 bytes, gives 100: refuses once past 10.
        let err = copy_entry(
            Cursor::new(vec![0u8; 100]),
            &mut output,
            &cancel,
            10,
            &mut remaining,
            &mut buf,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        // Says 100 bytes, gives 10: refuses the short entry.
        let mut remaining = 100u64;
        let err = copy_entry(
            Cursor::new(vec![0u8; 10]),
            &mut output,
            &cancel,
            100,
            &mut remaining,
            &mut buf,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        // Over the archive budget.
        let mut remaining = 5u64;
        let err = copy_entry(
            Cursor::new(vec![0u8; 10]),
            &mut output,
            &cancel,
            10,
            &mut remaining,
            &mut buf,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
