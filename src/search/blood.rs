//! The Blood backend: runs `bfd` (names) or `bgrep` (contents) and turns their output into the
//! same results as the built-in one.

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::os::macos::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError, RwLock, mpsc};
use std::thread;

use rune::rune_json::{Node, Tape};

use super::{
    PROCESS, Query, SF_DATALESS, SKIPPED_AT_ROOT, Summary, What, download_nothing,
    is_flagged_hidden, pattern, shown, stream,
};
use crate::blood_tools::Tools;
use crate::fs_reader::{Entry, Found, Update};

/// Streams `query`'s results and returns what was left out, or why the tool failed before any
/// result was sent. Never leaves a process behind: a cancel kills it.
pub fn run(
    query: &Query,
    tools: &Tools,
    cancelled: &(dyn Fn() -> bool + Sync),
    send: &mut dyn FnMut(Update),
) -> Result<Summary, String> {
    let mut child = spawn(query, tools).map_err(|_| "The Blood Tools couldn't start.".to_string())?;
    let stdout = child.0.stdout.take().expect("stdout is piped");
    let stderr = child.0.stderr.take().expect("stderr is piped");
    // Each worker takes a record off the pipe in turn, then parses and stats it on its own: one
    // thread can't keep up with the tools.
    let output = Mutex::new(BufReader::with_capacity(64 * 1024, stdout));
    let workers = thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    let folders = Folders { query, hidden: RwLock::default() };
    let garbled = AtomicBool::new(false);
    let mut sent = false;
    let (results, arriving) = mpsc::channel();

    let (capped, (unreadable, not_downloaded)) = thread::scope(|scope| {
        let errors = scope.spawn(|| left_out(stderr, &query.root));
        for _ in 0..workers {
            let results = results.clone();
            scope.spawn(|| {
                if work(&output, &folders, results).is_err() {
                    garbled.store(true, Ordering::Relaxed);
                }
            });
        }
        drop(results);
        let capped = stream(&arriving, &|| cancelled(), &mut |update| {
            sent = true;
            send(update);
        });
        // Nobody listens any more: the workers stop, and the pipes of a killed tool end.
        drop(arriving);
        if capped || cancelled() {
            child.kill();
        }
        (capped, errors.join().unwrap_or_default())
    });

    let code = child.0.wait().ok().and_then(|status| status.code());
    let finished = match query.what {
        What::Names => code == Some(0),
        // 1: nothing found. 2: something couldn't be read, or a real failure.
        What::Contents => matches!(code, Some(0 | 1)) || (code == Some(2) && unreadable + not_downloaded > 0),
    };
    let stopped_early = !capped && !cancelled() && (!finished || garbled.into_inner());
    if stopped_early && !sent {
        return Err("The Blood Tools search failed.".to_string());
    }
    Ok(Summary { unreadable, not_downloaded, capped, stopped_early, blood_failed: None })
}

/// The tool while it runs. It leads its own process group, so killing that leaves nothing behind.
struct Tool(Child);

impl Tool {
    fn kill(&mut self) {
        // Once waited for, the id may be another process's.
        if let Ok(None) = self.0.try_wait() {
            unsafe { libc::kill(-(self.0.id() as i32), libc::SIGKILL) };
        }
    }
}

impl Drop for Tool {
    fn drop(&mut self) {
        self.kill();
        let _ = self.0.wait();
    }
}

fn spawn(query: &Query, tools: &Tools) -> io::Result<Tool> {
    let tool = match query.what {
        What::Names => &tools.bfd,
        What::Contents => &tools.bgrep,
    };
    let mut command = Command::new(tool);
    command
        .args(arguments(query))
        .current_dir(&query.root)
        .env_clear()
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Reading an iCloud item that isn't here fails instead of downloading it.
    // SAFETY: it makes one system call and allocates nothing.
    unsafe { command.pre_exec(|| download_nothing(PROCESS)) };
    command.spawn().map(Tool)
}

