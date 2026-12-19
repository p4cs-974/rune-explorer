//! The filesystem boundary for file operations: every system call `job` makes goes through
//! here, so another platform means another copy of this file. macOS: `clonefile`/`copyfile`
//! (APFS clones, else a data copy with progress; libc has no `COPYFILE_ALL`, so
//! `COPYFILE_METADATA | COPYFILE_DATA`), `renamex_np(RENAME_EXCL)` so nothing is ever
//! overwritten by a rename, and `-[NSFileManager trashItemAtURL:resultingItemURL:error:]`.
//!
//! Rules: nothing here follows symlinks (a symlink is copied, moved, trashed or deleted as the
//! link itself); nothing here ever replaces an existing item (callers trash it first); every
//! function is safe on any thread.

use std::ffi::CString;
use std::io;
use std::os::macos::fs::MetadataExt;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TrySendError};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// `CLONE_NOFOLLOW` from `<sys/clonefile.h>` / `clonefile(2)` (libc 0.2.191 does not define
/// it): clone the symbolic link itself rather than following it.
const CLONE_NOFOLLOW: u32 = 0x0001;

/// Who an item is, to tell later whether something else has changed or moved it since: the
/// device and inode, plus size and modification time for anything but a folder (a folder's
/// mtime changes whenever its contents do, which undo doesn't count as changing the folder).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileId {
    pub dev: u64,
    pub ino: u64,
    /// 0 for folders.
    pub size: u64,
    /// Nanoseconds since the epoch; 0 for folders.
    pub mtime_ns: i128,
}

/// `lstat` of `path` as a `FileId`.
pub fn identity(path: &Path) -> io::Result<FileId> {
    let meta = std::fs::symlink_metadata(path)?;
    let dev = meta.st_dev() as u64;
    let ino = meta.st_ino();
    if meta.is_dir() {
        Ok(FileId {
            dev,
            ino,
            size: 0,
            mtime_ns: 0,
        })
    } else {
        let size = meta.st_size() as u64;
        let mtime_ns = meta.st_mtime() as i128 * 1_000_000_000 + meta.st_mtime_nsec() as i128;
        Ok(FileId {
            dev,
            ino,
            size,
            mtime_ns,
        })
    }
}

/// Whether anything (a symlink included, even a dangling one) is at `path` (`lstat`).
pub fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Whether `path` is a real folder (`lstat`: a symlink to a folder is not one).
pub fn is_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
}

/// Whether `a` and the folder `into` are on the same volume (`st_dev` of `a` via `lstat` and of
/// `into` via `stat`). False if either can't be read.
pub fn same_volume(a: &Path, into: &Path) -> bool {
    let Ok(a) = std::fs::symlink_metadata(a) else {
        return false;
    };
    let Ok(into) = std::fs::metadata(into) else {
        return false;
    };
    a.st_dev() == into.st_dev()
}

/// Renames `from` to `to` without ever replacing anything: `renamex_np(RENAME_EXCL)`. Fails
/// with `AlreadyExists` if `to` exists, and with the raw `EXDEV` error (`raw_os_error() ==
/// Some(libc::EXDEV)`) across volumes, which callers answer with copy then delete.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let from_c = c_path(from)?;
    let to_c = c_path(to)?;
    // SAFETY: both paths are valid NUL-terminated C strings for the duration of the call.
    let rc = unsafe { libc::renamex_np(from_c.as_ptr(), to_c.as_ptr(), libc::RENAME_EXCL) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Creates the folder `path` (not its parents); `AlreadyExists` if anything is there.
pub fn create_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir(path)
}

/// Removes the folder `path` only if it is empty (`rmdir`).
pub fn remove_empty_dir(path: &Path) -> io::Result<()> {
    std::fs::remove_dir(path)
}

