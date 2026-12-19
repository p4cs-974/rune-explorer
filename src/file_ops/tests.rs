//! The commands end to end in a headless window: keys in, files on disk and text on screen out.
//! Everything happens in a fixture folder under /tmp; what a test puts in the Trash, it takes
//! back out or removes.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rune::{Key, KeyEvent, Mods, Runtime};

use crate::app::{State, test_runtime, wait_loaded};
use crate::ops::Step;

struct Window {
    rt: Runtime<State>,
    root: PathBuf,
}

const CMD: Mods = mods(true, false, false);
const SHIFT: Mods = mods(false, true, false);
const SHIFT_CMD: Mods = mods(true, true, false);
const ALT_CMD: Mods = mods(true, false, true);

const fn mods(cmd: bool, shift: bool, alt: bool) -> Mods {
    Mods { cmd, shift, alt, ctrl: false, logo: false }
}

#[test]
fn batch_rename_shows_every_new_name_and_undoes_as_one() {
    let mut w = Window::new("batch", &["a.txt", "b.txt", "c.md", "new-b.txt"]);
    let others = |w: &Window| (w.read("new-b.txt"), w.read("c.md"));
    w.select(&["a.txt", "b.txt"]);
    w.press(Key::Enter, Mods::default());
    w.rt.frame(1.0 / 60.0);
    let name = |w: &mut Window, text: &str| {
        w.rt.update(|_, tx| tx.focus("batch-pattern", false));
        w.rt.frame(1.0 / 60.0);
        w.cmd('a');
        w.type_text(text);
        w.rt.frame(1.0 / 60.0);
    };
    // A taken name is said before anything happens, and Return does nothing.
    name(&mut w, "new-{name}");
    assert!(w.shows("b.txt  →  new-b.txt  ·  This name is taken."));
    w.press(Key::Enter, Mods::default());
    w.settle();
    assert_eq!(listed(&w.rt.state), ["a.txt", "b.txt", "c.md", "new-b.txt"]);
    // The extension stays though the pattern doesn't mention it.
    name(&mut w, "Photo {n}");
    assert!(w.shows("b.txt  →  Photo 2.txt"));
    w.press(Key::Enter, Mods::default());
    w.settle();
    assert_eq!(
        listed(&w.rt.state),
        ["c.md", "new-b.txt", "Photo 1.txt", "Photo 2.txt"]
    );
    assert_eq!(w.selected(), ["Photo 1.txt", "Photo 2.txt"]);
    assert_eq!(w.read("Photo 2.txt"), "b.txt");
    assert_eq!(others(&w), ("new-b.txt".into(), "c.md".into()));
    w.cmd('z');
    w.settle();
    assert_eq!(
        (w.read("a.txt"), w.read("b.txt")),
        ("a.txt".into(), "b.txt".into())
    );
}

#[test]
fn batch_rename_finds_and_replaces_in_the_name_only() {
    let mut w = Window::new("batch-find", &["txt one.txt", "txt two.txt"]);
    w.select(&["txt one.txt", "txt two.txt"]);
    w.press(Key::Enter, Mods::default());
    w.rt.frame(1.0 / 60.0);
    w.type_text("txt");
    w.press(Key::Tab, Mods::default());
    w.type_text("doc");
    w.press(Key::Enter, Mods::default());
    w.settle();
    assert_eq!(listed(&w.rt.state), ["doc one.txt", "doc two.txt"]);
}