fn arguments(query: &Query) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let mut add = |more: &[&str]| args.extend(more.iter().map(|arg| arg.to_string()));
    let skipped = if query.root == Path::new("/") { &SKIPPED_AT_ROOT[..] } else { &[] };
    // An argument can't hold a NUL, and no name or line of text does.
    let pattern = pattern(&query.text).replace('\0', "\\x00");
    match query.what {
        What::Names => {
            add(&["-I", "-i", "-c", "never", "-0", "--show-errors"]);
            if query.hidden {
                add(&["-H"]);
            }
            for path in skipped {
                add(&["-E", &format!("/{path}")]);
            }
            // bfd refuses a pattern with a path separator, and no name has one.
            add(&["--", &pattern.replace('/', "\\x2f"), "."]);
        }
        What::Contents => {
            add(&["--no-config", "--no-ignore", "-i", "--json", "-m", "1"]);
            if query.hidden {
                add(&["--hidden"]);
            }
            for path in skipped {
                add(&["--glob", &format!("!/{path}")]);
            }
            add(&["--", &pattern, "."]);
        }
    }
    args
}

/// Turns the tool's records into results until they end or nobody wants more. An error is output
/// that isn't the tool's format.
fn work(
    output: &Mutex<BufReader<ChildStdout>>,
    folders: &Folders,
    results: mpsc::Sender<Entry>,
) -> io::Result<()> {
    let names = folders.query.what == What::Names;
    let end = if names { 0 } else { b'\n' };
    let mut record = Vec::new();
    let mut tape = Tape::new();
    loop {
        record.clear();
        output.lock().unwrap_or_else(PoisonError::into_inner).read_until(end, &mut record)?;
        if record.is_empty() {
            return Ok(());
        }
        if record.pop() != Some(end) {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let found = if names {
            Some((String::from_utf8_lossy(&record).into_owned(), None))
        } else {
            parse_match(&record, &mut tape).ok_or(io::ErrorKind::InvalidData)?
        };
        let entry = found.and_then(|(path, found)| folders.entry(&path, found));
        if let Some(entry) = entry
            && results.send(entry).is_err()
        {
            return Ok(());
        }
    }
}

type Match = (String, Option<Box<Found>>);

/// A line of `bgrep --json`: a match, or `Some(None)` for the other kinds it prints.
fn parse_match(line: &[u8], tape: &mut Tape) -> Option<Option<Match>> {
    let root = tape.parse(std::str::from_utf8(line).ok()?).ok()?;
    if root.get("type")?.as_str()? != "match" {
        return Some(None);
    }
    let data = root.get("data")?;
    let found = Found {
        line: data.get("line_number")?.as_u64()?,
        text: shown(&text_of(data.get("lines")?)?),
    };
    Some(Some((text_of(data.get("path")?)?, Some(Box::new(found)))))
}

/// `{"text": ...}`, or `{"bytes": <base64>}` for what isn't UTF-8.
fn text_of(node: Node<'_>) -> Option<String> {
    match node.get("text") {
        Some(text) => Some(text.as_str()?.to_string()),
        None => {
            let bytes = decode_base64(node.get("bytes")?.as_str()?)?;
            Some(String::from_utf8_lossy(&bytes).into_owned())
        }
    }
}

fn decode_base64(encoded: &str) -> Option<Vec<u8>> {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut out, mut bits, mut held) = (Vec::new(), 0u32, 0);
    for c in encoded.trim_end_matches('=').bytes() {
        bits = bits << 6 | DIGITS.iter().position(|d| *d == c)? as u32;
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    Some(out)
}

/// The rule the tools don't know: the macOS hidden flag.
struct Folders<'a> {
    query: &'a Query,
    /// Whether a folder, or one above it, has the hidden flag.
    hidden: RwLock<HashMap<String, bool>>,
}

impl Folders<'_> {
    /// The result for `path`, unless it is left out or already gone.
    fn entry(&self, path: &str, found: Option<Box<Found>>) -> Option<Entry> {
        let name = path.strip_prefix("./").unwrap_or(path).trim_end_matches('/');
        let Query { root, what, hidden, .. } = self.query;
        if name.is_empty() || name == "." {
            return None;
        }
        let md = fs::symlink_metadata(root.join(name)).ok()?;
        let parent = name.rsplit_once('/').map(|(parent, _)| parent);
        if *what == What::Contents && !md.is_file()
            || !hidden && (is_flagged_hidden(&md) || parent.is_some_and(|p| self.hidden(p)))
        {
            return None;
        }
        Some(Entry::at(root, name, &md, found))
    }

    fn hidden(&self, folder: &str) -> bool {
        if let Some(hidden) = self.hidden.read().unwrap_or_else(PoisonError::into_inner).get(folder) {
            return *hidden;
        }
        let hidden = folder.rsplit_once('/').is_some_and(|(parent, _)| self.hidden(parent))
            || fs::symlink_metadata(self.query.root.join(folder)).is_ok_and(|md| is_flagged_hidden(&md));
        self.hidden
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(folder.to_string(), hidden);
        hidden
    }
}

