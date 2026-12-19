//! The file operation commands: what each key, drop and dialog button asks the Operation Queue
//! for, and what the window does when a job finishes (refresh the Panes it touched, select what
//! it put there, file it in the Undo History, say what went wrong). The queue and the history are
//! the app's, not a Pane's, so one of each covers every Tab and window.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::{ClipboardContent, TextEdit, Tx, Waker};

use crate::app::{State, folder_title};
use crate::fs_reader::leaf;
use crate::ops::names;
use crate::ops::queue::{Finished, JobStatus};
use crate::ops::{Answer, Choice, Clash, Direction, History, JobId, Outcome, Queue, Request, Step};
use crate::pane::{Pane, PaneId};
use crate::windows::Overlay;

/// A job shorter than this never shows in the operations strip.
const SHOW_AFTER: Duration = Duration::from_millis(400);
/// What a job put in place is selected only if it finished this soon: later, the user is
/// already doing something else.
const SELECT_WITHIN: Duration = Duration::from_secs(3);

/// The outright-delete confirmation.
pub struct ConfirmDelete {
    pub items: Vec<PathBuf>,
    pub dont_ask_again: bool,
}

/// The name field open on a row.
pub struct Rename {
    pub pane: PaneId,
    /// The item it renames, and its row's name in the listing (a path for a search result).
    item: PathBuf,
    pub name: Box<str>,
    pub edit: TextEdit,
    /// Why the last try was refused; the field stays open.
    pub refused: Option<String>,
    job: Option<JobId>,
    /// What its job came to, for its window to act on: why the name was refused, or `None`.
    answer: Option<Option<String>>,
}

pub struct FileOps {
    queue: Queue,
    history: History,
    /// What ⌘X put on the clipboard: ⌘V moves exactly these, and copies anything else.
    cut: Vec<PathBuf>,
    /// The same items, which every visible row looks itself up in.
    cut_rows: HashSet<PathBuf>,
    /// The Pane each running job was asked from.
    asked_from: Vec<(JobId, PaneId)>,
    /// ⌘Z and ⇧⌘Z presses not yet run, and the Pane they came from: one at a time, in order.
    reverts: VecDeque<(Direction, PaneId)>,
    /// Jobs the strip showed at the last poll.
    shown: usize,
    /// ⌘Q was pressed while jobs ran; a second one stops them.
    quit_asked: bool,
}

impl FileOps {
    pub fn new(wake: Waker) -> FileOps {
        FileOps {
            queue: Queue::new(wake),
            history: History::default(),
            cut: Vec::new(),
            cut_rows: Default::default(),
            asked_from: Vec::new(),
            reverts: VecDeque::new(),
            shown: 0,
            quit_asked: false,
        }
    }

    /// The jobs the operations strip lists: those running a while and those with a question.
    pub fn shown_jobs(&self) -> impl Iterator<Item = &JobStatus> {
        self.queue
            .jobs()
            .iter()
            .filter(|j| j.clash.is_some() || j.started.elapsed() >= SHOW_AFTER)
    }

    pub fn is_running(&self) -> bool {
        !self.queue.jobs().is_empty()
    }

    pub fn can_undo(&self) -> bool {
        self.history.undo_label().is_some()
    }

    pub fn can_redo(&self) -> bool {
        self.history.redo_label().is_some()
    }

    pub fn is_cut(&self, location: &Path, name: &str) -> bool {
        !self.cut.is_empty() && self.cut_rows.contains(&location.join(name))
    }
}

/// `path` without the `/private` that `/tmp`, `/var` and `/etc` resolve to, so both spellings of
/// a folder compare equal without asking the disk.
fn spelled(path: &Path) -> &Path {
    match path.strip_prefix("/private") {
        Ok(rest) if ["tmp", "var", "etc"].iter().any(|d| rest.starts_with(d)) => {
            // "/private/tmp/x" minus "/private" keeps its leading slash.
            let bytes = path.as_os_str().as_encoded_bytes();
            Path::new(std::str::from_utf8(&bytes["/private".len()..]).unwrap_or_default())
        }
        _ => path,
    }
}

pub fn is_zip(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".zip")
}

