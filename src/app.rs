//! The app's state, startup, polling and key routing. What each window has of its own is in
//! `windows`.
//! Navigation commands act on the Focused Pane.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::{AppSpec, Key, KeyEvent, QuitResponse, TextEdit, Tx, Waker};

use crate::actions::Action;
use crate::blood_switch::{Blood, Check};
use crate::file_ops::FileOps;
use crate::file_viewer::{self, Request, Viewer};
use crate::listing::{Column, Sort};
use crate::palette::Palette;
use crate::pane::{Pane, PaneId};
use crate::path_bar::{self, Target};
use crate::{search_bar, settings_page};
use crate::settings::{Saved, Settings, Widths};
use crate::shortcuts::Shortcuts;
use crate::tabs::{Side, Tab};
use crate::windows::{self, Errand, MAIN, Overlay, Wakers, Window};

pub struct State {
    /// The window whose turn it is; `others` are the rest.
    pub win: Window,
    pub others: Vec<Window>,
    /// Key of the window used last.
    pub front: String,
    /// Where the app started, and where every new window opens.
    pub start: PathBuf,
    /// Windows opened with ⌘N so far, which names the next one.
    pub opened: usize,
    /// What the frontmost window has to do, left by another one.
    pub errands: Vec<Errand>,
    /// Hidden files, sort, column widths and whether a new window shows the Preview Panel: one
    /// copy; every Pane's listing follows it.
    pub prefs: Saved,
    /// The user's own shortcuts.
    pub shortcuts: Shortcuts,
    /// The Operation Queue and the Undo History.
    pub ops: FileOps,
    pub blood: Blood,
    pub viewer: Viewer,
    pub dialog: crate::dialog::Helper,
    pub wakers: Wakers,
    pub(crate) settings: Settings,
    /// Windows of the last session still to open.
    pub(crate) restoring: Vec<windows::Layout>,
    /// Started without a folder, so quitting saves the windows for the next launch.
    remember: bool,
}

/// `rune-explorer [PATH]`: PATH if given, else $HOME.
fn start_dir() -> PathBuf {
    std::env::args_os()
        .nth(1)
        .filter(|a| !a.to_string_lossy().starts_with('-'))
        .map_or_else(path_bar::home, PathBuf::from)
}

pub fn folder_title(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("/")
        .to_string()
}

fn state_at(path: PathBuf, settings: Settings) -> State {
    let prefs = settings.load();
    let wakers = Wakers::default();
    let wake = wakers.all();
    State {
        win: Window::main(path.clone(), &prefs, &wake),
        others: Vec::new(),
        front: MAIN.to_string(),
        start: path,
        opened: 1,
        errands: Vec::new(),
        prefs,
        shortcuts: Shortcuts::load(&settings),
        ops: FileOps::new(wake),
        blood: Blood::default(),
        viewer: Viewer::default(),
        dialog: Default::default(),
        wakers,
        settings,
        restoring: Vec::new(),
        remember: false,
    }
}

impl State {
    /// The Focused Pane: the active Tab's focused side.
    pub fn pane(&self) -> &Pane {
        self.win.tabs.active().focused()
    }

    pub fn pane_mut(&mut self) -> &mut Pane {
        self.win.tabs.active_mut().focused_mut()
    }

    /// The Focused Pane's Location.
    pub fn location(&self) -> &Path {
        self.pane().location()
    }

    fn new_pane(&self, at: &Path) -> Pane {
        Pane::new(at.to_path_buf(), &self.prefs, self.wakers.all())
    }

    /// Focuses the active Tab's Pane on `side` (Right only while split).
    pub fn focus_side(&mut self, side: Side, tx: &mut Tx) {
        if self.win.tabs.active().focus() != side {
            self.close_overlay(tx);
            self.win.tabs.active_mut().set_focus(side);
            self.retitle(tx);
            tx.blur();
            tx.instant();
        }
    }

    /// A click in Pane `id` (of the active Tab, the only one visible) focuses it.
    pub fn focus_pane(&mut self, id: PaneId, tx: &mut Tx) {
        if let Some(side) = self.win.tabs.active().side_of(id) {
            self.focus_side(side, tx);
        }
    }