/// Counts what the tool says it couldn't read, and what of that iCloud hasn't downloaded:
/// `bfd: ./a could not be read`, `bgrep: ./a: Permission denied`.
fn left_out(stderr: ChildStderr, root: &Path) -> (usize, usize) {
    let (mut unreadable, mut not_downloaded) = (0, 0);
    let mut stderr = BufReader::new(stderr);
    let mut line = Vec::new();
    // Cut at a length no path exceeds, so a stray flood can't fill the memory.
    while let Ok(1..) = stderr.by_ref().take(64 * 1024).read_until(b'\n', &mut line) {
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end();
        let path = match text.split_once(": ") {
            Some(("bfd", rest)) => rest.strip_suffix(" could not be read"),
            Some(("bgrep", rest)) => rest.rsplit_once(": ").map(|(path, _)| path),
            _ => None,
        };
        if let Some(path) = path {
            let dataless = || {
                fs::symlink_metadata(root.join(path)).is_ok_and(|md| md.st_flags() & SF_DATALESS != 0)
            };
            // What reading one gives, with the policy `spawn` sets (read(2), EDEADLK).
            if text.ends_with("Resource deadlock avoided") || dataless() {
                not_downloaded += 1;
            } else {
                unreadable += 1;
            }
        }
        line.clear();
    }
    (unreadable, not_downloaded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::MAX_RESULTS;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use unicode_normalization::UnicodeNormalization;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = PathBuf::from(format!(
            "/tmp/rex-v04-b-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn unlock(path: &Path) {
        let Ok(md) = fs::symlink_metadata(path) else {
            return;
        };
        if !md.is_dir() {
            return;
        }
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                unlock(&entry.path());
            }
        }
    }

    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Fixture {
            Fixture {
                root: temp_dir(tag),
            }
        }

        fn path(&self, rel: &str) -> PathBuf {
            self.root.join(rel)
        }

        fn script(&self, name: &str, body: &str) -> PathBuf {
            let path = self.path(name);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            unlock(&self.root);
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn query(root: &Path, text: &str, what: What, hidden: bool) -> Query {
        Query {
            root: root.to_path_buf(),
            text: text.to_string(),
            what,
            hidden,
        }
    }

    fn tools(bfd: &Path, bgrep: &Path) -> Tools {
        Tools {
            bfd: bfd.to_path_buf(),
            bgrep: bgrep.to_path_buf(),
        }
    }

    fn collect(query: &Query, tools: &Tools) -> (Result<Summary, String>, Vec<Entry>) {
        let mut entries = Vec::new();
        let mut send = |update: Update| match update {
            Update::Entries(batch) => entries.extend(batch),
            _ => panic!("unexpected update"),
        };
        let result = run(query, tools, &|| false, &mut send);
        (result, entries)
    }

    fn sorted(mut entries: Vec<Entry>) -> Vec<Entry> {
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }

    fn make_fifo(path: &Path) {
        let name = CString::new(path.as_os_str().as_bytes()).unwrap();
        let rc = unsafe { libc::mkfifo(name.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo failed: {}", std::io::Error::last_os_error());
    }

    fn pid_gone(pid: i32) -> bool {
        let rc = unsafe { libc::kill(pid, 0) };
        rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }

    fn read_pid(path: &Path) -> i32 {
        fs::read_to_string(path)
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap()
    }

    fn chflags_hidden(path: &Path) {
        let status = Command::new("/usr/bin/chflags")
            .arg("hidden")
            .arg(path)
            .status()
            .unwrap();
        assert!(
            status.success(),
            "chflags hidden failed for {}",
            path.display()
        );
    }

    #[test]
    fn missing_tool_is_an_error() {
        let fx = Fixture::new("missing");
        let missing = fx.path("no-such-tool");
        let (result, entries) = collect(
            &query(&fx.root, "a", What::Names, false),
            &tools(&missing, &missing),
        );
        let err = result.expect_err("missing tool should fail");
        assert!(!err.is_empty());
        assert!(!err.contains('\n'));
        assert!(err.ends_with('.'));
        assert!(entries.is_empty());
    }

    #[test]
    fn bad_exit_without_results_is_an_error() {
        let fx = Fixture::new("bad-exit");
        let fake = fx.script("bfd", "exit 3");
        let (result, entries) = collect(
            &query(&fx.root, "a", What::Names, false),
            &tools(&fake, &fake),
        );
        assert!(result.is_err());
        assert!(entries.is_empty());
    }

    #[test]
    fn garbage_output_is_an_error() {
        let fx = Fixture::new("garbage");
        let fake = fx.script("bgrep", "printf 'not json\\n'");
        let (result, entries) = collect(
            &query(&fx.root, "a", What::Contents, false),
            &tools(&fake, &fake),
        );
        assert!(result.is_err());
        assert!(entries.is_empty());

        let fake = fx.script("bfd", "printf 'unterminated'");
        let (result, entries) = collect(
            &query(&fx.root, "a", What::Names, false),
            &tools(&fake, &fake),
        );
        assert!(result.is_err());
        assert!(entries.is_empty());
    }

    #[test]
    fn output_then_crash_keeps_results_and_marks_search_incomplete() {
        let fx = Fixture::new("output-crash");
        fs::write(fx.path("a.txt"), b"hello\n").unwrap();
        let fake = fx.script("bfd", "printf './a.txt\\000'\nexit 2");
        let (result, entries) = collect(
            &query(&fx.root, "a", What::Names, false),
            &tools(&fake, &fake),
        );
        let summary = result.expect("partial failure should still be Ok");
        assert_eq!(entries.len(), 1);
        assert_eq!(&*entries[0].name, "a.txt");
        assert!(summary.stopped_early);

        let fake = fx.script(
            "bgrep",
            "printf '%s\\n' '{\"type\":\"match\",\"data\":{\"path\":{\"text\":\"./a.txt\"},\"lines\":{\"text\":\"hello\"},\"line_number\":1}}'\nexit 9",
        );
        let (result, entries) = collect(
            &query(&fx.root, "hello", What::Contents, false),
            &tools(&fake, &fake),
        );
        let summary = result.expect("partial content failure should still be Ok");
        assert_eq!(entries.len(), 1);
        let found = entries[0].found.as_ref().unwrap();
        assert_eq!(found.line, 1);
        assert_eq!(&*found.text, "hello");
        assert!(summary.stopped_early);
    }

    #[test]
    fn cancel_kills_and_reaps_a_child_blocked_on_a_read() {
        let fx = Fixture::new("cancel");
        fs::write(fx.path("a.txt"), b"").unwrap();
        let fifo = fx.path("fifo");
        make_fifo(&fifo);
        let pidfile = fx.path("pid");
        let body = format!(
            "echo $$ > '{}'\nprintf './a.txt\\000'\nexec /bin/cat '{}'",
            pidfile.display(),
            fifo.display()
        );
        let fake = fx.script("bfd", &body);
        let flag = Arc::new(AtomicBool::new(false));
        let set = Arc::clone(&flag);
        let mut entries = Vec::new();
        let started = Instant::now();
        let result = {
            let mut send = |update: Update| {
                if let Update::Entries(batch) = update {
                    entries.extend(batch);
                    set.store(true, Ordering::Relaxed);
                }
            };
            run(
                &query(&fx.root, "a", What::Names, false),
                &tools(&fake, &fake),
                &move || flag.load(Ordering::Relaxed),
                &mut send,
            )
        };
        assert!(result.is_ok());
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(entries.len(), 1);
        let pid = read_pid(&pidfile);
        assert!(pid_gone(pid), "pid {pid} still alive");

        let pidfile2 = fx.path("pid2");
        let body = format!(
            "echo $$ > '{}'\nexec /bin/cat '{}'",
            pidfile2.display(),
            fifo.display()
        );
        let fake = fx.script("bfd2", &body);
        let started = Instant::now();
        let watch = pidfile2.clone();
        let result = {
            let mut send = |update: Update| {
                if let Update::Entries(_) = update {
                    panic!("unexpected result");
                }
            };
            run(
                &query(&fx.root, "a", What::Names, false),
                &tools(&fake, &fake),
                &move || {
                    watch.metadata().is_ok_and(|md| md.len() > 0)
                        && started.elapsed() > Duration::from_millis(20)
                },
                &mut send,
            )
        };
        assert!(result.is_ok());
        assert!(started.elapsed() < Duration::from_secs(1));
        let pid = read_pid(&pidfile2);
        assert!(pid_gone(pid), "pid {pid} still alive");
    }

    #[test]
    fn stderr_flood_is_drained_and_counted() {
        let fx = Fixture::new("flood");
        fs::write(fx.path("a.txt"), b"").unwrap();
        let fake = fx.script(
            "bfd",
            "/usr/bin/yes 'bfd: ./x could not be read' | /usr/bin/head -n 20000 >&2\nprintf './a.txt\\000'",
        );
        let (result, entries) = collect(
            &query(&fx.root, "a", What::Names, false),
            &tools(&fake, &fake),
        );
        let summary = result.expect("stderr flood should still succeed");
        assert_eq!(summary.unreadable, 20000);
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn unreadable_and_not_downloaded_stderr_are_told_apart() {
        let fx = Fixture::new("stderr-reasons");
        fs::write(fx.path("a.txt"), b"").unwrap();
        let fake = fx.script(
            "bgrep",
            "printf '%s\\n' '{\"type\":\"match\",\"data\":{\"path\":{\"text\":\"./a.txt\"},\"lines\":{\"text\":\"hit\"},\"line_number\":1}}'\nprintf 'bgrep: ./locked: Permission denied\\n' >&2\nprintf 'bgrep: ./cloud: Resource deadlock avoided\\n' >&2\nexit 2",
        );
        let (result, entries) = collect(
            &query(&fx.root, "hit", What::Contents, false),
            &tools(&fake, &fake),
        );
        let summary = result.expect("path errors with results should succeed");
        assert_eq!(entries.len(), 1);
        assert_eq!(summary.unreadable, 1);
        assert_eq!(summary.not_downloaded, 1);

        let fake = fx.script("bgrep2", "printf 'bgrep: what is this\\n' >&2\nexit 2");
        let (result, entries) = collect(
            &query(&fx.root, "hit", What::Contents, false),
            &tools(&fake, &fake),
        );
        assert!(result.is_err());
        assert!(entries.is_empty());
    }

    #[test]
    fn hidden_flag_items_and_their_children_are_filtered() {
        let fx = Fixture::new("hidden");
        fs::write(fx.path("a.txt"), b"hit\n").unwrap();
        fs::write(fx.path("flagged.txt"), b"hit\n").unwrap();
        chflags_hidden(&fx.path("flagged.txt"));
        fs::create_dir(fx.path("flagfolder")).unwrap();
        fs::write(fx.path("flagfolder/child.txt"), b"hit\n").unwrap();
        chflags_hidden(&fx.path("flagfolder"));

        let names = "printf './a.txt\\000./flagged.txt\\000./flagfolder/\\000./flagfolder/child.txt\\000'";
        let fake = fx.script("bfd", names);
        let (result, entries) = collect(
            &query(&fx.root, "x", What::Names, false),
            &tools(&fake, &fake),
        );
        let summary = result.unwrap();
        assert!(!summary.capped);
        assert_eq!(
            sorted(entries).iter().map(|e| &*e.name).collect::<Vec<_>>(),
            vec!["a.txt"]
        );
        let (result, entries) = collect(
            &query(&fx.root, "x", What::Names, true),
            &tools(&fake, &fake),
        );
        assert!(result.is_ok());
        assert_eq!(entries.len(), 4);

        let contents = [
            "./a.txt",
            "./flagged.txt",
            "./flagfolder/child.txt",
        ]
        .map(|path| {
            format!(
                "{{\"type\":\"match\",\"data\":{{\"path\":{{\"text\":\"{path}\"}},\"lines\":{{\"text\":\"hit\"}},\"line_number\":1}}}}"
            )
        })
        .join("' '");
        let fake = fx.script("bgrep", &format!("printf '%s\\n' '{contents}'"));
        let (result, entries) = collect(
            &query(&fx.root, "hit", What::Contents, false),
            &tools(&fake, &fake),
        );
        assert!(result.is_ok());
        assert_eq!(
            sorted(entries).iter().map(|e| &*e.name).collect::<Vec<_>>(),
            vec!["a.txt"]
        );
        let (result, entries) = collect(
            &query(&fx.root, "hit", What::Contents, true),
            &tools(&fake, &fake),
        );
        assert!(result.is_ok());
        assert_eq!(entries.len(), 3);
    }

    #[test]
    fn cap_sends_exactly_max_results_and_kills_the_tool() {
        let fx = Fixture::new("cap");
        fs::write(fx.path("a.txt"), b"").unwrap();
        let pidfile = fx.path("pid");
        let fake = fx.script(
            "bfd",
            &format!(
                "echo $$ > '{}'\nwhile :; do printf './a.txt\\000'; done",
                pidfile.display()
            ),
        );
        let started = Instant::now();
        let (result, entries) = collect(
            &query(&fx.root, "a", What::Names, false),
            &tools(&fake, &fake),
        );
        let summary = result.unwrap();
        assert_eq!(entries.len(), MAX_RESULTS);
        assert!(summary.capped);
        assert!(started.elapsed() < Duration::from_secs(10));
        let pid = read_pid(&pidfile);
        assert!(pid_gone(pid), "pid {pid} still alive");
    }

    #[test]
    fn root_and_pattern_arguments_match_the_rules() {
        let q = query(Path::new("/"), "a/b", What::Names, true);
        let args = arguments(&q);
        assert!(args.contains(&"-H".to_string()));
        assert!(args.contains(&"-E".to_string()));
        assert!(args.contains(&"/System/Volumes/Data".to_string()));
        assert!(args.contains(&"a\\x2fb".to_string()));
        let q = query(Path::new("/"), "hit", What::Contents, false);
        let args = arguments(&q);
        assert!(!args.contains(&"--hidden".to_string()));
        assert!(args.contains(&"--glob".to_string()));
        assert!(args.contains(&"!/System/Volumes/Data".to_string()));
    }

    fn installed_tools() -> Tools {
        let home = std::env::var_os("HOME").expect("HOME is set");
        let bin = PathBuf::from(home).join("Library/Application Support/Rune Explorer/bin");
        let tools = Tools {
            bfd: bin.join("bfd"),
            bgrep: bin.join("bgrep"),
        };
        assert!(tools.bfd.is_file(), "missing {}", tools.bfd.display());
        assert!(tools.bgrep.is_file(), "missing {}", tools.bgrep.display());
        tools
    }

    #[test]
    #[ignore = "needs the installed Blood Tools"]
    fn real_bfd_on_fixture() {
        let tools = installed_tools();
        let fx = Fixture::new("real-bfd");
        fs::write(fx.path(".gitignore"), b"*.log\n").unwrap();
        fs::write(fx.path("ignored.log"), b"").unwrap();
        fs::write(fx.path("visible.txt"), b"").unwrap();
        fs::write(fx.path(".dotfile"), b"").unwrap();
        fs::create_dir(fx.path(".dotdir")).unwrap();
        fs::write(fx.path(".dotdir/dotchild.txt"), b"").unwrap();
        fs::write(fx.path("flagged.txt"), b"").unwrap();
        chflags_hidden(&fx.path("flagged.txt"));
        fs::create_dir(fx.path("flagged-dir")).unwrap();
        fs::write(fx.path("flagged-dir/flagchild.txt"), b"").unwrap();
        chflags_hidden(&fx.path("flagged-dir"));
        fs::write(fx.path("relatório-a.txt"), b"").unwrap();
        fs::write(fx.path("relato\u{301}rio-b.txt"), b"").unwrap();
        fs::write(fx.path("a(b)[c].*+?.txt"), b"").unwrap();
        fs::write(fx.path("znew\nzline.txt"), b"").unwrap();
        fs::create_dir(fx.path("plain-folder")).unwrap();
        fs::write(fx.path("plain-folder/inside.txt"), b"").unwrap();
        std::os::unix::fs::symlink("visible.txt", fx.path("plain-link")).unwrap();
        std::os::unix::fs::symlink("plain-folder", fx.path("dir-link")).unwrap();
        fs::create_dir(fx.path("locked")).unwrap();
        fs::write(fx.path("locked/locked.txt"), b"").unwrap();
        fs::set_permissions(fx.path("locked"), fs::Permissions::from_mode(0o000)).unwrap();

        let run_names = |text: &str, hidden: bool| {
            let (result, entries) = collect(&query(&fx.root, text, What::Names, hidden), &tools);
            (result.expect("bfd search failed"), sorted(entries))
        };
        let names = |entries: &[Entry]| -> Vec<String> {
            entries.iter().map(|e| e.name.to_string()).collect()
        };

        let (_, entries) = run_names("ignored.log", false);
        assert_eq!(names(&entries), vec!["ignored.log"]);

        let (_, entries) = run_names("flagged", false);
        assert!(entries.is_empty(), "{:?}", names(&entries));
        let (_, entries) = run_names("flagchild", false);
        assert!(entries.is_empty(), "{:?}", names(&entries));
        let (_, entries) = run_names("flagged", true);
        assert_eq!(names(&entries), vec!["flagged-dir", "flagged.txt"]);
        let (_, entries) = run_names("flagchild", true);
        assert_eq!(names(&entries), vec!["flagged-dir/flagchild.txt"]);
        let (_, entries) = run_names("dotfile", false);
        assert!(entries.is_empty());
        let (_, entries) = run_names("dotfile", true);
        assert_eq!(names(&entries), vec![".dotfile"]);
        let (_, entries) = run_names("dotchild", false);
        assert!(entries.is_empty());
        let (_, entries) = run_names("dotchild", true);
        assert_eq!(names(&entries), vec![".dotdir/dotchild.txt"]);

        for text in ["relatório", "relato\u{301}rio"] {
            let (_, entries) = run_names(text, false);
            let mut found: Vec<String> = entries
                .iter()
                .map(|e| e.name.nfc().collect::<String>())
                .collect();
            found.sort();
            assert_eq!(found, vec!["relatório-a.txt", "relatório-b.txt"]);
        }

        let (_, entries) = run_names("a(b)[c]", false);
        assert_eq!(names(&entries), vec!["a(b)[c].*+?.txt"]);
        let (_, entries) = run_names(".*", false);
        assert_eq!(names(&entries), vec!["a(b)[c].*+?.txt"]);

        let (_, entries) = run_names("zline", false);
        assert_eq!(names(&entries), vec!["znew\nzline.txt"]);

        let (_, entries) = run_names("plain-folder", false);
        assert_eq!(entries.len(), 1);
        assert_eq!(&*entries[0].name, "plain-folder");
        assert_eq!(entries[0].kind, crate::fs_reader::Kind::Dir);
        let (_, entries) = run_names("plain-link", false);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, crate::fs_reader::Kind::Symlink);
        let (_, entries) = run_names("dir-link", false);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, crate::fs_reader::Kind::SymlinkDir);
        let (_, entries) = run_names("inside", false);
        assert_eq!(names(&entries), vec!["plain-folder/inside.txt"]);

        let (summary, _) = run_names("no-such-name-xyz", false);
        assert!(summary.unreadable >= 1, "{summary:?}");
        fs::set_permissions(fx.path("locked"), fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    #[ignore = "needs the installed Blood Tools"]
    fn real_bgrep_on_fixture() {
        let tools = installed_tools();
        let fx = Fixture::new("real-bgrep");
        fs::write(fx.path(".gitignore"), b"*.log\n").unwrap();
        fs::write(fx.path("ignored.log"), b"GITNEEDLE\n").unwrap();
        fs::write(fx.path("visible.txt"), b"visible\n").unwrap();
        fs::write(fx.path(".dotfile"), b"DOTNEEDLE\n").unwrap();
        fs::create_dir(fx.path(".dotdir")).unwrap();
        fs::write(fx.path(".dotdir/dotchild.txt"), b"DOTCHILDNEEDLE\n").unwrap();
        fs::write(fx.path("flagged.txt"), b"FLAGNEEDLE\n").unwrap();
        chflags_hidden(&fx.path("flagged.txt"));
        fs::create_dir(fx.path("flagged-dir")).unwrap();
        fs::write(fx.path("flagged-dir/flagchild.txt"), b"FLAGCHILDNEEDLE\n").unwrap();
        chflags_hidden(&fx.path("flagged-dir"));
        fs::write(fx.path("acc-nfc.txt"), "relatório\n").unwrap();
        fs::write(fx.path("acc-nfd.txt"), "relato\u{301}rio\n").unwrap();
        fs::write(fx.path("literal.txt"), b"x(y)[z].*+?\nother\n").unwrap();
        fs::write(fx.path("znew\nzline.txt"), b"NEWLINENEEDLE\n").unwrap();
        let mut utf16 = vec![0xFF, 0xFE];
        for unit in "first\nHELLO16\n".encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(fx.path("utf16.txt"), utf16).unwrap();
        let nonutf8 = b"before\n\xff\xfe NEEDLE8 \x80 after\nnext\n";
        fs::write(fx.path("nonutf8.txt"), nonutf8).unwrap();
        let long_line = format!("NEEDLELONG {}\n", "A".repeat(200_000));
        fs::write(fx.path("long.txt"), long_line.as_bytes()).unwrap();
        fs::write(fx.path("binary.dat"), b"NEEDLEBIN\x00rest\n").unwrap();
        std::os::unix::fs::symlink("literal.txt", fx.path("link-content")).unwrap();
        fs::create_dir(fx.path("locked")).unwrap();
        fs::write(fx.path("locked/inner.txt"), b"LOCKEDNEEDLE\n").unwrap();
        fs::set_permissions(fx.path("locked"), fs::Permissions::from_mode(0o000)).unwrap();

        let run_contents = |text: &str, hidden: bool| {
            let (result, entries) = collect(&query(&fx.root, text, What::Contents, hidden), &tools);
            (result.expect("bgrep search failed"), sorted(entries))
        };
        let names = |entries: &[Entry]| -> Vec<String> {
            entries.iter().map(|e| e.name.to_string()).collect()
        };
        let found_text = |entry: &Entry| -> String {
            entry.found.as_ref().expect("found line").text.to_string()
        };

        let (_, entries) = run_contents("gitneedle", false);
        assert_eq!(names(&entries), vec!["ignored.log"]);
        assert_eq!(entries[0].found.as_ref().unwrap().line, 1);
        assert_eq!(found_text(&entries[0]), "GITNEEDLE");

        for (text, name) in [
            ("dotneedle", ".dotfile"),
            ("dotchildneedle", ".dotdir/dotchild.txt"),
            ("flagneedle", "flagged.txt"),
            ("flagchildneedle", "flagged-dir/flagchild.txt"),
        ] {
            let (_, entries) = run_contents(text, false);
            assert!(entries.is_empty(), "{text}: {:?}", names(&entries));
            let (_, entries) = run_contents(text, true);
            assert_eq!(names(&entries), vec![name], "{text}");
        }

        for text in ["relatório", "relato\u{301}rio"] {
            let (_, entries) = run_contents(text, false);
            assert_eq!(names(&entries), vec!["acc-nfc.txt", "acc-nfd.txt"]);
            for entry in &entries {
                assert_eq!(entry.found.as_ref().unwrap().line, 1);
            }
        }

        let (_, entries) = run_contents("x(y)[z]", false);
        assert_eq!(names(&entries), vec!["literal.txt"]);
        assert_eq!(found_text(&entries[0]), "x(y)[z].*+?");
        let (_, entries) = run_contents(".*", false);
        assert_eq!(names(&entries), vec!["literal.txt"]);

        let (_, entries) = run_contents("newlineneedle", false);
        assert_eq!(names(&entries), vec!["znew\nzline.txt"]);

        let (_, entries) = run_contents("hello16", false);
        assert_eq!(names(&entries), vec!["utf16.txt"]);
        assert_eq!(entries[0].found.as_ref().unwrap().line, 2);
        assert_eq!(found_text(&entries[0]), "HELLO16");

        let (_, entries) = run_contents("needle8", false);
        assert_eq!(names(&entries), vec!["nonutf8.txt"]);
        assert_eq!(entries[0].found.as_ref().unwrap().line, 2);
        let expected = shown(&String::from_utf8_lossy(b"\xff\xfe NEEDLE8 \x80 after"));
        assert_eq!(entries[0].found.as_ref().unwrap().text, expected);

        let (_, entries) = run_contents("needlelong", false);
        assert_eq!(names(&entries), vec!["long.txt"]);
        assert_eq!(entries[0].found.as_ref().unwrap().line, 1);
        let expected = shown(&long_line);
        assert_eq!(entries[0].found.as_ref().unwrap().text, expected);
        assert_eq!(entries[0].found.as_ref().unwrap().text.chars().count(), 300);

        let (_, entries) = run_contents("needlebin", false);
        assert!(entries.is_empty());

        let (summary, entries) = run_contents("lockedneedle", false);
        assert!(entries.is_empty());
        assert!(summary.unreadable >= 1, "{summary:?}");
        fs::set_permissions(fx.path("locked"), fs::Permissions::from_mode(0o755)).unwrap();
    }
}