fn same_place(a: &Path, b: &Path) -> bool {
    spelled(a) == spelled(b)
}

/// Every path a step changed.
fn changed_paths(step: &Step) -> Vec<&Path> {
    match step {
        Step::Moved { from, to, .. } => vec![from, to],
        Step::Copied { to, .. } | Step::Untrashed { to, .. } => vec![to],
        Step::Created { path, .. } | Step::Removed { path, .. } => vec![path],
        Step::Trashed { from, .. } => vec![from],
    }
}

/// Whether a step put an item somewhere it wasn't: a search may have more to find then. Renaming
/// in place doesn't count: the result keeps its row, even if its new name no longer matches.
fn adds_item(step: &Step) -> bool {
    match step {
        Step::Moved { from, to, .. } => from.parent() != to.parent(),
        Step::Copied { .. } | Step::Untrashed { .. } | Step::Created { .. } => true,
        Step::Removed { .. } | Step::Trashed { .. } => false,
    }
}

/// Renames and takes out the results in `pane` that a job renamed or took away, at once: searching
/// a big folder again would leave them there for seconds.
fn follow_in_results(pane: &mut Pane, location: &Path, outcome: &Outcome) {
    let below = |path: &Path| {
        let name = spelled(path).strip_prefix(location).ok()?.to_str()?;
        Some(name.to_string())
    };
    let mut now: HashMap<String, Option<String>> = HashMap::new();
    let gone = outcome.deleted.iter().map(PathBuf::as_path);
    let gone = gone.chain(outcome.steps.iter().filter_map(|step| match step {
        Step::Trashed { from, .. } => Some(from.as_path()),
        Step::Removed { path, .. } => Some(path.as_path()),
        _ => None,
    }));
    now.extend(gone.filter_map(|path| Some((below(path)?, None))));
    for step in &outcome.steps {
        if let Step::Moved { from, to, .. } = step
            && let Some(old) = below(from)
        {
            // An item a batch moved aside for a moment: where it ended up is what counts.
            let was_aside = old
                .rsplit('/')
                .next()
                .is_some_and(|leaf| leaf.starts_with(".rename-"));
            let first = now
                .iter()
                .find(|(_, to)| was_aside && to.as_ref() == Some(&old));
            let old = first.map(|(name, _)| name.clone()).unwrap_or(old);
            now.insert(old, below(to));
        }
    }
    if now.is_empty() {
        return;
    }
    pane.listing.amend(|name| {
        // The item itself, or a folder it is in.
        let ends = name.match_indices('/').map(|(at, _)| at);
        for end in ends.chain([name.len()]) {
            if let Some(now) = now.get(&name[..end]) {
                return now.as_ref().map(|now| format!("{now}{}", &name[end..]).into());
            }
        }
        Some(name.into())
    });
}

/// "“a.txt”", or "3 items".
fn count(items: &[PathBuf]) -> String {
    match items {
        [one] => format!("“{}”", folder_title(one)),
        many => format!("{} items", many.len()),
    }
}

/// The titlebar's line about a finished job: what failed first, else what was left alone, else
/// what an undo or redo did. A plain success says nothing: the list shows it.
fn report(direction: Direction, outcome: &Outcome) -> Option<String> {
    let verb = match direction {
        Direction::Forward => "",
        Direction::Undo => "Undo ",
        Direction::Redo => "Redo ",
    };
    if let Some(first) = outcome.errors.first() {
        let more = outcome.errors.len() - 1;
        return Some(match more {
            0 => first.clone(),
            n => format!("{first} (and {n} more)"),
        });
    }
    if let Some((item, why)) = outcome.skipped.first() {
        let name = folder_title(item);
        return Some(match outcome.skipped.len() - 1 {
            0 => format!("{verb}{} left “{name}” alone: {why}.", outcome.label),
            n => format!(
                "{verb}{} left “{name}” ({why}) and {n} more alone.",
                outcome.label
            ),
        });
    }
    if outcome.cancelled {
        return Some(format!("{verb}{} stopped.", outcome.label));
    }
    match direction {
        Direction::Forward => None,
        Direction::Undo => Some(format!("Undid {}.", outcome.label)),
        Direction::Redo => Some(format!("Redid {}.", outcome.label)),
    }
}

