//! The path bar: the Location's breadcrumbs, which turn into a text field to type a path into
//! (Go to Folder, ⌘⇧G), and the rule that turns typed text into a place to go.

use std::path::{Component, Path, PathBuf};

use rune::tok::{Theme, radius, type_};
use rune::{El, Key, KeyEvent, TextEdit, Tx, row, text, text_input};

use crate::app::State;
use crate::windows::Overlay;

/// Typed text as a path: trims whitespace and one pair of surrounding quotes, accepts
/// `file://` URLs (percent-decoded), expands `~` and `~/…` with `home`, joins a relative path
/// onto `location`, and folds `.` and `..` lexically (no symlink resolution, so the result is
/// spelled the way the user typed it). Empty input is `location`.
pub fn resolve(input: &str, location: &Path, home: &Path) -> PathBuf {
    let trimmed = input.trim();
    let stripped = strip_quotes(trimmed);
    if stripped.is_empty() {
        return location.to_path_buf();
    }
    let path = if stripped == "~" {
        home.to_path_buf()
    } else if let Some(rest) = stripped.strip_prefix("~/") {
        let mut os = home.as_os_str().to_os_string();
        os.push("/");
        os.push(rest);
        PathBuf::from(os)
    } else if let Some(rest) = stripped.strip_prefix("file://") {
        file_url_path(rest)
    } else {
        let given = PathBuf::from(stripped);
        if given.is_absolute() {
            given
        } else {
            location.join(given)
        }
    };
    fold(&path)
}

fn strip_quotes(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 {
        let (first, last) = (bytes[0], bytes[bytes.len() - 1]);
        if (first == b'\'' || first == b'"') && first == last {
            return &s[1..s.len() - 1];
        }
    }
    s
}

fn file_url_path(rest: &str) -> PathBuf {
    // `file:///a` leaves `/a`; `file://localhost/a` and `file://host/a` drop the authority.
    let path = if rest.starts_with('/') {
        rest
    } else {
        rest.find('/').map_or("/", |i| &rest[i..])
    };
    PathBuf::from(percent_decode(path))
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Folds `.` and `..` without touching the filesystem; `..` at the root stays at the root.
/// `path` is absolute (Locations, $HOME and reveal requests are).
pub fn fold(path: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    out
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
    match std::fs::metadata(&path) {
        Ok(meta) if meta.is_dir() => Target::Folder(path),
        Ok(_) => {
            let folder = path
                .parent()
                .map_or_else(|| PathBuf::from("/"), Path::to_path_buf);
            let name = path
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
            Target::Item { folder, name }
        }
        Err(_) => Target::Missing(path),
    }
}

/// Completes the last component of `text` when exactly one folder in its parent starts with it,
/// appending `/`. Reads the parent directory only when called (on Tab), never per frame.
fn complete(text: &str, location: &Path, home: &Path) -> Option<String> {
    let (dir_part, partial) = match text.rfind('/') {
        Some(i) => (&text[..=i], &text[i + 1..]),
        None => ("", text),
    };
    if partial.is_empty() {
        return None;
    }
    let parent = resolve(dir_part, location, home);
    let mut found: Option<String> = None;
    for entry in std::fs::read_dir(&parent).ok()?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(partial) {
            continue;
        }
        if !std::fs::metadata(entry.path()).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(name.into_owned());
    }
    Some(format!("{dir_part}{}/", found?))
}

/// $HOME, or `/` without one.
pub fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

/// Applies `complete` to the Go to field; true when the text changed.
fn complete_field(s: &mut State) -> bool {
    let Some(done) = ({
        let Overlay::GoTo(edit) = &s.win.overlay else {
            return false;
        };
        complete(&edit.text, s.location(), &home())
    }) else {
        return false;
    };
    if let Overlay::GoTo(edit) = &mut s.win.overlay {
        edit.replace_text_recorded(done);
    }
    true
}

