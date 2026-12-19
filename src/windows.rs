//! Several windows over one `State`. Each window has its own `Window`: its Tabs, overlay,
//! Preview Panel, dialogs and notice. `State::win` is the one whose turn it is: Rune runs the
//! windows one at a time and `enter` swaps them before each turn, so a handler reads `s.win` and
//! never asks which window it is in. Settings, the Operation Queue and the Undo History are the
//! app's, in `State` itself.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use rune::{AppHandle, SharedWindowSpec, TextEdit, Tx, Waker, WindowPlacement};

use crate::actions::Action;
use crate::app::{self, State};
use crate::file_ops::{ConfirmDelete, Rename};
use crate::palette::Palette;
use crate::pane::{Pane, PaneId};
use crate::preview::Preview;
use crate::settings::Saved;
use crate::shortcuts::Recording;
use crate::tabs::{Tab, Tabs};

/// Rune's key for the window the app starts with. Closing it only hides it, so it is always
/// there; closing any other window drops it.
pub const MAIN: &str = "main";

/// How far a new window sits from the one it was opened from, in points.
const CASCADE: f64 = 24.0;

/// What floats over the list and takes the keyboard. Only one at a time.
pub enum Overlay {
    None,
    Palette(Palette),
    QuickLook(crate::preview::QuickLook),
    Batch(crate::batch::Batch),
    /// The path bar is a text field (Go to Folder).
    GoTo(TextEdit),
    /// The Settings page, which covers the whole window. `back_to`: the search field that had
    /// the keyboard.
    Settings { back_to: Option<String>, recording: Option<Recording> },
}

pub struct Window {
    /// Rune's key for it.
    key: String,
    /// False while the main window is closed.
    open: bool,
    placement: Option<WindowPlacement>,
    pub tabs: Tabs,
    pub preview: Preview,
    pub preview_shown: bool,
    pub overlay: Overlay,
    /// A one-line status message in the titlebar ("Copied path"), cleared on navigation.
    pub notice: Option<String>,
    /// The outright-delete confirmation.
    pub confirm: Option<ConfirmDelete>,
    /// "Apply to all" in the open Name Clash prompt.
    pub apply_to_all: bool,
    pub rename: Option<Rename>,
    /// A new folder to open the name field on once its row is listed.
    pub name_next: Option<(PaneId, String)>,
    /// Where a file drag would land: a Pane, or one of its folders.
    pub drop_over: Option<(PaneId, Option<String>)>,
}

/// The folders of its one or two Panes, an empty one for a folder that isn't there any more, and
/// whether the right one has the focus.
type SavedTab = (String, Option<String>, bool);
pub(crate) type Layout = (Vec<SavedTab>, usize, bool);

impl Window {
    fn layout(&self) -> Layout {
        let tabs = self.tabs.iter().map(|tab| {
            let mut panes = tab.panes().map(|(_, p)| p.location().to_str().unwrap_or_default().to_owned());
            (panes.next().unwrap(), panes.next(), tab.focus() == crate::tabs::Side::Right)
        }).collect();
        (tabs, self.tabs.active_index(), self.preview_shown)
    }

    fn restore(&mut self, (tabs, active, preview): Layout, prefs: &Saved, wake: &Waker) {
        let fallback = self.tabs.active().focused().location().to_owned();
        let mut missing = false;
        let mut pane = |path: String| {
            let gone = path.is_empty();
            missing |= gone;
            let path = if gone { fallback.clone() } else { PathBuf::from(path) };
            Pane::new(path, prefs, wake.clone())
        };
        for (i, (left, right, focus_right)) in tabs.into_iter().enumerate() {
            let mut tab = Tab::new(pane(left));
            if let Some(path) = right {
                tab.set_split(true, |_| pane(path));
                if !focus_right { tab.set_focus(crate::tabs::Side::Left); }
            }
            if i == 0 { self.tabs = Tabs::new(tab); } else { self.tabs.open(tab); }
        }
        self.tabs.select(active);
        self.preview_shown = preview;
        if missing { self.notice = Some("A folder from last time isn’t there, so its tab opened elsewhere".into()); }
    }
    /// The app's first window at `path`, not yet reading.
    pub fn main(path: PathBuf, prefs: &Saved, wake: &Waker) -> Window {
        Window::new(MAIN.to_string(), path, prefs, wake)
    }