/// Deletes `path` outright: a file or symlink is unlinked, a folder removed with everything in
/// it (never following symlinks inside). Not undoable; only `Request::Delete` and the source
/// side of a cross-volume move use it.
pub fn remove_all(path: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.is_dir() {
        // std's remove_dir_all removes symlinks without following them.
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// Moves `path` to the Trash and returns where it went (the URL the Trash gives back, as a
/// path), through `-[[NSFileManager defaultManager] trashItemAtURL:resultingItemURL:error:]`
/// (NSFileManager.h documents the shared instance as safe from any thread) inside an
/// autorelease pool. The error carries NSError's
/// `localizedDescription`.
pub fn trash(path: &Path) -> io::Result<PathBuf> {
    use rune_objc::foundation::{NSError, NSString, NSURL};
    use rune_objc::{AnyObject, BOOL, Retained, autoreleasepool, class, from_objc_bool, msg_send};

    autoreleasepool(|| {
        // SAFETY: `+[NSFileManager defaultManager]` returns the shared manager (+0); retain it
        // for the duration of the pool. NSFileManager.h documents it as thread-safe.
        let manager_raw: *mut AnyObject =
            unsafe { msg_send![class!(NSFileManager), defaultManager] };
        let manager = unsafe { Retained::<AnyObject>::retain_raw(manager_raw) }
            .ok_or_else(|| io::Error::other("NSFileManager defaultManager returned nil"))?;

        let ns_path = NSString::from_str(&path.to_string_lossy());
        // SAFETY: `+[NSURL fileURLWithPath:]` returns an autoreleased (+0) NSURL; retain it
        // before the pool drains.
        let url_raw: *mut AnyObject =
            unsafe { msg_send![class!(NSURL), fileURLWithPath: ns_path.as_objc_ptr()] };
        let url = unsafe { Retained::<NSURL>::retain_raw(url_raw.cast::<NSURL>()) }
            .ok_or_else(|| io::Error::other("NSURL fileURLWithPath: returned nil"))?;

        let mut resulting: *mut NSURL = std::ptr::null_mut();
        let mut error: *mut NSError = std::ptr::null_mut();
        // SAFETY: selector signature is `(BOOL)trashItemAtURL:(NSURL *)url
        // resultingItemURL:(NSURL * _Nullable * _Nullable)out error:(NSError **)error`.
        let ok: BOOL = unsafe {
            msg_send![&manager, trashItemAtURL: url.as_objc_ptr(),
                       resultingItemURL: &raw mut resulting, error: &raw mut error]
        };
        if from_objc_bool(ok) {
            // SAFETY: on success `resulting` is a valid autoreleased NSURL; retain it.
            let trashed = unsafe { Retained::<NSURL>::retain_raw(resulting) }
                .ok_or_else(|| io::Error::other("trashItemAtURL: returned no URL"))?;
            let trashed_path = trashed
                .path()
                .ok_or_else(|| io::Error::other("trashed URL has no path"))?;
            Ok(PathBuf::from(trashed_path.to_string_utf8()))
        } else {
            // SAFETY: on failure `error` is an autoreleased NSError (or null); retain it.
            let message = unsafe { Retained::<NSError>::retain_raw(error) }
                .map(|error| error.localized_description().to_string_utf8())
                .unwrap_or_else(|| "trash failed".to_string());
            Err(io::Error::other(message))
        }
    })
}

/// Item and byte counts of everything under `path` (itself included), by an `lstat` walk that
/// doesn't follow symlinks; stops early (with the counts so far) once `cancel` is set.
pub fn measure(path: &Path, cancel: &AtomicBool) -> (u64, u64) {
    let mut counts = (0, 0);
    measure_into(path, cancel, &mut counts);
    counts
}

fn measure_into(path: &Path, cancel: &AtomicBool, counts: &mut (u64, u64)) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    counts.0 += 1;
    if meta.is_dir() {
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let Ok(entry) = entry else {
                    continue;
                };
                measure_into(&entry.path(), cancel, counts);
            }
        }
    } else {
        counts.1 += meta.len();
    }
}

/// What `copy_item` reports while it works.
pub trait CopyProgress {
    /// `bytes` more bytes were copied (called often during large files, at least once per
    /// file with its size, and with a folder tree's total after a clone).
    fn bytes(&mut self, bytes: u64);
    /// One more item (a file, folder or symlink) is in place.
    fn item(&mut self);
    /// Whether to stop now. Checked between items and during large files.
    fn cancelled(&self) -> bool;
}

/// Copies `from` (a file, symlink or whole folder tree) to the new path `to`, which must not
/// exist (`AlreadyExists` otherwise). Keeps metadata, extended attributes and ACLs like Finder
/// (`COPYFILE_METADATA | COPYFILE_DATA`). On one APFS volume it clones (`clonefile`, a whole folder in one call;
/// `COPYFILE_CLONE` per file otherwise); else it copies data with progress. Symlinks are
/// copied as links. On error or cancel it removes what it created at `to` and returns the error
/// (`io::ErrorKind::Interrupted` for a cancel). A clone can't be interrupted (about 8 ms per
/// 1,000 items), so a cancel during one leaves the finished copy.
pub fn copy_item(from: &Path, to: &Path, progress: &mut dyn CopyProgress) -> io::Result<()> {
    check_absent(to)?;
    let meta = std::fs::symlink_metadata(from)?;
    if progress.cancelled() {
        return Err(cancelled_error());
    }

    if same_volume(from, destination_parent(to)) {
        match clone_entry(from, to) {
            Ok(()) => {
                let (items, bytes) = measure(from, &AtomicBool::new(false));
                progress.bytes(bytes);
                for _ in 0..items {
                    progress.item();
                }
                return Ok(());
            }
            Err(err) if clone_can_fallback(&err) => {}
            Err(err) => return Err(err),
        }
    }

    copy_by_entry(from, to, &meta, progress)
}

/// `copy_item` without cloning a folder in one call: item by item, for another volume. What it
/// made goes again on an error, but never an item something else put at `to` meanwhile.
fn copy_by_entry(
    from: &Path,
    to: &Path,
    meta: &std::fs::Metadata,
    progress: &mut dyn CopyProgress,
) -> io::Result<()> {
    copy_entry(from, to, meta, progress).inspect_err(|err| {
        if err.kind() != io::ErrorKind::AlreadyExists {
            let _ = remove_all(to);
        }
    })
}

/// Moves `from` to the new path `to` on any volume: `rename_new` on the same volume; across
/// volumes `copy_item` then `remove_all(from)` (the source is removed only after the copy
/// fully succeeded). `AlreadyExists` if `to` exists.
pub fn move_item(from: &Path, to: &Path, progress: &mut dyn CopyProgress) -> io::Result<()> {
    if same_volume(from, destination_parent(to)) {
        match rename_new(from, to) {
            Ok(()) => return Ok(()),
            Err(err) if err.raw_os_error() == Some(libc::EXDEV) => {}
            Err(err) => return Err(err),
        }
    }
    copy_item(from, to, progress)?;
    remove_all(from).map_err(|err| {
        io::Error::other(format!(
            "It was copied, but the original couldn’t be removed: {err}"
        ))
    })
}

/// Whether `a` and `b` name one folder, whatever symlinks their paths go through.
pub fn same_folder(a: &Path, b: &Path) -> bool {
    let id = |p: &Path| std::fs::metadata(p).map(|m| (m.st_dev(), m.st_ino()));
    a == b || matches!((id(a), id(b)), (Ok(a), Ok(b)) if a == b)
}

