//! Application state, startup, polling, navigation and key handling.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rune::{AppSpec, Key, KeyEvent, Tx, Waker};

use crate::fs_reader::{Reader, Update};
use crate::history::History;
use crate::listing::{Listing, LoadState};

pub struct State {
    pub history: History,
    pub listing: Listing,
    pub now_secs: i64,
    reader: Reader,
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

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn folder_title(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("/")
        .to_string()
}

fn state_at(path: PathBuf) -> State {
    State {
        history: History::new(path),
        listing: Listing::new(false),
        now_secs: 0,
        reader: Reader::new(Arc::new(|| {})),
        typeahead: String::new(),
        typeahead_at: 0.0,
    }
}

impl State {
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
        let current = self.history.current().to_path_buf();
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
        if self.listing.get(row).kind.is_folder() {
            let to = self.history.current().join(name);
            self.navigate(to, tx);
        } else {
            let path = self.history.current().join(name);
            let _ = tx.open_path(path);
        }
    }

    pub fn toggle_hidden(&mut self, tx: &mut Tx) {
        let on = !self.listing.show_hidden();
        self.listing.set_show_hidden(on);
        tx.instant();
    }

    pub fn select(&mut self, name: &str) {
        self.listing.select_name(Some(name.into()));
    }

    fn start_load(&mut self) {
        self.listing = Listing::new(self.listing.show_hidden());
        self.now_secs = now_unix();
        self.typeahead.clear();
        self.reader.read(self.history.current().to_path_buf());
    }

    fn load(&mut self, tx: &mut Tx) {
        self.start_load();
        tx.instant();
        tx.scroll_to_y("list", 0.0);
        tx.set_title(folder_title(self.history.current()));
    }

    fn reveal_selection(&self, tx: &mut Tx) {
        if let Some(name) = self.listing.selected() {
            tx.scroll_into_view_in("list", name);
        }
    }
}

fn init() -> State {
    state_at(start_dir())
}

/// Runs before the first frame with the waker the reader thread signals, so the first
/// read of $HOME starts before anything is drawn.
fn setup(s: &mut State, wake: Waker) {
    s.reader = Reader::new(wake);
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
    if more {
        tx.wake_after(std::time::Duration::ZERO);
    }
    if tx.frame_id() <= 1 {
        tx.set_title(folder_title(s.history.current()));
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
    if k.mods.cmd {
        match &k.key {
            Key::Up => {
                s.parent(tx);
                return true;
            }
            Key::Down => {
                if let Some(name) = s.listing.selected().map(str::to_owned) {
                    s.open(&name, tx);
                }
                return true;
            }
            Key::Left | Key::Command('[') => {
                s.back(tx);
                return true;
            }
            Key::Right | Key::Command(']') => {
                s.forward(tx);
                return true;
            }
            Key::Command('.') if k.mods.shift => {
                s.toggle_hidden(tx);
                return true;
            }
            Key::Command('>') => {
                s.toggle_hidden(tx);
                return true;
            }
            _ => {}
        }
    }

    match &k.key {
        Key::Up if !k.mods.cmd => {
            s.listing.move_selection(-1);
            s.reveal_selection(tx);
            true
        }
        Key::Down if !k.mods.cmd => {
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
            if let Some(name) = s.listing.selected().map(str::to_owned) {
                s.open(&name, tx);
            }
            true
        }
        Key::Text(text) if !k.mods.cmd && !k.mods.ctrl && text.as_str() != " " => {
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

/// The app with its drawn titlebar: the window buttons sit centred in the view's titlebar band.
pub fn app() -> rune::App<State> {
    let buttons_y = (crate::view::TITLEBAR_H - rune::Chrome::TRAFFIC_LIGHT) / 2.0;
    rune::App::new(spec())
        .titlebar(rune::Titlebar::new(crate::view::TITLEBAR_H))
        .chrome(rune::Chrome {
            full_size_content: true,
            traffic_lights: Some((buttons_y + 2.0, buttons_y)),
            drag_regions: true,
        })
}

fn spec() -> AppSpec<State> {
    AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::new("Rune Explorer", (960.0, 620.0), init, crate::view::view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_reader::Kind;
    use rune::{Env, Key, Mods, Runtime};
    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant};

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
            state_at(start_dir()),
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
            state_at(dir.clone()),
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
            state_at(here.clone()),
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
            state_at(dir.clone()),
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