impl State {
    fn submit(&mut self, request: Request, direction: Direction, pane: PaneId) -> JobId {
        self.win.notice = None;
        let id = self.ops.queue.submit(request, direction);
        self.ops.asked_from.push((id, pane));
        id
    }

    pub(crate) fn ask(&mut self, request: Request) -> JobId {
        let pane = self.pane().id;
        self.submit(request, Direction::Forward, pane)
    }

    /// The name field open on row `name` of `pane`.
    pub fn renaming(&self, pane: PaneId, name: &str) -> Option<&Rename> {
        self.win
            .rename
            .as_ref()
            .filter(|r| r.pane == pane && *r.name == *name)
    }

    /// Whether this window has a dialog up: commands wait until it is answered.
    pub fn prompting(&self) -> bool {
        self.win.confirm.is_some() || self.clash().is_some()
    }

    /// The Name Clash to ask about now in this window, if any: one of an operation asked for
    /// here, or of one whose own window is gone. It waits while the user is typing elsewhere, so a
    /// Return meant for a name field can't answer it.
    pub fn clash(&self) -> Option<(JobId, &Clash)> {
        let typing = !matches!(self.win.overlay, Overlay::None)
            || self.win.rename.is_some()
            || self.win.confirm.is_some();
        if typing {
            return None;
        }
        self.ops.queue.jobs().iter().find_map(|job| {
            let clash = job.clash.as_ref()?;
            let asked = self.ops.asked_from.iter().find(|(id, _)| *id == job.id);
            self.is_home_of(asked.map(|(_, pane)| *pane))
                .then_some((job.id, clash))
        })
    }

    pub fn answer_clash(&mut self, choice: Choice, tx: &mut Tx) {
        let Some((id, clash)) = self.clash() else {
            return;
        };
        if choice == Choice::Merge && !clash.can_merge() {
            return;
        }
        let apply_to_all = std::mem::take(&mut self.win.apply_to_all);
        self.ops.queue.answer(
            id,
            Answer {
                choice,
                apply_to_all,
            },
        );
        tx.blur();
    }

    pub fn cancel_job(&mut self, id: JobId, tx: &mut Tx) {
        self.ops.queue.cancel(id);
        self.win.apply_to_all = false;
        tx.blur();
    }

    /// ⌘.: stops every running operation; what they did so far can be undone.
    pub fn cancel_jobs(&mut self) {
        drop(self.ops.queue.cancel_all());
    }

    /// ⌘C, and ⌘X with `cut`: the selected items go on the clipboard as files, for Finder too.
    pub fn copy_items(&mut self, cut: bool, tx: &mut Tx) {
        let items = self.pane().selected_items();
        if items.is_empty() {
            return;
        }
        let verb = if cut { "Cut" } else { "Copied" };
        self.win.notice = Some(format!("{verb} {}.", count(&items)));
        tx.copy_rich(ClipboardContent::default().with_files(items.iter().cloned()));
        self.ops.cut = if cut { items } else { Vec::new() };
        self.ops.cut_rows = self.ops.cut.iter().cloned().collect();
    }

    /// ⌘V, and ⌥⌘V with `move_them`: puts the clipboard's files in the Focused Pane's Location.
    /// Files that ⌘X put there move; others are copied. A search closes, to show them arrive.
    pub fn paste(&mut self, move_them: bool, tx: &mut Tx) {
        self.close_search(tx);
        let (pane, into) = (self.pane().id, self.location().to_path_buf());
        // macOS takes about 8 s to hand over 10,000 files, and no operation runs until then.
        self.win.notice = Some("Pasting…".to_string());
        tx.read_clipboard(move |s: &mut State, content, _| {
            let items = content.files().to_vec();
            if items.is_empty() {
                s.win.notice = Some("No files on the clipboard.".to_string());
                return;
            }
            let cut = items.len() == s.ops.cut.len()
                && items.iter().zip(&s.ops.cut).all(|(a, b)| same_place(a, b));
            let request = if move_them || cut {
                s.ops.cut.clear();
                Request::Move { items, into }
            } else {
                Request::Copy { items, into }
            };
            s.submit(request, Direction::Forward, pane);
        });
    }