    /// ⌘T: a new Tab after this one, at the Focused Pane's Location.
    pub fn new_tab(&mut self, tx: &mut Tx) {
        let mut pane = self.new_pane(self.location());
        pane.start_load();
        self.win.tabs.open(Tab::new(pane));
        self.after_switch(tx);
    }

    /// ⌘W: closes the active Tab; the last one closes the window, like Finder (the app keeps
    /// running and the Dock icon brings the window back).
    pub fn close_tab(&mut self, tx: &mut Tx) {
        if self.win.tabs.close(self.win.tabs.active_index()) {
            self.after_switch(tx);
        } else {
            tx.close_window();
        }
    }

    pub fn select_tab(&mut self, index: usize, tx: &mut Tx) {
        self.win.tabs.select(index);
        self.after_switch(tx);
    }

    pub fn next_tab(&mut self, tx: &mut Tx) {
        self.win.tabs.next();
        self.after_switch(tx);
    }

    pub fn previous_tab(&mut self, tx: &mut Tx) {
        self.win.tabs.previous();
        self.after_switch(tx);
    }

    /// Split on shows a second Pane at the same Location and focuses it; off keeps the Focused
    /// Pane.
    pub fn toggle_split(&mut self, tx: &mut Tx) {
        let on = !self.win.tabs.active().is_split();
        let (prefs, wake) = (self.prefs, self.wakers.all());
        self.win.tabs.active_mut().set_split(on, |at| {
            let mut pane = Pane::new(at.to_path_buf(), &prefs, wake);
            pane.start_load();
            pane
        });
        self.after_switch(tx);
    }

    pub fn toggle_preview(&mut self, tx: &mut Tx) {
        self.win.preview_shown = !self.win.preview_shown;
        self.prefs.preview = self.win.preview_shown;
        self.save_settings();
        tx.instant();
    }

    /// The Settings page's switch, which changes every window.
    pub fn toggle_previews(&mut self, tx: &mut Tx) {
        self.prefs.preview = !self.prefs.preview;
        let on = self.prefs.preview;
        self.windows_mut().for_each(|w| w.preview_shown = on);
        self.save_settings();
        tx.instant();
    }

    fn after_switch(&mut self, tx: &mut Tx) {
        self.commit_rename(tx);
        self.close_overlay(tx);
        self.win.notice = None;
        tx.blur();
        tx.instant();
        self.retitle(tx);
    }

    fn retitle(&self, tx: &mut Tx) {
        tx.set_title(folder_title(self.location()));
    }

    /// Runs a navigation on the Focused Pane: clears the notice and retitles the window.
    fn in_pane(&mut self, tx: &mut Tx, go: impl FnOnce(&mut Pane, &mut Tx)) {
        self.commit_rename(tx);
        self.win.notice = None;
        go(self.pane_mut(), tx);
        self.retitle(tx);
    }

    pub fn navigate(&mut self, to: PathBuf, tx: &mut Tx) {
        self.in_pane(tx, |pane, tx| pane.navigate(to, tx));
    }

    pub fn back(&mut self, tx: &mut Tx) {
        self.in_pane(tx, Pane::back);
    }

    pub fn forward(&mut self, tx: &mut Tx) {
        self.in_pane(tx, Pane::forward);
    }

    pub fn parent(&mut self, tx: &mut Tx) {
        self.in_pane(tx, Pane::parent);
    }

    pub fn open_selected(&mut self, tx: &mut Tx) {
        self.in_pane(tx, Pane::open_selected);
    }

    /// Opens item `name` of Pane `id` (a double-click), focusing that Pane first.
    pub fn open_in(&mut self, id: PaneId, name: &str, tx: &mut Tx) {
        self.focus_pane(id, tx);
        self.in_pane(tx, |pane, tx| pane.open(name, tx));
    }

    /// Selects item `name` of Pane `id` (a click), focusing that Pane.
    pub fn select_in(&mut self, id: PaneId, name: &str, tx: &mut Tx) {
        self.focus_pane(id, tx);
        self.pane_mut().select(name);
    }

