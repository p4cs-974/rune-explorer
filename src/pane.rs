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

    /// The selected item's path, else the Location's.
    pub fn selected_path(&self) -> PathBuf {
        self.selected_item()
            .unwrap_or_else(|| self.location().to_path_buf())
    }

    pub fn reveal_selection(&self, tx: &mut Tx) {
        if let Some(name) = self.listing.selected() {
            tx.scroll_into_view_in(self.list_key(), name);
        }
    }

    /// Starts reading the Location into a fresh listing (keeping hidden files and sort).
    pub fn start_load(&mut self) {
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
                    self.listing.push(batch);
                    got_entries = true;
                    changed = true;
                    if drained >= budget {
                        more = true;
                        break;
                    }
                }
                Update::Done => {
                    if matches!(self.listing.load_state(), LoadState::Loading) {
                        self.listing.finish();
                        changed = true;
                    }
                }
                Update::Failed(err) => {
                    self.listing.fail(err);
                    changed = true;
                }
            }
        }
        if got_entries {
            self.reveal_selection(tx);
        }
        Polled { changed, more }
    }

    /// The list's own keys: arrows, Home/End, Return and type-to-select. True when handled.
    pub fn key(&mut self, k: &KeyEvent, tx: &mut Tx) -> bool {
        match &k.key {
            Key::Up => self.listing.move_selection(-1),
            Key::Down => self.listing.move_selection(1),
            Key::Home => self.listing.select_row(0),
            Key::End => self
                .listing
                .select_row(self.listing.len().saturating_sub(1)),
            Key::Enter => {
                self.open_selected(tx);
                return true;
            }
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