    fn new(key: String, path: PathBuf, prefs: &Saved, wake: &Waker) -> Window {
        let mut preview = Preview::default();
        preview.set_waker(wake.clone());
        Window {
            key,
            open: true,
            placement: None,
            tabs: Tabs::new(Tab::new(Pane::new(path, prefs, wake.clone()))),
            preview,
            preview_shown: prefs.preview,
            overlay: Overlay::None,
            notice: None,
            confirm: None,
            apply_to_all: false,
            rename: None,
            name_next: None,
            drop_over: None,
        }
    }

    pub fn in_settings(&self) -> bool {
        matches!(self.overlay, Overlay::Settings { .. })
    }

    /// What covers the Preview Panel hides it: its QuickLook view would draw over that.
    pub fn preview_drawn(&self) -> bool {
        self.preview_shown
            && !matches!(
                self.overlay,
                Overlay::Settings { .. } | Overlay::QuickLook(_) | Overlay::Batch(_)
            )
    }
}

/// Which of `paths` are folders that answer soon. A server that went away can hold a question
/// for minutes, and the app has to open without it.
fn folders_there(paths: Vec<PathBuf>) -> HashSet<PathBuf> {
    const PATIENCE: Duration = Duration::from_millis(400);
    let (tx, answers) = mpsc::channel();
    for path in paths.into_iter().filter(|p| p.is_absolute()).collect::<HashSet<_>>() {
        let tx = tx.clone();
        std::thread::spawn(move || tx.send((path.is_dir(), path)));
    }
    drop(tx);
    let deadline = Instant::now() + PATIENCE;
    let left = || deadline.saturating_duration_since(Instant::now());
    let mut there = HashSet::new();
    while let Ok((is_dir, path)) = answers.recv_timeout(left()) {
        if is_dir {
            there.insert(path);
        }
    }
    there
}

/// Something asked of the app that the frontmost window does, whichever window's turn it is:
/// Rune delivers menu picks, links and opened files to the main window (`menu/items.rs:445`,
/// `window/spec/erased.rs:784` in rune-host).
pub enum Errand {
    Run(Action),
    Reveal(PathBuf),
    OpenFolder(PathBuf),
}

/// The wakers of all open windows. Background work can't tell which window shows its result (an
/// operation refreshes Panes in all of them), and a window with nothing new polls in no time.
#[derive(Clone, Default)]
pub struct Wakers(Arc<Mutex<Vec<(String, Waker)>>>);

impl Wakers {
    pub fn add(&self, key: &str, wake: Waker) {
        self.0.lock().unwrap().push((key.to_string(), wake));
    }

    fn remove(&self, key: &str) {
        self.0.lock().unwrap().retain(|(k, _)| k != key);
    }

    /// One waker that wakes every window open at the time it is called.
    pub fn all(&self) -> Waker {
        let wakers = self.0.clone();
        Arc::new(move || wakers.lock().unwrap().iter().for_each(|(_, wake)| wake()))
    }
}

/// Shows the main window again after it was closed; nothing in a `Tx` can.
pub static APP: OnceLock<AppHandle<State>> = OnceLock::new();

/// Puts the window `key` in `s.win` before its turn.
pub fn enter(s: &mut State, key: Option<&str>) {
    let other = s.others.iter_mut().find(|w| Some(w.key.as_str()) == key);
    if let Some(window) = other {
        std::mem::swap(&mut s.win, window);
    }
}

pub fn on_focus(s: &mut State, focused: bool, _: &mut Tx) {
    if focused {
        s.win.open = true;
        s.front = s.win.key.clone();
    }
}

pub fn on_placement(s: &mut State, placement: WindowPlacement, _: &mut Tx) -> bool {
    s.win.placement = Some(placement);
    false
}

pub fn on_close(s: &mut State, tx: &mut Tx) {
    s.commit_rename(tx);
    let closed = s.win.key.clone();
    if closed == MAIN {
        s.win.open = false;
    } else if let Some(main) = s.others.iter().position(|w| w.key == MAIN) {
        s.wakers.remove(&closed);
        s.win = s.others.swap_remove(main);
    }
    if s.front == closed {
        // Until the system says which window it focused next.
        let open = s.windows().find(|w| w.open);
        s.front = open.map_or(MAIN, |w| &w.key).to_string();
    }
}

impl State {
    pub fn save_session(&mut self) {
        let mut layouts = Vec::new();
        if self.prefs.restore {
            let mut windows: Vec<_> = self.windows().filter(|w| w.open).collect();
            windows.sort_by_key(|w| w.key == self.front);
            layouts.extend(windows.into_iter().map(Window::layout));
        }
        if let Err(e) = self.settings.prefs.set("windows", &layouts) {
            eprintln!("Could not save windows: {e:?}");
        }
    }