    /// ⌘-click: adds item `name` of Pane `id` to the selection, or takes it out.
    pub fn toggle_in(&mut self, id: PaneId, name: &str, tx: &mut Tx) {
        self.focus_pane(id, tx);
        self.pane_mut().listing.toggle_name(name);
    }

    /// ⇧-click: selects from the last selected item to `name`.
    pub fn extend_in(&mut self, id: PaneId, name: &str, tx: &mut Tx) {
        self.focus_pane(id, tx);
        let listing = &mut self.pane_mut().listing;
        if let Some(row) = listing.row_of(name) {
            listing.extend_to_row(row);
        }
    }

    pub fn select(&mut self, name: &str) {
        self.pane_mut().select(name);
    }

    pub fn copy_path(&mut self, tx: &mut Tx) {
        let mut paths = self.pane().selected_items();
        if paths.is_empty() {
            paths.push(self.location().to_path_buf());
        }
        self.win.notice = Some(match paths.as_slice() {
            [path] => format!("Copied {}", path.display()),
            many => format!("Copied {} paths", many.len()),
        });
        let lines: Vec<_> = paths.iter().map(|p| p.to_string_lossy()).collect();
        tx.copy(lines.join("\n"));
    }

    pub fn toggle_hidden(&mut self, tx: &mut Tx) {
        self.prefs.show_hidden = !self.prefs.show_hidden;
        let on = self.prefs.show_hidden;
        for pane in self.panes_mut() {
            pane.set_show_hidden(on, tx);
        }
        self.save_settings();
        tx.instant();
    }

    /// Sorts every Pane by `column`; the column already sorted by flips direction. Size and
    /// dates start largest and newest first, names and kinds A to Z, as Finder's do.
    pub fn sort_by(&mut self, column: Column, tx: &mut Tx) {
        let now = self.prefs.sort;
        self.prefs.sort = Sort {
            column,
            descending: if now.column == column {
                !now.descending
            } else {
                matches!(column, Column::Size | Column::Modified)
            },
        };
        let sort = self.prefs.sort;
        for pane in self.panes_mut() {
            pane.listing.set_sort(sort);
        }
        self.save_settings();
        for (_, pane) in self.win.tabs.active().panes() {
            pane.reveal_selection(tx);
        }
        tx.instant();
    }

    /// Column widths while a divider drags; `save_settings` when it is let go.
    pub fn set_widths(&mut self, widths: Widths) {
        self.prefs.widths = widths;
    }

    /// Persists hidden files, sort and widths, writing only what changed.
    pub fn save_settings(&mut self) {
        self.settings.save(&self.prefs);
    }

    pub fn blood_check(&self) -> Option<Check> {
        self.settings.blood_check()
    }

    pub fn save_blood_check(&mut self, check: &Check) {
        self.settings.save_blood_check(check);
    }

    pub fn open_palette(&mut self, tx: &mut Tx) {
        self.win.overlay = Overlay::Palette(Palette::new());
        tx.focus("palette-field", false);
    }

    /// Turns the path bar into a field holding the Location, all of it selected.
    pub fn start_go_to(&mut self, tx: &mut Tx) {
        let mut edit = TextEdit::default();
        edit.text = self.location().to_string_lossy().into_owned();
        edit.anchor = 0;
        edit.focus = edit.text.len();
        self.win.overlay = Overlay::GoTo(edit);
        tx.focus("path-field", false);
    }

    pub fn close_overlay(&mut self, tx: &mut Tx) {
        match std::mem::replace(&mut self.win.overlay, Overlay::None) {
            Overlay::None => {}
            Overlay::QuickLook(mut view) => view.clear(),
            // Back to the search field that had the keyboard.
            Overlay::Settings { back_to: Some(field), .. } => tx.focus(field, false),
            _ => tx.blur(),
        }
    }

