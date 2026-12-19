//! The built-in backend: ripgrep's walker (`ignore`) over several threads, with `regex` on names
//! or `grep-searcher` on contents.

use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::os::macos::fs::MetadataExt;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};

use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkMatch};
use ignore::{DirEntry, WalkBuilder, WalkState};

use super::{
    Query, SF_DATALESS, SKIPPED_AT_ROOT, Summary, THREAD, What, download_nothing, is_flagged_hidden, pattern,
    shown, stream,
};
use crate::fs_reader::{Entry, Found, Update};

/// Streams `query`'s results and returns what was left out. After a cancel it returns soon, and
/// what it returns isn't used.
pub fn run(
    query: &Query,
    cancelled: &(dyn Fn() -> bool + Sync),
    send: &mut dyn FnMut(Update),
) -> Summary {
    // Only a text of megabytes is too long for either.
    let Some(looking_for) = LookingFor::new(query) else {
        return Summary::default();
    };
    let (results, arriving) = mpsc::channel();
    let walk = Arc::new(Walk {
        query: query.clone(),
        looking_for,
        results,
        unreadable: AtomicUsize::new(0),
        not_downloaded: AtomicUsize::new(0),
    });
    let enough = AtomicBool::new(false);
    let stopped = || enough.load(Ordering::Relaxed) || cancelled();
    std::thread::scope(|scope| {
        let walking = scope.spawn(|| {
            // Owned here, so the results end when the walk does.
            let walk = walk;
            walk.run(&stopped);
            (walk.unreadable.load(Ordering::Relaxed), walk.not_downloaded.load(Ordering::Relaxed))
        });
        let capped = stream(&arriving, cancelled, send);
        enough.store(true, Ordering::Relaxed);
        let (unreadable, not_downloaded) = walking.join().unwrap_or_default();
        Summary { unreadable, not_downloaded, capped, ..Summary::default() }
    })
}

enum LookingFor {
    Name(regex::bytes::Regex),
    Text(RegexMatcher),
}

impl LookingFor {
    fn new(query: &Query) -> Option<LookingFor> {
        let pattern = pattern(&query.text);
        match query.what {
            What::Names => regex::bytes::RegexBuilder::new(&pattern)
                .case_insensitive(true)
                .build()
                .ok()
                .map(LookingFor::Name),
            What::Contents => RegexMatcherBuilder::new()
                .case_insensitive(true)
                .line_terminator(Some(b'\n'))
                .build(&pattern)
                .ok()
                .map(LookingFor::Text),
        }
    }
}

struct Walk {
    query: Query,
    looking_for: LookingFor,
    results: Sender<Entry>,
    unreadable: AtomicUsize,
    not_downloaded: AtomicUsize,
}

impl Walk {
    fn run(self: &Arc<Walk>, stopped: &(dyn Fn() -> bool + Sync)) {
        let filter = Arc::clone(self);
        // More threads wait for each other in the kernel: with 8, finding names takes 60% longer.
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        WalkBuilder::new(&self.query.root)
            .threads(cores.saturating_sub(2).clamp(1, 4))
            .standard_filters(false)
            .filter_entry(move |item| filter.enters(item))
            .build_parallel()
            .run(|| {
                let mut searcher = None;
                Box::new(move |item| {
                    if stopped() {
                        return WalkState::Quit;
                    }
                    // In here, to be on the thread that reads the files.
                    let searcher = searcher.get_or_insert_with(|| {
                        // Without it, an item iCloud takes away just now is downloaded.
                        let _ = download_nothing(THREAD);
                        // A NUL byte means the file isn't text.
                        SearcherBuilder::new().binary_detection(BinaryDetection::quit(0)).build()
                    });
                    let visited = match item {
                        Ok(item) => self.visit(&item, searcher, stopped),
                        Err(err) => Err(err.into_io_error().unwrap_or(io::ErrorKind::Other.into())),
                    };
                    match visited {
                        _ if stopped() => return WalkState::Quit,
                        // Deleted since its folder was read.
                        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                        Err(_) => {
                            self.unreadable.fetch_add(1, Ordering::Relaxed);
                        }
                        Ok(()) => {}
                    }
                    WalkState::Continue
                })
            });
    }