    pub fn duplicate(&mut self) {
        let items = self.pane().selected_items();
        if !items.is_empty() {
            self.ask(Request::Duplicate { items });
        }
    }

    pub fn compress(&mut self) {
        let items = self.pane().selected_items();
        if let Some(into) = items
            .first()
            .and_then(|item| item.parent())
            .map(Path::to_path_buf)
        {
            self.ask(Request::Compress { items, into });
        }
    }

    /// Extracts the selected ZIP files, each into the folder it is in.
    pub fn extract(&mut self) {
        let mut items = self.pane().selected_items();
        items.retain(|item| is_zip(&item.to_string_lossy()));
        if !items.is_empty() {
            self.ask(Request::Extract { items });
        }
    }

    pub fn new_folder(&mut self, tx: &mut Tx) {
        self.close_search(tx);
        let into = self.location().to_path_buf();
        self.ask(Request::NewFolder { into });
    }

    /// ⌫
    pub fn move_to_trash(&mut self) {
        let items = self.pane().selected_items();
        if !items.is_empty() {
            self.ask(Request::Trash { items });
        }
    }

    /// ⌘⌫: deletes outright, after the confirmation unless it was turned off.
    pub fn delete(&mut self) {
        let items = self.pane().selected_items();
        if items.is_empty() {
            return;
        }
        if self.prefs.confirm_delete {
            self.win.confirm = Some(ConfirmDelete {
                items,
                dont_ask_again: false,
            });
        } else {
            self.ask(Request::Delete { items });
        }
    }

    /// Closes the delete confirmation, deleting when `yes`. "Don't ask again" counts only then.
    pub fn answer_delete(&mut self, yes: bool, tx: &mut Tx) {
        let Some(confirm) = self.win.confirm.take() else {
            return;
        };
        tx.blur();
        if yes {
            if confirm.dont_ask_again {
                self.prefs.confirm_delete = false;
                self.save_settings();
            }
            self.ask(Request::Delete {
                items: confirm.items,
            });
        }
    }

    pub fn toggle_confirm_delete(&mut self) {
        self.prefs.confirm_delete = !self.prefs.confirm_delete;
        self.save_settings();
    }

    /// ⌘Z and ⇧⌘Z. Presses queue up, so a burst undoes step by step in order.
    pub fn revert(&mut self, direction: Direction, tx: &mut Tx) {
        self.ops.reverts.push_back((direction, self.pane().id));
        self.run_reverts(tx);
    }

    /// Runs the next waiting undo or redo, unless one is running or an operation has only just
    /// started: ⌫ then ⌘Z must undo that ⌫. A long copy doesn't hold undo up.
    fn run_reverts(&mut self, tx: &mut Tx) {
        let Some(&(direction, pane)) = self.ops.reverts.front() else {
            return;
        };
        let busy = self.ops.queue.jobs().iter().any(|j| {
            j.direction != Direction::Forward
                || (j.clash.is_none() && j.started.elapsed() < SHOW_AFTER)
        });
        if busy {
            tx.wake_after(Duration::from_millis(50));
            return;
        }
        self.ops.reverts.pop_front();
        let record = match direction {
            Direction::Redo => self.ops.history.take_redo(),
            _ => self.ops.history.take_undo(),
        };
        match record {
            Some(record) => {
                self.submit(Request::Revert(record), direction, pane);
            }
            None => {
                self.ops.reverts.clear();
                let what = if direction == Direction::Redo {
                    "redo"
                } else {
                    "undo"
                };
                self.home_of_mut(Some(pane)).notice = Some(format!("Nothing to {what}."));
            }
        }
    }

