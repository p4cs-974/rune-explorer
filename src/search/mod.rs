//! Search: finds items by name, or files by their contents, below one folder, and streams them as
//! `fs_reader::Entry`s, so a list shows results with the same rows, selection and keys as a
//! folder. Two backends find them, `built_in` (ripgrep's crates, in-process) and `blood` (the
//! Blood Tools, as subprocesses, only when the user turned them on). Both take the same `Query`
//! and `pattern`, obey the same rules and stream through the same `Stream`, so nothing above
//! `run` knows which one ran (ADR 0001).
//!
//! The rules, which both backends keep:
//! - Letter case never matters. The text is literal: it is not a regular expression or a glob.
//! - Names match on the item's own name, not on the folders above it. Files, folders and symlinks
//!   are all found; the searched folder itself is not.
//! - Contents match line by line, in regular text files; each file is one result, with its first
//!   matching line. A file with a NUL byte near its start is not text.
//! - Ignore files (`.gitignore`, `.ignore`, ...) are never read: the user sees those items in the
//!   list, so search finds them.
//! - Hidden items (a dotfile, or the macOS hidden flag, like `~/Library`) and everything below a
//!   hidden folder are searched only with `Query::hidden`, which is the list's Show Hidden.
//! - Symlinks are not followed. A search of `/` leaves out `SKIPPED_AT_ROOT`.
//! - Nothing is downloaded: an iCloud item whose contents aren't on this Mac is found by name,
//!   but its contents aren't read (`Summary::not_downloaded`).

mod blood;
mod built_in;

use std::fs::Metadata;
use std::os::macos::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use unicode_normalization::UnicodeNormalization;

use crate::blood_tools::Tools;
use crate::fs_reader::{Entry, Update};

/// A search stops here and says so: past it, typing more helps and a longer list doesn't.
pub const MAX_RESULTS: usize = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum What {
    #[default]
    Names,
    Contents,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    /// The folder searched, with everything below it; spelled as the user's Location is.
    pub root: PathBuf,
    /// Never blank.
    pub text: String,
    pub what: What,
    /// Search hidden items too.
    pub hidden: bool,
}

/// What a finished search did not cover, so the list can say it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Folders and files that couldn't be read.
    pub unreadable: usize,
    /// iCloud items whose contents aren't on this Mac.
    pub not_downloaded: usize,
    /// It stopped at `MAX_RESULTS`.
    pub capped: bool,
    /// The Blood Tools failed after finding something: there may be more.
    pub stopped_early: bool,
    /// Why the Blood Tools, though turned on, didn't do this search.
    pub blood_failed: Option<String>,
}

/// Runs `query` on this thread until it is done or `cancelled`, sending `Entries`, then
/// `Searched` and `Done`; nothing more once cancelled. `Failed` only if the folder itself can't be
/// read. `blood`: use these Blood Tools (`Err`: they're turned on but can't be, and why); if they
/// fail before finding anything, the built-in search does it all and the summary says so.
pub fn run(
    query: &Query,
    blood: Option<Result<Tools, String>>,
    cancelled: &(dyn Fn() -> bool + Sync),
    send: &mut dyn FnMut(Update),
) {
    if let Err(err) = std::fs::read_dir(&query.root) {
        return send(Update::Failed(err.to_string()));
    }
    let mut blood_failed = None;
    let mut summary = None;
    match blood {
        None => {}
        Some(Err(why)) => blood_failed = Some(why),
        Some(Ok(tools)) => match blood::run(query, &tools, cancelled, send) {
            Ok(done) => summary = Some(done),
            Err(why) => blood_failed = Some(why),
        },
    }
    if cancelled() {
        return;
    }
    let mut summary = summary.unwrap_or_else(|| built_in::run(query, cancelled, send));
    if cancelled() {
        return;
    }
    summary.blood_failed = blood_failed;
    send(Update::Searched(summary));
    send(Update::Done);
}

/// Not searched below `/`: the same items again under another path, devices, and network shares
/// that looking at mounts.
const SKIPPED_AT_ROOT: [&str; 4] = ["System/Volumes/Data", ".vol", "dev", "net"];

/// `<sys/stat.h>`: an iCloud item whose contents aren't on this Mac.
const SF_DATALESS: u32 = 0x4000_0000;

fn is_flagged_hidden(md: &Metadata) -> bool {
    md.st_flags() & libc::UF_HIDDEN != 0
}