    /// Whether to look at `item` and below it. The walker reads a folder before it hands it to
    /// `visit`, so only here can one be kept from being read.
    fn enters(&self, item: &DirEntry) -> bool {
        let Query { root, hidden, .. } = &self.query;
        if !hidden && item.file_name().as_bytes().starts_with(b".")
            || root == Path::new("/")
                && SKIPPED_AT_ROOT.iter().any(|skipped| item.path() == root.join(skipped))
        {
            return false;
        }
        if !item.file_type().is_some_and(|kind| kind.is_dir()) {
            return true;
        }
        let Ok(md) = fs::symlink_metadata(item.path()) else { return true };
        if !hidden && is_flagged_hidden(&md) {
            return false;
        }
        if md.st_flags() & SF_DATALESS != 0 {
            self.not_downloaded.fetch_add(1, Ordering::Relaxed);
            self.offer_name(item, &md);
            return false;
        }
        true
    }

    fn offer_name(&self, item: &DirEntry, md: &Metadata) {
        if let LookingFor::Name(name) = &self.looking_for
            && name.is_match(item.file_name().as_bytes())
        {
            self.offer(item, md, None);
        }
    }

    fn offer(&self, item: &DirEntry, md: &Metadata, found: Option<Box<Found>>) {
        let root = &self.query.root;
        let name = item.path().strip_prefix(root).unwrap_or(item.path()).to_string_lossy();
        // Fails once nobody listens, and then `stopped` ends the walk.
        let _ = self.results.send(Entry::at(root, &name, md, found));
    }

    fn visit(
        &self,
        item: &DirEntry,
        searcher: &mut Searcher,
        stopped: &(dyn Fn() -> bool + Sync),
    ) -> io::Result<()> {
        if item.depth() == 0 {
            return Ok(());
        }
        // Reading the metadata is a system call, so only for what can be a result.
        let wanted = match &self.looking_for {
            LookingFor::Name(name) => name.is_match(item.file_name().as_bytes()),
            LookingFor::Text(_) => item.file_type().is_some_and(|kind| kind.is_file()),
        };
        if !wanted {
            return Ok(());
        }
        let md = fs::symlink_metadata(item.path())?;
        if !self.query.hidden && is_flagged_hidden(&md) {
            return Ok(());
        }
        let LookingFor::Text(text) = &self.looking_for else {
            self.offer_name(item, &md);
            return Ok(());
        };
        if md.st_flags() & SF_DATALESS != 0 {
            self.not_downloaded.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }
        let file = Stoppable { file: File::open(item.path())?, stopped };
        let mut first = FirstMatch(None);
        searcher.search_reader(text, file, &mut first)?;
        if let Some(found) = first.0 {
            self.offer(item, &md, Some(Box::new(found)));
        }
        Ok(())
    }
}

struct FirstMatch(Option<Found>);

impl Sink for FirstMatch {
    type Error = io::Error;

    fn matched(&mut self, _: &Searcher, line: &SinkMatch<'_>) -> io::Result<bool> {
        self.0 = Some(Found {
            line: line.line_number().unwrap_or(0),
            text: shown(&String::from_utf8_lossy(line.bytes())),
        });
        Ok(false)
    }
}

/// A huge file being read, which a cancel doesn't wait for.
struct Stoppable<'a> {
    file: File,
    stopped: &'a (dyn Fn() -> bool + Sync),
}