/// The middle of the titlebar: clickable breadcrumbs for `s.location()`, or, while
/// `s.win.overlay` is `Overlay::GoTo`, the focused single-line field keyed `"path-field"`.
pub fn view(s: &State, t: Theme) -> El {
    if let Overlay::GoTo(edit) = &s.win.overlay {
        return goto_field(edit, t);
    }
    let full = s.location().to_string_lossy().into_owned();
    let parts = crumbs_of(s.location());
    let last_index = parts.len().saturating_sub(1);
    let mut crumbs = row()
        .key("breadcrumbs")
        .grow(1.0)
        .min_w(0.0)
        .clip_x()
        .gap(2.0)
        .center_y()
        .help(full.clone())
        .label(full.clone())
        .on_press(|s: &mut State, tx: &mut Tx| s.start_go_to(tx));
    for (i, (path, label)) in parts.into_iter().enumerate() {
        if i > 0 {
            crumbs = crumbs.child(text("/").font(type_::BODY).color(t.text_secondary));
        }
        let last = i == last_index;
        // Too long for the bar: the folders above give up width (long names most), each down to
        // an ellipsis, so the current folder keeps its name.
        let mut crumb = row()
            .key(format!("crumb-{i}"))
            .shrink_by(if last { 0.0 } else { 1.0 })
            .min_w(28.0)
            .h(24.0)
            .px(5.0)
            .center_y()
            .radius(radius::SM)
            .hover(t.hover)
            .help(full.clone())
            .on_press(move |s: &mut State, tx: &mut Tx| s.navigate(path.clone(), tx))
            .child(
                text(label)
                    .font(if last { type_::TITLE } else { type_::BODY })
                    .color(if last { t.text } else { t.text_secondary })
                    .shrink()
                    .truncate(),
            );
        if last {
            crumb = crumb.on_double_press(|s: &mut State, tx: &mut Tx| s.start_go_to(tx));
        }
        crumbs = crumbs.child(crumb);
    }
    crumbs
}