#[test]
fn batch_rename_passes_names_along_and_round() {
    let files = ["1.txt", "2.txt", "3.txt", "a", "b", "x/in", "Case"];
    let mut w = Window::new("batch-ring", &files);
    let to = [
        ("1.txt", "2.txt"),
        ("2.txt", "3.txt"),
        ("3.txt", "4.txt"),
        ("a", "b"),
        ("b", "a"),
        ("x", "y"),
        ("x/in", "out"),
        ("Case", "case"),
    ];
    let changes = to
        .iter()
        .map(|(from, to)| (w.root.join(from), to.to_string()))
        .collect();
    w.rt.update(|s, _| {
        s.ask(crate::ops::Request::BatchRename(changes));
    });
    w.settle();
    assert_eq!(
        listed(&w.rt.state),
        ["y", "2.txt", "3.txt", "4.txt", "a", "b", "case"]
    );
    let read = |w: &Window, names: &[&str]| names.iter().map(|n| w.read(n)).collect::<Vec<_>>();
    let now = read(&w, &["2.txt", "3.txt", "4.txt", "b", "a", "y/out", "case"]);
    assert_eq!(now, ["1.txt", "2.txt", "3.txt", "a", "b", "x/in", "Case"]);
    w.cmd('z');
    w.settle();
    assert_eq!(read(&w, &files), files);
    assert_eq!(listed(&w.rt.state).len(), 7);
}

#[test]
fn batch_rename_waits_for_what_is_inside_and_sees_names_as_the_disk_does() {
    let mut w = Window::new("batch-inside", &["x/a", "x/b", "1", "2"]);
    let ask = |w: &mut Window, to: &[(&str, &str)]| {
        let changes = to.iter().map(|(from, to)| (w.root.join(from), to.to_string())).collect();
        w.rt.update(|s, _| {
            s.ask(crate::ops::Request::BatchRename(changes));
        });
        w.settle();
    };
    ask(&mut w, &[("x", "y"), ("x/a", "b"), ("x/b", "a")]);
    assert_eq!((w.read("y/b"), w.read("y/a")), ("x/a".into(), "x/b".into()));
    for pair in [("ß", "ss"), ("Σ", "ς"), ("é", "E\u{301}")] {
        ask(&mut w, &[("1", pair.0), ("2", pair.1)]);
        assert_eq!((w.read("1"), w.read("2")), ("1".into(), "2".into()));
    }
}

#[test]
fn compress_and_extract_select_what_they_made_and_undo() {
    use crate::actions::Action;
    let mut w = Window::new("zip", &["docs/a.txt", "docs/sub/b.txt", "c.txt"]);
    let run = |w: &mut Window, action: Action| {
        w.rt.update(|s, tx| {
            assert!(action.enabled(s));
            action.run(s, tx);
        });
        w.settle();
    };
    std::os::unix::fs::symlink("a.txt", w.root.join("docs/link")).unwrap();
    w.select(&["docs"]);
    w.rt.update(|s, _| assert!(!Action::Extract.enabled(s)));
    run(&mut w, Action::Compress);
    assert_eq!(w.selected(), ["docs.zip"]);
    assert!(w.shows("Compress left “link” alone: a ZIP can’t hold it."));
    run(&mut w, Action::Extract);
    assert_eq!(w.selected(), ["docs 2"]);
    assert_eq!(w.read("docs 2/sub/b.txt"), "docs/sub/b.txt");
    w.cmd('z');
    w.settle();
    w.cmd('z');
    w.settle();
    assert_eq!(listed(&w.rt.state), ["docs", "c.txt"]);

    // Something that only looks like one says so and leaves nothing.
    fs::write(w.root.join("fake.zip"), "not a zip").unwrap();
    w.rt.update(|s, _| s.pane_mut().refresh());
    w.settle();
    w.select(&["fake.zip"]);
    run(&mut w, Action::Extract);
    assert!(
        w.rt.state
            .win
            .notice
            .as_deref()
            .unwrap()
            .starts_with("Couldn’t extract “fake.zip”")
    );
    assert_eq!(listed(&w.rt.state), ["docs", "c.txt", "fake.zip"]);
}

impl Window {
    /// A window on a fresh folder holding `files` ("sub/" makes a folder).
    fn new(name: &str, files: &[&str]) -> Window {
        let root = PathBuf::from(format!("/tmp/rex-v03-ui-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for file in files {
            let path = root.join(file);
            if file.ends_with('/') {
                fs::create_dir_all(path).unwrap();
            } else {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, file).unwrap();
            }
        }
        let mut rt = test_runtime(root.clone());
        // The process's own clipboard, never the Mac's.
        rt.use_clipboard(&rune::clipboard::memory());
        Window { rt, root }
    }

