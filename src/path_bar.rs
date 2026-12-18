//! The path bar: the Location's breadcrumbs, which turn into a text field to type a path into
//! (Go to Folder, ⌘⇧G), and the rule that turns typed text into a place to go.

use std::path::{Component, Path, PathBuf};

use rune::tok::{Theme, radius, type_};
use rune::{El, Tx, row, text};

use crate::app::State;

/// Typed text as a path: trims whitespace and one pair of surrounding quotes, accepts
/// `file://` URLs (percent-decoded), expands `~` and `~/…` with `home`, joins a relative path
/// onto `location`, and folds `.` and `..` lexically (no symlink resolution, so the result is
/// spelled the way the user typed it). Empty input is `location`.
pub fn resolve(input: &str, location: &Path, home: &Path) -> PathBuf {
    let _ = (input, location, home);
    todo!("W4")
}

/// What a resolved path is on disk (one `metadata` call, only when the user submits).
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    /// A folder, or a symlink to one: go there.
    Folder(PathBuf),
    /// Anything else that exists: go to its folder and select it.
    Item { folder: PathBuf, name: String },
    /// Nothing there.
    Missing(PathBuf),
}

pub fn classify(path: PathBuf) -> Target {
    let _ = path;
    todo!("W4")
}

/// The middle of the titlebar: clickable breadcrumbs for `s.location()`, or, while
/// `s.overlay` is `Overlay::GoTo`, the focused single-line field keyed `"path-field"`.
pub fn view(s: &State, t: Theme) -> El {
    // W4: the Go to Folder field while `s.overlay` is `Overlay::GoTo`.
    let parts = crumbs_of(s.location());
    let last_index = parts.len().saturating_sub(1);
    let mut crumbs = row().key("breadcrumbs").gap(2.0).center_y().min_w(0.0);
    for (i, (path, label)) in parts.into_iter().enumerate() {
        if i > 0 {
            crumbs = crumbs.child(text("/").font(type_::BODY).color(t.text_secondary));
        }
        let last = i == last_index;
        crumbs = crumbs.child(
            row()
                .key(format!("crumb-{i}"))
                .h(24.0)
                .px(5.0)
                .center_y()
                .radius(radius::SM)
                .hover(t.hover)
                .on_press(move |s: &mut State, tx: &mut Tx| s.navigate(path.clone(), tx))
                .child(
                    text(label)
                        .font(if last { type_::TITLE } else { type_::BODY })
                        .color(if last { t.text } else { t.text_secondary })
                        .truncate(),
                ),
        );
    }
    crumbs
}

/// Each prefix of `path` with its label; the root is "Macintosh HD".
fn crumbs_of(path: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for component in path.components() {
        match component {
            Component::RootDir => out.push((PathBuf::from("/"), "Macintosh HD".to_string())),
            Component::Normal(part) => {
                let mut prefix = out.last().map(|(p, _)| p.clone()).unwrap_or_default();
                prefix.push(part);
                out.push((prefix, part.to_string_lossy().into_owned()));
            }
            _ => {}
        }
    }
    if out.is_empty() {
        out.push((PathBuf::from("/"), "Macintosh HD".to_string()));
    }
    out
}