/// Whether folder `outer` is `path` itself or holds it, at any depth.
pub fn contains(outer: &Path, path: &Path) -> bool {
    if !is_dir(outer) {
        return false;
    }
    let Ok(real) = path.canonicalize() else {
        return false;
    };
    real.ancestors().any(|folder| same_folder(folder, outer))
}

/// What is directly inside folder `path`, in no order.
pub fn children(path: &Path) -> io::Result<Vec<PathBuf>> {
    std::fs::read_dir(path)?.map(|e| Ok(e?.path())).collect()
}

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))
}

fn destination_parent(to: &Path) -> &Path {
    match to.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn already_exists_error() -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, "destination already exists")
}

fn cancelled_error() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled")
}

fn check_absent(to: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(to) {
        Ok(_) => Err(already_exists_error()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn clone_entry(from: &Path, to: &Path) -> io::Result<()> {
    let from_c = c_path(from)?;
    let to_c = c_path(to)?;
    // SAFETY: both paths are valid NUL-terminated C strings for the duration of the call.
    let rc = unsafe { libc::clonefile(from_c.as_ptr(), to_c.as_ptr(), CLONE_NOFOLLOW) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn clone_can_fallback(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(code)
            if code == libc::ENOTSUP
                || code == libc::EOPNOTSUPP
                || code == libc::EXDEV
                || code == libc::EINVAL
    )
}

/// `AlreadyExists` only ever means `to` itself was taken, and then nothing was made.
fn copy_entry(
    from: &Path,
    to: &Path,
    meta: &std::fs::Metadata,
    progress: &mut dyn CopyProgress,
) -> io::Result<()> {
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(from)?;
        std::os::unix::fs::symlink(target, to)?;
        progress.bytes(meta.len());
        progress.item();
        Ok(())
    } else if meta.is_dir() {
        std::fs::create_dir(to)?;
        progress.item();
        copy_tree(from, to, progress)
    } else if meta.is_file() {
        copy_file(from, to, meta, progress)
    } else {
        // Opening a named pipe would wait for ever.
        Err(io::Error::other(
            "Pipes, sockets and devices can’t be copied there.",
        ))
    }
}

/// Something inside a folder being copied.
struct Child {
    from: PathBuf,
    to: PathBuf,
    meta: std::fs::Metadata,
}

/// How many files of a folder are copied at once. Nearly all the time goes to system calls that
/// wait for one another: copying 10,000 files of 4 KB to a disk image took 1.85 s with one
/// thread and 0.88 s with four; six and eight were slower again.
const COPY_THREADS: usize = 4;

/// Copies what is in folder `from` into the new folder `to`, and then the folders' own metadata:
/// adding an item changes a folder's date. This thread makes the folders and reports progress;
/// the others copy everything else.
fn copy_tree(from: &Path, to: &Path, progress: &mut dyn CopyProgress) -> io::Result<()> {
    let threads = if is_local(to) { COPY_THREADS } else { 1 };
    let tally = Tally::default();
    let (queue, children) = mpsc::sync_channel::<Child>(1024);
    let children = Mutex::new(children);
    // Nothing is ever sent: it ends when the last thread does.
    let (working, all_done) = mpsc::channel::<()>();
    let mut folders = vec![(from.to_path_buf(), to.to_path_buf())];
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let (working, children, tally) = (working.clone(), &children, &tally);
            scope.spawn(move || {
                let _working = working;
                loop {
                    let next = children.lock().unwrap_or_else(PoisonError::into_inner).recv();
                    let Ok(child) = next else { return };
                    if tally.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let copied = copy_entry(&child.from, &child.to, &child.meta, &mut &*tally);
                    if let Err(err) = copied {
                        tally.fail(name_clash(err, &child.to));
                    }
                }
            });
        }
        drop(working);
        if let Err(err) = queue_tree(&mut folders, &queue, &tally, progress) {
            tally.fail(err);
        }
        drop(queue);
        while let Err(RecvTimeoutError::Timeout) = all_done.recv_timeout(Duration::from_millis(2)) {
            tally.report(progress);
        }
        tally.report(progress);
    });
    if progress.cancelled() {
        return Err(cancelled_error());
    }
    if let Some(err) = tally.error.into_inner().unwrap_or_else(PoisonError::into_inner) {
        return Err(err);
    }
    // Inner folders come after the ones they are in.
    for (from, to) in folders.iter().rev() {
        copy_dir_metadata(from, to)?;
    }
    Ok(())
}

