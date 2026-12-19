//! The Default File Viewer role (ADR 0002): reveal requests that other apps send ("Show in
//! Finder") and the setting that takes the role from Finder and gives it back.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use crate::app::State;

/// The bundle id the `.app` is signed with and `NSFileViewer` names.
pub const BUNDLE_ID: &str = "br.com.p4cs.RuneExplorer";

/// Where a reveal request for `path` lands: the folder that holds it and the name to select.
/// The root has no parent and reveals as itself with nothing selected. Lexical only: `path`
/// keeps its spelling (a Location goes through symlinks, it is never resolved).
pub fn reveal_target(path: &Path) -> (PathBuf, Option<String>) {
    let folded = crate::path_bar::fold(path);
    match (folded.parent(), folded.file_name()) {
        (Some(folder), Some(name)) => (
            folder.to_path_buf(),
            Some(name.to_string_lossy().into_owned()),
        ),
        _ => (folded, None),
    }
}

/// What a `runeexplorer://` link from the Finder Extension asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    /// "Open in Rune Explorer" on a folder: show it.
    Open(PathBuf),
    /// "Reveal in Rune Explorer" on an item: show its folder with it selected.
    Reveal(PathBuf),
}

/// Parses `runeexplorer://open?path=<percent-encoded absolute path>` and
/// `runeexplorer://reveal?path=…`; anything else (another scheme or verb, a relative path) is
/// `None`.
pub fn parse_link(url: &str) -> Option<Request> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case(URL_SCHEME) {
        return None;
    }
    let (verb, query) = rest.split_once('?')?;
    let path = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("path="))
        .map(crate::path_bar::percent_decode)?;
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return None;
    }
    match verb.trim_end_matches('/') {
        "open" => Some(Request::Open(path)),
        "reveal" => Some(Request::Reveal(path)),
        _ => None,
    }
}

/// The scheme the app declares in its Info.plist (`CFBundleURLTypes`) for the Finder Extension.
pub const URL_SCHEME: &str = "runeexplorer";

/// What has the role when `NSFileViewer` isn't set.
const FINDER: &str = "com.apple.finder";

type Defaults = Arc<dyn Fn(&[&str]) -> Result<String, String> + Send + Sync>;

/// Who has the role, as the Settings page shows it. Reading and changing it runs
/// `/usr/bin/defaults`, so both happen in the background.
pub struct Viewer {
    /// The bundle id of the Default File Viewer, once it has been read.
    current: Option<String>,
    /// Why it couldn't be read or changed.
    pub problem: Option<String>,
    busy: bool,
    defaults: Defaults,
    news: (Sender<Result<String, String>>, Receiver<Result<String, String>>),
}

impl Default for Viewer {
    fn default() -> Viewer {
        Viewer {
            current: None,
            problem: None,
            busy: false,
            defaults: defaults(),
            news: mpsc::channel(),
        }
    }
}

impl Viewer {
    /// Whether it is Rune Explorer, or else Finder; `None` for another app, or when unknown.
    pub fn is_ours(&self) -> Option<bool> {
        let current = self.current.as_deref()?;
        let ours = current.eq_ignore_ascii_case(BUNDLE_ID);
        (ours || current.eq_ignore_ascii_case(FINDER)).then_some(ours)
    }
}

impl State {
    /// Reads who is the Default File Viewer now.
    pub fn read_viewer(&mut self) {
        self.ask_defaults(None);
    }

    /// Takes the role from Finder (`on`) or gives it back.
    pub fn set_viewer(&mut self, on: bool) {
        self.ask_defaults(Some(on));
    }

    fn ask_defaults(&mut self, change: Option<bool>) {
        if self.viewer.busy {
            return;
        }
        self.viewer.busy = true;
        self.viewer.problem = None;
        let (news, wake) = (self.viewer.news.0.clone(), self.wakers.all());
        let defaults = self.viewer.defaults.clone();
        std::thread::spawn(move || {
            let changed = change.map_or(Ok(()), |on| set_default(&*defaults, on));
            let _ = news.send(changed.and_then(|()| read_default(&*defaults)));
            wake();
        });
    }

    /// Takes in what `defaults` answered; true when it did.
    pub fn poll_viewer(&mut self) -> bool {
        let Ok(answer) = self.viewer.news.1.try_recv() else {
            return false;
        };
        self.viewer.busy = false;
        match answer {
            Ok(id) => self.viewer.current = Some(id),
            Err(why) => self.viewer.problem = Some(why),
        }
        true
    }
}

/// The arguments `set_default` passes to `/usr/bin/defaults`.
fn defaults_args(on: bool) -> Vec<&'static str> {
    if on {
        vec!["write", "-g", "NSFileViewer", "-string", BUNDLE_ID]
    } else {
        vec!["delete", "-g", "NSFileViewer"]
    }
}

/// Makes Rune Explorer the Default File Viewer (`on`) or gives the role back to Finder; never
/// touches `public.folder`.
fn set_default(defaults: &dyn Fn(&[&str]) -> Result<String, String>, on: bool) -> Result<(), String> {
    match defaults(&defaults_args(on)) {
        // Deleting a key that is already absent is the desired state.
        Err(err) if !on && is_missing_key(&err) => Ok(()),
        result => result.map(|_| ()),
    }
}