    /// Goes where typed text points: a folder opens, an item opens its folder with it
    /// selected, nothing there leaves the field open with a notice.
    pub fn go_to(&mut self, input: &str, tx: &mut Tx) {
        let path = path_bar::resolve(input, self.location(), &path_bar::home());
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
                self.win.notice = Some(format!("No such folder: {}", path.display()));
            }
        }
    }

    /// A reveal request ("Show in Finder" in another app, "Reveal in Rune Explorer" in Finder):
    /// opens the folder holding `path` in the Focused Pane with it selected.
    pub fn reveal(&mut self, path: &Path, tx: &mut Tx) {
        let (folder, name) = file_viewer::reveal_target(path);
        self.close_overlay(tx);
        if self.location() != folder {
            self.navigate(folder, tx);
        }
        if let Some(name) = name {
            self.select(&name);
            self.pane().reveal_selection(tx);
        }
    }

    /// "Open in Rune Explorer" from Finder: shows folder `path` in the Focused Pane.
    pub fn open_folder(&mut self, path: &Path, tx: &mut Tx) {
        self.close_overlay(tx);
        let folder = path_bar::fold(path);
        if self.location() != folder {
            self.navigate(folder, tx);
        }
    }

    #[cfg(test)]
    fn load(&mut self, tx: &mut Tx) {
        self.pane_mut().load(tx);
    }
}

fn init() -> State {
    let mut s = state_at(start_dir(), Settings::open());
    s.remember = std::env::args_os().len() == 1;
    if s.remember && s.prefs.restore {
        s.restore_session();
    }
    s
}

/// Runs before the first frame with the waker background threads signal, so the first read of
/// $HOME starts before anything is drawn.
fn setup(s: &mut State, wake: Waker) {
    s.wakers.add(MAIN, wake);
    for pane in s.win.tabs.panes_mut() { pane.start_load(); }
}

/// Drains queued reader updates for every Pane of the window, bounded so one frame never absorbs a whole
/// directory; true when anything visible changed. Work left over asks for the next frame.
/// Then points the Preview Panel at the Focused Pane's selection (poll also runs after every
/// handler, so this is the one place the panel follows the selection).
pub fn poll(s: &mut State, _now: f64, tx: &mut Tx) -> bool {
    const MAX_ENTRIES_PER_POLL: usize = 131_072;
    // What only this window shows, and what others show too.
    let mut changed = s.run_errands(tx);
    for layout in std::mem::take(&mut s.restoring) {
        s.open_window(Some(layout), tx);
        changed = true;
    }
    let mut shared = false;
    let mut more = false;
    for pane in s.win.tabs.panes_mut() {
        let polled = pane.poll(MAX_ENTRIES_PER_POLL, tx);
        changed |= polled.changed;
        more |= polled.more;
    }
    shared |= s.poll_viewer();
    shared |= s.poll_dialog();
    shared |= s.poll_blood(tx);
    shared |= s.poll_ops(tx);
    changed |= s.poll_names(tx);
    if let Overlay::Batch(batch) = &mut s.win.overlay {
        changed |= batch.plan();
    }
    if matches!(s.win.overlay, Overlay::QuickLook(_)) {
        if s.prompting() {
            s.close_overlay(tx);
        } else if let Some(path) = s.pane().selected_item() {
            if let Overlay::QuickLook(view) = &mut s.win.overlay {
                view.show(&path);
                changed |= view.needs_attach();
            }
        } else {
            s.close_overlay(tx);
        }
    }
    let target = s.win.preview_drawn().then(|| s.pane().selected_item()).flatten();
    s.win.preview.follow(target.as_deref());
    changed |= s.win.preview.poll();
    if s.win.preview.is_playing() {
        // The position text ("0:12 / 3:45") moves while a preview plays: redraw 4 times a second.
        tx.wake_after(std::time::Duration::from_millis(250));
        changed = true;
    }
    if more {
        tx.wake_after(std::time::Duration::ZERO);
    }
    if tx.frame_id() <= 1 {
        s.retitle(tx);
    }
    if changed || shared {
        tx.instant();
    }
    if !shared {
        tx.local_only();
    }
    changed || shared
}

