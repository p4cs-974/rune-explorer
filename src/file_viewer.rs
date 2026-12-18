//! The Default File Viewer role (ADR 0002): reveal requests that other apps send ("Show in
//! Finder") and the commands that take the role from Finder and give it back.

use std::path::{Path, PathBuf};

/// The bundle id the `.app` is signed with and `NSFileViewer` names.
pub const BUNDLE_ID: &str = "br.com.p4cs.RuneExplorer";

/// Where a reveal request for `path` lands: the folder that holds it and the name to select.
/// The root has no parent and reveals as itself with nothing selected. Lexical only: `path`
/// keeps its spelling (a Location goes through symlinks, it is never resolved).
pub fn reveal_target(path: &Path) -> (PathBuf, Option<String>) {
    let _ = path;
    todo!("W5")
}

/// Makes Rune Explorer the Default File Viewer (`on`) or gives the role back to Finder, off the
/// UI thread (`defaults write -g NSFileViewer -string BUNDLE_ID` / `defaults delete -g
/// NSFileViewer`). `done` runs on that thread with the outcome; never touches `public.folder`.
pub fn set_default(on: bool, done: impl FnOnce(Result<(), String>) + Send + 'static) {
    let _ = (on, done);
    todo!("W5")
}
