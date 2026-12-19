//! The search bar (⌘F, ⇧⌘F) at the top of a Pane: the field, Names or Contents, and a line that
//! says what was found and what was left out. What it finds takes the place of the folder's rows
//! (`Pane::run_search`); the list's keys work on it as on files.

use rune::tok::{Theme, radius, type_};
use rune::{El, Key, KeyEvent, Tx, col, row, text, text_input};
use rune_kit_core::{Button, Kit, SegmentedControl};

use crate::app::{State, folder_title};
use crate::pane::{Pane, PaneId, Search};
use crate::search::{MAX_RESULTS, Summary, What};

const FIELD: &str = "search-field";

fn field_key(pane: PaneId) -> String {
    format!("{FIELD}-{pane:?}")
}

/// Whether keys go to a search field now.
pub fn typing(tx: &Tx) -> bool {
    tx.focused().is_some_and(|key| key.starts_with(FIELD))
}

impl State {
    /// ⌘F and ⇧⌘F: opens the search bar in the Focused Pane, or goes back to its field, all of
    /// its text selected.
    pub fn open_search(&mut self, what: What, tx: &mut Tx) {
        let pane = self.pane_mut();
        let (id, list) = (pane.id, pane.list_key());
        if pane.search.is_none() {
            tx.read_scroll_offset(list, move |s: &mut State, pos, _| {
                if let (Some(pane), Some(pos)) = (s.win.tabs.pane_mut(id), pos) {
                    pane.set_folder_scroll(pos.offset[1]);
                }
            });
        }
        self.search_for(what, tx);
        self.check_blood();
        if let Some(search) = &mut self.pane_mut().search {
            search.edit.anchor = 0;
            search.edit.focus = search.edit.text.len();
        }
        tx.focus_when_shown(field_key(id), false);
    }

    /// Names or Contents, for the text already there.
    fn search_for(&mut self, what: What, tx: &mut Tx) {
        let pane = self.pane_mut();
        let changed = pane.search.as_ref().is_none_or(|s| s.what != what);
        pane.open_search(what);
        if changed {
            pane.run_search(tx);
        }
    }

    /// Escape: the folder is back as it was.
    pub fn close_search(&mut self, tx: &mut Tx) {
        if self.pane().search.is_none() {
            return;
        }
        self.pane_mut().close_search(tx);
        self.win.notice = None;
        tx.blur();
        tx.instant();
    }

    /// From the field into the results, where the list's keys take over.
    fn enter_results(&mut self, tx: &mut Tx) {
        let pane = self.pane_mut();
        if pane.listing.selected_row().is_none() {
            pane.listing.select_row(0);
        }
        pane.reveal_selection(tx);
        tx.blur();
    }

    /// The field's own keys, before its text editing sees them.
    fn search_key(&mut self, k: &KeyEvent, tx: &mut Tx) -> bool {
        match k.key {
            Key::Escape => self.close_search(tx),
            Key::Enter if k.mods.shift => self.open_selected(tx),
            Key::Down if k.mods.cmd => self.open_selected(tx),
            Key::Down if k.mods.is_empty() => self.enter_results(tx),
            _ => return false,
        }
        true
    }

    /// ↑ on the first result goes back to the field. True when it did.
    pub fn leave_results(&mut self, tx: &mut Tx) -> bool {
        let pane = self.pane();
        let at_top = pane.search.is_some() && pane.listing.selected_row().is_none_or(|row| row == 0);
        if at_top {
            tx.focus(field_key(pane.id), false);
        }
        at_top
    }

    /// ⌘R: goes to the folder a result is in, with the result selected.
    pub fn show_in_folder(&mut self, tx: &mut Tx) {
        if let Some(item) = self.pane().selected_item() {
            self.reveal(&item, tx);
        }
    }
}