/// Makes every folder below the first of `folders`, adding it there, and queues the rest. Stops
/// early once `tally` says so.
fn queue_tree(
    folders: &mut Vec<(PathBuf, PathBuf)>,
    queue: &mpsc::SyncSender<Child>,
    tally: &Tally,
    progress: &mut dyn CopyProgress,
) -> io::Result<()> {
    let mut at = 0;
    while let Some((from, to)) = folders.get(at).cloned() {
        at += 1;
        for entry in std::fs::read_dir(&from)? {
            tally.report(progress);
            if tally.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let entry = entry?;
            let (from, to) = (entry.path(), to.join(entry.file_name()));
            let meta = std::fs::symlink_metadata(&from)?;
            if meta.is_dir() {
                std::fs::create_dir(&to).map_err(|err| name_clash(err, &to))?;
                progress.item();
                folders.push((from, to));
                continue;
            }
            let mut child = Child { from, to, meta };
            while let Err(TrySendError::Full(back)) = queue.try_send(child) {
                child = back;
                std::thread::sleep(Duration::from_millis(1));
                tally.report(progress);
                if tally.stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

/// Two names that differ only in case, onto a volume that can't tell them apart.
fn name_clash(err: io::Error, to: &Path) -> io::Error {
    if err.kind() != io::ErrorKind::AlreadyExists {
        return err;
    }
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    io::Error::other(format!("Two items would both be called “{name}” there."))
}

/// What the threads of `copy_tree` have done and not yet reported.
#[derive(Default)]
struct Tally {
    bytes: AtomicU64,
    items: AtomicU64,
    /// Set by a cancel or the first error: every thread stops.
    stop: AtomicBool,
    error: Mutex<Option<io::Error>>,
}

impl Tally {
    fn fail(&self, err: io::Error) {
        self.error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(err);
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Passes it on to the caller, and the caller's cancel to the threads.
    fn report(&self, progress: &mut dyn CopyProgress) {
        match self.bytes.swap(0, Ordering::Relaxed) {
            0 => {}
            bytes => progress.bytes(bytes),
        }
        for _ in 0..self.items.swap(0, Ordering::Relaxed) {
            progress.item();
        }
        if progress.cancelled() {
            self.stop.store(true, Ordering::Relaxed);
        }
    }
}

impl CopyProgress for &Tally {
    fn bytes(&mut self, bytes: u64) {
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    fn item(&mut self) {
        self.items.fetch_add(1, Ordering::Relaxed);
    }

    fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// Whether `path` is on a disk of this Mac: how a file server takes several files at once isn't
/// known here, so it gets them one at a time.
fn is_local(path: &Path) -> bool {
    let Ok(path) = c_path(path) else { return false };
    // SAFETY: an all-zero statfs is valid, and statfs fills it for a NUL-terminated path.
    unsafe {
        let mut volume: libc::statfs = std::mem::zeroed();
        libc::statfs(path.as_ptr(), &mut volume) == 0 && volume.f_flags & libc::MNT_LOCAL as u32 != 0
    }
}

struct CopyCallback<'a> {
    progress: &'a mut dyn CopyProgress,
    reported: u64,
}

extern "C" fn copy_status_cb(
    what: libc::c_int,
    stage: libc::c_int,
    state: libc::copyfile_state_t,
    _src: *const libc::c_char,
    _dst: *const libc::c_char,
    ctx: *mut libc::c_void,
) -> libc::c_int {
    if what == libc::COPYFILE_COPY_DATA && stage == libc::COPYFILE_PROGRESS {
        if ctx.is_null() {
            return libc::COPYFILE_CONTINUE;
        }
        // SAFETY: `ctx` points at the CopyCallback alive on the stack for the whole copyfile
        // call, and copyfile invokes the callback synchronously.
        let callback = unsafe { &mut *ctx.cast::<CopyCallback<'_>>() };
        let mut copied: libc::off_t = 0;
        // SAFETY: `state` is the live copyfile_state_t passed to copyfile; dst is an off_t.
        let rc = unsafe {
            libc::copyfile_state_get(
                state,
                libc::COPYFILE_STATE_COPIED as u32,
                (&raw mut copied).cast::<libc::c_void>(),
            )
        };
        if rc == 0 && copied > 0 {
            let total = copied as u64;
            if total > callback.reported {
                let delta = total - callback.reported;
                callback.reported = total;
                callback.progress.bytes(delta);
            }
        }
        if callback.progress.cancelled() {
            return libc::COPYFILE_QUIT;
        }
    }
    libc::COPYFILE_CONTINUE
}

fn copy_file(
    from: &Path,
    to: &Path,
    meta: &std::fs::Metadata,
    progress: &mut dyn CopyProgress,
) -> io::Result<()> {
    let from_c = c_path(from)?;
    let to_c = c_path(to)?;
    // SAFETY: copyfile_state_alloc returns a fresh state or NULL, freed by the guard below.
    let state = unsafe { libc::copyfile_state_alloc() };
    if state.is_null() {
        return Err(io::Error::last_os_error());
    }
    struct StateGuard(libc::copyfile_state_t);
    impl Drop for StateGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` came from copyfile_state_alloc and is freed once here.
            let _ = unsafe { libc::copyfile_state_free(self.0) };
        }
    }
    let _state_guard = StateGuard(state);

    let mut callback = CopyCallback {
        progress,
        reported: 0,
    };
    let cb: extern "C" fn(
        libc::c_int,
        libc::c_int,
        libc::copyfile_state_t,
        *const libc::c_char,
        *const libc::c_char,
        *mut libc::c_void,
    ) -> libc::c_int = copy_status_cb;
    let cb_ptr = cb as *const () as *const libc::c_void;
    // SAFETY: `state` is live; the callback pointer and context stay valid until copyfile ends.
    let set_cb =
        unsafe { libc::copyfile_state_set(state, libc::COPYFILE_STATE_STATUS_CB as u32, cb_ptr) };
    if set_cb != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `callback` lives on this stack frame for the whole copyfile call.
    let set_ctx = unsafe {
        libc::copyfile_state_set(
            state,
            libc::COPYFILE_STATE_STATUS_CTX as u32,
            (&raw mut callback).cast::<libc::c_void>().cast_const(),
        )
    };
    if set_ctx != 0 {
        return Err(io::Error::last_os_error());
    }

    let flags = libc::COPYFILE_CLONE
        | libc::COPYFILE_DATA
        | libc::COPYFILE_METADATA
        | libc::COPYFILE_NOFOLLOW
        | libc::COPYFILE_EXCL;
    // SAFETY: both paths are valid NUL-terminated C strings and `state` is live.
    let rc = unsafe { libc::copyfile(from_c.as_ptr(), to_c.as_ptr(), state, flags) };
    let reported = callback.reported;
    drop(callback);
    if rc != 0 {
        let err = io::Error::last_os_error();
        if progress.cancelled() {
            return Err(cancelled_error());
        }
        return Err(err);
    }
    let size = meta.len();
    if reported < size {
        progress.bytes(size - reported);
    }
    progress.item();
    Ok(())
}

fn copy_dir_metadata(from: &Path, to: &Path) -> io::Result<()> {
    let from_c = c_path(from)?;
    let to_c = c_path(to)?;
    // SAFETY: both paths are valid NUL-terminated C strings; metadata-only copy needs no state.
    let rc = unsafe {
        libc::copyfile(
            from_c.as_ptr(),
            to_c.as_ptr(),
            std::ptr::null_mut(),
            libc::COPYFILE_METADATA,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str) -> Fixture {
            let root = PathBuf::from(format!("/tmp/rex-v03-fs-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Fixture(root)
        }

        fn path(&self, rel: &str) -> PathBuf {
            self.0.join(rel)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct EmptyProgress;

    impl CopyProgress for EmptyProgress {
        fn bytes(&mut self, _bytes: u64) {}
        fn item(&mut self) {}
        fn cancelled(&self) -> bool {
            false
        }
    }

    struct RecordingProgress {
        bytes: u64,
        items: u64,
        cancel_after: Option<u64>,
    }

    impl RecordingProgress {
        fn new() -> RecordingProgress {
            RecordingProgress {
                bytes: 0,
                items: 0,
                cancel_after: None,
            }
        }
    }

    impl CopyProgress for RecordingProgress {
        fn bytes(&mut self, bytes: u64) {
            self.bytes += bytes;
        }

        fn item(&mut self) {
            self.items += 1;
        }

        fn cancelled(&self) -> bool {
            self.cancel_after.is_some_and(|after| self.items >= after)
        }
    }

    #[test]
    fn identity_survives_rename_and_differs_between_files() {
        let fx = Fixture::new("identity");
        let a = fx.path("a.txt");
        let b = fx.path("b.txt");
        let renamed = fx.path("renamed.txt");
        std::fs::write(&a, b"hello").unwrap();
        std::fs::write(&b, b"world").unwrap();

        let id_a = identity(&a).unwrap();
        let id_b = identity(&b).unwrap();
        assert_ne!(id_a, id_b);

        rename_new(&a, &renamed).unwrap();
        assert!(!exists(&a));
        assert_eq!(identity(&renamed).unwrap(), id_a);
    }

    #[test]
    fn rename_new_refuses_existing_target_and_leaves_both_intact() {
        let fx = Fixture::new("rename-refuse");
        let a = fx.path("a.txt");
        let b = fx.path("b.txt");
        std::fs::write(&a, b"original").unwrap();
        std::fs::write(&b, b"existing").unwrap();
        let id_a = identity(&a).unwrap();
        let id_b = identity(&b).unwrap();

        let err = rename_new(&a, &b).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&a).unwrap(), b"original");
        assert_eq!(std::fs::read(&b).unwrap(), b"existing");
        assert_eq!(identity(&a).unwrap(), id_a);
        assert_eq!(identity(&b).unwrap(), id_b);
    }

    fn set_xattr(path: &Path, name: &str, value: &[u8]) {
        let path_c = c_path(path).unwrap();
        let name_c = CString::new(name).unwrap();
        // SAFETY: both names and the value are valid for the duration of the call.
        let rc = unsafe {
            libc::setxattr(
                path_c.as_ptr(),
                name_c.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
                0,
            )
        };
        assert_eq!(rc, 0, "setxattr {name}: {}", io::Error::last_os_error());
    }

    fn xattr(path: &Path, name: &str) -> Option<Vec<u8>> {
        let path_c = c_path(path).unwrap();
        let name_c = CString::new(name).unwrap();
        // SAFETY: `path_c` and `name_c` are valid NUL-terminated strings; a null buffer asks size.
        let size = unsafe {
            libc::getxattr(
                path_c.as_ptr(),
                name_c.as_ptr(),
                std::ptr::null_mut(),
                0,
                0,
                0,
            )
        };
        if size < 0 {
            return None;
        }
        let mut value = vec![0u8; size as usize];
        // SAFETY: `value` has room for `size` bytes from the call just above.
        let got = unsafe {
            libc::getxattr(
                path_c.as_ptr(),
                name_c.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
                0,
                0,
            )
        };
        if got < 0 {
            return None;
        }
        value.truncate(got as usize);
        Some(value)
    }

    fn set_old_mtime(path: &Path, secs: u64) {
        let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
        std::fs::File::open(path)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
    }

    #[derive(Debug, PartialEq, Eq)]
    struct Snap {
        kind: u8,
        mode: u32,
        mtime: (i64, i64),
        xattr: Option<Vec<u8>>,
        content: Option<Vec<u8>>,
        link: Option<PathBuf>,
    }

    fn snapshot(root: &Path) -> std::collections::BTreeMap<String, Snap> {
        fn walk(path: &Path, rel: String, out: &mut std::collections::BTreeMap<String, Snap>) {
            let meta = std::fs::symlink_metadata(path).unwrap();
            let snap = if meta.file_type().is_symlink() {
                Snap {
                    kind: 2,
                    mode: 0,
                    mtime: (0, 0),
                    xattr: None,
                    content: None,
                    link: Some(std::fs::read_link(path).unwrap()),
                }
            } else if meta.is_dir() {
                Snap {
                    kind: 0,
                    mode: meta.st_mode() & 0o7777,
                    mtime: (meta.st_mtime(), meta.st_mtime_nsec()),
                    xattr: xattr(path, "com.rex.test"),
                    content: None,
                    link: None,
                }
            } else {
                Snap {
                    kind: 1,
                    mode: meta.st_mode() & 0o7777,
                    mtime: (meta.st_mtime(), meta.st_mtime_nsec()),
                    xattr: xattr(path, "com.rex.test"),
                    content: Some(std::fs::read(path).unwrap()),
                    link: None,
                }
            };
            let is_dir = meta.is_dir();
            out.insert(rel.clone(), snap);
            if is_dir {
                let mut names: Vec<_> = std::fs::read_dir(path)
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name())
                    .collect();
                names.sort();
                for name in names {
                    let child = path.join(&name);
                    let child_rel = if rel.is_empty() {
                        name.to_string_lossy().into_owned()
                    } else {
                        format!("{rel}/{}", name.to_string_lossy())
                    };
                    walk(&child, child_rel, out);
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        walk(root, String::new(), &mut out);
        out
    }

    fn age_files(root: &Path, secs: u64) {
        fn walk(path: &Path, secs: u64) {
            let meta = std::fs::symlink_metadata(path).unwrap();
            if meta.is_dir() {
                let mut children: Vec<_> = std::fs::read_dir(path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .collect();
                children.sort();
                for (i, child) in children.iter().enumerate() {
                    walk(child, secs + i as u64);
                }
                set_old_mtime(path, secs);
            } else if meta.is_file() {
                set_old_mtime(path, secs);
            }
        }
        walk(root, secs);
    }

    #[test]
    fn copy_item_copies_a_file_with_contents_and_mtime() {
        let fx = Fixture::new("copy-file");
        let from = fx.path("from.txt");
        let to = fx.path("to.txt");
        std::fs::write(&from, b"contents of the file").unwrap();
        let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        std::fs::File::options()
            .write(true)
            .open(&from)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        let src_id = identity(&from).unwrap();

        let mut progress = RecordingProgress::new();
        copy_item(&from, &to, &mut progress).unwrap();

        assert_eq!(std::fs::read(&to).unwrap(), std::fs::read(&from).unwrap());
        let dst_id = identity(&to).unwrap();
        assert_eq!(dst_id.size, src_id.size);
        assert_eq!(dst_id.mtime_ns, src_id.mtime_ns);
        assert_eq!(progress.items, 1);
        assert_eq!(progress.bytes, src_id.size);
    }

    #[test]
    fn copy_item_copies_a_symlink_as_a_link_without_copying_its_target() {
        let fx = Fixture::new("copy-symlink");
        let outside = fx.path("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let target = outside.join("real.txt");
        std::fs::write(&target, b"target data").unwrap();
        let src = fx.path("src");
        std::fs::create_dir_all(&src).unwrap();
        let link = src.join("link");
        std::os::unix::fs::symlink("../outside/real.txt", &link).unwrap();
        let dest = fx.path("dest");
        std::fs::create_dir_all(&dest).unwrap();
        let copied = dest.join("link");

        let mut progress = RecordingProgress::new();
        copy_item(&link, &copied, &mut progress).unwrap();

        let meta = std::fs::symlink_metadata(&copied).unwrap();
        assert!(meta.file_type().is_symlink());
        assert_eq!(
            std::fs::read_link(&copied).unwrap(),
            PathBuf::from("../outside/real.txt")
        );
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 1);
        assert_eq!(std::fs::read(&target).unwrap(), b"target data");
        assert_eq!(progress.items, 1);
    }

    #[test]
    fn copy_item_copies_a_three_level_folder_tree() {
        let fx = Fixture::new("copy-tree");
        let src = fx.path("src");
        let dst = fx.path("dst");
        std::fs::create_dir_all(src.join("one/two/three")).unwrap();
        std::fs::write(src.join("root.txt"), b"root").unwrap();
        std::fs::write(src.join("one/one.txt"), b"level one").unwrap();
        std::fs::write(src.join("one/two/two.txt"), b"level two").unwrap();
        std::fs::write(src.join("one/two/three/three.txt"), b"level three").unwrap();
        let never = AtomicBool::new(false);
        let (expected_items, expected_bytes) = measure(&src, &never);

        let mut progress = RecordingProgress::new();
        copy_item(&src, &dst, &mut progress).unwrap();

        for rel in [
            "root.txt",
            "one/one.txt",
            "one/two/two.txt",
            "one/two/three/three.txt",
        ] {
            assert_eq!(
                std::fs::read(dst.join(rel)).unwrap(),
                std::fs::read(src.join(rel)).unwrap(),
                "{rel}"
            );
        }
        assert!(is_dir(&dst.join("one/two/three")));
        assert_eq!(progress.items, expected_items);
        assert_eq!(progress.bytes, expected_bytes);
    }

    #[test]
    fn copy_item_refuses_an_existing_destination() {
        let fx = Fixture::new("copy-refuse");
        let from = fx.path("from.txt");
        let to = fx.path("to.txt");
        std::fs::write(&from, b"new").unwrap();
        std::fs::write(&to, b"old existing").unwrap();

        let mut progress = EmptyProgress;
        let err = copy_item(&from, &to, &mut progress).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&from).unwrap(), b"new");
        assert_eq!(std::fs::read(&to).unwrap(), b"old existing");
    }

    #[test]
    fn a_cancelled_copy_by_entry_leaves_nothing() {
        let fx = Fixture::new("copy-cancel");
        let src = fx.path("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a.txt"), b"a").unwrap();
        std::fs::write(src.join("sub/b.txt"), b"b").unwrap();
        let dst = fx.path("dst");

        let mut progress = RecordingProgress::new();
        progress.cancel_after = Some(1);
        let meta = std::fs::symlink_metadata(&src).unwrap();
        let err = copy_by_entry(&src, &dst, &meta, &mut progress).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(!exists(&dst));
    }

    #[test]
    fn copy_by_entry_copies_a_tree_with_links_and_metadata() {
        let fx = Fixture::new("by-entry");
        let src = fx.path("src");
        let dst = fx.path("dst");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("sub/b.bin"), vec![7u8; 100_000]).unwrap();
        std::os::unix::fs::symlink("sub/b.bin", src.join("link")).unwrap();
        let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        std::fs::File::open(src.join("sub"))
            .unwrap()
            .set_modified(stamp)
            .unwrap();

        let mut progress = RecordingProgress::new();
        let meta = std::fs::symlink_metadata(&src).unwrap();
        copy_by_entry(&src, &dst, &meta, &mut progress).unwrap();

        let never = AtomicBool::new(false);
        assert_eq!((progress.items, progress.bytes), measure(&src, &never));
        assert_eq!(
            std::fs::read(dst.join("sub/b.bin")).unwrap(),
            [7u8; 100_000]
        );
        assert_eq!(
            std::fs::read_link(dst.join("link")).unwrap(),
            PathBuf::from("sub/b.bin")
        );
        let sub = std::fs::metadata(dst.join("sub")).unwrap();
        assert_eq!(sub.modified().unwrap(), stamp);
    }

    #[test]
    fn parallel_copy_keeps_folder_dates_and_xattrs() {
        let fx = Fixture::new("parallel-dates");
        let src = fx.path("src");
        let dst = fx.path("dst");
        std::fs::create_dir_all(src.join("sub/inner")).unwrap();
        for i in 0..80 {
            std::fs::write(src.join(format!("f{i:02}.dat")), vec![i as u8; 64 + i]).unwrap();
        }
        for i in 0..10 {
            std::fs::write(src.join(format!("sub/g{i}.dat")), b"nested").unwrap();
            std::fs::write(src.join(format!("sub/inner/h{i}.dat")), b"deep").unwrap();
        }
        set_xattr(&src.join("f00.dat"), "com.rex.test", b"file");
        set_xattr(&src.join("sub"), "com.rex.test", b"folder");
        age_files(&src, 1_600_000_000);
        let stamps = [
            ("", 1_600_000_101),
            ("sub", 1_600_000_102),
            ("sub/inner", 1_600_000_103),
        ];
        for (rel, secs) in stamps {
            set_old_mtime(&src.join(rel), secs);
        }

        let mut progress = RecordingProgress::new();
        let meta = std::fs::symlink_metadata(&src).unwrap();
        copy_by_entry(&src, &dst, &meta, &mut progress).unwrap();

        let never = AtomicBool::new(false);
        assert_eq!((progress.items, progress.bytes), measure(&src, &never));
        for (rel, secs) in stamps {
            let meta = std::fs::metadata(dst.join(rel)).unwrap();
            assert_eq!(
                meta.modified().unwrap(),
                SystemTime::UNIX_EPOCH + Duration::from_secs(secs),
                "{rel}"
            );
        }
        assert_eq!(
            xattr(&dst.join("f00.dat"), "com.rex.test"),
            Some(b"file".to_vec())
        );
        assert_eq!(
            xattr(&dst.join("sub"), "com.rex.test"),
            Some(b"folder".to_vec())
        );
    }

    #[test]
    fn parallel_copy_matches_measure_and_keeps_a_nested_and_wide_tree_identical() {
        let fx = Fixture::new("parallel-tree");
        let src = fx.path("src");
        let dst = fx.path("dst");
        let wide = src.join("wide");
        let a = src.join("nested/a");
        let b = src.join("nested/b");
        std::fs::create_dir_all(&wide).unwrap();
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        for i in 0..80 {
            std::fs::write(wide.join(format!("w{i:02}.dat")), vec![i as u8; 100 + i]).unwrap();
        }
        for i in 0..70 {
            std::fs::write(a.join(format!("a{i:02}.dat")), vec![1u8; 32 + i]).unwrap();
            std::fs::write(b.join(format!("b{i:02}.dat")), vec![2u8; 48 + i]).unwrap();
        }
        std::os::unix::fs::symlink("w00.dat", wide.join("link")).unwrap();
        std::os::unix::fs::symlink("../wide/w01.dat", a.join("link")).unwrap();
        set_xattr(&wide.join("w00.dat"), "com.rex.test", b"file");
        set_xattr(&wide.join("w01.dat"), "com.rex.test", b"tag");
        set_xattr(&wide, "com.rex.test", b"wide");
        set_xattr(&a.join("a03.dat"), "com.rex.test", b"nested");
        set_xattr(&b, "com.rex.test", b"b");
        age_files(&src, 1_600_000_000);

        let mut progress = RecordingProgress::new();
        let meta = std::fs::symlink_metadata(&src).unwrap();
        copy_by_entry(&src, &dst, &meta, &mut progress).unwrap();

        let never = AtomicBool::new(false);
        assert_eq!((progress.items, progress.bytes), measure(&src, &never));
        assert_eq!(snapshot(&src), snapshot(&dst));
    }

    #[test]
    fn a_cancelled_parallel_copy_leaves_nothing() {
        let fx = Fixture::new("parallel-cancel");
        let src = fx.path("src");
        std::fs::create_dir(&src).unwrap();
        for i in 0..200 {
            std::fs::write(src.join(format!("f{i:03}.dat")), vec![i as u8; 64]).unwrap();
        }
        let dst = fx.path("dst");
        let mut progress = RecordingProgress::new();
        progress.cancel_after = Some(5);
        let meta = std::fs::symlink_metadata(&src).unwrap();
        let err = copy_by_entry(&src, &dst, &meta, &mut progress).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(!exists(&dst));
    }

    #[test]
    fn a_parallel_copy_error_partway_leaves_nothing() {
        let fx = Fixture::new("parallel-error");
        let src = fx.path("src");
        let sub = src.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        for i in 0..100 {
            std::fs::write(src.join(format!("f{i:03}.dat")), b"data").unwrap();
        }
        let pipe = sub.join("pipe");
        let name = c_path(&pipe).unwrap();
        // SAFETY: `name` is a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let dst = fx.path("dst");
        let mut progress = RecordingProgress::new();
        let meta = std::fs::symlink_metadata(&src).unwrap();
        let err = copy_by_entry(&src, &dst, &meta, &mut progress).unwrap_err();
        assert_ne!(err.kind(), io::ErrorKind::AlreadyExists);
        assert!(!exists(&dst));
    }

    #[test]
    fn copy_by_entry_never_removes_an_item_that_took_the_name() {
        let fx = Fixture::new("by-entry-taken");
        for (from, to) in [("file", "taken-file"), ("folder", "taken-folder")] {
            let (from, to) = (fx.path(from), fx.path(to));
            if from.ends_with("folder") {
                std::fs::create_dir(&from).unwrap();
            } else {
                std::fs::write(&from, b"new").unwrap();
            }
            std::fs::write(&to, b"theirs").unwrap();
            let meta = std::fs::symlink_metadata(&from).unwrap();
            let err = copy_by_entry(&from, &to, &meta, &mut EmptyProgress).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(std::fs::read(&to).unwrap(), b"theirs");
        }
    }

    #[test]
    fn copy_by_entry_refuses_a_named_pipe_instead_of_waiting_on_it() {
        let fx = Fixture::new("by-entry-pipe");
        let pipe = fx.path("pipe");
        let name = c_path(&pipe).unwrap();
        // SAFETY: `name` is a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let meta = std::fs::symlink_metadata(&pipe).unwrap();
        assert!(copy_by_entry(&pipe, &fx.path("copy"), &meta, &mut EmptyProgress).is_err());
    }

    /// Needs a second volume: run with `REX_OTHER_VOLUME=<folder on it> cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn copies_and_moves_to_another_volume() {
        let other = PathBuf::from(std::env::var("REX_OTHER_VOLUME").unwrap());
        let fx = Fixture::new("other-volume");
        let src = fx.path("src");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("big.bin"), vec![9u8; 30_000_000]).unwrap();
        assert!(!same_volume(&src, &other));

        let mut progress = RecordingProgress::new();
        copy_item(&src, &other.join("copied"), &mut progress).unwrap();
        assert_eq!(progress.items, 2);
        assert_eq!(
            std::fs::read(other.join("copied/big.bin")).unwrap(),
            vec![9u8; 30_000_000]
        );
        move_item(&src, &other.join("moved"), &mut EmptyProgress).unwrap();
        assert!(!exists(&src));
        assert!(exists(&other.join("moved/big.bin")));
        remove_all(&other.join("copied")).unwrap();
        remove_all(&other.join("moved")).unwrap();
    }

    #[test]
    fn move_item_on_the_same_volume_keeps_the_inode() {
        let fx = Fixture::new("move");
        let from = fx.path("from.txt");
        let to = fx.path("to.txt");
        std::fs::write(&from, b"move me").unwrap();
        let before = identity(&from).unwrap();

        let mut progress = EmptyProgress;
        move_item(&from, &to, &mut progress).unwrap();

        assert!(!exists(&from));
        assert_eq!(std::fs::read(&to).unwrap(), b"move me");
        let after = identity(&to).unwrap();
        assert_eq!(after.ino, before.ino);
        assert_eq!(after, before);
    }

    #[test]
    fn remove_all_does_not_follow_a_symlink_outside_the_tree() {
        let fx = Fixture::new("remove-all");
        let outside = fx.path("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
        let tree = fx.path("tree");
        std::fs::create_dir_all(tree.join("inner")).unwrap();
        std::fs::write(tree.join("inner/file.txt"), b"file").unwrap();
        std::os::unix::fs::symlink("../outside", tree.join("link")).unwrap();

        remove_all(&tree).unwrap();

        assert!(!exists(&tree));
        assert!(is_dir(&outside));
        assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"keep");
    }

    #[test]
    fn measure_counts_folders_files_and_symlinks() {
        let fx = Fixture::new("measure");
        let root = fx.path("root");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.bin"), vec![1u8; 10]).unwrap();
        std::fs::write(root.join("sub/b.bin"), vec![2u8; 20]).unwrap();
        std::os::unix::fs::symlink("a.bin", root.join("link")).unwrap();
        let link_size = std::fs::symlink_metadata(root.join("link")).unwrap().len();

        let never = AtomicBool::new(false);
        assert_eq!(measure(&root, &never), (5, 30 + link_size));
        assert_eq!(measure(&root.join("a.bin"), &never), (1, 10));

        let cancelled = AtomicBool::new(true);
        assert_eq!(measure(&root, &cancelled), (0, 0));
    }

    #[test]
    fn trash_moves_one_fixture_file_to_the_trash() {
        let fx = Fixture::new("trash");
        let file = fx.path("trash-me.txt");
        std::fs::write(&file, b"trash me").unwrap();

        let trashed = trash(&file).unwrap();

        assert!(!exists(&file));
        assert!(std::fs::symlink_metadata(&trashed).is_ok());
        assert!(
            trashed
                .components()
                .any(|part| part.as_os_str().to_string_lossy().starts_with(".Trash")),
            "trashed path not under .Trash: {}",
            trashed.display()
        );
        std::fs::remove_file(&trashed).unwrap();
    }
}
