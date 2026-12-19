//! Background directory reader: streams entries in growing batches on a thread and
//! cancels stale reads by generation.

use std::ffi::{CString, OsStr};
use std::fs;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::macos::fs::MetadataExt;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;

use crate::blood_tools;
use crate::file_types::{self, FileType};
use crate::search::{self, Query, Summary};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Dir,
    File,
    Symlink,
    /// A symlink whose target is a directory: opens like a folder.
    SymlinkDir,
    Other,
}

impl Kind {
    /// Folders and symlinks to folders: listed with the folders, opened in place.
    pub fn is_folder(self) -> bool {
        matches!(self, Kind::Dir | Kind::SymlinkDir)
    }
}

#[derive(Clone)]
pub struct Entry {
    /// Its name in the folder or, for a search result, its path below the searched folder
    /// (`src/main.rs`). Either way, unique in its listing and joined onto the Location to reach it.
    pub name: Box<str>,
    pub kind: Kind,
    /// Icon and Kind text, classified once here on the reader thread.
    pub ty: &'static FileType,
    pub size: u64,
    pub modified: i64,
    pub hidden: bool,
    /// The first matching line, for a result of searching contents.
    pub found: Option<Box<Found>>,
}

/// The first line of a file that a contents search matched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// 1-based.
    pub line: u64,
    /// Trimmed, and cut to what a row can show.
    pub text: Box<str>,
}

/// The last part of an entry's `name`.
pub fn leaf(name: &str) -> &str {
    name.rsplit_once('/').map_or(name, |(_, leaf)| leaf)
}

impl Entry {
    /// The last part of `name`: the item's own name, also for a search result. A folder's own
    /// entries have no `/` in their names.
    pub fn leaf(&self) -> &str {
        leaf(&self.name)
    }

    /// The same item under another name.
    pub fn renamed(&self, name: Box<str>) -> Entry {
        let leaf = leaf(&name);
        Entry {
            ty: file_types::classify(leaf, self.kind),
            hidden: leaf.starts_with('.') || (self.hidden && !self.leaf().starts_with('.')),
            name,
            ..self.clone()
        }
    }

    /// The entry for `root/name`, from its own (lstat) metadata. `hidden` says only whether the
    /// item itself is: not whether a folder above it is.
    pub fn at(root: &Path, name: &str, md: &fs::Metadata, found: Option<Box<Found>>) -> Entry {
        let kind = kind_of(md.file_type(), || root.join(name));
        let leaf = leaf(name);
        Entry {
            ty: file_types::classify(leaf, kind),
            name: name.into(),
            kind,
            size: if kind == Kind::Dir { 0 } else { md.len() },
            modified: md.st_mtime(),
            hidden: leaf.starts_with('.') || md.st_flags() & libc::UF_HIDDEN != 0,
            found,
        }
    }

    /// A zero-sized, unmodified, visible entry, classified as the reader would.
    #[cfg(test)]
    pub fn named(name: &str, kind: Kind) -> Entry {
        Entry {
            ty: file_types::classify(name, kind),
            name: name.into(),
            kind,
            size: 0,
            modified: 0,
            hidden: false,
            found: None,
        }
    }
}

pub enum Update {
    /// One batch of entries, unsorted, in readdir order.
    Entries(Vec<Entry>),
    /// What a search left out; comes just before its `Done`.
    Searched(Summary),
    Done,
    Failed(String),
}

pub struct Reader {
    wake: Arc<dyn Fn() + Send + Sync>,
    generation: Arc<AtomicU64>,
    tx: Sender<(u64, Update)>,
    rx: Receiver<(u64, Update)>,
}

/// A Tab closed while its Pane searches a whole disk stops that.
impl Drop for Reader {
    fn drop(&mut self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }
}

impl Reader {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Reader {
        let (tx, rx) = mpsc::channel();
        Reader {
            wake,
            generation: Arc::new(AtomicU64::new(0)),
            tx,
            rx,
        }
    }