    fn press(&mut self, key: Key, mods: Mods) {
        self.rt.key(KeyEvent { key, mods });
        self.rt.frame(1.0 / 60.0);
    }

    fn cmd(&mut self, c: char) {
        self.press(Key::Command(c), CMD);
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.press(Key::Text(c.to_string().into()), Mods::default());
        }
    }

    fn frame_until(&mut self, what: &str, done: impl Fn(&State) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(&self.rt.state) {
            assert!(Instant::now() < deadline, "never: {what}; notice {:?}", self.rt.state.win.notice);
            std::thread::sleep(Duration::from_millis(1));
            self.rt.frame(1.0 / 60.0);
        }
        self.rt.frame(1.0 / 60.0);
    }

    /// Frames until no job runs and every Pane shows what is on disk.
    fn settle(&mut self) {
        // A paste or drop reaches the queue a frame or two later.
        for _ in 0..3 {
            self.rt.frame(1.0 / 60.0);
        }
        self.frame_until("idle", |s| !s.ops.is_running() && s.ops.reverts.is_empty());
        let on_disk = |s: &State| {
            let mut names: Vec<String> = fs::read_dir(s.location())
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        self.frame_until("list matches the disk", |s| {
            let mut listed = listed(s);
            listed.sort();
            listed == on_disk(s)
        });
    }

    fn select(&mut self, names: &[&str]) {
        let names = names.iter().map(|n| Box::from(*n)).collect();
        self.rt.update(|s, _| s.pane_mut().listing.select_names(names));
    }

    fn selected(&self) -> Vec<String> {
        let names = self.rt.state.pane().listing.selected_names();
        names.iter().map(|n| n.to_string()).collect()
    }

    fn go(&mut self, folder: &str) {
        let to = self.root.join(folder);
        self.rt.update(|s, tx| s.navigate(to, tx));
        wait_loaded(&mut self.rt);
    }

    fn shows(&self, text: &str) -> bool {
        self.rt
            .elements()
            .iter()
            .any(|e| e.text.as_deref().is_some_and(|t| t.contains(text)))
    }

    fn exists(&self, path: &str) -> bool {
        fs::symlink_metadata(self.root.join(path)).is_ok()
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap()
    }

    /// Removes from the Trash what the Undo History still has there.
    fn empty_own_trash(&self) {
        for step in self.rt.state.ops.history.steps() {
            if let Step::Trashed { in_trash, .. } = step {
                remove(in_trash);
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.empty_own_trash();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn remove(path: &Path) {
    let _ = fs::remove_file(path);
    let _ = fs::remove_dir_all(path);
}

fn listed(s: &State) -> Vec<String> {
    let listing = &s.pane().listing;
    (0..listing.len()).map(|row| listing.get(row).name.to_string()).collect()
}

#[test]
fn copy_and_paste_asks_about_a_clash_and_return_keeps_both() {
    let mut w = Window::new("paste", &["a.txt", "to/a.txt", "to/z.txt"]);
    w.select(&["a.txt"]);
    w.cmd('c');
    w.go("to");
    w.cmd('v');
    w.frame_until("a clash", |s| s.clash().is_some());
    assert!(w.shows("already has an item named “a.txt”"));
    // Nothing behind the dialog hears keys.
    w.select(&["z.txt"]);
    w.press(Key::Backspace, Mods::default());
    w.cmd('w');
    assert!(w.rt.state.clash().is_some());

    w.press(Key::Enter, Mods::default());
    w.settle();
    assert_eq!(w.read("to/a 2.txt"), "a.txt");
    assert_eq!(w.read("to/a.txt"), "to/a.txt");
    assert!(w.exists("to/z.txt"));
    assert_eq!(w.selected(), ["a 2.txt"]);

    w.cmd('z');
    w.settle();
    assert!(!w.exists("to/a 2.txt"));
    w.press(Key::Command('z'), SHIFT_CMD);
    w.settle();
    assert_eq!(w.read("to/a 2.txt"), "a.txt");
}

#[test]
fn clash_letters_and_escape() {
    let mut w = Window::new("letters", &["a.txt", "b.txt", "to/a.txt", "to/b.txt"]);
    w.select(&["a.txt", "b.txt"]);
    w.cmd('c');
    w.go("to");

    // Escape stops the operation and changes nothing.
    w.cmd('v');
    w.frame_until("a clash", |s| s.clash().is_some());
    w.press(Key::Escape, Mods::default());
    w.settle();
    assert_eq!(listed(&w.rt.state), ["a.txt", "b.txt"]);
    assert_eq!(w.read("to/a.txt"), "to/a.txt");

    // A then R: replace both, the old ones to the Trash; undo puts them back.
    w.cmd('v');
    w.frame_until("a clash", |s| s.clash().is_some());
    w.type_text("ar");
    w.settle();
    assert_eq!((w.read("to/a.txt"), w.read("to/b.txt")), ("a.txt".into(), "b.txt".into()));
    w.cmd('z');
    w.settle();
    assert_eq!((w.read("to/a.txt"), w.read("to/b.txt")), ("to/a.txt".into(), "to/b.txt".into()));
}

#[test]
fn cut_and_paste_moves_once() {
    let mut w = Window::new("cut", &["a.txt", "to/"]);
    w.select(&["a.txt"]);
    w.cmd('x');
    assert!(w.rt.state.ops.is_cut(&w.root.clone(), "a.txt"));
    w.go("to");
    w.cmd('v');
    w.settle();
    assert!(!w.exists("a.txt"));
    assert_eq!(w.read("to/a.txt"), "a.txt");
    w.cmd('z');
    w.settle();
    assert!(w.exists("a.txt") && !w.exists("to/a.txt"));
}

#[test]
fn a_paste_says_at_once_that_it_began() {
    let mut w = Window::new("pasting", &["a.txt", "to/"]);
    w.select(&["a.txt"]);
    w.cmd('c');
    w.go("to");
    // The clipboard here answers at the end of the turn, so look within it.
    w.rt.update(|s, tx| {
        s.paste(false, tx);
        assert_eq!(s.win.notice.as_deref(), Some("Pasting…"));
    });
    w.settle();
    assert!(w.exists("to/a.txt"));
    assert_eq!(w.rt.state.win.notice, None, "the operation takes over from the notice");
}

#[test]
fn move_here_moves_what_was_copied() {
    let mut w = Window::new("move-here", &["a.txt", "to/"]);
    w.select(&["a.txt"]);
    w.cmd('c');
    w.go("to");
    w.press(Key::Command('v'), ALT_CMD);
    w.settle();
    assert!(!w.exists("a.txt") && w.exists("to/a.txt"));
}

#[test]
fn backspace_trashes_the_selection_and_undo_brings_it_back() {
    let mut w = Window::new("trash", &["a.txt", "b.txt", "c.txt", "d.txt"]);
    w.select(&["a.txt", "b.txt", "c.txt"]);
    w.press(Key::Backspace, Mods::default());
    // ⌘Z right away waits for the ⌫ to finish.
    w.cmd('z');
    w.settle();
    assert_eq!(listed(&w.rt.state), ["a.txt", "b.txt", "c.txt", "d.txt"]);

    w.select(&["a.txt", "b.txt", "c.txt"]);
    w.press(Key::Backspace, Mods::default());
    w.settle();
    assert_eq!(listed(&w.rt.state), ["d.txt"]);
    // Names that are gone are no longer selected, so a new file can't inherit the selection.
    assert_eq!(w.selected(), ["d.txt"]);
    assert_eq!(w.rt.state.pane().listing.selection_len(), 1);
    fs::write(w.root.join("a.txt"), "new").unwrap();
    w.rt.update(|s, _| s.pane_mut().refresh());
    w.settle();
    assert_eq!(w.selected(), ["d.txt"]);

    // The name is taken now, so undo leaves that one alone and says so.
    w.cmd('z');
    w.settle();
    assert_eq!(w.read("a.txt"), "new");
    assert!(w.exists("b.txt") && w.exists("c.txt"));
    let notice = w.rt.state.win.notice.clone().unwrap_or_default();
    assert!(notice.contains("a.txt") && notice.contains("alone"), "{notice}");
}

#[test]
fn delete_outright_asks_until_told_not_to() {
    let mut w = Window::new("delete", &["a.txt", "b.txt", "c/inside.txt", "d.txt"]);
    w.select(&["a.txt"]);
    w.press(Key::Backspace, CMD);
    assert!(w.shows("Delete “a.txt” immediately?"));
    w.press(Key::Escape, Mods::default());
    assert!(!w.rt.state.prompting());
    assert!(w.exists("a.txt"));

    w.select(&["a.txt", "c"]);
    w.press(Key::Backspace, CMD);
    assert!(w.shows("Delete 2 items immediately?"));
    w.rt.update(|s, _| s.win.confirm.as_mut().unwrap().dont_ask_again = true);
    w.press(Key::Enter, Mods::default());
    w.settle();
    assert_eq!(listed(&w.rt.state), ["b.txt", "d.txt"]);
    assert!(!w.rt.state.prefs.confirm_delete);

    w.select(&["b.txt"]);
    w.press(Key::Backspace, CMD);
    assert!(!w.rt.state.prompting());
    w.settle();
    assert_eq!(listed(&w.rt.state), ["d.txt"]);
    // Nothing to undo: it was outright.
    w.cmd('z');
    w.settle();
    assert_eq!(listed(&w.rt.state), ["d.txt"]);
    assert!(w.shows("Nothing to undo."));

    w.rt.update(|s, _| s.toggle_confirm_delete());
    w.select(&["d.txt"]);
    w.press(Key::Backspace, CMD);
    assert!(w.rt.state.prompting());
}

#[test]
fn rename_in_place_refuses_a_taken_name_and_stays_open() {
    let mut w = Window::new("rename", &["a.txt", "b.txt"]);
    w.select(&["a.txt"]);
    w.press(Key::Enter, Mods::default());
    w.rt.frame(1.0 / 60.0);
    // The stem is selected: typing replaces it and keeps the extension.
    w.type_text("b");
    w.press(Key::Enter, Mods::default());
    w.frame_until("refused", |s| {
        s.win.rename.as_ref().is_some_and(|r| r.refused.is_some())
    });
    assert_eq!((w.read("a.txt"), w.read("b.txt")), ("a.txt".into(), "b.txt".into()));

    w.type_text("c");
    w.press(Key::Enter, Mods::default());
    w.settle();
    assert!(w.rt.state.win.rename.is_none());
    assert_eq!(listed(&w.rt.state), ["b.txt", "bc.txt"]);
    assert_eq!(w.selected(), ["bc.txt"]);
    w.cmd('z');
    w.settle();
    assert_eq!(listed(&w.rt.state), ["a.txt", "b.txt"]);

    // Escape leaves the name as it was; ⌫ in the field edits it and trashes nothing.
    w.select(&["a.txt"]);
    w.press(Key::Enter, Mods::default());
    w.rt.frame(1.0 / 60.0);
    w.press(Key::Backspace, Mods::default());
    w.press(Key::Escape, Mods::default());
    w.settle();
    assert_eq!(listed(&w.rt.state), ["a.txt", "b.txt"]);
}

#[test]
fn return_renames_and_shift_return_opens() {
    let mut w = Window::new("return", &["docs/a.txt"]);
    w.select(&["docs"]);
    w.press(Key::Enter, SHIFT);
    w.settle();
    assert!(w.rt.state.win.rename.is_none());
    assert_eq!(w.rt.state.location(), w.root.join("docs"));

    w.select(&["a.txt"]);
    w.press(Key::Enter, Mods::default());
    assert!(w.rt.state.win.rename.is_some());
    w.press(Key::Escape, Mods::default());

    // Behind an open palette whose field lost focus, neither key reaches the files.
    w.press(Key::Command('k'), CMD);
    w.rt.update(|_, tx| tx.blur());
    w.rt.frame(1.0 / 60.0);
    w.press(Key::Enter, Mods::default());
    w.press(Key::Backspace, Mods::default());
    w.settle();
    assert!(w.rt.state.win.rename.is_none());
    assert!(w.exists("docs/a.txt"));
}

#[test]
fn a_new_folder_opens_its_name_field() {
    let mut w = Window::new("new-folder", &["a.txt"]);
    w.press(Key::Command('n'), SHIFT_CMD);
    w.frame_until("the name field", |s| s.win.rename.is_some());
    w.type_text("docs");
    w.press(Key::Enter, Mods::default());
    w.settle();
    assert!(w.root.join("docs").is_dir());
    w.cmd('z');
    w.settle();
    w.cmd('z');
    w.settle();
    assert_eq!(listed(&w.rt.state), ["a.txt"]);
}

#[test]
fn duplicate_selects_the_copies() {
    let mut w = Window::new("duplicate", &["a.txt", "b/in.txt"]);
    w.select(&["a.txt", "b"]);
    w.cmd('d');
    w.settle();
    assert_eq!(w.selected(), ["b copy", "a copy.txt"]);
    assert_eq!(w.read("b copy/in.txt"), "b/in.txt");
}

#[test]
fn dropped_files_are_copied_to_the_pane_or_the_folder_under_them() {
    let mut w = Window::new("drop", &["here/sub/", "here/x.txt", "elsewhere/a.txt", "elsewhere/b.txt"]);
    w.go("here");
    let file = |w: &Window, name: &str| w.root.join("elsewhere").join(name);
    let center = |w: &Window, text: &str| {
        let elements = w.rt.elements();
        let e = elements.iter().find(|e| e.text.as_deref() == Some(text)).unwrap();
        let [x, y, width, height] = e.rect;
        (x + width / 2.0, y + height / 2.0)
    };
    let on_folder = center(&w, "sub");
    w.rt.drop_files(vec![file(&w, "a.txt")], Some(on_folder));
    w.settle();
    assert!(w.exists("here/sub/a.txt") && w.exists("elsewhere/a.txt"));

    w.rt.drop_files(vec![file(&w, "b.txt")], Some((450.0, 450.0)));
    w.settle();
    assert_eq!(w.read("here/b.txt"), "elsewhere/b.txt");

    // Dropping an item back where it is does nothing.
    w.rt.drop_files(vec![w.root.join("here/x.txt")], Some((450.0, 450.0)));
    w.settle();
    assert_eq!(listed(&w.rt.state), ["sub", "b.txt", "x.txt"]);
}

#[test]
#[ignore = "timing"]
fn batch_rename_of_ten_thousand_numbers() {
    let files: Vec<String> = (0..10_000).map(|n| format!("{n}.txt")).collect();
    let mut w = Window::new("batch-many", &files.iter().map(String::as_str).collect::<Vec<_>>());
    let changes: Vec<_> = (0..10_000)
        .map(|n| (w.root.join(format!("{n}.txt")), format!("{}.txt", n + 1)))
        .collect();
    let at = std::time::Instant::now();
    let problems = crate::ops::names::batch_problems(&changes, |p| p.exists());
    assert!(problems.iter().all(Option::is_none));
    println!("checked in {:?}", at.elapsed());
    w.rt.update(|s, _| {
        s.ask(crate::ops::Request::BatchRename(changes));
    });
    w.settle();
    println!("renamed in {:?}", at.elapsed());
    assert_eq!(w.read("10000.txt"), "9999.txt");
}
