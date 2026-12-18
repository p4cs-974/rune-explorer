//! Background directory reader: streams entries in growing batches on a thread and
//! cancels stale reads by generation.

use std::fs;
use std::os::macos::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;

use crate::file_types::{self, FileType};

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
    pub name: Box<str>,
    pub kind: Kind,
    /// Icon and Kind text, classified once here on the reader thread.
    pub ty: &'static FileType,
    pub size: u64,
    pub modified: i64,
    pub hidden: bool,
}

impl Entry {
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
        }
    }
}

pub enum Update {
    /// One batch of entries, unsorted, in readdir order.
    Entries(Vec<Entry>),
    Done,
    Failed(String),
}

pub struct Reader {
    wake: Arc<dyn Fn() + Send + Sync>,
    generation: Arc<AtomicU64>,
    tx: Sender<(u64, Update)>,
    rx: Receiver<(u64, Update)>,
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

    pub fn read(&mut self, path: PathBuf) {
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        let current = Arc::clone(&self.generation);
        let tx = self.tx.clone();
        let wake = Arc::clone(&self.wake);
        thread::spawn(move || {
            let send = |update: Update| {
                let _ = tx.send((generation, update));
                wake();
            };
            let dir = match fs::read_dir(&path) {
                Ok(dir) => dir,
                Err(err) => return send(Update::Failed(err.to_string())),
            };
            let mut batch = Vec::with_capacity(256);
            let mut limit = 256usize;
            for item in dir {
                if current.load(Ordering::Relaxed) != generation {
                    return;
                }
                let item = match item {
                    Ok(item) => item,
                    Err(err) => return send(Update::Failed(err.to_string())),
                };
                let raw_name = item.file_name();
                if raw_name == "." || raw_name == ".." {
                    continue;
                }
                let name: Box<str> = raw_name.to_string_lossy().into_owned().into_boxed_str();
                let kind = match item.file_type() {
                    Ok(ft) if ft.is_dir() => Kind::Dir,
                    Ok(ft) if ft.is_file() => Kind::File,
                    Ok(ft) if ft.is_symlink() => match fs::metadata(item.path()) {
                        Ok(target) if target.is_dir() => Kind::SymlinkDir,
                        _ => Kind::Symlink,
                    },
                    _ => Kind::Other,
                };
                let mut size = 0;
                let mut modified = 0;
                let mut hidden = name.starts_with('.');
                if let Ok(md) = item.metadata() {
                    modified = mtime(&md);
                    if kind != Kind::Dir {
                        size = md.len();
                    }
                    if has_hidden_flag(&md) {
                        hidden = true;
                    }
                }
                batch.push(Entry {
                    ty: file_types::classify(&name, kind),
                    name,
                    kind,
                    size,
                    modified,
                    hidden,
                });
                if batch.len() >= limit {
                    send(Update::Entries(std::mem::take(&mut batch)));
                    limit = (limit * 2).min(8192);
                }
            }
            if current.load(Ordering::Relaxed) != generation {
                return;
            }
            if !batch.is_empty() {
                send(Update::Entries(batch));
            }
            send(Update::Done);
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

fn mtime(md: &fs::Metadata) -> i64 {
    md.st_mtime()
}

/// Finder hides entries with the UF_HIDDEN flag as well as dotfiles.
fn has_hidden_flag(md: &fs::Metadata) -> bool {
    const UF_HIDDEN: u32 = 0x8000;
    md.st_flags() & UF_HIDDEN != 0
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
}