fn read_default(defaults: &dyn Fn(&[&str]) -> Result<String, String>) -> Result<String, String> {
    match defaults(&["read", "-g", "NSFileViewer"]) {
        Err(err) if is_missing_key(&err) => Ok(FINDER.to_string()),
        result => result,
    }
}

#[cfg(not(test))]
fn defaults() -> Defaults {
    Arc::new(|args| {
        let output = std::process::Command::new("/usr/bin/defaults").args(args).output();
        let output = output.map_err(|err| err.to_string())?;
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
        match (output.status.success(), text(&output.stderr)) {
            (true, _) => Ok(text(&output.stdout)),
            (false, why) if why.is_empty() => Err(format!("defaults exited with {}", output.status)),
            (false, why) => Err(why),
        }
    })
}

/// A value of its own for each test, so that none reaches the Mac's.
#[cfg(test)]
fn defaults() -> Defaults {
    let value = std::sync::Mutex::new(None::<String>);
    Arc::new(move |args| {
        let mut value = value.lock().unwrap();
        match args {
            ["read", "-g", "NSFileViewer"] => value.clone().ok_or("it does not exist".to_string()),
            ["write", "-g", "NSFileViewer", "-string", id] => {
                *value = Some(id.to_string());
                Ok(String::new())
            }
            ["delete", "-g", "NSFileViewer"] => match value.take() {
                Some(_) => Ok(String::new()),
                None => Err("it does not exist".to_string()),
            },
            other => panic!("unexpected: defaults {other:?}"),
        }
    })
}

fn is_missing_key(stderr: &str) -> bool {
    let text = stderr.to_ascii_lowercase();
    text.contains("does not exist")
        || text.contains("could not find key")
        || text.contains("no such key")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn reveal_target_splits_folder_and_name() {
        assert_eq!(
            reveal_target(Path::new("/Users/ana/Notes.txt")),
            (p("/Users/ana"), Some("Notes.txt".into()))
        );
        assert_eq!(
            reveal_target(Path::new("/no/such/folder/file.txt")),
            (p("/no/such/folder"), Some("file.txt".into()))
        );
        assert_eq!(
            reveal_target(Path::new("/Users/ana/Projects/")),
            (p("/Users/ana"), Some("Projects".into()))
        );
    }

    #[test]
    fn reveal_target_folds_dots_and_parents_lexically() {
        assert_eq!(
            reveal_target(Path::new("/Users/ana/./Projects/../Notes.txt")),
            (p("/Users/ana"), Some("Notes.txt".into()))
        );
        assert_eq!(
            reveal_target(Path::new("/Users/ana/Projects/.")),
            (p("/Users/ana"), Some("Projects".into()))
        );
        assert_eq!(
            reveal_target(Path::new("/Users/ana/Projects/..")),
            (p("/Users"), Some("ana".into()))
        );
        assert_eq!(
            reveal_target(Path::new("/tmp/../tmp/a/b")),
            (p("/tmp/a"), Some("b".into()))
        );
        assert_eq!(
            reveal_target(Path::new("/a/b/..")),
            (p("/"), Some("a".into()))
        );
    }

    #[test]
    fn reveal_target_root_has_nothing_selected() {
        assert_eq!(reveal_target(Path::new("/")), (p("/"), None));
        assert_eq!(reveal_target(Path::new("///")), (p("/"), None));
        assert_eq!(reveal_target(Path::new("/..")), (p("/"), None));
        assert_eq!(reveal_target(Path::new("/a/../..")), (p("/"), None));
    }

    #[test]
    fn links_from_the_finder_extension() {
        assert_eq!(
            parse_link("runeexplorer://open?path=/Users/ana/My%20Folder"),
            Some(Request::Open(p("/Users/ana/My Folder")))
        );
        assert_eq!(
            parse_link("runeexplorer://reveal?path=%2Ftmp%2Fa%26b.txt"),
            Some(Request::Reveal(p("/tmp/a&b.txt")))
        );
        assert_eq!(
            parse_link("RuneExplorer://open/?x=1&path=/tmp"),
            Some(Request::Open(p("/tmp")))
        );
        assert_eq!(parse_link("runeexplorer://open?path=relative"), None);
        assert_eq!(parse_link("runeexplorer://delete?path=/tmp"), None);
        assert_eq!(parse_link("https://open?path=/tmp"), None);
        assert_eq!(parse_link("runeexplorer://open"), None);
    }

    #[test]
    fn defaults_args_for_on_and_off() {
        assert_eq!(
            defaults_args(true),
            vec!["write", "-g", "NSFileViewer", "-string", BUNDLE_ID]
        );
        assert_eq!(defaults_args(false), vec!["delete", "-g", "NSFileViewer"]);
        assert_eq!(BUNDLE_ID, "br.com.p4cs.RuneExplorer");
    }

    #[test]
    fn missing_key_errors_are_recognised() {
        assert!(is_missing_key(
            "Domain/default pair of (kCFPreferencesAnyApplication, NSFileViewer) does not exist"
        ));
        assert!(is_missing_key(
            "Could not find key 'NSFileViewer' in domain 'kCFPreferencesAnyApplication'."
        ));
        assert!(!is_missing_key("Defaults have not been changed."));
    }
}
