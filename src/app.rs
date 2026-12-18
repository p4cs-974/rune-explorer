//! Application state, startup, polling, navigation and key handling.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use rune::{AppSpec, Key, KeyEvent, TextEdit, Tx, Waker};

use crate::actions::Action;
use crate::file_viewer;
use crate::format::Today;
use crate::fs_reader::{Reader, Update};
use crate::history::History;
use crate::listing::{Column, Listing, LoadState, Sort};
use crate::palette::Palette;
use crate::path_bar::{self, Target};
use crate::settings::{Saved, Settings, Widths};

/// What floats over the list and takes the keyboard. Only one at a time.
pub enum Overlay {
    None,
    Palette(Palette),
    /// The path bar is a text field (Go to Folder).
    GoTo(TextEdit),
}

pub struct State {
    pub history: History,
    pub listing: Listing,
    pub today: Today,
    pub widths: Widths,
    pub overlay: Overlay,
    /// A one-line status message in the titlebar ("Copied path"), cleared on navigation.
    pub notice: Option<String>,
    settings: Settings,
    /// What `settings` holds on disk, so a save writes only what changed.
    saved: Saved,
    reader: Reader,
    wake: Waker,
    notices: (Sender<String>, Receiver<String>),
    typeahead: String,
    typeahead_at: f64,
}