pub fn view(s: &State, pane: &Pane, search: &Search, t: Theme, dark: bool) -> El {
    let id = pane.id;
    let kit = Kit::neutral(dark);
    let placeholder = match search.what {
        What::Names => format!("Names in “{}”", folder_title(pane.location())),
        What::Contents => format!("Text in the files of “{}”", folder_title(pane.location())),
    };
    let field = text_input(&search.edit, type_::BODY.lh(26.0))
        .key(field_key(id))
        .label("Search")
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .h(28.0)
        .px(8.0)
        .radius(radius::SM)
        .fill(t.control_off)
        .color(t.text)
        .placeholder(placeholder, t.text_secondary)
        .on_edit_opt(move |s: &mut State| {
            let search = s.win.tabs.pane_mut(id)?.search.as_mut()?;
            Some(&mut search.edit)
        })
        .on_input_change(move |s: &mut State, tx: &mut Tx| {
            tx.local_only();
            tx.instant();
            if let Some(pane) = s.win.tabs.pane_mut(id) {
                pane.run_search(tx);
            }
        })
        .on_focus_change(move |s: &mut State, focused: bool, tx: &mut Tx| {
            if focused {
                s.focus_pane(id, tx);
            }
        })
        .on_submit(|s: &mut State, tx: &mut Tx| s.enter_results(tx))
        .on_input_key(|s: &mut State, k: &KeyEvent, tx: &mut Tx| s.search_key(k, tx));
    let what = SegmentedControl::new(&["Names", "Contents"], Some(search.what as usize))
        .key(format!("search-what-{id:?}"))
        .label("Search in")
        .width(Some(170.0))
        .on_pick(move |s: &mut State, picked: usize, tx: &mut Tx| {
            s.focus_pane(id, tx);
            let what = [What::Names, What::Contents][picked];
            s.search_for(what, tx);
            tx.focus(field_key(id), false);
        })
        .build(&kit);
    let status = text(status(pane, search))
        .key("search-status")
        .font(type_::BODY)
        .color(t.text_secondary)
        .grow(1.0)
        .min_w(0.0)
        .truncate();
    let hidden = (!s.prefs.show_hidden).then(|| {
        Button::new("Include Hidden Files")
            .on_press(|s: &mut State, tx: &mut Tx| s.toggle_hidden(tx))
            .build(&kit)
            .key("search-hidden")
    });
    let failed = search.summary.as_ref().is_some_and(|found| found.blood_failed.is_some());
    let newer = s.blood.newer == Some(true);
    let settings = (failed || newer).then(|| {
        Button::new(if failed { "Settings…" } else { "Update Blood Tools…" })
            .on_press(|s: &mut State, tx: &mut Tx| s.open_settings(tx))
            .build(&kit)
            .key("search-settings")
    });
    col()
        .key("search")
        .w_full()
        .px(10.0)
        .pt(8.0)
        .pb(6.0)
        .gap(6.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.separator)
        .child(row().w_full().gap(8.0).center_y().child(field).child(what))
        .child(
            row()
                .w_full()
                .h(28.0)
                .pl(8.0)
                .gap(8.0)
                .center_y()
                .child(status)
                .children(settings)
                .children(hidden),
        )
}

/// What was found, then everything that was left out: a search that skips something says so.
fn status(pane: &Pane, search: &Search) -> String {
    let mut parts = Vec::new();
    if pane.is_searching() {
        parts.push("Searching…".to_string());
    } else if pane.results_shown() {
        parts.push(match pane.listing.len() {
            0 => "Nothing found.".to_string(),
            1 => "1 result.".to_string(),
            n => format!("{} results.", grouped(n)),
        });
    } else {
        parts.push(match search.what {
            What::Names => "Searches this folder and everything below it.".to_string(),
            What::Contents => "Searches the text files in this folder and below it.".to_string(),
        });
    }
    if !pane.listing.show_hidden() {
        parts.push("Hidden files are left out.".to_string());
    }
    if let Some(summary) = &search.summary {
        parts.extend(left_out(summary));
    }
    parts.join(" ")
}

fn left_out(summary: &Summary) -> Vec<String> {
    let mut parts = Vec::new();
    if summary.capped {
        parts.push(format!(
            "Stopped at {}: type more to narrow it down.",
            grouped(MAX_RESULTS)
        ));
    }
    match summary.unreadable {
        0 => {}
        1 => parts.push("1 item couldn’t be read.".to_string()),
        n => parts.push(format!("{} items couldn’t be read.", grouped(n))),
    }
    match summary.not_downloaded {
        0 => {}
        1 => parts.push("1 iCloud item isn’t on this Mac.".to_string()),
        n => parts.push(format!("{} iCloud items aren’t on this Mac.", grouped(n))),
    }
    if summary.stopped_early {
        parts.push("The Blood Tools stopped early, so there may be more.".to_string());
    }
    if let Some(why) = &summary.blood_failed {
        parts.push(format!(
            "The built-in search did this, not the Blood Tools. {why}"
        ));
    }
    parts
}