impl Read for Stoppable<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if (self.stopped)() {
            return Err(io::Error::other("stopped"));
        }
        self.file.read(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use crate::fs_reader::{Kind, Update};
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(tag: &str) -> Fixture {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = Path::new("/tmp")
                .join(format!("rex-v04-search-{tag}_{}_{nanos}_{n}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Fixture(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn join(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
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

    struct Outcome {
        entries: Vec<Entry>,
        summary: Summary,
        failed: Option<String>,
        done: bool,
    }

    fn run_search(query: &Query) -> Outcome {
        run_search_cancelled(query, &|| false)
    }

    fn run_search_cancelled(query: &Query, cancelled: &(dyn Fn() -> bool + Sync)) -> Outcome {
        let mut entries = Vec::new();
        let mut summary = None;
        let mut failed = None;
        let mut done = false;
        {
            let mut send = |update: Update| match update {
                Update::Entries(batch) => entries.extend(batch),
                Update::Searched(s) => summary = Some(s),
                Update::Done => done = true,
                Update::Failed(err) => failed = Some(err),
            };
            crate::search::run(query, None, cancelled, &mut send);
        }
        Outcome {
            entries,
            summary: summary.unwrap_or_default(),
            failed,
            done,
        }
    }

    fn sorted_names(outcome: &Outcome) -> Vec<String> {
        let mut names: Vec<String> = outcome
            .entries
            .iter()
            .map(|entry| entry.name.to_string())
            .collect();
        names.sort();
        names
    }

    fn assert_ok(outcome: &Outcome) {
        assert!(outcome.failed.is_none(), "failed: {:?}", outcome.failed);
        assert!(outcome.done, "search did not finish");
    }

    fn hide(path: &Path) {
        let status = std::process::Command::new("/usr/bin/chflags")
            .arg("hidden")
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success(), "chflags hidden failed");
    }

    #[test]
    fn finds_git_ignored_files() {
        let fixture = Fixture::new("gitignore");
        fs::create_dir(fixture.join(".git")).unwrap();
        fs::write(fixture.join(".gitignore"), b"ignored.txt\n").unwrap();
        fs::write(fixture.join(".ignore"), b"ignored.txt\n").unwrap();
        fs::write(fixture.join("ignored.txt"), b"needle\n").unwrap();

        let names = run_search(&query(fixture.path(), "ignored", What::Names, false));
        assert_ok(&names);
        assert_eq!(sorted_names(&names), ["ignored.txt"]);

        let contents = run_search(&query(fixture.path(), "needle", What::Contents, false));
        assert_ok(&contents);
        assert_eq!(sorted_names(&contents), ["ignored.txt"]);
    }

    #[test]
    fn hidden_items_and_folders_follow_the_hidden_option() {
        let fixture = Fixture::new("hidden");
        fs::write(fixture.join("target-visible.txt"), b"needle visible\n").unwrap();
        fs::write(fixture.join(".target-dot.txt"), b"needle dot\n").unwrap();
        fs::create_dir(fixture.join(".dot")).unwrap();
        fs::write(fixture.join(".dot/target-in-dot.txt"), b"needle in dot\n").unwrap();
        fs::create_dir(fixture.join("Library")).unwrap();
        fs::write(
            fixture.join("Library/target-in-library.txt"),
            b"needle in library\n",
        )
        .unwrap();
        fs::write(fixture.join("target-flagged.txt"), b"needle flagged\n").unwrap();
        hide(&fixture.join("Library"));
        hide(&fixture.join("target-flagged.txt"));

        let off = run_search(&query(fixture.path(), "target", What::Names, false));
        assert_ok(&off);
        assert_eq!(sorted_names(&off), ["target-visible.txt"]);

        let on = run_search(&query(fixture.path(), "target", What::Names, true));
        assert_ok(&on);
        assert_eq!(
            sorted_names(&on),
            [
                ".dot/target-in-dot.txt",
                ".target-dot.txt",
                "Library/target-in-library.txt",
                "target-flagged.txt",
                "target-visible.txt",
            ]
        );

        let contents_off = run_search(&query(fixture.path(), "needle", What::Contents, false));
        assert_ok(&contents_off);
        assert_eq!(sorted_names(&contents_off), ["target-visible.txt"]);

        let contents_on = run_search(&query(fixture.path(), "needle", What::Contents, true));
        assert_ok(&contents_on);
        assert_eq!(
            sorted_names(&contents_on),
            [
                ".dot/target-in-dot.txt",
                ".target-dot.txt",
                "Library/target-in-library.txt",
                "target-flagged.txt",
                "target-visible.txt",
            ]
        );
    }

    #[test]
    fn hidden_root_is_still_searched() {
        let fixture = Fixture::new("hiddenroot");
        fs::write(fixture.join("target.txt"), b"needle\n").unwrap();
        hide(fixture.path());

        let names = run_search(&query(fixture.path(), "target", What::Names, false));
        assert_ok(&names);
        assert_eq!(sorted_names(&names), ["target.txt"]);

        let contents = run_search(&query(fixture.path(), "needle", What::Contents, false));
        assert_ok(&contents);
        assert_eq!(sorted_names(&contents), ["target.txt"]);
    }

    #[test]
    fn finds_both_normal_forms_of_accented_names() {
        let fixture = Fixture::new("accents");
        fs::create_dir(fixture.join("one")).unwrap();
        fs::create_dir(fixture.join("two")).unwrap();
        fs::write(fixture.join("one/caf\u{e9}.txt"), b"").unwrap();
        fs::write(fixture.join("two/cafe\u{301}.txt"), b"").unwrap();

        for text in ["caf\u{e9}", "cafe\u{301}", "CAF\u{c9}"] {
            let outcome = run_search(&query(fixture.path(), text, What::Names, false));
            assert_ok(&outcome);
            assert_eq!(outcome.entries.len(), 2, "query {text:?}");
            let mut parents: Vec<&str> = outcome
                .entries
                .iter()
                .map(|entry| entry.name.split('/').next().unwrap())
                .collect();
            parents.sort();
            assert_eq!(parents, ["one", "two"], "query {text:?}");
        }
    }

    #[test]
    fn treats_regex_characters_literally() {
        let fixture = Fixture::new("literal");
        fs::write(fixture.join("a(b)*.rs"), b"nothing\n").unwrap();
        fs::write(fixture.join("ab.rs"), b"value = a(b)*.rs here\n").unwrap();

        let names = run_search(&query(fixture.path(), "a(b)*.rs", What::Names, false));
        assert_ok(&names);
        assert_eq!(sorted_names(&names), ["a(b)*.rs"]);

        let contents = run_search(&query(fixture.path(), "a(b)*.rs", What::Contents, false));
        assert_ok(&contents);
        assert_eq!(sorted_names(&contents), ["ab.rs"]);
        assert_eq!(
            contents.entries[0].found.as_ref().unwrap().text.as_ref(),
            "value = a(b)*.rs here"
        );
    }

    #[test]
    fn finds_folders_and_symlinks_by_name() {
        let fixture = Fixture::new("kinds");
        fs::create_dir(fixture.join("needle-dir")).unwrap();
        fs::write(fixture.join("needle-file.txt"), b"").unwrap();
        std::os::unix::fs::symlink(fixture.join("needle-dir"), fixture.join("needle-dir-link"))
            .unwrap();
        std::os::unix::fs::symlink(
            fixture.join("needle-file.txt"),
            fixture.join("needle-file-link"),
        )
        .unwrap();
        std::os::unix::fs::symlink(fixture.join("missing"), fixture.join("needle-broken")).unwrap();

        let outcome = run_search(&query(fixture.path(), "needle", What::Names, false));
        assert_ok(&outcome);
        assert_eq!(
            sorted_names(&outcome),
            [
                "needle-broken",
                "needle-dir",
                "needle-dir-link",
                "needle-file-link",
                "needle-file.txt",
            ]
        );
        let kind = |name: &str| {
            outcome
                .entries
                .iter()
                .find(|entry| &*entry.name == name)
                .unwrap()
                .kind
        };
        assert_eq!(kind("needle-dir"), Kind::Dir);
        assert_eq!(kind("needle-file.txt"), Kind::File);
        assert_eq!(kind("needle-dir-link"), Kind::SymlinkDir);
        assert_eq!(kind("needle-file-link"), Kind::Symlink);
        assert_eq!(kind("needle-broken"), Kind::Symlink);
    }

    #[test]
    fn does_not_follow_symlinks() {
        let fixture = Fixture::new("symlink");
        fs::create_dir(fixture.join("target")).unwrap();
        fs::write(fixture.join("target/needle.txt"), b"needle\n").unwrap();
        fs::create_dir(fixture.join("search")).unwrap();
        std::os::unix::fs::symlink("../target", fixture.join("search/escape")).unwrap();
        std::os::unix::fs::symlink("../target/needle.txt", fixture.join("search/link-to-file"))
            .unwrap();

        let contents = run_search(&query(
            &fixture.join("search"),
            "needle",
            What::Contents,
            false,
        ));
        assert_ok(&contents);
        assert!(contents.entries.is_empty());

        let names = run_search(&query(
            &fixture.join("search"),
            "needle",
            What::Names,
            false,
        ));
        assert_ok(&names);
        assert!(names.entries.is_empty());

        let escape = run_search(&query(
            &fixture.join("search"),
            "escape",
            What::Names,
            false,
        ));
        assert_ok(&escape);
        assert_eq!(sorted_names(&escape), ["escape"]);
        assert_eq!(escape.entries[0].kind, Kind::SymlinkDir);
    }

    #[test]
    fn names_results_are_relative_to_the_root() {
        let fixture = Fixture::new("relative");
        fs::create_dir_all(fixture.join("a/b")).unwrap();
        fs::write(fixture.join("a/b/needle.txt"), b"first\nneedle here\n").unwrap();

        let names = run_search(&query(fixture.path(), "needle", What::Names, false));
        assert_ok(&names);
        assert_eq!(sorted_names(&names), ["a/b/needle.txt"]);
        assert_eq!(names.entries[0].leaf(), "needle.txt");

        let contents = run_search(&query(fixture.path(), "needle", What::Contents, false));
        assert_ok(&contents);
        assert_eq!(sorted_names(&contents), ["a/b/needle.txt"]);
        let found = contents.entries[0].found.as_ref().unwrap();
        assert_eq!(found.line, 2);
        assert_eq!(found.text.as_ref(), "needle here");
    }

    #[test]
    fn contents_found_has_first_line_and_number() {
        let fixture = Fixture::new("firstline");
        fs::write(
            fixture.join("lines.txt"),
            b"alpha\nbeta\n  needle first  \nneedle second\n",
        )
        .unwrap();
        fs::write(fixture.join("none.txt"), b"alpha\nbeta\n").unwrap();

        let outcome = run_search(&query(fixture.path(), "needle", What::Contents, false));
        assert_ok(&outcome);
        assert_eq!(sorted_names(&outcome), ["lines.txt"]);
        let found = outcome.entries[0].found.as_ref().unwrap();
        assert_eq!(found.line, 3);
        assert_eq!(found.text.as_ref(), "needle first");
    }

    #[test]
    fn contents_skips_binary_files() {
        let fixture = Fixture::new("binary");
        fs::write(fixture.join("bin.dat"), b"needle\x00rest\n").unwrap();
        fs::write(fixture.join("nul.dat"), b"\x00needle\n").unwrap();
        fs::write(fixture.join("text.txt"), b"needle\n").unwrap();

        let contents = run_search(&query(fixture.path(), "needle", What::Contents, false));
        assert_ok(&contents);
        assert_eq!(sorted_names(&contents), ["text.txt"]);

        let names = run_search(&query(fixture.path(), "bin", What::Names, false));
        assert_ok(&names);
        assert_eq!(sorted_names(&names), ["bin.dat"]);
    }

    fn utf16le_with_bom(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn contents_reads_utf16_and_hides_bom() {
        let fixture = Fixture::new("utf16");
        fs::write(
            fixture.join("utf16.txt"),
            utf16le_with_bom("needle utf16\nsecond line\n"),
        )
        .unwrap();
        fs::write(
            fixture.join("utf8bom.txt"),
            [b"\xEF\xBB\xBF".as_slice(), b"needle after bom\n"].concat(),
        )
        .unwrap();

        let outcome = run_search(&query(fixture.path(), "needle", What::Contents, false));
        assert_ok(&outcome);
        assert_eq!(sorted_names(&outcome), ["utf16.txt", "utf8bom.txt"]);
        for entry in &outcome.entries {
            let found = entry.found.as_ref().unwrap();
            assert_eq!(found.line, 1);
            let expected = if entry.name.as_ref() == "utf16.txt" {
                "needle utf16"
            } else {
                "needle after bom"
            };
            assert_eq!(found.text.as_ref(), expected);
        }
    }

    #[test]
    fn counts_unreadable_folders_and_files() {
        let fixture = Fixture::new("unreadable");
        fs::write(fixture.join("visible.txt"), b"needle\n").unwrap();
        fs::create_dir(fixture.join("locked")).unwrap();
        fs::write(fixture.join("locked/needle.txt"), b"needle\n").unwrap();
        fs::write(fixture.join("locked-file.txt"), b"needle\n").unwrap();
        fs::set_permissions(fixture.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(
            fixture.join("locked-file.txt"),
            fs::Permissions::from_mode(0o000),
        )
        .unwrap();

        let outcome = run_search(&query(fixture.path(), "needle", What::Contents, false));
        fs::set_permissions(fixture.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(
            fixture.join("locked-file.txt"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert_ok(&outcome);
        assert_eq!(sorted_names(&outcome), ["visible.txt"]);
        assert_eq!(outcome.summary.unreadable, 2);
        assert!(!outcome.summary.capped);
    }

    #[test]
    fn cancel_stops_a_big_tree_quickly() {
        let fixture = Fixture::new("cancel");
        for dir in 0..40 {
            let sub = fixture.join(&format!("dir-{dir:02}"));
            fs::create_dir(&sub).unwrap();
            for file in 0..50 {
                let mut data = Vec::with_capacity(4096);
                for line in 0..128 {
                    data.extend_from_slice(
                        format!("line {line:03} of {dir:02}/{file:02} has nothing\n").as_bytes(),
                    );
                }
                fs::write(sub.join(format!("file-{file:02}.txt")), data).unwrap();
            }
        }
        let mut big = Vec::with_capacity(16 * 1024 * 1024);
        for line in 0..250_000 {
            big.extend_from_slice(format!("big filler line {line:06} with no match\n").as_bytes());
        }
        fs::write(fixture.join("big.txt"), big).unwrap();

        let cancelled = AtomicBool::new(false);
        let elapsed = std::thread::scope(|scope| {
            let handle = scope.spawn(|| {
                let mut send = |_: Update| {};
                crate::search::run(
                    &query(fixture.path(), "absent-needle-xyz", What::Contents, false),
                    None,
                    &|| cancelled.load(Ordering::Relaxed),
                    &mut send,
                );
            });
            std::thread::sleep(Duration::from_millis(10));
            let start = Instant::now();
            cancelled.store(true, Ordering::Relaxed);
            handle.join().unwrap();
            start.elapsed()
        });
        assert!(
            elapsed < Duration::from_millis(250),
            "cancel took {elapsed:?}"
        );
    }
}