/// `rune-explorer [PATH]`: PATH if given, else $HOME.
fn start_dir() -> PathBuf {
    std::env::args_os()
        .nth(1)
        .filter(|a| !a.to_string_lossy().starts_with('-'))
        .or_else(|| std::env::var_os("HOME"))
        .map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

fn folder_title(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("/")
        .to_string()
}

fn state_at(path: PathBuf, settings: Settings) -> State {
    let saved = settings.load();
    let no_wake: Waker = Arc::new(|| {});
    State {
        history: History::new(path),
        listing: Listing::new(saved.show_hidden, saved.sort),
        today: Today::now(),
        widths: saved.widths,
        overlay: Overlay::None,
        notice: None,
        settings,
        saved,
        reader: Reader::new(no_wake.clone()),
        wake: no_wake,
        notices: mpsc::channel(),
        typeahead: String::new(),
        typeahead_at: 0.0,
    }
}

impl State {
    /// The folder this Pane shows, spelled the way the user got there.
    pub fn location(&self) -> &Path {
        self.history.current()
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

    /// The selected item's path, else the Location's.
    pub fn selected_path(&self) -> PathBuf {
        match self.listing.selected() {
            Some(name) => self.location().join(name),
            None => self.location().to_path_buf(),
        }
    }

    pub fn copy_path(&mut self, tx: &mut Tx) {
        let path = self.selected_path();
        tx.copy(path.to_string_lossy().into_owned());
        self.notice = Some(format!("Copied {}", path.display()));
    }

    pub fn toggle_hidden(&mut self, tx: &mut Tx) {
        let on = !self.listing.show_hidden();
        self.listing.set_show_hidden(on);
        self.save_settings();
        tx.instant();
    }

    /// Sorts by `column`; the column already sorted by flips direction. Size and dates start
    /// largest and newest first, names and kinds A to Z, as Finder's do.
    pub fn sort_by(&mut self, column: Column, tx: &mut Tx) {
        let now = self.listing.sort();
        let sort = if now.column == column {
            Sort {
                column,
                descending: !now.descending,
            }
        } else {
            Sort {
                column,
                descending: matches!(column, Column::Size | Column::Modified),
            }
        };
        self.listing.set_sort(sort);
        self.save_settings();
        self.reveal_selection(tx);
        tx.instant();
    }

    /// Column widths while a divider drags; `save_settings` when it is let go.
    pub fn set_widths(&mut self, widths: Widths) {
        self.widths = widths;
    }

    /// Persists hidden files, sort and widths if they changed since the last save.
    pub fn save_settings(&mut self) {
        let now = Saved {
            show_hidden: self.listing.show_hidden(),
            sort: self.listing.sort(),
            widths: self.widths,
        };
        if now != self.saved {
            self.settings.save(&self.saved, &now);
            self.saved = now;
        }
    }

    pub fn open_palette(&mut self, tx: &mut Tx) {
        self.overlay = Overlay::Palette(Palette::new());
        tx.focus("palette-field", false);
    }

    /// Turns the path bar into a field holding the Location, all of it selected.
    pub fn start_go_to(&mut self, tx: &mut Tx) {
        let mut edit = TextEdit::default();
        edit.text = self.location().to_string_lossy().into_owned();
        edit.anchor = 0;
        edit.focus = edit.text.len();
        self.overlay = Overlay::GoTo(edit);
        tx.focus("path-field", false);
    }

    pub fn close_overlay(&mut self, tx: &mut Tx) {
        if !matches!(self.overlay, Overlay::None) {
            self.overlay = Overlay::None;
            tx.blur();
        }
    }

    /// Goes where typed text points: a folder opens, an item opens its folder with it
    /// selected, nothing there leaves the field open with a notice.
    pub fn go_to(&mut self, input: &str, tx: &mut Tx) {
        let path = path_bar::resolve(input, self.location(), &home());
        match path_bar::classify(path) {
            Target::Folder(folder) => {
                self.close_overlay(tx);
                self.navigate(folder, tx);
            }
            Target::Item { folder, name } => {
                self.close_overlay(tx);
                self.navigate(folder, tx);
                self.select(&name);
            }
            Target::Missing(path) => {
                self.notice = Some(format!("No such folder: {}", path.display()));
            }
        }
    }

    /// A reveal request ("Show in Finder" in another app): opens the folder holding `path` with
    /// it selected, and brings the window forward.
    pub fn reveal(&mut self, path: &Path, tx: &mut Tx) {
        let (folder, name) = file_viewer::reveal_target(path);
        self.close_overlay(tx);
        if self.location() != folder {
            self.navigate(folder, tx);
        }
        if let Some(name) = name {
            self.select(&name);
            self.reveal_selection(tx);
        }
        tx.focus_window("main");
    }

    /// Takes the Default File Viewer role from Finder (`on`) or gives it back.
    pub fn set_default_viewer(&mut self, on: bool) {
        let notices = self.notices.0.clone();
        let wake = self.wake.clone();
        file_viewer::set_default(on, move |result| {
            let text = match (result, on) {
                (Ok(()), true) => "Rune Explorer is the default file viewer. Apps pick it up when they restart.".to_string(),
                (Ok(()), false) => "Finder is the default file viewer again. Apps pick it up when they restart.".to_string(),
                (Err(err), _) => format!("Could not change the default file viewer: {err}"),
            };
            let _ = notices.send(text);
            wake();
        });
    }

    pub fn select(&mut self, name: &str) {
        self.listing.select_name(Some(name.into()));
    }

    fn start_load(&mut self) {
        self.listing = Listing::new(self.listing.show_hidden(), self.listing.sort());
        self.today = Today::now();
        self.typeahead.clear();
        self.notice = None;
        self.reader.read(self.location().to_path_buf());
    }

    fn load(&mut self, tx: &mut Tx) {
        self.start_load();
        tx.instant();
        tx.scroll_to_y("list", 0.0);
        tx.set_title(folder_title(self.location()));
    }

    fn reveal_selection(&self, tx: &mut Tx) {
        if let Some(name) = self.listing.selected() {
            tx.scroll_into_view_in("list", name);
        }
    }
}

fn init() -> State {
    state_at(start_dir(), Settings::open())
}

/// Runs before the first frame with the waker the reader thread signals, so the first
/// read of $HOME starts before anything is drawn.
fn setup(s: &mut State, wake: Waker) {
    s.reader = Reader::new(wake.clone());
    s.wake = wake;
    s.start_load();
}

/// Drains queued reader updates, bounded so one frame never absorbs a whole directory;
/// true when anything visible changed. Work left over asks for the next frame.
pub fn poll(s: &mut State, _now: f64, tx: &mut Tx) -> bool {
    const MAX_ENTRIES_PER_POLL: usize = 131_072;
    let mut changed = false;
    let mut got_entries = false;
    let mut drained = 0usize;
    let mut more = false;
    while let Some(update) = s.reader.try_recv() {
        match update {
            Update::Entries(batch) => {
                drained += batch.len();
                s.listing.push(batch);
                got_entries = true;
                changed = true;
                if drained >= MAX_ENTRIES_PER_POLL {
                    more = true;
                    break;
                }
            }
            Update::Done => {
                if matches!(s.listing.load_state(), LoadState::Loading) {
                    s.listing.finish();
                    changed = true;
                }
            }
            Update::Failed(err) => {
                s.listing.fail(err);
                changed = true;
            }
        }
    }
    while let Ok(notice) = s.notices.1.try_recv() {
        s.notice = Some(notice);
        changed = true;
    }
    if more {
        tx.wake_after(std::time::Duration::ZERO);
    }
    if tx.frame_id() <= 1 {
        tx.set_title(folder_title(s.location()));
    }
    if got_entries {
        s.reveal_selection(tx);
    }
    if changed {
        tx.instant();
    }
    changed
}

pub fn on_key(s: &mut State, k: &KeyEvent, tx: &mut Tx) -> bool {
    // A file list snaps to its new state: no row slides or springs on keys (Rune animates
    // `on_key` commits by default, which overlapped old and new rows mid-flight).
    tx.instant();
    if let Some(action) = Action::for_key(k) {
        if action != Action::CommandPalette {
            s.close_overlay(tx);
        }
        action.run(s, tx);
        return true;
    }
    if !matches!(s.overlay, Overlay::None) {
        // The overlay's field has its own keys; one that lost focus still closes on Escape.
        if k.key == Key::Escape {
            s.close_overlay(tx);
            return true;
        }
        return false;
    }
    if k.mods.cmd || k.mods.ctrl {
        return false;
    }

    match &k.key {
        Key::Up => {
            s.listing.move_selection(-1);
            s.reveal_selection(tx);
            true
        }
        Key::Down => {
            s.listing.move_selection(1);
            s.reveal_selection(tx);
            true
        }
        Key::Home => {
            if s.listing.len() > 0 {
                s.listing.select_row(0);
                s.reveal_selection(tx);
            }
            true
        }
        Key::End => {
            let len = s.listing.len();
            if len > 0 {
                s.listing.select_row(len - 1);
                s.reveal_selection(tx);
            }
            true
        }
        Key::Enter => {
            s.open_selected(tx);
            true
        }
        Key::Text(text) if text.as_str() != " " => {
            let now = tx.clock();
            if now - s.typeahead_at > 1.0 {
                s.typeahead.clear();
            }
            s.typeahead.push_str(text);
            s.typeahead_at = now;
            if let Some(row) = s.listing.find_prefix(&s.typeahead) {
                s.listing.select_row(row);
                s.reveal_selection(tx);
            }
            true
        }
        _ => false,
    }
}

/// Reveal requests from other apps (`NSFileViewer`, ADR 0002) arrive as open-documents Apple
/// Events; a batch reveals its last path.
fn on_open_files(s: &mut State, paths: &[PathBuf], tx: &mut Tx) {
    if let Some(path) = paths.last() {
        s.reveal(path, tx);
    }
}

/// The app with its drawn titlebar: the window buttons sit centred in the view's titlebar band.
pub fn app() -> rune::App<State> {
    let buttons_y = (crate::view::TITLEBAR_H - rune::Chrome::TRAFFIC_LIGHT) / 2.0;
    let mut app = rune::App::new(spec())
        .titlebar(rune::Titlebar::new(crate::view::TITLEBAR_H))
        .chrome(rune::Chrome {
            full_size_content: true,
            traffic_lights: Some((buttons_y + 2.0, buttons_y)),
            drag_regions: true,
        })
        .on_open_files(on_open_files);
    for item in crate::actions::menu_items() {
        app = app.menu_item(item);
    }
    app
}

fn spec() -> AppSpec<State> {
    AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::new("Rune Explorer", (960.0, 620.0), init, crate::view::view)
    }
}

/// A headless window on `dir` (settings in memory), loaded and drawn: for tests in any module.
#[cfg(test)]
pub fn test_runtime(dir: PathBuf) -> rune::Runtime<State> {
    let mut rt = rune::Runtime::new(
        state_at(dir, Settings::memory()),
        crate::view::view,
        (900.0, 600.0),
        rune::Env::new(true, 1.0),
    );
    rt.poll = Some(poll);
    rt.on_key = Some(on_key);
    rt.update(|s: &mut State, tx: &mut Tx| s.load(tx));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while matches!(rt.state.listing.load_state(), LoadState::Loading) {
        assert!(std::time::Instant::now() < deadline, "listing never finished loading");
        std::thread::sleep(std::time::Duration::from_millis(1));
        rt.frame(1.0 / 60.0);
    }
    rt.frame(1.0 / 60.0);
    rt
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_reader::Kind;
    use rune::{Env, Key, Mods, Runtime};
    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    #[test]
    fn navigates_lists_three_rows_and_down_moves_selection() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("rune_explorer_app_{}_{nanos}", std::process::id()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a.txt"), b"hello").unwrap();
        fs::write(dir.join("b.txt"), b"world").unwrap();

        let mut rt = Runtime::new(
            state_at(start_dir(), Settings::memory()),
            crate::view::view,
            (900.0, 600.0),
            Env::new(true, 1.0),
        );
        rt.poll = Some(poll);
        rt.on_key = Some(on_key);
        rt.update(|s: &mut State, tx: &mut Tx| s.navigate(dir.clone(), tx));
        rt.frame(0.0);

        let deadline = Instant::now() + Duration::from_secs(10);
        while !(matches!(rt.state.listing.load_state(), LoadState::Done)
            && rt.state.listing.len() == 3)
        {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for listing: len={} state={:?}",
                rt.state.listing.len(),
                rt.state.listing.load_state()
            );
            thread::sleep(Duration::from_millis(2));
            rt.frame(1.0 / 60.0);
        }
        rt.frame(0.0);

        assert_eq!(rt.state.listing.len(), 3);
        assert_eq!(&*rt.state.listing.get(0).name, "sub");
        assert_eq!(&*rt.state.listing.get(1).name, "a.txt");
        assert_eq!(&*rt.state.listing.get(2).name, "b.txt");
        for row in ["sub", "a.txt", "b.txt"] {
            assert!(rt.find(row).is_some(), "row {row} was not rendered");
        }

        assert_eq!(rt.state.listing.selected(), None);
        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.listing.selected(), Some("sub"));
        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.listing.selected(), Some("a.txt"));

        fs::remove_dir_all(&dir).unwrap();
    }

    fn wait_loaded(rt: &mut Runtime<State>) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while matches!(rt.state.listing.load_state(), LoadState::Loading) {
            assert!(Instant::now() < deadline, "listing never finished loading");
            thread::sleep(Duration::from_millis(1));
            rt.frame(1.0 / 60.0);
        }
        rt.frame(1.0 / 60.0);
    }

    fn press(rt: &mut Runtime<State>, key: Key, mods: Mods) {
        rt.key(KeyEvent { key, mods });
        rt.frame(1.0 / 60.0);
    }

    #[test]
    fn keyboard_navigation_type_select_and_hidden_toggle() {
        let dir = std::env::temp_dir().join(format!("rune_explorer_keys_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("inner/deep")).unwrap();
        for f in ["alpha.txt", "beta.txt", "bravo.txt", ".secret"] {
            fs::write(dir.join(f), b"x").unwrap();
        }
        let cmd = Mods {
            cmd: true,
            ..Mods::default()
        };
        let mut rt = Runtime::new(
            state_at(dir.clone(), Settings::memory()),
            crate::view::view,
            (900.0, 600.0),
            Env::new(true, 1.0),
        );
        rt.poll = Some(poll);
        rt.on_key = Some(on_key);
        rt.update(|s: &mut State, tx: &mut Tx| s.load(tx));
        wait_loaded(&mut rt);
        assert_eq!(rt.state.listing.len(), 4, "dotfile hidden by default");

        // Type-to-select by prefix: "b" then "r" picks bravo.txt, not beta.txt.
        press(&mut rt, Key::Text("b".into()), Mods::default());
        assert_eq!(rt.state.listing.selected(), Some("beta.txt"));
        press(&mut rt, Key::Text("r".into()), Mods::default());
        assert_eq!(rt.state.listing.selected(), Some("bravo.txt"));

        // Cmd+Shift+. shows hidden files and keeps the selection.
        press(
            &mut rt,
            Key::Command('.'),
            Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        );
        assert_eq!(rt.state.listing.len(), 5);
        assert_eq!(rt.state.listing.selected(), Some("bravo.txt"));

        // Enter opens a folder; Cmd+Up returns with the folder we came from selected.
        press(&mut rt, Key::Home, Mods::default());
        assert_eq!(rt.state.listing.selected(), Some("inner"));
        press(&mut rt, Key::Enter, Mods::default());
        wait_loaded(&mut rt);
        assert_eq!(rt.state.history.current(), dir.join("inner"));
        press(&mut rt, Key::Up, cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.history.current(), dir);
        assert_eq!(rt.state.listing.selected(), Some("inner"));

        // Cmd+[ / Cmd+] walk the history.
        press(&mut rt, Key::Command('['), cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.history.current(), dir.join("inner"));
        press(&mut rt, Key::Command(']'), cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.history.current(), dir);

        fs::remove_dir_all(&dir).unwrap();
    }

    /// Like Finder: a symlinked folder lists its target's contents, but the path, title and
    /// history keep the path the user went through, and Cmd+Up walks back along it.
    #[test]
    fn symlinked_folders_keep_the_path_navigated_through() {
        // temp_dir is itself under the /var -> /private/var symlink, like /tmp.
        let root = std::env::temp_dir().join(format!("rune_explorer_link_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("elsewhere/real/inside")).unwrap();
        fs::create_dir_all(root.join("here")).unwrap();
        fs::write(root.join("here/note.txt"), b"x").unwrap();
        std::os::unix::fs::symlink(root.join("elsewhere/real"), root.join("here/shortcut"))
            .unwrap();
        std::os::unix::fs::symlink(root.join("here/note.txt"), root.join("here/note-link"))
            .unwrap();
        let here = root.join("here");
        assert_ne!(
            fs::canonicalize(&here).unwrap(),
            here,
            "test needs a symlinked prefix"
        );

        let mut rt = Runtime::new(
            state_at(here.clone(), Settings::memory()),
            crate::view::view,
            (900.0, 600.0),
            Env::new(true, 1.0),
        );
        rt.poll = Some(poll);
        rt.on_key = Some(on_key);
        rt.update(|s: &mut State, tx: &mut Tx| s.load(tx));
        wait_loaded(&mut rt);
        assert_eq!(
            rt.state.history.current(),
            here,
            "the start path is not resolved"
        );
        let kind_of = |rt: &Runtime<State>, name: &str| {
            let row = rt.state.listing.row_of(name).unwrap();
            rt.state.listing.get(row).kind
        };
        assert_eq!(kind_of(&rt, "shortcut"), Kind::SymlinkDir);
        assert_eq!(kind_of(&rt, "note-link"), Kind::Symlink);
        // Listed with the folders: shortcut, then the files.
        let names: Vec<_> = (0..rt.state.listing.len())
            .map(|r| rt.state.listing.get(r).name.to_string())
            .collect();
        assert_eq!(names, ["shortcut", "note-link", "note.txt"]);

        // Opening the symlink lists the real folder under the symlink's path.
        rt.update(|s: &mut State, _: &mut Tx| s.select("shortcut"));
        press(&mut rt, Key::Enter, Mods::default());
        wait_loaded(&mut rt);
        let shortcut = here.join("shortcut");
        assert_eq!(rt.state.history.current(), shortcut);
        assert_eq!(rt.state.listing.len(), 1);
        assert_eq!(&*rt.state.listing.get(0).name, "inside");
        assert!(rt.find("crumb-0").is_some());

        // Deeper, then Cmd+Up twice walks back through the symlink, not to `elsewhere`.
        rt.update(|s: &mut State, _: &mut Tx| s.select("inside"));
        press(&mut rt, Key::Enter, Mods::default());
        wait_loaded(&mut rt);
        assert_eq!(rt.state.history.current(), shortcut.join("inside"));
        let cmd = Mods {
            cmd: true,
            ..Mods::default()
        };
        press(&mut rt, Key::Up, cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.history.current(), shortcut);
        assert_eq!(rt.state.listing.selected(), Some("inside"));
        press(&mut rt, Key::Up, cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.history.current(), here);
        assert_eq!(rt.state.listing.selected(), Some("shortcut"));

        // Back returns to the symlinked path too.
        press(&mut rt, Key::Command('['), cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.history.current(), shortcut);

        fs::remove_dir_all(&root).unwrap();
    }

    /// Headless CPU frame times on a 100k-entry folder (no window, no GPU): while it streams in,
    /// then 300 Down presses, then 300 wheel steps. Make the fixture with
    /// `scripts/make-fixture.sh /tmp/rune-explorer-fixture-100k`, then run
    /// `cargo test --release headless_100k -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn headless_100k_frame_times() {
        let dir = PathBuf::from("/tmp/rune-explorer-fixture-100k");
        assert!(dir.is_dir(), "missing fixture {}", dir.display());
        let mut rt = Runtime::new(
            state_at(dir.clone(), Settings::memory()),
            crate::view::view,
            (960.0, 620.0),
            Env::new(true, 2.0),
        );
        rt.poll = Some(poll);
        rt.on_key = Some(on_key);
        let started = Instant::now();
        rt.update(|s: &mut State, tx: &mut Tx| s.load(tx));
        let frame = |rt: &mut Runtime<State>, out: &mut Vec<f64>| {
            let t = Instant::now();
            rt.frame(1.0 / 120.0);
            out.push(t.elapsed().as_secs_f64() * 1e3);
        };
        let report = |label: &str, mut ms: Vec<f64>| {
            ms.sort_by(f64::total_cmp);
            let at = |q: f64| ms[((ms.len() - 1) as f64 * q) as usize];
            eprintln!(
                "{label}: frames={} p50={:.2}ms p95={:.2}ms max={:.2}ms over8.33={}",
                ms.len(),
                at(0.5),
                at(0.95),
                ms[ms.len() - 1],
                ms.iter().filter(|&&m| m > 8.33).count()
            );
        };

        let mut load = Vec::new();
        while matches!(rt.state.listing.load_state(), LoadState::Loading) {
            frame(&mut rt, &mut load);
            thread::sleep(Duration::from_millis(1));
        }
        eprintln!(
            "loaded {} rows in {:.1}ms",
            rt.state.listing.len(),
            started.elapsed().as_secs_f64() * 1e3
        );
        rt.frame(1.0 / 120.0);
        let first = rt.state.listing.get(0).name.to_string();
        assert!(
            rt.find(&first).is_some(),
            "streaming in scrolled the list away from its first row"
        );
        let worst = (0..load.len())
            .max_by(|&a, &b| load[a].total_cmp(&load[b]))
            .unwrap();
        eprintln!("load: slowest frame is #{worst} of {}", load.len());
        report("load", load);

        let mut keys = Vec::new();
        for _ in 0..300 {
            rt.key(KeyEvent {
                key: Key::Down,
                mods: Mods::default(),
            });
            frame(&mut rt, &mut keys);
        }
        assert_eq!(rt.state.listing.selected_row(), Some(299));
        report("arrow-down", keys);

        let (x, y) = rt.find("list").expect("list viewport");
        let mut wheel = Vec::new();
        for _ in 0..300 {
            rt.wheel(x, y, -120.0);
            frame(&mut rt, &mut wheel);
        }
        report("wheel", wheel);
        assert!(
            rt.find(&first).is_none(),
            "wheel did not scroll the first row out"
        );

        // Leaving and coming back starts at the top again.
        rt.update(|s: &mut State, tx: &mut Tx| s.parent(tx));
        rt.update(|s: &mut State, tx: &mut Tx| s.back(tx));
        while matches!(rt.state.listing.load_state(), LoadState::Loading) {
            rt.frame(1.0 / 120.0);
            thread::sleep(Duration::from_millis(1));
        }
        for _ in 0..5 {
            rt.frame(1.0 / 120.0);
        }
        assert!(
            rt.find(&first).is_some(),
            "navigating back did not reset the scroll to the top"
        );
    }
}
