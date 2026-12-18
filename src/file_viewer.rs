//! The Default File Viewer role (ADR 0002): reveal requests that other apps send ("Show in
//! Finder") and the commands that take the role from Finder and give it back.

use std::path::{Path, PathBuf};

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

/// The arguments `set_default` passes to `/usr/bin/defaults`.
fn defaults_args(on: bool) -> Vec<&'static str> {
    if on {
        vec!["write", "-g", "NSFileViewer", "-string", BUNDLE_ID]
    } else {
        vec!["delete", "-g", "NSFileViewer"]
    }
}

/// Makes Rune Explorer the Default File Viewer (`on`) or gives the role back to Finder, off the
/// UI thread (`defaults write -g NSFileViewer -string BUNDLE_ID` / `defaults delete -g
/// NSFileViewer`). `done` runs on that thread with the outcome; never touches `public.folder`.
pub fn set_default(on: bool, done: impl FnOnce(Result<(), String>) + Send + 'static) {
    std::thread::spawn(move || {
        let output = std::process::Command::new("/usr/bin/defaults")
            .args(defaults_args(on))
            .output();
        let result = match output {
            Ok(output) if output.status.success() => Ok(()),
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                // Deleting a key that is already absent is the desired state.
                if !on && is_missing_key(&stderr) {
                    Ok(())
                } else if stderr.is_empty() {
                    Err(format!("defaults exited with {}", output.status))
                } else {
                    Err(stderr)
                }
            }
            Err(err) => Err(err.to_string()),
        };
        done(result);
    });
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