    /// Reads folder `path`, dropping whatever was being read.
    pub fn read(&mut self, path: PathBuf) {
        self.start(move |cancelled, send| {
            if read_bulk(&path, cancelled, send) == BulkOutcome::Fallback {
                read_with_read_dir(&path, cancelled, send);
            }
        });
    }

    /// Searches, dropping whatever was being read. With `blood` the Blood Tools do it, if they're
    /// installed.
    pub fn search(&mut self, query: Query, blood: bool) {
        self.start(move |cancelled, send| {
            let tools = blood.then(|| {
                let installed = blood_tools::installed(&blood_tools::folder());
                installed.map_or(Err("They aren’t installed.".to_string()), |(tools, _)| Ok(tools))
            });
            search::run(&query, tools, cancelled, send);
        });
    }

    fn start(
        &mut self,
        read: impl FnOnce(&(dyn Fn() -> bool + Sync), &mut dyn FnMut(Update)) + Send + 'static,
    ) {
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        let current = Arc::clone(&self.generation);
        let tx = self.tx.clone();
        let wake = Arc::clone(&self.wake);
        thread::spawn(move || {
            let mut send = |update: Update| {
                let _ = tx.send((generation, update));
                wake();
            };
            let cancelled = || current.load(Ordering::Relaxed) != generation;
            read(&cancelled, &mut send);
        });
    }

    pub fn try_recv(&mut self) -> Option<Update> {
        let current = self.generation.load(Ordering::Relaxed);
        loop {
            match self.rx.try_recv() {
                Ok((generation, update)) if generation == current => return Some(update),
                Ok(_) => {}
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return None,
            }
        }
    }
}

struct Batches<'a> {
    batch: Vec<Entry>,
    limit: usize,
    sent_any: bool,
    send: &'a mut dyn FnMut(Update),
}

impl<'a> Batches<'a> {
    fn new(send: &'a mut dyn FnMut(Update)) -> Self {
        Batches {
            batch: Vec::with_capacity(256),
            limit: 256,
            sent_any: false,
            send,
        }
    }

    fn push(&mut self, entry: Entry) {
        self.batch.push(entry);
        if self.batch.len() >= self.limit {
            self.flush();
            self.limit = (self.limit * 2).min(8192);
        }
    }

    fn flush(&mut self) {
        if !self.batch.is_empty() {
            self.sent_any = true;
            (self.send)(Update::Entries(std::mem::take(&mut self.batch)));
        }
    }

    fn finish(mut self) {
        self.flush();
        (self.send)(Update::Done);
    }