    pub fn restore_session(&mut self) {
        let Some(layouts) = self.settings.prefs.get::<Vec<Layout>>("windows") else { return };
        let mut layouts: Vec<_> = layouts.into_iter().filter(|l| !l.0.is_empty()).collect();
        let mut paths: Vec<&mut String> = layouts
            .iter_mut()
            .flat_map(|(tabs, ..)| tabs)
            .flat_map(|(left, right, _)| std::iter::once(left).chain(right))
            .collect();
        let there = folders_there(paths.iter().map(PathBuf::from).collect());
        for path in &mut paths {
            if !there.contains(Path::new(path.as_str())) {
                path.clear();
            }
        }
        let mut layouts = layouts.into_iter();
        if let Some(first) = layouts.next() {
            self.win.restore(first, &self.prefs, &self.wakers.all());
            self.restoring.extend(layouts);
        }
    }
    pub fn windows(&self) -> impl Iterator<Item = &Window> {
        std::iter::once(&self.win).chain(&self.others)
    }

    pub fn windows_mut(&mut self) -> impl Iterator<Item = &mut Window> {
        std::iter::once(&mut self.win).chain(&mut self.others)
    }

    /// Key of the open window that shows Pane `pane`, else of the frontmost one: where the
    /// outcome of something asked from `pane` belongs.
    fn home_of(&self, pane: Option<PaneId>) -> &str {
        self.windows()
            .find(|w| w.open && pane.is_some_and(|id| w.tabs.pane(id).is_some()))
            .map_or(&self.front, |w| &w.key)
    }

    /// Whether this window is the one to show what something asked from `pane` came to.
    pub fn is_home_of(&self, pane: Option<PaneId>) -> bool {
        self.home_of(pane) == self.win.key
    }

    pub fn home_of_mut(&mut self, pane: Option<PaneId>) -> &mut Window {
        let key = self.home_of(pane).to_string();
        match self.others.iter_mut().find(|w| w.key == key) {
            Some(window) => window,
            None => &mut self.win,
        }
    }

    /// Every Pane of every window.
    pub fn panes_mut(&mut self) -> impl Iterator<Item = &mut Pane> {
        self.windows_mut().flat_map(|w| w.tabs.panes_mut())
    }

    /// ⌘N: a window where the app starts, a little below and right of this one.
    pub fn new_window(&mut self, tx: &mut Tx) {
        self.open_window(None, tx);
    }

    pub fn open_window(&mut self, layout: Option<Layout>, tx: &mut Tx) {
        self.opened += 1;
        let key = format!("window-{}", self.opened);
        let path = self.start.clone();
        let mut window = Window::new(key.clone(), path, &self.prefs, &self.wakers.all());
        if let Some(layout) = layout {
            window.restore(layout, &self.prefs, &self.wakers.all());
        }
        let title = app::folder_title(window.tabs.active().focused().location());
        for pane in window.tabs.panes_mut() { pane.start_load(); }

        let size = self
            .win
            .placement
            .map_or(app::WINDOW_SIZE, |p| p.logical_content_size());
        let mut spec = SharedWindowSpec::new(key.clone(), title, size, crate::view::view)
            .poll(app::poll)
            .on_key(app::on_key)
            .on_focus(on_focus)
            .on_placement(on_placement)
            .on_close(on_close)
            .titlebar(app::titlebar())
            .chrome(app::chrome());
        if let Some(at) = self.win.placement.and_then(|p| beside(&p)) {
            spec = spec.logical_position(at);
        }
        self.others.push(window);
        let handle = tx.open_shared_window(spec);
        // The handle's only way to run a window's `poll` from a thread (rune-host
        // src/window/handle.rs:468); `AppHandle::wake` reaches the main window alone.
        self.wakers.add(&key, Arc::new(move || handle.wake_app()));
        self.front = key;
    }

    /// Has the frontmost window do `errand`: now if it's this one, else at its next poll.
    pub fn in_front(&mut self, errand: Errand, tx: &mut Tx) {
        if self.front != self.win.key {
            self.errands.push(errand);
            return;
        }
        match errand {
            Errand::Run(action) => return action.run(self, tx),
            Errand::Reveal(path) => self.reveal(&path, tx),
            Errand::OpenFolder(path) => self.open_folder(&path, tx),
        }
        if self.win.open {
            tx.focus_window(self.win.key.clone());
        } else if let Some(app) = APP.get() {
            app.open();
        }
    }