    /// Files dropped on Pane `pane`, or on its folder `folder`: copied there. Items that are
    /// already in that folder stay as they are.
    pub fn drop_files(&mut self, pane: PaneId, folder: Option<&str>, files: &[PathBuf]) {
        self.win.drop_over = None;
        let Some(location) = self.win.tabs.pane(pane).map(|p| p.location().to_path_buf()) else {
            return;
        };
        let into = match folder {
            Some(name) => location.join(name),
            None => location,
        };
        let items: Vec<PathBuf> = files
            .iter()
            .filter(|f| !f.parent().is_some_and(|p| same_place(p, &into)) && **f != into)
            .cloned()
            .collect();
        if !items.is_empty() {
            self.submit(Request::Copy { items, into }, Direction::Forward, pane);
        }
    }

    /// A file drag entered (`over`) or left Pane `pane`, or its folder `folder`.
    pub fn hover_drop(&mut self, pane: PaneId, folder: Option<&str>, over: bool) {
        let here = Some((pane, folder.map(str::to_string)));
        if over {
            self.win.drop_over = here;
        } else if self.win.drop_over == here {
            self.win.drop_over = None;
        }
    }

    /// What a drag that starts on item `name` of Pane `id` carries: the whole selection when the
    /// item is part of it, else that item.
    pub fn dragged_from(&self, id: PaneId, name: &str) -> Vec<PathBuf> {
        match self.win.tabs.pane(id) {
            Some(pane) if pane.listing.is_selected(name) => pane.selected_items(),
            Some(pane) => vec![pane.location().join(name)],
            None => Vec::new(),
        }
    }

    /// Opens the name field on the selected item, its name selected up to the extension.
    pub fn start_rename(&mut self, tx: &mut Tx) {
        if self.pane().listing.selection_len() > 1 {
            self.win.overlay =
                Overlay::Batch(crate::batch::Batch::new(self.pane().selected_items()));
            tx.focus(crate::batch::FIRST, false);
            return;
        }
        let pane = self.pane();
        let Some(row) = pane.listing.selected_row() else {
            return;
        };
        let entry = pane.listing.get(row);
        let name = entry.name.clone();
        let is_dir = entry.kind == crate::fs_reader::Kind::Dir;
        let selected = names::rename_selection(entry.leaf(), is_dir);
        let mut edit = TextEdit::new(entry.leaf());
        edit.anchor = selected.start;
        edit.focus = selected.end;
        let (pane_id, item) = (pane.id, pane.location().join(&*name));
        pane.reveal_selection(tx);
        tx.focus_when_shown_in(pane.list_key(), RENAME_FIELD, false);
        self.win.rename = Some(Rename {
            pane: pane_id,
            item,
            name,
            edit,
            refused: None,
            job: None,
            answer: None,
        });
    }

    /// Return in the name field, or the field losing focus. An unchanged name just closes it; a
    /// refused one leaves it open with the reason.
    pub fn commit_rename(&mut self, tx: &mut Tx) {
        let Some(rename) = &self.win.rename else {
            return;
        };
        if rename.job.is_some() {
            return;
        }
        let (pane, to) = (rename.pane, rename.edit.text.clone());
        if to == leaf(&rename.name) {
            return self.cancel_rename(tx);
        }
        let item = rename.item.clone();
        let id = self.submit(Request::Rename { item, to }, Direction::Forward, pane);
        if let Some(rename) = &mut self.win.rename {
            rename.job = Some(id);
            rename.refused = None;
        }
    }

    pub fn cancel_rename(&mut self, tx: &mut Tx) {
        if self.win.rename.take().is_some() {
            tx.blur();
        }
    }

    /// Takes in what the queue reports, for every window; true when anything visible changed.
    pub fn poll_ops(&mut self, tx: &mut Tx) -> bool {
        let (mut changed, finished) = self.ops.queue.poll();
        for job in finished {
            self.finish(job);
        }
        self.run_reverts(tx);
        let shown = self.ops.shown_jobs().count();
        changed |= shown != self.ops.shown;
        self.ops.shown = shown;
        if shown < self.ops.queue.jobs().len() {
            tx.wake_after(SHOW_AFTER);
        }
        if !self.ops.is_running() {
            self.ops.quit_asked = false;
        }
        changed
    }