/// <sys/resource.h>: IOPOL_SCOPE_PROCESS and IOPOL_SCOPE_THREAD.
const PROCESS: libc::c_int = 0;
const THREAD: libc::c_int = 1;

/// Reading an iCloud item that isn't here fails from now on, in this process or on this thread,
/// instead of downloading it. A process keeps that over `exec`. Safe between `fork` and `exec`.
fn download_nothing(scope: libc::c_int) -> std::io::Result<()> {
    unsafe extern "C" {
        fn setiopolicy_np(kind: libc::c_int, scope: libc::c_int, policy: libc::c_int) -> libc::c_int;
    }
    // IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES and IOPOL_MATERIALIZE_DATALESS_FILES_OFF.
    // SAFETY: it only takes numbers.
    match unsafe { setiopolicy_np(3, scope, 1) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// `text` as a regular expression matching it literally, for an engine that folds ASCII case
/// itself. Each other letter becomes every spelling of it: either case, composed or decomposed.
/// A disk may hold `é` both ways, and typing gives only one.
fn pattern(text: &str) -> String {
    let mut out = String::new();
    for c in text.nfc() {
        if c.is_ascii() {
            out.push_str(&regex::escape(c.encode_utf8(&mut [0; 4])));
            continue;
        }
        let mut spellings: Vec<String> = Vec::new();
        for cased in [c.to_string(), c.to_lowercase().collect(), c.to_uppercase().collect()] {
            for spelling in [cased.nfc().collect(), cased.nfd().collect()] {
                if !spellings.contains(&spelling) {
                    spellings.push(spelling);
                }
            }
        }
        let spellings: Vec<String> = spellings.iter().map(|s| regex::escape(s)).collect();
        out.push_str(&format!("(?:{})", spellings.join("|")));
    }
    out
}

/// Passes results that arrive one by one from a backend's threads on to the UI in batches: the
/// first at once, later ones every `EVERY`. Returns whether it stopped at `MAX_RESULTS`; the
/// caller then stops its threads. Ends when every sender is gone or the search is cancelled.
fn stream(
    results: &Receiver<Entry>,
    cancelled: &dyn Fn() -> bool,
    send: &mut dyn FnMut(Update),
) -> bool {
    const EVERY: Duration = Duration::from_millis(16);
    let mut batch = Vec::new();
    let mut sent = 0;
    let mut last: Option<Instant> = None;
    loop {
        let next = results.recv_timeout(EVERY);
        if cancelled() {
            return false;
        }
        let ended = matches!(next, Err(RecvTimeoutError::Disconnected));
        batch.extend(next);
        let capped = sent + batch.len() >= MAX_RESULTS;
        let due = last.is_none_or(|at| at.elapsed() >= EVERY);
        if !batch.is_empty() && (due || ended || capped) {
            sent += batch.len();
            send(Update::Entries(std::mem::take(&mut batch)));
            last = Some(Instant::now());
        }
        if ended || capped {
            return capped;
        }
    }
}

/// `line` as a row shows it: without a byte order mark, trimmed, and cut to a length no row exceeds.
fn shown(line: &str) -> Box<str> {
    const MAX: usize = 300;
    let line = line.trim_start_matches('\u{feff}').trim();
    let end = line.char_indices().nth(MAX).map_or(line.len(), |(at, _)| at);
    line[..end].into()
}

#[cfg(test)]
mod bench;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_stops_at_the_most_results_a_list_shows() {
        let md = std::fs::symlink_metadata("/tmp").unwrap();
        let (results, arriving) = std::sync::mpsc::channel();
        for _ in 0..MAX_RESULTS + 10 {
            results.send(Entry::at("/".as_ref(), "tmp", &md, None)).unwrap();
        }
        let mut sent = 0;
        let capped = stream(&arriving, &|| false, &mut |update| match update {
            Update::Entries(entries) => sent += entries.len(),
            _ => panic!("only results"),
        });
        assert_eq!((capped, sent), (true, MAX_RESULTS));
    }

    #[test]
    fn a_pattern_is_literal_and_finds_every_spelling_of_an_accented_letter() {
        assert_eq!(pattern("a(b)*.rs"), r"a\(b\)\*\.rs");
        let typed_decomposed = pattern("relato\u{301}rio");
        assert_eq!(typed_decomposed, pattern("relatório"));
        let re = regex::RegexBuilder::new(&typed_decomposed)
            .case_insensitive(true)
            .build()
            .unwrap();
        for name in ["Relatório.txt", "RELATÓRIO", "relato\u{301}rio", "RELATO\u{301}RIO"] {
            assert!(re.is_match(name), "{name}");
        }
        assert!(!re.is_match("relatorio"));
    }

    /// Nothing above `run` may tell which backend ran.
    #[test]
    #[ignore = "needs the installed Blood Tools: turn them on in the app once"]
    fn both_backends_find_the_same() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        use std::{fs, process::Command};

        let (tools, _) = crate::blood_tools::installed(&crate::blood_tools::folder()).unwrap();
        let root = PathBuf::from(format!("/tmp/rex-v04-both-{}", std::process::id()));
        for folder in ["a/b", "node_modules/a", ".git", "flagged", "locked", "dev", "Relatório"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let files: &[(&str, &[u8])] = &[
            (".gitignore", b"node_modules\n*.log\n"),
            (".git/a hit", b"hit\n"),
            ("node_modules/a/hit.log", b"one\n  a HIT here \r\nhit again\n"),
            ("a/b/hit", b"no newline hit"),
            ("a/b/two\nlines hit", b"\n\n\nhit\n"),
            ("a/relato\u{301}rio.txt", "RELATÓRIO hit".as_bytes()),
            ("Relatório/x.txt", "relato\u{301}rio".as_bytes()),
            ("flagged/hit.txt", b"hit"),
            ("flagged.hit", b"hit"),
            ("locked/hit.txt", b"hit"),
            ("unreadable hit", b"hit"),
            ("dev/hit (1) [x]*.txt", b"a (hit) [x]* b/c"),
            ("bom hit", b"\xef\xbb\xbfhit"),
            ("utf16 hit", b"\xff\xfeh\0i\0t\0\n\0"),
            ("latin1 hit", b"caf\xe9 hit\n"),
            ("binary hit", b"hit \0 hit"),
            ("empty hit", b""),
        ];
        for (name, contents) in files {
            fs::write(root.join(name), contents).unwrap();
        }
        // A NUL far from the start, and a line longer than any row.
        fs::write(root.join("late nul hit"), [&b"x\n".repeat(200_000)[..], b"hit\n\0"].concat()).unwrap();
        fs::write(root.join("long hit"), ["é".repeat(100_000).as_bytes(), b" hit"].concat()).unwrap();
        symlink("a", root.join("link hit")).unwrap();
        symlink("nowhere", root.join("broken hit")).unwrap();
        let hide = Command::new("/usr/bin/chflags")
            .args(["hidden", "flagged", "flagged.hit"])
            .current_dir(&root)
            .status();
        assert!(hide.unwrap().success());
        for locked in ["locked", "unreadable hit"] {
            fs::set_permissions(root.join(locked), fs::Permissions::from_mode(0)).unwrap();
        }

        let search = |query: &Query, blood: Option<Result<Tools, String>>| {
            let (mut found, mut summary) = (Vec::new(), None);
            run(query, blood, &|| false, &mut |update| match update {
                Update::Entries(entries) => found.extend(entries.into_iter().map(|e| {
                    let line = e.found.map(|f| (f.line, f.text));
                    (e.name, e.kind, e.size, line)
                })),
                Update::Searched(done) => summary = Some(done),
                _ => {}
            });
            found.sort_by(|a, b| a.0.cmp(&b.0));
            (found, summary.unwrap())
        };
        let mut differ = Vec::new();
        for what in [What::Names, What::Contents] {
            for hidden in [false, true] {
                let in_both = ["hit", "HIT", "relatório", "ó"];
                let in_one = match what {
                    What::Names => ["t (1) [x]*", "lines"],
                    What::Contents => ["(hit) [x]* b/c", "caf"],
                };
                for text in in_both.into_iter().chain(in_one).chain(["none", "a/b"]) {
                    let query = Query { root: root.clone(), text: text.into(), what, hidden };
                    let (built_in, blood) = (search(&query, None), search(&query, Some(Ok(tools.clone()))));
                    let finds = text != "none" && text != "a/b";
                    if built_in != blood || built_in.0.is_empty() == finds {
                        differ.push(format!("{what:?} {text} hidden {hidden}:\n{built_in:?}\n{blood:?}"));
                    }
                }
            }
        }
        fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert!(differ.is_empty(), "{}", differ.join("\n\n"));
    }
}