    /// Does what other windows left for this one, if it is the frontmost.
    pub fn run_errands(&mut self, tx: &mut Tx) -> bool {
        if self.errands.is_empty() || self.front != self.win.key {
            return false;
        }
        for errand in std::mem::take(&mut self.errands) {
            self.in_front(errand, tx);
        }
        true
    }
}

/// Where a window opened from the one at `p` goes: below and to its right, or at the corner of
/// the screen's free area when that would push it off the edge.
fn beside(p: &WindowPlacement) -> Option<(f64, f64)> {
    let (x, y) = p.logical_position();
    let (w, h) = p.logical_content_size();
    let (x, y) = (x + CASCADE, y + CASCADE);
    let ((left, top), (width, height)) = p.logical_work_area()?;
    let fits = x + f64::from(w) <= left + f64::from(width)
        && y + f64::from(h) <= top + f64::from(height);
    Some(if fits { (x, y) } else { (left, top) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{test_app, wait_loaded};
    use rune::{Key, KeyEvent, Mods, Runtime};
    use std::fs;

    const CMD: Mods = Mods {
        cmd: true,
        shift: false,
        alt: false,
        ctrl: false,
        logo: false,
    };
    const SECOND: &str = "window-2";

    fn fixture(name: &str) -> PathBuf {
        let dir = PathBuf::from(format!("/tmp/rex-v04-win-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        for file in ["a.txt", "b.txt", "sub/deep.txt"] {
            fs::write(dir.join(file), file).unwrap();
        }
        dir
    }

    fn press(rt: &mut Runtime<State>, key: Key, mods: Mods) {
        rt.key(KeyEvent { key, mods });
        rt.frame(1.0 / 60.0);
    }

    /// Runs `f` in the window `key`; what it needs of the state it has to read inside.
    fn in_window<R>(rt: &mut Runtime<State>, key: &str, f: impl FnOnce(&mut Runtime<State>) -> R) -> R {
        if key == MAIN {
            return f(rt);
        }
        rt.with_window(key, f).expect("the window is open")
    }

    fn until(rt: &mut Runtime<State>, key: &str, what: &str, done: impl Fn(&State) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            rt.frame(1.0 / 60.0);
            let there = in_window(rt, key, |rt| {
                rt.frame(1.0 / 60.0);
                let mut is = false;
                rt.update(|s, _| is = done(s));
                is
            });
            if there {
                return;
            }
            assert!(Instant::now() < deadline, "never: {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The app on `dir` with a second window in front, both loaded.
    fn two_windows(dir: &Path) -> Runtime<State> {
        let mut rt = test_app(dir.to_path_buf());
        press(&mut rt, Key::Command('n'), CMD);
        assert_eq!(rt.shared_window_keys(), [SECOND]);
        in_window(&mut rt, SECOND, wait_loaded);
        rt
    }

    #[test]
    fn session_restores_windows_split_and_missing_paths() {
        let dir = fixture("session");
        let mut rt = two_windows(&dir);
        rt.update(|s, tx| {
            s.new_tab(tx);
            s.toggle_split(tx);
            s.navigate(dir.join("sub"), tx);
            s.save_session();
            s.others.clear();
            s.win.tabs.select(0);
            fs::remove_dir_all(dir.join("sub")).unwrap();
            s.restore_session();
            assert_eq!(s.win.tabs.active_index(), 1);
            assert_eq!(s.win.tabs.active().focus(), crate::tabs::Side::Right);
            assert_eq!(s.location(), dir);
            assert!(s.win.notice.is_some());
            assert_eq!(s.restoring.len(), 1);
            s.restoring.clear();
        });
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_new_window_opens_at_the_start_location_with_its_own_tabs_and_selection() {
        let dir = fixture("new");
        let mut rt = test_app(dir.clone());
        rt.update(|s, tx| s.navigate(dir.join("sub"), tx));
        wait_loaded(&mut rt);
        press(&mut rt, Key::Command('n'), CMD);

        in_window(&mut rt, SECOND, |rt| {
            wait_loaded(rt);
            rt.update(|s, _| assert_eq!(s.location(), s.start));
            press(rt, Key::Command('t'), CMD);
            wait_loaded(rt);
            press(rt, Key::Down, Mods::default());
            rt.update(|s, _| {
                assert_eq!(s.win.tabs.len(), 2);
                assert_eq!(s.pane().listing.selected(), Some("sub"));
            });
        });
        rt.update(|s, _| {
            assert_eq!(s.location(), dir.join("sub"));
            assert_eq!(s.win.tabs.len(), 1);
            assert_eq!(s.pane().listing.selected(), None);
        });
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn undo_reaches_across_windows_and_both_show_the_result() {
        let dir = fixture("undo");
        let mut rt = two_windows(&dir);
        in_window(&mut rt, SECOND, |rt| {
            rt.update(|s, _| s.select("a.txt"));
            press(rt, Key::Command('d'), CMD);
        });
        let copied = |s: &State| s.pane().listing.row_of("a copy.txt").is_some();
        until(&mut rt, SECOND, "the copy in the window that asked", copied);
        until(&mut rt, MAIN, "the copy in the other window", copied);

        press(&mut rt, Key::Command('z'), CMD);
        until(&mut rt, MAIN, "the copy gone", |s| !copied(s));
        until(&mut rt, SECOND, "the copy gone in the other window", |s| !copied(s));
        assert!(!dir.join("a copy.txt").exists());
        rt.update(|s, _| assert_eq!(s.win.notice.as_deref(), Some("Undid Duplicate.")));
        in_window(&mut rt, SECOND, |rt| rt.update(|s, _| assert_eq!(s.win.notice, None)));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn closing_a_window_takes_its_last_tab_first_and_leaves_the_others() {
        let dir = fixture("close");
        let mut rt = two_windows(&dir);
        in_window(&mut rt, SECOND, |rt| {
            press(rt, Key::Command('t'), CMD);
            press(rt, Key::Command('w'), CMD);
            rt.update(|s, _| assert_eq!(s.win.tabs.len(), 1));
        });
        assert_eq!(rt.shared_window_keys(), [SECOND]);
        in_window(&mut rt, SECOND, |rt| press(rt, Key::Command('w'), CMD));
        rt.frame(1.0 / 60.0);
        assert!(rt.shared_window_keys().is_empty());
        rt.update(|s, _| {
            assert_eq!(s.win.key, MAIN);
            assert!(s.others.is_empty());
            assert_eq!(s.front, MAIN);
        });
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn links_and_menu_picks_go_to_the_frontmost_window() {
        let dir = fixture("front");
        let mut rt = two_windows(&dir);
        // Rune runs both in the main window's turn.
        rt.update(|s, tx| s.in_front(Errand::Reveal(dir.join("sub/deep.txt")), tx));
        let revealed = |s: &State| s.pane().listing.selected_row().is_some();
        until(&mut rt, SECOND, "the revealed item", revealed);
        in_window(&mut rt, SECOND, |rt| {
            rt.update(|s, _| assert_eq!(s.location(), dir.join("sub")))
        });
        rt.update(|s, tx| {
            assert_eq!(s.location(), dir);
            s.in_front(Errand::Run(Action::NewTab), tx);
        });
        until(&mut rt, SECOND, "the new Tab", |s| s.win.tabs.len() == 2);
        rt.update(|s, _| assert_eq!(s.win.tabs.len(), 1));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_clash_is_asked_in_the_window_that_pasted() {
        let dir = fixture("clash");
        let mut rt = two_windows(&dir);
        fs::write(dir.join("sub/a.txt"), "other").unwrap();
        in_window(&mut rt, SECOND, |rt| {
            rt.update(|s, tx| s.navigate(dir.join("sub"), tx));
            wait_loaded(rt);
            rt.update(|s, _| {
                let pane = s.pane().id;
                s.drop_files(pane, None, &[dir.join("a.txt")]);
            });
        });
        until(&mut rt, SECOND, "the question", |s| s.prompting());
        rt.update(|s, _| assert!(!s.prompting(), "the other window stays usable"));

        // Its window gone, the question moves to the one left.
        in_window(&mut rt, SECOND, |rt| rt.update(|_, tx| tx.close_window()));
        until(&mut rt, MAIN, "the question in the window left", |s| s.prompting());
        rt.update(|s, tx| s.answer_clash(crate::ops::Choice::Skip, tx));
        until(&mut rt, MAIN, "the operation's end", |s| !s.ops.is_running());
        assert_eq!(fs::read_to_string(dir.join("sub/a.txt")).unwrap(), "other");
        fs::remove_dir_all(&dir).unwrap();
    }
}