pub fn on_key(s: &mut State, k: &KeyEvent, tx: &mut Tx) -> bool {
    // A file list snaps to its new state: no row slides or springs on keys (Rune animates
    // `on_key` commits by default, which overlapped old and new rows mid-flight).
    tx.instant();
    if s.prompting() {
        // A dialog takes its own keys; nothing behind it hears the rest (⌘Q still quits).
        return s.shortcuts.action(k, tx).is_some() || !k.mods.cmd;
    }
    if s.win.in_settings() {
        return settings_page::on_key(s, k, tx);
    }
    if matches!(s.win.overlay, Overlay::Batch(_)) {
        if k.key == Key::Escape { s.close_overlay(tx); }
        return !k.mods.cmd || s.shortcuts.action(k, tx).is_some();
    }
    if matches!(s.win.overlay, Overlay::QuickLook(_)) {
        match k.key {
            Key::Escape => s.close_overlay(tx),
            Key::Up | Key::Down if k.mods.is_empty() => { s.pane_mut().key(k, tx); }
            _ if s.shortcuts.action(k, tx) == Some(Action::QuickLook) => Action::QuickLook.run(s, tx),
            _ => return !k.mods.cmd || s.shortcuts.action(k, tx).is_some(),
        }
        return true;
    }
    // With an overlay open, plain keys are its own, even once its field has lost focus: ⌫ and
    // Return must not reach the files behind it.
    let plain = !k.mods.cmd && !k.mods.ctrl;
    let for_overlay = plain && !matches!(s.win.overlay, Overlay::None);
    // What a focused search field passes on, such as ⌘⌫ with nothing to delete, was meant for the
    // text and never for the files.
    let typing = search_bar::typing(tx);
    if !for_overlay
        && !(typing && plain)
        && let Some(action) = s.shortcuts.action(k, tx)
    {
        if typing && action.changes_files() {
            return true;
        }
        if s.win.rename.is_some() {
            if action.changes_files() {
                return true;
            }
            s.commit_rename(tx);
        }
        if action != Action::CommandPalette {
            s.close_overlay(tx);
        }
        action.run(s, tx);
        return true;
    }
    if !matches!(s.win.overlay, Overlay::None) {
        // The overlay's field has its own keys; one that lost focus still closes on Escape.
        if k.key == Key::Escape {
            s.close_overlay(tx);
            return true;
        }
        return false;
    }
    if s.win.rename.is_some() {
        if k.key == Key::Escape {
            s.cancel_rename(tx);
            return true;
        }
        return false;
    }
    if !plain || typing {
        return false;
    }
    if k.key == Key::Escape && s.pane().search.is_some() {
        s.close_search(tx);
        return true;
    }
    if k.key == Key::Up && s.leave_results(tx) {
        return true;
    }
    // Moving the selection concerns this window alone: the others needn't redraw.
    tx.local_only();
    s.pane_mut().key(k, tx)
}

/// Reveal requests from other apps (`NSFileViewer`, ADR 0002) arrive as open-documents Apple
/// Events; a batch reveals its last path.
fn on_open_files(s: &mut State, paths: &[PathBuf], tx: &mut Tx) {
    if let Some(path) = paths.last() {
        s.in_front(Errand::Reveal(path.clone()), tx);
    }
}

/// `runeexplorer://` links from the Finder Extension.
fn on_open_url(s: &mut State, url: &str, tx: &mut Tx) {
    match file_viewer::parse_link(url) {
        Some(Request::Open(path)) => s.in_front(Errand::OpenFolder(path), tx),
        Some(Request::Reveal(path)) => s.in_front(Errand::Reveal(path), tx),
        None => {}
    }
}

pub fn titlebar() -> rune::Titlebar {
    rune::Titlebar::new(crate::view::TITLEBAR_H)
}

/// The window buttons sit centred in the view's titlebar band.
pub fn chrome() -> rune::Chrome {
    let buttons_y = (crate::view::TITLEBAR_H - rune::Chrome::TRAFFIC_LIGHT) / 2.0;
    rune::Chrome {
        full_size_content: true,
        traffic_lights: Some((buttons_y + 2.0, buttons_y)),
        drag_regions: true,
    }
}