    fn fail(self, message: String) {
        (self.send)(Update::Failed(message));
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BulkOutcome {
    Done,
    Fallback,
}

/// Lists a directory with `getattrlistbulk(2)`: one syscall returns names and lstat-level
/// metadata for many entries, avoiding a per-entry lstat. Falls back to `read_dir` when the
/// call is unsupported or fails before emitting anything.
fn read_bulk(
    dir_path: &Path,
    cancelled: &dyn Fn() -> bool,
    send: &mut dyn FnMut(Update),
) -> BulkOutcome {
    let path = match CString::new(dir_path.as_os_str().as_bytes()) {
        Ok(path) => path,
        Err(_) => return BulkOutcome::Fallback,
    };
    // SAFETY: `path` is NUL-terminated and outlives the call; `open` only reads it.
    let fd = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return BulkOutcome::Fallback;
    }
    // SAFETY: `open` just returned this descriptor and nothing else owns it.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut attrs = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS
            | libc::ATTR_CMN_NAME
            | libc::ATTR_CMN_OBJTYPE
            | libc::ATTR_CMN_MODTIME
            | libc::ATTR_CMN_FLAGS,
        volattr: 0,
        dirattr: 0,
        fileattr: libc::ATTR_FILE_DATALENGTH,
        forkattr: 0,
    };
    let mut buf = vec![0u8; 256 * 1024];
    let mut batches = Batches::new(send);
    loop {
        if cancelled() {
            return BulkOutcome::Done;
        }
        // SAFETY: `fd` is an open directory descriptor owned by the guard; `attrs` and
        // `buf` are valid and live across the call. `getattrlistbulk` reads `attrs` and
        // writes at most `buf.len()` bytes into `buf`, returning the record count.
        let count = unsafe {
            libc::getattrlistbulk(
                fd.as_raw_fd(),
                &mut attrs as *mut libc::attrlist as *mut libc::c_void,
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
                u64::from(libc::FSOPT_PACK_INVAL_ATTRS),
            )
        };
        if count < 0 {
            if !batches.sent_any {
                return BulkOutcome::Fallback;
            }
            batches.fail(std::io::Error::last_os_error().to_string());
            return BulkOutcome::Done;
        }
        if count == 0 {
            if cancelled() {
                return BulkOutcome::Done;
            }
            batches.finish();
            return BulkOutcome::Done;
        }
        let mut offset = 0usize;
        for _ in 0..count {
            if cancelled() {
                return BulkOutcome::Done;
            }
            let (entry, next) = match parse_bulk_entry(dir_path, &buf, offset) {
                Ok(parsed) => parsed,
                Err(()) => {
                    if !batches.sent_any {
                        return BulkOutcome::Fallback;
                    }
                    batches.fail("unexpected getattrlistbulk record".to_string());
                    return BulkOutcome::Done;
                }
            };
            offset = next;
            if let Some(entry) = entry {
                batches.push(entry);
            }
        }
    }
}

/// Parses one `getattrlistbulk` record starting at `start`, returning the entry (if it is
/// not "." or "..") and the offset of the next record. Every read is bounds-checked against
/// the record's length in `buf`; a malformed record yields `Err`.
fn parse_bulk_entry(
    dir_path: &Path,
    buf: &[u8],
    start: usize,
) -> Result<(Option<Entry>, usize), ()> {
    // Record layout with ATTR_CMN_RETURNED_ATTRS first and FSOPT_PACK_INVAL_ATTRS:
    //   u32 length | attribute_set_t returned (5 * u32) | attrreference_t name |
    //   u32 objtype | timespec mtime (sec, nsec) | u32 flags | [off_t datalength] | ...
    // Common attrs occupy fixed slots; fileattrs are only packed when returned_file says so
    // (they are absent for directories). The name and any extra data follow at 4-byte
    // aligned offsets located through the attrreference.
    let len = read_u32(buf, start).ok_or(())? as usize;
    if len < 24 || len % 4 != 0 {
        return Err(());
    }
    let end = start.checked_add(len).ok_or(())?;
    let record = buf.get(start..end).ok_or(())?;

    let returned_common = read_u32(record, 4).ok_or(())?;
    let returned_file = read_u32(record, 16).ok_or(())?;
    if returned_common & libc::ATTR_CMN_NAME == 0 {
        return Err(());
    }

    let name_offset = read_i32(record, 24).ok_or(())?;
    let name_len = read_u32(record, 28).ok_or(())? as usize;
    let name_start = usize::try_from(24i64 + i64::from(name_offset)).map_err(|_| ())?;
    let name_end = name_start.checked_add(name_len).ok_or(())?;
    let raw_name = record.get(name_start..name_end).ok_or(())?;
    let raw_name = raw_name.strip_suffix(&[0]).unwrap_or(raw_name);
    if raw_name.is_empty() {
        return Err(());
    }
    let name: Box<str> = String::from_utf8_lossy(raw_name)
        .into_owned()
        .into_boxed_str();
    if &*name == "." || &*name == ".." {
        return Ok((None, end));
    }

    let returned = |bit| returned_common & bit != 0;
    let raw_path = || dir_path.join(OsStr::from_bytes(raw_name));
    let (kind, size, modified, flags) = if returned(libc::ATTR_CMN_OBJTYPE)
        && returned(libc::ATTR_CMN_MODTIME)
        && returned(libc::ATTR_CMN_FLAGS)
    {
        let kind = match read_u32(record, 32).ok_or(())? {
            1 => Kind::File,             // VREG
            2 => Kind::Dir,              // VDIR
            5 => link_kind(&raw_path()), // VLNK
            _ => Kind::Other,
        };
        // Only regular files and links carry a data length; folders show no size.
        let size = if returned_file & libc::ATTR_FILE_DATALENGTH != 0 && kind != Kind::Dir {
            read_i64(record, 56).ok_or(())?.max(0) as u64
        } else {
            0
        };
        let modified = read_i64(record, 36).ok_or(())?;
        (kind, size, modified, read_u32(record, 52).ok_or(())?)
    } else {
        // A file system that can't answer in bulk: one lstat for this entry, as read_dir does.
        let md = fs::symlink_metadata(raw_path()).map_err(|_| ())?;
        let kind = kind_of(md.file_type(), raw_path);
        let size = if kind == Kind::Dir { 0 } else { md.len() };
        (kind, size, md.st_mtime(), md.st_flags())
    };
    let hidden = name.starts_with('.') || flags & libc::UF_HIDDEN != 0;

    let entry = Entry {
        ty: file_types::classify(&name, kind),
        name,
        kind,
        size,
        modified,
        hidden,
        found: None,
    };
    Ok((Some(entry), end))
}