    /// Moves this window's name field along: closes or reopens it once its job is done, and opens
    /// it on a new folder once that is listed. True when anything visible changed.
    pub fn poll_names(&mut self, tx: &mut Tx) -> bool {
        let answer = self.win.rename.as_mut().and_then(|r| r.answer.take());
        let answered = answer.is_some();
        if let (Some(refused), Some(rename)) = (answer, self.win.rename.as_mut()) {
            let pane = self.win.tabs.active().focused();
            let still_there = pane.id == rename.pane && pane.location().join(&*rename.name) == rename.item;
            if still_there && refused.is_some() {
                rename.job = None;
                rename.refused = refused;
                tx.focus_when_shown_in(pane.list_key(), RENAME_FIELD, false);
            } else {
                if refused.is_some() {
                    self.win.notice = refused;
                }
                self.cancel_rename(tx);
            }
        }
        let Some((pane, name)) = &self.win.name_next else {
            return answered;
        };
        if self.pane().id != *pane {
            self.win.name_next = None;
        } else if self.pane().listing.selected() == Some(name)
            && self.pane().listing.selected_row().is_some()
        {
            self.win.name_next = None;
            self.start_rename(tx);
            return true;
        }
        answered
    }

    fn finish(&mut self, job: Finished) {
        let Finished {
            id,
            direction,
            took,
            outcome,
        } = job;
        let asked_from = self
            .ops
            .asked_from
            .iter()
            .position(|(job, _)| *job == id)
            .map(|at| self.ops.asked_from.swap_remove(at).1);

        for rename in self.windows_mut().filter_map(|w| w.rename.as_mut()) {
            if rename.job == Some(id) {
                rename.answer = Some(outcome.refused.clone());
            }
        }
        self.refresh_after(&outcome, asked_from.filter(|_| took < SELECT_WITHIN));
        let window = self.home_of_mut(asked_from);
        if let Some(text) = report(direction, &outcome) {
            window.notice = Some(text);
        }
        if let (Some(pane), Direction::Forward, [Step::Created { path, .. }]) =
            (asked_from, direction, outcome.steps.as_slice())
        {
            window.name_next = Some((pane, folder_title(path)));
        }
        self.ops.history.settle(direction, outcome);
    }

    /// Brings every Pane the job touched up to date, and selects what it put there in Pane
    /// `select_in`.
    fn refresh_after(&mut self, outcome: &Outcome, select_in: Option<PaneId>) {
        let changed: Vec<&Path> = outcome
            .steps
            .iter()
            .flat_map(changed_paths)
            .chain(outcome.deleted.iter().map(PathBuf::as_path))
            .collect();
        for pane in self.panes_mut() {
            let location = spelled(pane.location()).to_path_buf();
            let results = pane.results_shown();
            let touched = changed.iter().any(|p| {
                let p = spelled(p);
                p.parent() == Some(location.as_path())
                    || location.starts_with(p)
                    || (results && p.starts_with(&location))
            });
            if !touched {
                continue;
            }
            if results {
                follow_in_results(pane, &location, outcome);
                if !outcome.steps.iter().any(adds_item) {
                    continue;
                }
            }
            pane.refresh();
            if select_in == Some(pane.id) {
                let names: Vec<Box<str>> = outcome
                    .placed
                    .iter()
                    .filter_map(|p| spelled(p).strip_prefix(&location).ok()?.to_str())
                    .filter(|name| results || !name.contains('/'))
                    .map(Into::into)
                    .collect();
                if !names.is_empty() {
                    pane.select_after_refresh(names);
                }
            }
        }
    }

    /// ⌘Q: the first one while operations run says so and stays; the next one quits.
    pub fn may_quit(&mut self) -> bool {
        if self.ops.is_running() && !self.ops.quit_asked {
            self.ops.quit_asked = true;
            self.home_of_mut(None).notice = Some("Still working. Quit again to stop and quit.".to_string());
            return false;
        }
        true
    }

    /// Stops every job; the returned wait ends once none has a half-made copy left to remove.
    pub fn stop_for_quit(&mut self) -> impl FnOnce() + Send + use<> {
        self.ops.queue.cancel_all()
    }
}

/// Key of the name field, within its Pane's list.
pub const RENAME_FIELD: &str = "rename-field";

#[cfg(test)]
mod tests;