/// `12345` as "12,345".
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{test_runtime, wait_loaded};
    use rune::{Mods, Runtime};
    use std::fs;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    const CMD: Mods = mods(true, false);
    const SHIFT: Mods = mods(false, true);
    const SHIFT_CMD: Mods = mods(true, true);
    const PLAIN: Mods = mods(false, false);

    const fn mods(cmd: bool, shift: bool) -> Mods {
        Mods { cmd, shift, alt: false, ctrl: false, logo: false }
    }

    struct Window {
        rt: Runtime<State>,
        root: PathBuf,
    }

    impl Window {
        fn new(name: &str, files: &[&str]) -> Window {
            let root = PathBuf::from(format!("/tmp/rex-v04-bar-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            for file in files {
                let path = root.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, format!("first\nthe text of {file}\n")).unwrap();
            }
            let mut rt = test_runtime(root.clone());
            rt.use_clipboard(&rune::clipboard::memory());
            Window { rt, root }
        }

        fn press(&mut self, key: Key, mods: Mods) {
            self.rt.key(KeyEvent { key, mods });
            self.rt.frame(1.0 / 60.0);
        }

        fn type_text(&mut self, text: &str) {
            for c in text.chars() {
                self.press(Key::Text(c.to_string().into()), PLAIN);
            }
        }

        fn until(&mut self, what: &str, done: impl Fn(&State) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !done(&self.rt.state) {
                assert!(Instant::now() < deadline, "never: {what}; rows {:?}", self.rows());
                std::thread::sleep(Duration::from_millis(1));
                self.rt.frame(1.0 / 60.0);
            }
            self.rt.frame(1.0 / 60.0);
        }

        fn search(&mut self, text: &str) {
            self.press(Key::Command('f'), CMD);
            self.type_text(text);
            self.until("the search's end", |s| !s.pane().is_searching());
        }

        fn rows(&self) -> Vec<String> {
            let listing = &self.rt.state.pane().listing;
            (0..listing.len()).map(|row| listing.get(row).name.to_string()).collect()
        }

        fn selected(&self) -> Option<&str> {
            self.rt.state.pane().listing.selected()
        }

        fn status(&self) -> String {
            let pane = self.rt.state.pane();
            status(pane, pane.search.as_ref().unwrap())
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    const FILES: &[&str] = &["notes.txt", "b.txt", "src/deep/note.md", "src/other.rs"];

    #[test]
    fn typing_finds_names_below_and_escape_brings_the_folder_back() {
        let mut w = Window::new("names", FILES);
        w.rt.update(|s, _| s.select("b.txt"));
        w.search("NOTE");
        assert_eq!(w.rows(), ["src/deep/note.md", "notes.txt"]);
        assert_eq!(w.selected(), None);
        assert_eq!(w.status(), "2 results. Hidden files are left out.");

        w.press(Key::Escape, PLAIN);
        assert!(w.rt.state.pane().search.is_none());
        assert_eq!(w.rows(), ["src", "b.txt", "notes.txt"]);
        assert_eq!(w.selected(), Some("b.txt"));
        w.press(Key::Down, PLAIN);
        assert_eq!(w.selected(), Some("notes.txt"), "the list has the keys again");
    }

    #[test]
    fn a_cleared_field_shows_the_folder_and_a_changed_one_searches_again() {
        let mut w = Window::new("again", FILES);
        w.search("x");
        assert_eq!(w.rows(), ["b.txt", "notes.txt"]);
        w.press(Key::Backspace, PLAIN);
        assert_eq!(w.rows(), ["src", "b.txt", "notes.txt"]);
        w.type_text("zzz");
        w.until("the search's end", |s| !s.pane().is_searching());
        assert_eq!(w.rows(), [""; 0]);
        assert!(w.status().starts_with("Nothing found."));
    }

    #[test]
    fn keys_meant_for_the_field_never_reach_the_files() {
        let mut w = Window::new("field", FILES);
        w.rt.update(|s, _| s.select("b.txt"));
        w.press(Key::Command('f'), CMD);
        w.press(Key::Backspace, PLAIN);
        w.press(Key::Backspace, CMD);
        w.press(Key::Command('z'), CMD);
        w.type_text("b");
        w.until("the search's end", |s| !s.pane().is_searching());
        w.press(Key::Backspace, PLAIN);
        w.press(Key::Backspace, PLAIN);
        assert!(!w.rt.state.ops.is_running() && !w.rt.state.prompting());
        assert!(w.root.join("b.txt").exists());
    }

    #[test]
    fn return_enters_the_results_and_the_list_keys_work_there() {
        let mut w = Window::new("keys", FILES);
        w.search("note");
        w.press(Key::Enter, PLAIN);
        assert_eq!(w.selected(), Some("src/deep/note.md"));
        assert!(w.rt.state.win.rename.is_none());
        w.type_text("notes");
        assert_eq!(w.selected(), Some("notes.txt"), "type-to-select goes by the item's name");
        w.press(Key::Home, PLAIN);
        w.press(Key::Up, PLAIN);
        w.type_text("s");
        w.until("the search's end", |s| !s.pane().is_searching());
        assert_eq!(w.rows(), ["notes.txt"], "↑ at the top goes back to the field");
    }

    #[test]
    fn renaming_and_trashing_results_updates_them_in_place() {
        let mut w = Window::new("change", FILES);
        w.search("note");
        w.press(Key::Enter, PLAIN);
        w.press(Key::Enter, PLAIN);
        w.type_text("plan");
        w.press(Key::Enter, PLAIN);
        w.until("the new name", |s| s.pane().listing.row_of("src/deep/plan.md").is_some());
        assert!(w.root.join("src/deep/plan.md").exists());
        assert_eq!(w.selected(), Some("src/deep/plan.md"));
        assert!(w.rt.state.win.rename.is_none());
        w.press(Key::Backspace, PLAIN);
        w.until("the row gone", |s| s.pane().listing.len() == 1);
        assert!(!w.root.join("src/deep/plan.md").exists());
        assert_eq!(w.rows(), ["notes.txt"]);
        w.press(Key::Command('z'), CMD);
        w.until("the undo", |s| !s.ops.is_running() && !s.pane().is_searching());
        assert!(w.root.join("src/deep/plan.md").exists());
    }

    #[test]
    fn an_opened_folder_leads_back_to_the_results() {
        let mut w = Window::new("back", &["a/inside/x.txt", "b/inside/y.txt", "c.txt"]);
        w.search("inside");
        w.press(Key::Down, PLAIN);
        w.press(Key::Down, PLAIN);
        assert_eq!(w.selected(), Some("b/inside"));
        w.press(Key::Enter, SHIFT);
        wait_loaded(&mut w.rt);
        assert_eq!(w.rt.state.location(), w.root.join("b/inside"));
        assert_eq!(w.rows(), ["y.txt"]);

        w.press(Key::Command('['), CMD);
        w.until("the results", |s| s.pane().results_shown() && !s.pane().is_searching());
        assert_eq!(w.rows(), ["a/inside", "b/inside"]);
        assert_eq!(w.selected(), Some("b/inside"));

        w.press(Key::Command('r'), CMD);
        wait_loaded(&mut w.rt);
        assert_eq!(w.rt.state.location(), w.root.join("b"));
        assert_eq!(w.selected(), Some("inside"));
    }

    #[test]
    fn contents_show_the_matching_line_and_names_and_contents_switch() {
        let mut w = Window::new("contents", FILES);
        w.press(Key::Command('f'), SHIFT_CMD);
        w.type_text("TEXT of src");
        w.until("the search's end", |s| !s.pane().is_searching());
        assert_eq!(w.rows(), ["src/deep/note.md", "src/other.rs"]);
        let listing = &w.rt.state.pane().listing;
        let found = listing.get(0).found.as_ref().unwrap();
        assert_eq!((found.line, &*found.text), (2, "the text of src/deep/note.md"));
        w.press(Key::Command('f'), CMD);
        w.until("the search's end", |s| !s.pane().is_searching());
        assert_eq!(w.rows(), [""; 0], "the same text, as a name");
    }

    #[test]
    fn showing_hidden_files_searches_them_too() {
        let mut w = Window::new("hidden", &["note.txt", ".cache/note.txt"]);
        w.search("note");
        assert_eq!(w.rows(), ["note.txt"]);
        w.press(Key::Command('.'), SHIFT_CMD);
        w.until("the search's end", |s| !s.pane().is_searching());
        assert_eq!(w.rows(), [".cache/note.txt", "note.txt"]);
        assert_eq!(w.status(), "2 results.");
    }

    #[test]
    fn a_folder_and_a_result_inside_it_are_one_item_to_an_operation() {
        let mut w = Window::new("nested", &["note/note.txt", "b.txt"]);
        w.search("note");
        w.press(Key::Enter, PLAIN);
        w.press(Key::Command('a'), CMD);
        let pane = w.rt.state.pane();
        assert_eq!(pane.listing.selection_len(), 2);
        assert_eq!(pane.selected_items(), [w.root.join("note")]);
    }
}