/// An entry's kind from its own (lstat) type; `path` is built only for a symlink.
fn kind_of(ft: fs::FileType, path: impl FnOnce() -> PathBuf) -> Kind {
    if ft.is_dir() {
        Kind::Dir
    } else if ft.is_file() {
        Kind::File
    } else if ft.is_symlink() {
        link_kind(&path())
    } else {
        Kind::Other
    }
}

/// A symlink lists with the folders when it points at one.
fn link_kind(path: &Path) -> Kind {
    match fs::metadata(path) {
        Ok(target) if target.is_dir() => Kind::SymlinkDir,
        _ => Kind::Symlink,
    }
}

fn read_u32(buf: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let bytes: [u8; 4] = buf.get(offset..end)?.try_into().ok()?;
    Some(u32::from_ne_bytes(bytes))
}

fn read_i32(buf: &[u8], offset: usize) -> Option<i32> {
    read_u32(buf, offset).map(|value| value as i32)
}

fn read_i64(buf: &[u8], offset: usize) -> Option<i64> {
    let end = offset.checked_add(8)?;
    let bytes: [u8; 8] = buf.get(offset..end)?.try_into().ok()?;
    Some(i64::from_ne_bytes(bytes))
}

fn read_with_read_dir(dir_path: &Path, cancelled: &dyn Fn() -> bool, send: &mut dyn FnMut(Update)) {
    let dir = match fs::read_dir(dir_path) {
        Ok(dir) => dir,
        Err(err) => {
            send(Update::Failed(err.to_string()));
            return;
        }
    };
    let mut batches = Batches::new(send);
    for item in dir {
        if cancelled() {
            return;
        }
        let item = match item {
            Ok(item) => item,
            Err(err) => {
                batches.fail(err.to_string());
                return;
            }
        };
        let raw_name = item.file_name();
        if raw_name == "." || raw_name == ".." {
            continue;
        }
        let name: Box<str> = raw_name.to_string_lossy().into_owned().into_boxed_str();
        let kind = match item.file_type() {
            Ok(ft) => kind_of(ft, || item.path()),
            Err(_) => Kind::Other,
        };
        let mut size = 0;
        let mut modified = 0;
        let mut hidden = name.starts_with('.');
        if let Ok(md) = item.metadata() {
            modified = md.st_mtime();
            if kind != Kind::Dir {
                size = md.len();
            }
            if md.st_flags() & libc::UF_HIDDEN != 0 {
                hidden = true;
            }
        }
        batches.push(Entry {
            ty: file_types::classify(&name, kind),
            name,
            kind,
            size,
            modified,
            hidden,
            found: None,
        });
    }
    if cancelled() {
        return;
    }
    batches.finish();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("fs_reader_{tag}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn no_wake() -> Arc<dyn Fn() + Send + Sync> {
        Arc::new(|| {})
    }

    fn wait_terminal(reader: &mut Reader) -> (Vec<Entry>, Result<(), String>) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut entries = Vec::new();
        loop {
            match reader.try_recv() {
                Some(Update::Entries(batch)) => entries.extend(batch),
                Some(Update::Searched(_)) => {}
                Some(Update::Done) => return (entries, Ok(())),
                Some(Update::Failed(err)) => return (entries, Err(err)),
                None => {
                    assert!(Instant::now() < deadline, "timed out waiting for reader");
                    thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }

    #[test]
    fn reads_files_dirs_dotfiles_and_symlinks() {
        let dir = temp_dir("basic");
        fs::write(dir.join("hello.txt"), b"abc").unwrap();
        fs::create_dir(dir.join("sub")).unwrap();
        fs::write(dir.join(".secret"), b"").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("hello.txt"), dir.join("link")).unwrap();
        #[cfg(target_os = "macos")]
        {
            let flagged = dir.join("flagged");
            fs::write(&flagged, b"").unwrap();
            let status = std::process::Command::new("/usr/bin/chflags")
                .arg("hidden")
                .arg(&flagged)
                .status()
                .unwrap();
            assert!(status.success(), "chflags hidden failed");
        }

        let mut reader = Reader::new(no_wake());
        reader.read(dir.clone());
        let (entries, result) = wait_terminal(&mut reader);
        assert!(result.is_ok(), "read failed: {:?}", result.err());

        let find = |name: &str| {
            entries
                .iter()
                .find(|e| &*e.name == name)
                .unwrap_or_else(|| panic!("missing entry {name}"))
        };
        let hello = find("hello.txt");
        assert_eq!(hello.kind, Kind::File);
        assert!(!hello.hidden);
        assert_eq!(hello.size, 3);
        assert!(hello.modified > 0);

        let sub = find("sub");
        assert_eq!(sub.kind, Kind::Dir);
        assert!(!sub.hidden);
        assert_eq!(sub.size, 0);

        let dot = find(".secret");
        assert_eq!(dot.kind, Kind::File);
        assert!(dot.hidden);

        #[cfg(unix)]
        {
            let link = find("link");
            assert_eq!(link.kind, Kind::Symlink);
            assert!(!link.hidden);
        }

        #[cfg(target_os = "macos")]
        {
            let flagged = find("flagged");
            assert_eq!(flagged.kind, Kind::File);
            assert!(flagged.hidden, "UF_HIDDEN should mark entry hidden");
        }

        assert!(entries.iter().all(|e| &*e.name != "." && &*e.name != ".."));
        let expected = if cfg!(target_os = "macos") {
            5
        } else if cfg!(unix) {
            4
        } else {
            3
        };
        assert_eq!(entries.len(), expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_read_drops_first_reads_updates() {
        let first = temp_dir("first");
        let second = temp_dir("second");
        for i in 0..50 {
            fs::write(first.join(format!("old-{i:02}")), b"").unwrap();
        }
        for i in 0..5 {
            fs::write(second.join(format!("new-{i}")), b"").unwrap();
        }

        let woken = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&woken);
        let mut reader = Reader::new(Arc::new(move || {
            counter.fetch_add(1, Ordering::Release);
        }));

        reader.read(first.clone());
        // 50 entries fit in one batch, so the first read wakes twice: Entries then Done.
        let deadline = Instant::now() + Duration::from_secs(10);
        while woken.load(Ordering::Acquire) < 2 {
            assert!(
                Instant::now() < deadline,
                "first read never finished queueing"
            );
            thread::sleep(Duration::from_millis(1));
        }

        reader.read(second.clone());
        let (entries, result) = wait_terminal(&mut reader);
        assert!(result.is_ok());
        assert_eq!(entries.len(), 5);
        assert!(entries.iter().all(|e| e.name.starts_with("new-")));
        assert!(entries.iter().all(|e| !e.name.starts_with("old-")));

        let _ = fs::remove_dir_all(&first);
        let _ = fs::remove_dir_all(&second);
    }

    #[test]
    fn nonexistent_path_reports_failure() {
        let dir = temp_dir("missing");
        let missing = dir.join("does-not-exist");
        let mut reader = Reader::new(no_wake());
        reader.read(missing);
        let (entries, result) = wait_terminal(&mut reader);
        assert!(entries.is_empty());
        let err = result.expect_err("expected Failed for nonexistent path");
        assert!(!err.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn batches_start_small_and_grow() {
        let dir = temp_dir("batches");
        for i in 0..300 {
            fs::write(dir.join(format!("f-{i:03}")), b"").unwrap();
        }
        let mut reader = Reader::new(no_wake());
        reader.read(dir.clone());
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut sizes = Vec::new();
        loop {
            match reader.try_recv() {
                Some(Update::Entries(batch)) => sizes.push(batch.len()),
                Some(Update::Searched(_)) => {}
                Some(Update::Done) => break,
                Some(Update::Failed(err)) => panic!("read failed: {err}"),
                None => {
                    assert!(Instant::now() < deadline, "timed out waiting for reader");
                    thread::sleep(Duration::from_millis(1));
                }
            }
        }
        assert_eq!(sizes, vec![256, 44]);
        let _ = fs::remove_dir_all(&dir);
    }

    fn sorted(mut entries: Vec<Entry>) -> Vec<Entry> {
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }

    fn assert_same_entries(left: &[Entry], right: &[Entry], label: &str) {
        assert_eq!(left.len(), right.len(), "{label}: entry count");
        for (a, b) in left.iter().zip(right.iter()) {
            assert_eq!(a.name, b.name, "{label}: name order");
            assert_eq!(a.kind, b.kind, "{label}: kind of {}", a.name);
            assert_eq!(a.size, b.size, "{label}: size of {}", a.name);
            assert_eq!(a.modified, b.modified, "{label}: modified of {}", a.name);
            assert_eq!(a.hidden, b.hidden, "{label}: hidden of {}", a.name);
            assert!(std::ptr::eq(a.ty, b.ty), "{label}: ty of {}", a.name);
        }
    }

    fn collect_via_read_dir(path: &Path) -> Result<Vec<Entry>, String> {
        let mut entries = Vec::new();
        let mut failure = None;
        {
            let mut send = |update: Update| match update {
                Update::Entries(batch) => entries.extend(batch),
                Update::Searched(_) | Update::Done => {}
                Update::Failed(err) => failure = Some(err),
            };
            read_with_read_dir(path, &|| false, &mut send);
        }
        failure.map_or(Ok(entries), Err)
    }

    fn collect_via_bulk(path: &Path) -> Result<Vec<Entry>, String> {
        let mut entries = Vec::new();
        let mut failure = None;
        let fell_back;
        {
            let mut send = |update: Update| match update {
                Update::Entries(batch) => entries.extend(batch),
                Update::Searched(_) | Update::Done => {}
                Update::Failed(err) => failure = Some(err),
            };
            fell_back = read_bulk(path, &|| false, &mut send) == BulkOutcome::Fallback;
        }
        assert!(!fell_back, "bulk reader fell back for {}", path.display());
        failure.map_or(Ok(entries), Err)
    }

    #[test]
    fn bulk_reader_matches_read_dir_on_edge_cases() {
        let dir = temp_dir("bulk_edges");
        fs::write(dir.join("hello.txt"), b"abc").unwrap();
        fs::write(dir.join("empty"), b"").unwrap();
        fs::write(dir.join("large.bin"), vec![0u8; 2 * 1024 * 1024]).unwrap();
        fs::create_dir(dir.join("sub")).unwrap();
        fs::write(dir.join(".dotfile"), b"x").unwrap();
        fs::write(dir.join("café-日本.txt"), b"unicode").unwrap();
        let long_name = "l".repeat(255);
        fs::write(dir.join(&long_name), b"long").unwrap();
        let flagged = dir.join("flagged");
        fs::write(&flagged, b"f").unwrap();
        let status = std::process::Command::new("/usr/bin/chflags")
            .arg("hidden")
            .arg(&flagged)
            .status()
            .unwrap();
        assert!(status.success(), "chflags hidden failed");
        std::os::unix::fs::symlink(dir.join("sub"), dir.join("link-dir")).unwrap();
        std::os::unix::fs::symlink(dir.join("hello.txt"), dir.join("link-file")).unwrap();
        std::os::unix::fs::symlink(dir.join("missing"), dir.join("broken-link")).unwrap();

        let bulk = sorted(collect_via_bulk(&dir).unwrap());
        let old = sorted(collect_via_read_dir(&dir).unwrap());
        assert_same_entries(&bulk, &old, "edge cases");

        let find = |name: &str| {
            bulk.iter()
                .find(|entry| &*entry.name == name)
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        assert_eq!(find("link-dir").kind, Kind::SymlinkDir);
        assert_eq!(find("link-file").kind, Kind::Symlink);
        assert_eq!(find("broken-link").kind, Kind::Symlink);
        assert!(find("flagged").hidden);
        assert!(find(".dotfile").hidden);
        assert_eq!(find("sub").size, 0);
        assert_eq!(find("empty").size, 0);
        assert_eq!(find("large.bin").size, 2 * 1024 * 1024);
        assert_eq!(find(&long_name).size, 4);
        assert_eq!(find("café-日本.txt").size, 7);
        let _ = fs::remove_dir_all(&dir);
    }

    fn assert_readers_agree(path: &Path) {
        let label = path.display().to_string();
        let bulk =
            sorted(collect_via_bulk(path).unwrap_or_else(|err| panic!("bulk {label}: {err}")));
        let old = sorted(
            collect_via_read_dir(path).unwrap_or_else(|err| panic!("read_dir {label}: {err}")),
        );
        assert_same_entries(&bulk, &old, &label);
    }

    #[test]
    fn bulk_reader_matches_read_dir_on_fixture_and_system_dirs() {
        let fixture = PathBuf::from("/tmp/rune-explorer-fixture-100k");
        if fixture.is_dir() {
            assert_readers_agree(&fixture);
        } else {
            eprintln!("skipping missing fixture {}", fixture.display());
        }
        let applications = PathBuf::from("/Applications");
        if applications.is_dir() {
            assert_readers_agree(&applications);
        }
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            if home.is_dir() {
                assert_readers_agree(&home);
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_read_100k() {
        use std::hint::black_box;

        let path = PathBuf::from("/tmp/rune-explorer-fixture-100k");
        assert!(
            path.is_dir(),
            "create fixture with scripts/make-fixture.sh {}",
            path.display()
        );
        let mut dir_times = Vec::new();
        let mut bulk_times = Vec::new();
        for _ in 0..5 {
            let started = Instant::now();
            let entries = collect_via_read_dir(&path).unwrap();
            dir_times.push(started.elapsed().as_secs_f64() * 1000.0);
            black_box(entries.len());

            let started = Instant::now();
            let entries = collect_via_bulk(&path).unwrap();
            bulk_times.push(started.elapsed().as_secs_f64() * 1000.0);
            black_box(entries.len());
        }
        let min = |times: &[f64]| times.iter().copied().fold(f64::INFINITY, f64::min);
        let median = |times: &mut Vec<f64>| {
            times.sort_by(|a, b| a.total_cmp(b));
            times[times.len() / 2]
        };
        println!(
            "bench_read_100k: read_dir min {:.1} ms median {:.1} ms; getattrlistbulk min {:.1} ms median {:.1} ms",
            min(&dir_times),
            median(&mut dir_times),
            min(&bulk_times),
            median(&mut bulk_times),
        );
    }
}