/// The app with its first window. Closing the window (⌘W on the last Tab) keeps the app running; the Dock icon reopens it.
pub fn app() -> rune::App<State> {
    let app = app_of(spec(), &Shortcuts::load(&Settings::open()));
    let _ = windows::APP.set(app.handle());
    app
}

fn app_of(spec: AppSpec<State>, shortcuts: &Shortcuts) -> rune::App<State> {
    let mut app = rune::App::new(spec)
        .titlebar(titlebar())
        .chrome(chrome())
        .keep_running()
        .turn_scope_with_key(windows::enter, |_, _| {})
        .on_focus(windows::on_focus)
        .on_placement(windows::on_placement)
        .on_close(windows::on_close)
        .on_open_files(on_open_files)
        .on_quit_request(|s, _| {
            if s.may_quit() {
                QuitResponse::Quit
            } else {
                QuitResponse::Defer
            }
        })
        .on_quit_cleanup(QUIT_CLEANUP, |s, cleanup, _| {
            if s.remember { s.save_session(); }
            let stopped = s.stop_for_quit();
            std::thread::spawn(move || {
                stopped();
                cleanup.finish();
            });
        })
        .on_open_url(on_open_url);
    for item in crate::actions::menu_items(shortcuts) {
        app = app.menu_item(item);
    }
    app
}

/// How long quitting waits for stopped operations to remove their half-made copies.
const QUIT_CLEANUP: Duration = Duration::from_secs(5);

/// A window's content size in points, until the user resizes one.
pub const WINDOW_SIZE: (f32, f32) = (960.0, 620.0);

fn spec() -> AppSpec<State> {
    AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::new(
            "Rune Explorer",
            crate::bench::window_size().unwrap_or(WINDOW_SIZE),
            init,
            crate::view::view,
        )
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
    wait_loaded(&mut rt);
    rt
}

/// The whole app, headless, on `dir`: unlike `test_runtime` it can open more windows.
#[cfg(test)]
pub fn test_app(dir: PathBuf) -> rune::Runtime<State> {
    let spec = AppSpec {
        init: || state_at(PathBuf::from("/var/empty"), Settings::memory()),
        setup: None,
        ..spec()
    };
    let mut rt = app_of(spec, &Shortcuts::default()).headless_runtime(WINDOW_SIZE, rune::Env::new(true, 1.0));
    rt.state = state_at(dir, Settings::memory());
    rt.use_clipboard(&rune::clipboard::memory());
    rt.update(|s: &mut State, tx: &mut Tx| s.load(tx));
    wait_loaded(&mut rt);
    rt
}

