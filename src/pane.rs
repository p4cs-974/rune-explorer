//! A Pane: one folder listing with its own Location, back/forward history and reader.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rune::{Key, KeyEvent, Tx, Waker};

use crate::format::Today;
use crate::fs_reader::{Reader, Update};
use crate::history::History;
use crate::listing::{Listing, LoadState};
use crate::settings::Saved;

/// Names one Pane for the process's life; element keys and click handlers carry it, so a
/// handler reaches its own Pane however Tabs and Splits move around.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PaneId(u64);

impl PaneId {
    fn next() -> PaneId {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        PaneId(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

pub struct Pane {
    pub id: PaneId,
    pub history: History,
    pub listing: Listing,
    pub today: Today,
    reader: Reader,
    /// Private listing filled by a refresh read; swapped in when the read finishes.
    refresh: Option<Listing>,
    /// Names to select (those that exist) on the next refresh swap.
    select_after_refresh: Option<Vec<Box<str>>>,
    typeahead: String,
    typeahead_at: f64,
}

/// What one `Pane::poll` did: whether anything visible changed, and whether entries are left.
pub struct Polled {
    pub changed: bool,
    pub more: bool,
}

impl Pane {
    /// A Pane at `path`, not yet reading (`start_load` or `load` starts it).
    pub fn new(path: PathBuf, prefs: &Saved, wake: Waker) -> Pane {
        Pane {
            id: PaneId::next(),
            history: History::new(path),
            listing: Listing::new(prefs.show_hidden, prefs.sort),
            today: Today::now(),
            reader: Reader::new(wake),
            refresh: None,
            select_after_refresh: None,
            typeahead: String::new(),
            typeahead_at: 0.0,
        }
    }

    /// The folder this Pane shows, spelled the way the user got there.
    pub fn location(&self) -> &Path {
        self.history.current()
    }

    /// Key of this Pane's panel (unique in the window).
    pub fn panel_key(&self) -> String {
        format!("pane-{}", self.id.0)
    }

    /// Key of this Pane's scrolling list (unique in the window).
    pub fn list_key(&self) -> String {
        format!("list-{}", self.id.0)
    }

    pub fn navigate(&mut self, to: PathBuf, tx: &mut Tx) {
        self.history.go(to);
        self.load(tx);
    }

    pub fn back(&mut self, tx: &mut Tx) {
        if self.history.back() {
            self.load(tx);
        }
    }

    pub fn forward(&mut self, tx: &mut Tx) {
        if self.history.forward() {
            self.load(tx);
        }
    }

    pub fn parent(&mut self, tx: &mut Tx) {
        let current = self.location().to_path_buf();
        let Some(parent) = current.parent().map(Path::to_path_buf) else {
            return;
        };
        let came_from = current
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        self.navigate(parent, tx);
        if let Some(name) = came_from {
            self.listing.select_name(Some(name.into_boxed_str()));
        }
    }

    /// Opens a folder (or a symlink to one) in place; anything else goes to its default app.
    pub fn open(&mut self, name: &str, tx: &mut Tx) {
        let Some(row) = self.listing.row_of(name) else {
            return;
        };
        let path = self.location().join(name);
        if self.listing.get(row).kind.is_folder() {
            self.navigate(path, tx);
        } else {
            let _ = tx.open_path(path);
        }
    }

    pub fn open_selected(&mut self, tx: &mut Tx) {
        if let Some(name) = self.listing.selected().map(str::to_owned) {
            self.open(&name, tx);
        }
    }

    pub fn select(&mut self, name: &str) {
        self.listing.select_name(Some(name.into()));
    }

    /// The selected item's path, if an item is selected.
    pub fn selected_item(&self) -> Option<PathBuf> {
        self.listing.selected().map(|name| self.location().join(name))
    }

    /// Every selected item's path, in display order.
    pub fn selected_items(&self) -> Vec<PathBuf> {
        let location = self.location();
        self.listing
            .selected_names()
            .into_iter()
            .map(|name| location.join(&*name))
            .collect()
    }

    pub fn reveal_selection(&self, tx: &mut Tx) {
        if let Some(name) = self.listing.selected() {
            tx.scroll_into_view_in(self.list_key(), name);
        }
    }

    /// Re-reads the Location while the current listing stays on screen; `poll`
    /// swaps the new listing in when the read finishes.
    pub fn refresh(&mut self) {
        let show_hidden = self.listing.show_hidden();
        let sort = self.listing.sort();
        let path = self.location().to_path_buf();
        if self.refresh.is_none() && matches!(self.listing.load_state(), LoadState::Loading) {
            // Restart a streaming first load into a fresh listing, carrying the
            // selection by name; the result must be read after this request.
            let mut fresh = Listing::new(show_hidden, sort);
            self.listing.transfer_selection(&mut fresh);
            self.listing = fresh;
            self.reader.read(path);
            return;
        }
        // Start (or restart) a hidden refresh read. A fresh private listing and
        // a new reader generation discard everything read before this request.
        self.refresh = Some(Listing::new(show_hidden, sort));
        self.reader.read(path);
    }

    /// Makes the next refresh swap select these names (those that exist) and
    /// reveal the cursor.
    pub fn select_after_refresh(&mut self, names: Vec<Box<str>>) {
        self.select_after_refresh = Some(names);
    }

    /// Starts reading the Location into a fresh listing (keeping hidden files and sort).
    pub fn start_load(&mut self) {
        self.refresh = None;
        self.select_after_refresh = None;
        self.listing = Listing::new(self.listing.show_hidden(), self.listing.sort());
        self.today = Today::now();
        self.typeahead.clear();
        self.reader.read(self.location().to_path_buf());
    }

    pub fn load(&mut self, tx: &mut Tx) {
        self.start_load();
        tx.instant();
        tx.scroll_to_y(self.list_key(), 0.0);
    }

    /// Drains queued reader updates, at most about `budget` entries.
    pub fn poll(&mut self, budget: usize, tx: &mut Tx) -> Polled {
        let mut changed = false;
        let mut got_entries = false;
        let mut drained = 0usize;
        let mut more = false;
        while let Some(update) = self.reader.try_recv() {
            match update {
                Update::Entries(batch) => {
                    drained += batch.len();
                    if let Some(refresh) = self.refresh.as_mut() {
                        refresh.push(batch);
                    } else {
                        self.listing.push(batch);
                        got_entries = true;
                        changed = true;
                    }
                    if drained >= budget {
                        more = true;
                        break;
                    }
                }
                Update::Done => {
                    if let Some(mut refresh) = self.refresh.take() {
                        refresh.finish();
                        let select = self.select_after_refresh.take();
                        let reveal = select.is_some();
                        self.listing.swap_in(refresh, select);
                        changed = true;
                        if reveal {
                            self.reveal_selection(tx);
                        }
                    } else if matches!(self.listing.load_state(), LoadState::Loading) {
                        self.listing.finish();
                        changed = true;
                    }
                }
                Update::Failed(err) => {
                    if self.refresh.take().is_some() {
                        if folder_gone(&err) {
                            let mut failed =
                                Listing::new(self.listing.show_hidden(), self.listing.sort());
                            failed.fail(err);
                            self.listing = failed;
                            changed = true;
                        }
                    } else {
                        self.listing.fail(err);
                        changed = true;
                    }
                }
            }
        }
        if got_entries {
            self.reveal_selection(tx);
        }
        Polled { changed, more }
    }

    /// The list's own keys: arrows, Home/End and type-to-select. True when handled.
    pub fn key(&mut self, k: &KeyEvent, tx: &mut Tx) -> bool {
        match &k.key {
            Key::Up if k.mods.shift => self.listing.extend_selection(-1),
            Key::Down if k.mods.shift => self.listing.extend_selection(1),
            Key::Home if k.mods.shift => self.listing.extend_to_row(0),
            Key::End if k.mods.shift => self.listing.extend_to_row(
                self.listing.len().saturating_sub(1),
            ),
            Key::Up => self.listing.move_selection(-1),
            Key::Down => self.listing.move_selection(1),
            Key::Home => self.listing.select_row(0),
            Key::End => self
                .listing
                .select_row(self.listing.len().saturating_sub(1)),
            Key::Text(text) if text.as_str() != " " => {
                let now = tx.clock();
                if now - self.typeahead_at > 1.0 {
                    self.typeahead.clear();
                }
                self.typeahead.push_str(text);
                self.typeahead_at = now;
                match self.listing.find_prefix(&self.typeahead) {
                    Some(row) => self.listing.select_row(row),
                    None => return true,
                }
            }
            _ => return false,
        }
        self.reveal_selection(tx);
        true
    }
}

/// Whether a directory read error means the folder itself is gone (as opposed
/// to an existing folder that couldn't be read this time).
fn folder_gone(err: &str) -> bool {
    err.contains("No such file or directory")
        || err.contains("Not a directory")
        || err.contains("os error 2)")
        || err.contains("os error 20)")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{State, test_runtime, wait_loaded};
    use crate::listing::LoadState;
    use rune::{Key, KeyEvent, Mods};
    use std::fs;
    use std::time::{Duration, Instant};

    fn fixture(name: &str) -> PathBuf {
        let dir = PathBuf::from(format!("/tmp/rex-v03-pane-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(rt: &rune::Runtime<State>) -> Vec<String> {
        let listing = &rt.state.pane().listing;
        (0..listing.len())
            .map(|row| listing.get(row).name.to_string())
            .collect()
    }

    fn frame_until(
        rt: &mut rune::Runtime<State>,
        mut done: impl FnMut(&State) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(&rt.state) {
            assert!(Instant::now() < deadline, "timed out waiting for refresh");
            std::thread::sleep(Duration::from_millis(1));
            rt.frame(1.0 / 60.0);
        }
        rt.frame(1.0 / 60.0);
    }

    #[test]
    fn refresh_adds_a_file_and_keeps_selection() {
        let dir = fixture("added");
        fs::write(dir.join("a.txt"), b"a").unwrap();
        fs::write(dir.join("b.txt"), b"b").unwrap();
        let mut rt = test_runtime(dir.clone());
        assert_eq!(names(&rt), ["a.txt", "b.txt"]);
        rt.update(|s, _| s.select("b.txt"));
        assert_eq!(rt.state.pane().listing.selected(), Some("b.txt"));

        fs::write(dir.join("c.txt"), b"c").unwrap();
        rt.update(|s, _| s.pane_mut().refresh());
        // The old listing stays on screen until the read finishes.
        assert_eq!(rt.state.pane().listing.len(), 2);
        assert_eq!(rt.state.pane().listing.load_state(), &LoadState::Done);

        frame_until(&mut rt, |s| s.pane().listing.len() == 3);
        assert_eq!(names(&rt), ["a.txt", "b.txt", "c.txt"]);
        let listing = &rt.state.pane().listing;
        assert_eq!(listing.selected(), Some("b.txt"));
        assert_eq!(listing.selected_row(), Some(1));
        assert_eq!(
            listing.selected_names(),
            vec![Box::<str>::from("b.txt")]
        );
        assert_eq!(listing.selection_len(), 1);
        assert_eq!(listing.load_state(), &LoadState::Done);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refresh_removed_selected_file_moves_cursor_to_old_row() {
        let dir = fixture("removed");
        for name in ["a.txt", "b.txt", "c.txt"] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        let mut rt = test_runtime(dir.clone());
        rt.update(|s, _| s.select("b.txt"));
        assert_eq!(rt.state.pane().listing.selected_row(), Some(1));

        fs::remove_file(dir.join("b.txt")).unwrap();
        rt.update(|s, _| s.pane_mut().refresh());
        frame_until(&mut rt, |s| s.pane().listing.len() == 2);

        assert_eq!(names(&rt), ["a.txt", "c.txt"]);
        let listing = &rt.state.pane().listing;
        // Row 1 now holds c.txt; nothing else was selected, so it becomes selected.
        assert_eq!(listing.selected(), Some("c.txt"));
        assert_eq!(listing.selected_row(), Some(1));
        assert_eq!(
            listing.selected_names(),
            vec![Box::<str>::from("c.txt")]
        );
        assert_eq!(listing.selection_len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn navigate_during_refresh_drops_the_refresh() {
        let root = fixture("navigate");
        let left = root.join("left");
        let right = root.join("right");
        fs::create_dir_all(&left).unwrap();
        fs::create_dir_all(&right).unwrap();
        fs::write(left.join("left.txt"), b"l").unwrap();
        fs::write(right.join("right.txt"), b"r").unwrap();

        let mut rt = test_runtime(left.clone());
        rt.update(|s, tx| {
            s.pane_mut().refresh();
            s.navigate(right.clone(), tx);
        });
        wait_loaded(&mut rt);
        assert_eq!(rt.state.location(), right.as_path());
        assert_eq!(names(&rt), ["right.txt"]);

        // Any stale refresh updates must not swap the old folder back in.
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(1));
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.location(), right.as_path());
        assert_eq!(names(&rt), ["right.txt"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn select_after_refresh_selects_existing_names_and_reveals_cursor() {
        let dir = fixture("select-after");
        for name in ["a.txt", "b.txt", "c.txt"] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        let mut rt = test_runtime(dir.clone());
        rt.update(|s, _| s.select("a.txt"));
        fs::write(dir.join("d.txt"), b"d").unwrap();
        rt.update(|s, _| {
            s.pane_mut().refresh();
            s.pane_mut()
                .select_after_refresh(vec!["missing".into(), "d.txt".into(), "c.txt".into()]);
        });
        frame_until(&mut rt, |s| s.pane().listing.len() == 4);

        let listing = &rt.state.pane().listing;
        assert_eq!(listing.selected(), Some("d.txt"));
        assert_eq!(listing.selected_row(), Some(3));
        assert_eq!(listing.selection_len(), 2);
        assert_eq!(
            listing.selected_names(),
            vec![Box::<str>::from("c.txt"), Box::<str>::from("d.txt")]
        );
        assert_eq!(
            rt.state.pane().selected_items(),
            vec![dir.join("c.txt"), dir.join("d.txt")]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refresh_during_first_load_restarts_streaming_load() {
        let dir = fixture("first-load");
        fs::write(dir.join("a.txt"), b"a").unwrap();
        fs::write(dir.join("b.txt"), b"b").unwrap();
        let mut rt = test_runtime(dir.clone());
        rt.update(|s, _| {
            let pane = s.pane_mut();
            pane.start_load();
            pane.listing.select_name(Some("b.txt".into()));
            pane.refresh();
        });
        assert_eq!(rt.state.pane().listing.load_state(), &LoadState::Loading);
        assert_eq!(rt.state.pane().listing.len(), 0);
        wait_loaded(&mut rt);
        assert_eq!(names(&rt), ["a.txt", "b.txt"]);
        assert_eq!(rt.state.pane().listing.selected(), Some("b.txt"));
        assert_eq!(rt.state.pane().listing.load_state(), &LoadState::Done);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refresh_of_a_gone_folder_shows_failure() {
        let dir = fixture("gone");
        fs::write(dir.join("a.txt"), b"a").unwrap();
        let mut rt = test_runtime(dir.clone());
        fs::remove_dir_all(&dir).unwrap();
        rt.update(|s, _| s.pane_mut().refresh());
        frame_until(&mut rt, |s| {
            matches!(s.pane().listing.load_state(), LoadState::Failed(_))
        });
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_applies_settings_changed_while_pending() {
        let dir = fixture("settings");
        fs::write(dir.join("a.txt"), b"a").unwrap();
        fs::write(dir.join(".hidden"), b"h").unwrap();
        let mut rt = test_runtime(dir.clone());
        assert_eq!(names(&rt), ["a.txt"]);
        rt.update(|s, _| {
            let pane = s.pane_mut();
            pane.refresh();
            pane.listing.set_show_hidden(true);
        });
        frame_until(&mut rt, |s| s.pane().listing.len() == 2);
        assert!(rt.state.pane().listing.show_hidden());
        assert_eq!(names(&rt), [".hidden", "a.txt"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refresh_with_all_selected_files_removed_selects_new_cursor() {
        let dir = fixture("all-removed");
        for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        let mut rt = test_runtime(dir.clone());
        rt.update(|s, _| {
            s.pane_mut()
                .listing
                .select_names(vec!["b.txt".into(), "c.txt".into()]);
        });
        assert_eq!(rt.state.pane().listing.selected(), Some("b.txt"));
        assert_eq!(rt.state.pane().listing.selected_row(), Some(1));
        fs::remove_file(dir.join("b.txt")).unwrap();
        fs::remove_file(dir.join("c.txt")).unwrap();
        rt.update(|s, _| s.pane_mut().refresh());
        frame_until(&mut rt, |s| s.pane().listing.len() == 2);

        let listing = &rt.state.pane().listing;
        assert_eq!(names(&rt), ["a.txt", "d.txt"]);
        assert_eq!(listing.selected(), Some("d.txt"));
        assert_eq!(listing.selected_row(), Some(1));
        assert_eq!(
            listing.selected_names(),
            vec![Box::<str>::from("d.txt")]
        );
        assert_eq!(listing.selection_len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn second_refresh_restarts_the_read() {
        let dir = fixture("double-refresh");
        fs::write(dir.join("a.txt"), b"a").unwrap();
        let mut rt = test_runtime(dir.clone());
        rt.update(|s, _| s.pane_mut().refresh());
        fs::write(dir.join("b.txt"), b"b").unwrap();
        rt.update(|s, _| s.pane_mut().refresh());
        frame_until(&mut rt, |s| s.pane().listing.len() == 2);
        assert_eq!(names(&rt), ["a.txt", "b.txt"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shift_arrows_extend_and_uppercase_letters_type_to_select() {
        let dir = fixture("keys");
        for name in ["alpha.txt", "bravo.txt", "charlie.txt", "delta.txt"] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        let mut rt = test_runtime(dir.clone());
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        let press = |rt: &mut rune::Runtime<State>, key: Key, mods: Mods| {
            rt.key(KeyEvent { key, mods });
            rt.frame(1.0 / 60.0);
        };
        press(&mut rt, Key::Home, Mods::default());
        assert_eq!(rt.state.pane().listing.selected(), Some("alpha.txt"));
        press(&mut rt, Key::Down, shift);
        assert_eq!(
            rt.state.pane().listing.selected_names(),
            vec![Box::<str>::from("alpha.txt"), Box::<str>::from("bravo.txt")]
        );
        press(&mut rt, Key::End, shift);
        assert_eq!(rt.state.pane().listing.selection_len(), 4);
        assert_eq!(rt.state.pane().listing.selected(), Some("delta.txt"));
        press(&mut rt, Key::Up, shift);
        assert_eq!(rt.state.pane().listing.selection_len(), 3);
        press(&mut rt, Key::Home, shift);
        assert_eq!(
            rt.state.pane().listing.selected_names(),
            vec![Box::<str>::from("alpha.txt")]
        );

        // Uppercase typed letters still run type-to-select, not shift-range.
        press(&mut rt, Key::Text("B".into()), shift);
        assert_eq!(rt.state.pane().listing.selected(), Some("bravo.txt"));
        assert_eq!(
            rt.state.pane().listing.selected_names(),
            vec![Box::<str>::from("bravo.txt")]
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