fn goto_field(edit: &TextEdit, t: Theme) -> El {
    text_input(edit, type_::BODY.lh(26.0))
        .key("path-field")
        .label("Go to Folder")
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .h(26.0)
        .px(8.0)
        .radius(radius::SM)
        .fill(t.control_off)
        .color(t.text)
        .placeholder("Go to Folder", t.text_secondary)
        .on_edit_opt(|s: &mut State| match &mut s.win.overlay {
            Overlay::GoTo(edit) => Some(edit),
            _ => None,
        })
        .on_submit(|s: &mut State, tx: &mut Tx| {
            let text = match &s.win.overlay {
                Overlay::GoTo(edit) => edit.text.clone(),
                _ => return,
            };
            s.go_to(&text, tx);
        })
        .on_input_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| match ev.key {
            Key::Escape => {
                s.close_overlay(tx);
                true
            }
            Key::Tab => complete_field(s),
            _ => false,
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use rune::{Mods, Runtime};

    use crate::app::test_runtime;
    use crate::listing::LoadState;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rune_explorer_path_bar_{name}_{}_{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn wait_done(rt: &mut Runtime<State>) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !matches!(rt.state.pane().listing.load_state(), LoadState::Done) {
            assert!(Instant::now() < deadline, "listing never finished loading");
            std::thread::sleep(Duration::from_millis(1));
            rt.frame(1.0 / 60.0);
        }
        rt.frame(1.0 / 60.0);
    }

    #[test]
    fn resolve_handles_quotes_urls_tilde_relative_and_dot_dots() {
        let location = Path::new("/a/b");
        let home = Path::new("/Users/x");
        let r = |input: &str| resolve(input, location, home);

        assert_eq!(r("~"), PathBuf::from("/Users/x"));
        assert_eq!(r("~/Downloads"), PathBuf::from("/Users/x/Downloads"));
        assert_eq!(r("  '/tmp/a b'  "), PathBuf::from("/tmp/a b"));
        assert_eq!(r("\"/tmp/a b\""), PathBuf::from("/tmp/a b"));
        assert_eq!(
            r("file:///Users/x/My%20Docs"),
            PathBuf::from("/Users/x/My Docs")
        );
        assert_eq!(
            r("file://localhost/Users/x/My%20Docs"),
            PathBuf::from("/Users/x/My Docs")
        );
        assert_eq!(r("../sibling"), PathBuf::from("/a/sibling"));
        assert_eq!(r("./c/../d"), PathBuf::from("/a/b/d"));
        assert_eq!(r("/"), PathBuf::from("/"));
        assert_eq!(r(""), PathBuf::from("/a/b"));
        assert_eq!(r("   "), PathBuf::from("/a/b"));
        assert_eq!(r("foo/"), PathBuf::from("/a/b/foo"));
        assert_eq!(r("/a/b/../../.."), PathBuf::from("/"));
        assert_eq!(r("~bob/x"), PathBuf::from("/a/b/~bob/x"));
    }

    #[test]
    fn classify_follows_symlinks_but_keeps_the_given_spelling() {
        let root = temp_dir("classify");
        let dir = root.join("dir");
        fs::create_dir_all(&dir).unwrap();
        let file = root.join("note.txt");
        fs::write(&file, b"x").unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();

        assert_eq!(classify(dir.clone()), Target::Folder(dir));
        assert_eq!(classify(link.clone()), Target::Folder(link));
        assert_eq!(
            classify(file.clone()),
            Target::Item {
                folder: root.clone(),
                name: "note.txt".to_string()
            }
        );
        let missing = root.join("nope");
        assert_eq!(classify(missing.clone()), Target::Missing(missing));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn completion_matches_a_unique_folder_in_the_parent() {
        let root = temp_dir("complete");
        let location = root.join("elsewhere");
        fs::create_dir_all(&location).unwrap();
        fs::create_dir_all(root.join("Documents")).unwrap();
        fs::create_dir_all(root.join("Downloads")).unwrap();
        fs::write(root.join("Doc.txt"), b"x").unwrap();
        let home = root.clone();

        assert_eq!(
            complete(root.join("Doc").to_str().unwrap(), &location, &home),
            Some(format!("{}/Documents/", root.display()))
        );
        assert_eq!(
            complete("Doc", &root, &home),
            Some("Documents/".to_string())
        );
        assert_eq!(
            complete("Down", &root, &home),
            Some("Downloads/".to_string())
        );
        assert_eq!(
            complete("~/Doc", &location, &home),
            Some("~/Documents/".to_string())
        );
        assert_eq!(complete("Do", &root, &home), None);
        assert_eq!(complete("Zzz", &root, &home), None);
        assert_eq!(
            complete(&format!("{}/", root.display()), &root, &home),
            None
        );

        fs::remove_dir_all(&root).unwrap();
    }

    /// A crumb click navigates; it must not also reach the bar's own press (Go to Folder).
    #[test]
    fn clicking_a_crumb_navigates_without_opening_the_field() {
        let root = temp_dir("crumb");
        fs::create_dir_all(root.join("sub")).unwrap();
        let mut rt = test_runtime(root.join("sub"));
        let crumbs = crumbs_of(&root.join("sub")).len();
        let (x, y) = rt
            .find(&format!("crumb-{}", crumbs - 2))
            .expect("parent crumb");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        wait_done(&mut rt);
        assert_eq!(rt.state.location(), root);
        assert!(matches!(rt.state.win.overlay, Overlay::None));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn go_to_overlay_navigates_to_folders_and_selects_files() {
        let root = temp_dir("headless");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let file = sub.join("target.txt");
        fs::write(&file, b"hello").unwrap();

        let mut rt = test_runtime(root.clone());
        rt.update(|s, tx| s.start_go_to(tx));
        rt.frame(1.0 / 60.0);
        assert!(matches!(rt.state.win.overlay, Overlay::GoTo(_)));
        assert!(rt.find("path-field").is_some());

        rt.update(|s, tx| s.go_to("sub", tx));
        wait_done(&mut rt);
        assert_eq!(rt.state.pane().history.current(), sub);
        assert!(matches!(rt.state.win.overlay, Overlay::None));

        rt.update(|s, tx| s.go_to(file.to_str().unwrap(), tx));
        wait_done(&mut rt);
        assert_eq!(rt.state.pane().history.current(), sub);
        assert!(matches!(rt.state.win.overlay, Overlay::None));
        assert_eq!(rt.state.pane().listing.selected(), Some("target.txt"));
        assert_eq!(rt.state.pane().listing.selected_row(), Some(0));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn go_to_field_submits_tab_completes_and_escape_closes() {
        let root = temp_dir("field");
        let docs = root.join("Documents");
        fs::create_dir_all(&docs).unwrap();

        let mut rt = test_runtime(root.clone());
        rt.update(|s, tx| s.start_go_to(tx));
        rt.frame(1.0 / 60.0);

        let typed = root.join("Doc").to_string_lossy().into_owned();
        rt.update(|s, _| {
            if let Overlay::GoTo(edit) = &mut s.win.overlay {
                edit.replace_text(typed);
            }
        });
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        let text = match &rt.state.win.overlay {
            Overlay::GoTo(edit) => edit.text.clone(),
            Overlay::None => panic!("go-to field closed on Tab"),
            _ => panic!("unexpected overlay"),
        };
        assert_eq!(text, format!("{}/Documents/", root.display()));

        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(matches!(rt.state.win.overlay, Overlay::None));

        rt.update(|s, tx| s.start_go_to(tx));
        rt.frame(1.0 / 60.0);
        let target = docs.to_string_lossy().into_owned();
        rt.update(|s, _| {
            if let Overlay::GoTo(edit) = &mut s.win.overlay {
                edit.replace_text(target);
            }
        });
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        wait_done(&mut rt);
        assert_eq!(rt.state.pane().history.current(), docs);
        assert!(matches!(rt.state.win.overlay, Overlay::None));

        fs::remove_dir_all(&root).unwrap();
    }
}