/// Frames until every Pane has finished loading, then one more.
#[cfg(test)]
pub fn wait_loaded(rt: &mut rune::Runtime<State>) {
    use crate::listing::LoadState;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while rt.state.win.tabs.iter().any(|t| {
        t.panes()
            .any(|(_, p)| matches!(p.listing.load_state(), LoadState::Loading))
    }) {
        assert!(
            std::time::Instant::now() < deadline,
            "listing never finished loading"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
        rt.frame(1.0 / 60.0);
    }
    rt.frame(1.0 / 60.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_reader::Kind;
    use crate::listing::LoadState;
    use rune::{Env, Key, Mods, Runtime};
    use std::fs;
    use std::thread;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    const SHIFT: Mods = Mods {
        shift: true,
        cmd: false,
        alt: false,
        ctrl: false,
        logo: false,
    };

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
        while !(matches!(rt.state.pane().listing.load_state(), LoadState::Done)
            && rt.state.pane().listing.len() == 3)
        {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for listing: len={} state={:?}",
                rt.state.pane().listing.len(),
                rt.state.pane().listing.load_state()
            );
            thread::sleep(Duration::from_millis(2));
            rt.frame(1.0 / 60.0);
        }
        rt.frame(0.0);

        assert_eq!(rt.state.pane().listing.len(), 3);
        assert_eq!(&*rt.state.pane().listing.get(0).name, "sub");
        assert_eq!(&*rt.state.pane().listing.get(1).name, "a.txt");
        assert_eq!(&*rt.state.pane().listing.get(2).name, "b.txt");
        for row in ["sub", "a.txt", "b.txt"] {
            assert!(rt.find(row).is_some(), "row {row} was not rendered");
        }

        assert_eq!(rt.state.pane().listing.selected(), None);
        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.pane().listing.selected(), Some("sub"));
        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.pane().listing.selected(), Some("a.txt"));

        fs::remove_dir_all(&dir).unwrap();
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
        assert_eq!(rt.state.pane().listing.len(), 4, "dotfile hidden by default");

        // Type-to-select by prefix: "b" then "r" picks bravo.txt, not beta.txt.
        press(&mut rt, Key::Text("b".into()), Mods::default());
        assert_eq!(rt.state.pane().listing.selected(), Some("beta.txt"));
        press(&mut rt, Key::Text("r".into()), Mods::default());
        assert_eq!(rt.state.pane().listing.selected(), Some("bravo.txt"));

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
        assert_eq!(rt.state.pane().listing.len(), 5);
        assert_eq!(rt.state.pane().listing.selected(), Some("bravo.txt"));

        // ⇧Return opens a folder; Cmd+Up returns with the folder we came from selected.
        press(&mut rt, Key::Home, Mods::default());
        assert_eq!(rt.state.pane().listing.selected(), Some("inner"));
        press(&mut rt, Key::Enter, SHIFT);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.pane().history.current(), dir.join("inner"));
        press(&mut rt, Key::Up, cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.pane().history.current(), dir);
        assert_eq!(rt.state.pane().listing.selected(), Some("inner"));

        // Cmd+[ / Cmd+] walk the history.
        press(&mut rt, Key::Command('['), cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.pane().history.current(), dir.join("inner"));
        press(&mut rt, Key::Command(']'), cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.pane().history.current(), dir);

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
            rt.state.pane().history.current(),
            here,
            "the start path is not resolved"
        );
        let kind_of = |rt: &Runtime<State>, name: &str| {
            let row = rt.state.pane().listing.row_of(name).unwrap();
            rt.state.pane().listing.get(row).kind
        };
        assert_eq!(kind_of(&rt, "shortcut"), Kind::SymlinkDir);
        assert_eq!(kind_of(&rt, "note-link"), Kind::Symlink);
        // Listed with the folders: shortcut, then the files.
        let names: Vec<_> = (0..rt.state.pane().listing.len())
            .map(|r| rt.state.pane().listing.get(r).name.to_string())
            .collect();
        assert_eq!(names, ["shortcut", "note-link", "note.txt"]);

        // Opening the symlink lists the real folder under the symlink's path.
        rt.update(|s: &mut State, _: &mut Tx| s.select("shortcut"));
        press(&mut rt, Key::Enter, SHIFT);
        wait_loaded(&mut rt);
        let shortcut = here.join("shortcut");
        assert_eq!(rt.state.pane().history.current(), shortcut);
        assert_eq!(rt.state.pane().listing.len(), 1);
        assert_eq!(&*rt.state.pane().listing.get(0).name, "inside");
        assert!(rt.find("crumb-0").is_some());

        // Deeper, then Cmd+Up twice walks back through the symlink, not to `elsewhere`.
        rt.update(|s: &mut State, _: &mut Tx| s.select("inside"));
        press(&mut rt, Key::Enter, SHIFT);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.pane().history.current(), shortcut.join("inside"));
        let cmd = Mods {
            cmd: true,
            ..Mods::default()
        };
        press(&mut rt, Key::Up, cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.pane().history.current(), shortcut);
        assert_eq!(rt.state.pane().listing.selected(), Some("inside"));
        press(&mut rt, Key::Up, cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.pane().history.current(), here);
        assert_eq!(rt.state.pane().listing.selected(), Some("shortcut"));

        // Back returns to the symlinked path too.
        press(&mut rt, Key::Command('['), cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.pane().history.current(), shortcut);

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
        while matches!(rt.state.pane().listing.load_state(), LoadState::Loading) {
            frame(&mut rt, &mut load);
            thread::sleep(Duration::from_millis(1));
        }
        eprintln!(
            "loaded {} rows in {:.1}ms",
            rt.state.pane().listing.len(),
            started.elapsed().as_secs_f64() * 1e3
        );
        rt.frame(1.0 / 120.0);
        let first = rt.state.pane().listing.get(0).name.to_string();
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
        assert_eq!(rt.state.pane().listing.selected_row(), Some(299));
        report("arrow-down", keys);

        let list = rt.state.pane().list_key();
        let (x, y) = rt.find(&list).expect("list viewport");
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
        while matches!(rt.state.pane().listing.load_state(), LoadState::Loading) {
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

    /// Tabs and Split from the keyboard: each Pane keeps its own Location and history, keys go
    /// to the Focused Pane, and Split off keeps the Focused Pane.
    #[test]
    fn tabs_and_split_keep_each_panes_location_and_history() {
        let root = std::env::temp_dir().join(format!("rune_explorer_tabs_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("left/inner")).unwrap();
        fs::create_dir_all(root.join("right")).unwrap();
        let cmd = Mods {
            cmd: true,
            ..Mods::default()
        };
        let mut rt = test_runtime(root.join("left"));

        // ⌘\ splits: the new right Pane opens at the same Location and takes focus.
        press(&mut rt, Key::Command('\\'), cmd);
        wait_loaded(&mut rt);
        assert!(rt.state.win.tabs.active().is_split());
        assert_eq!(rt.state.win.tabs.active().focus(), Side::Right);
        assert_eq!(rt.state.location(), root.join("left"));
        rt.update(|s: &mut State, tx: &mut Tx| s.navigate(root.join("right"), tx));
        wait_loaded(&mut rt);

        // ⌥⌘← focuses the left Pane; ⇧Return opens its selection there only.
        let alt_cmd = Mods {
            cmd: true,
            alt: true,
            ..Mods::default()
        };
        press(&mut rt, Key::Left, alt_cmd);
        assert_eq!(rt.state.win.tabs.active().focus(), Side::Left);
        press(&mut rt, Key::Down, Mods::default());
        press(&mut rt, Key::Enter, SHIFT);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.location(), root.join("left/inner"));
        let locations: Vec<_> = rt
            .state
            .win
            .tabs
            .active()
            .panes()
            .map(|(_, p)| p.location().to_path_buf())
            .collect();
        assert_eq!(locations, [root.join("left/inner"), root.join("right")]);
        // Back in the left Pane walks the left history, not the right one.
        press(&mut rt, Key::Command('['), cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.location(), root.join("left"));

        // Split off keeps the Focused Pane (left), on ⌘\ again.
        press(&mut rt, Key::Command('\\'), cmd);
        assert!(!rt.state.win.tabs.active().is_split());
        assert_eq!(rt.state.location(), root.join("left"));
        assert!(rt.state.pane().history.can_forward(), "its history came along");

        // ⌘T opens a Tab at the same Location; ⌘W closes it; ⌃Tab cycles.
        press(&mut rt, Key::Command('t'), cmd);
        wait_loaded(&mut rt);
        assert_eq!(rt.state.win.tabs.len(), 2);
        assert_eq!(rt.state.win.tabs.active_index(), 1);
        assert_eq!(rt.state.location(), root.join("left"));
        assert!(!rt.state.pane().history.can_back(), "a new Tab starts its own history");
        press(
            &mut rt,
            Key::Tab,
            Mods {
                ctrl: true,
                ..Mods::default()
            },
        );
        assert_eq!(rt.state.win.tabs.active_index(), 0);
        press(&mut rt, Key::Command('2'), cmd);
        assert_eq!(rt.state.win.tabs.active_index(), 1);
        press(&mut rt, Key::Command('w'), cmd);
        assert_eq!(rt.state.win.tabs.len(), 1);

        fs::remove_dir_all(&root).unwrap();
    }
}
