//! Runs one `Request` to an `Outcome` on the calling (worker) thread: plans, counts totals,
//! does the work through `fs`, asks about Name Clashes, honours cancel, and records every
//! `Step` it made. Pure decisions (names, clash policy, undo inverses) live in `names`, `undo`
//! and the small helpers here; all I/O goes through `fs`.
//!
//! Per request:
//! - Copy: for each item, the destination is `into/name`; an item whose parent is `into` gets
//!   `names::copy_name` via `first_free` and never asks. A folder copied into itself or its own
//!   descendant is an error for that item. Otherwise a taken name is a clash (see below).
//!   Records `Copied` for each item put in place.
//! - Move: an item whose parent is `into` is left alone (no step). Moving a folder into itself
//!   or a descendant is an error for that item. Same volume: `fs::rename_new`; across volumes:
//!   `fs::move_item`. Records `Moved`.
//! - Duplicate: Copy beside itself (always `copy_name`). Records `Copied`.
//! - Rename: `names::check_leaf(to)` failing, or `to` taken (`fs::exists`, and not just a case
//!   change of the same item: `a.txt` → `A.txt` is allowed when both name the same `FileId`),
//!   sets `Outcome::refused` and changes nothing. Else `fs::rename_new` (a case-only rename
//!   on a case-insensitive volume goes through a temporary name in the same folder). Records
//!   `Moved`.
//! - BatchRename: all of the names are checked before the first rename (`names::batch_problems`).
//!   Records `Moved` for each.
//! - NewFolder: `first_free(into, 1, untitled_folder)`, `fs::create_dir`. Records `Created`.
//! - Compress, Extract: see `archive`. Record `Copied` for the archive or each extracted item.
//! - Trash: `fs::trash` each. Records `Trashed`.
//! - Delete: `fs::remove_all` each. Records nothing.
//! - Revert(record): runs the inverse of each step, last first. For each, the item must exist with
//!   the expected `FileId` (else skipped: "changed since" / "no longer there") and the target
//!   must be free (else skipped: "something else is there now"); a non-empty folder for
//!   `Created` is skipped ("no longer empty"). Records each step it made. Label is the
//!   record's label.
//!
//! Clashes (Copy and Move into another folder): with no standing policy, send `Clash` and
//! block for an `Answer` (or cancel). KeepBoth: `first_free(into, 2, keep_both_name)`.
//! Replace: `fs::trash` the existing item (record `Trashed`), then place the incoming one.
//! Skip: nothing. Merge (both folders): for each child of the incoming folder, the same rules
//! one level down (clashes inside ask again unless a policy stands); a Move then removes the
//! emptied source folder (`fs::remove_empty_dir`, record `Removed`). `apply_to_all` stores the
//! choice for folder-folder clashes if it is Merge, and for every clash otherwise; Merge never
//! applies to a clash that isn't folder-folder (that one asks).
//!
//! Progress: totals for copies and cross-volume moves are counted on a helper thread that
//! starts only once the job has run for a moment, so an instant clone never waits for a count.
//! Messages go out at most every 100 ms, plus one at the start; each is followed by a wake.
//!
//! Nothing is lost on the way: an item a Replace sent to the Trash comes straight back if the
//! incoming one then can't be put in place, and a Replace or Merge is refused when the existing
//! folder holds the incoming item.
//!
//! Errors: one failing item adds a line to `errors` and the job goes on with the next item.
//! Cancel: stop at the next check, set `cancelled`, keep the steps made so far.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use rune::Waker;

use super::archive;
use super::fs::{self, CopyProgress, FileId};
use super::names;
use super::queue::{JobId, Message};
use super::undo::{Record, Step};
use super::{Answer, Choice, Clash, Outcome, Progress, Request};

/// What a running job holds to talk to the queue.
pub(super) struct Ctx {
    pub id: JobId,
    pub cancel: Arc<AtomicBool>,
    pub messages: Sender<Message>,
    pub answers: Receiver<Answer>,
    pub wake: Waker,
}

const PROGRESS_EVERY: Duration = Duration::from_millis(100);
/// How long a job runs before its totals are counted.
const COUNT_AFTER: Duration = Duration::from_millis(250);
/// How often to look for another free name when something else keeps taking it.
const RACES: usize = 20;

fn leaf(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| "/".to_string(), |n| n.to_string_lossy().into_owned())
}

/// "“a.txt”" for one item, "3 items" for more.
fn what(items: &[PathBuf]) -> String {
    match items {
        [one] => format!("“{}”", leaf(one)),
        many => format!("{} items", many.len()),
    }
}

/// The title the operations strip shows for `request`.
pub(super) fn title(request: &Request) -> String {
    match request {
        Request::Copy { items, into } => format!("Copying {} to “{}”", what(items), leaf(into)),
        Request::Move { items, into } => format!("Moving {} to “{}”", what(items), leaf(into)),
        Request::Duplicate { items } => format!("Duplicating {}", what(items)),
        Request::Rename { item, to } => format!("Renaming “{}” to “{to}”", leaf(item)),
        Request::BatchRename(items) => format!("Renaming {} items", items.len()),
        Request::NewFolder { into } => format!("Creating a folder in “{}”", leaf(into)),
        Request::Compress { items, .. } => format!("Compressing {}", what(items)),
        Request::Extract { items } => format!("Extracting {}", what(items)),
        Request::Trash { items } => format!("Moving {} to the Trash", what(items)),
        Request::Delete { items } => format!("Deleting {}", what(items)),
        Request::Revert(record) => format!("Reversing {}", record.label),
    }
}

fn label(request: &Request) -> String {
    match request {
        Request::Copy { .. } => "Copy",
        Request::Move { .. } => "Move",
        Request::Duplicate { .. } => "Duplicate",
        Request::Rename { .. } => "Rename",
        Request::BatchRename(_) => "Batch Rename",
        Request::NewFolder { .. } => "New Folder",
        Request::Compress { .. } => "Compress",
        Request::Extract { .. } => "Extract",
        Request::Trash { .. } => "Move to Trash",
        Request::Delete { .. } => "Delete",
        Request::Revert(record) => return record.label.clone(),
    }
    .to_string()
}

/// Runs `request` to its outcome on this thread (see the module docs).
pub(super) fn run(request: Request, ctx: &Ctx) -> Outcome {
    let totals = Arc::new(Totals::default());
    let mut job = Job {
        ctx,
        out: Outcome {
            label: label(&request),
            ..Outcome::default()
        },
        progress: Progress::default(),
        last_sent: None,
        policy: Policy::default(),
        totals: Arc::clone(&totals),
    };
    match request {
        Request::Copy { items, into } => job.transfer_all(&items, &into, Mode::Copy),
        Request::Move { items, into } => job.transfer_all(&items, &into, Mode::Move),
        Request::Duplicate { items } => {
            job.count(&items);
            for item in &items {
                if job.stopped() {
                    break;
                }
                if let Some(folder) = item.parent() {
                    job.copy_beside(item, folder);
                }
            }
        }
        Request::Rename { item, to } => job.rename(&item, &to),
        Request::BatchRename(items) => {
            if let Err(error) = job.batch_rename(items) {
                job.out.errors.push(error);
            }
        }
        Request::NewFolder { into } => job.new_folder(&into),
        Request::Compress { items, into } => job.compress(&items, &into),
        Request::Extract { items } => {
            for item in &items {
                if job.stopped() {
                    break;
                }
                let into = item.parent().unwrap_or(Path::new("/"));
                match archive::extract(item, into, &mut job).and_then(|path| job.made(path)) {
                    Ok(()) => {}
                    Err(err) => job.fail("extract", item, "", &err),
                }
            }
        }
        Request::Trash { items } => job.each(&items, |job, item| {
            if let Err(err) = job.trash(item) {
                job.fail("move", item, " to the Trash", &err);
            }
        }),
        Request::Delete { items } => job.each(&items, |job, item| {
            // A folder that fails part way has still lost some of what it held.
            job.out.deleted.push(item.to_path_buf());
            if let Err(err) = fs::remove_all(item) {
                job.fail("delete", item, "", &err);
            }
        }),
        Request::Revert(record) => job.revert(&record),
    }
    totals.stop.store(true, Ordering::Relaxed);
    job.out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Copy,
    Move,
}

/// "Apply to all": the standing answers for the rest of the job.
#[derive(Default)]
struct Policy {
    merge_folders: bool,
    every: Option<Choice>,
}

impl Policy {
    fn standing(&self, clash: &Clash) -> Option<Choice> {
        if self.merge_folders && clash.can_merge() {
            Some(Choice::Merge)
        } else {
            self.every
        }
    }

    fn remember(&mut self, choice: Choice) {
        match choice {
            Choice::Merge => self.merge_folders = true,
            _ => self.every = Some(choice),
        }
    }
}

/// Counted on the helper thread; 0 until known.
#[derive(Default)]
struct Totals {
    items: AtomicU64,
    bytes: AtomicU64,
    stop: AtomicBool,
}

struct Job<'a> {
    ctx: &'a Ctx,
    out: Outcome,
    progress: Progress,
    last_sent: Option<Instant>,
    policy: Policy,
    totals: Arc<Totals>,
}

impl CopyProgress for Job<'_> {
    fn bytes(&mut self, bytes: u64) {
        self.progress.bytes_done += bytes;
        self.report();
    }

    fn item(&mut self) {
        self.progress.items_done += 1;
        self.report();
    }

    fn cancelled(&self) -> bool {
        self.ctx.cancel.load(Ordering::Relaxed)
    }
}

impl Job<'_> {
    /// Whether to stop before the next item, noting a cancel in the outcome.
    fn stopped(&mut self) -> bool {
        self.out.cancelled |= self.cancelled();
        self.out.cancelled
    }

    fn report(&mut self) {
        if self.last_sent.is_some_and(|t| t.elapsed() < PROGRESS_EVERY) {
            return;
        }
        self.last_sent = Some(Instant::now());
        let counted = self.totals.items.load(Ordering::Relaxed);
        if counted > 0 {
            self.progress.items_total = counted;
            self.progress.bytes_total = self.totals.bytes.load(Ordering::Relaxed);
        }
        self.send(Message::Progress(self.ctx.id, self.progress.clone()));
    }

    fn send(&self, message: Message) {
        let _ = self.ctx.messages.send(message);
        (self.ctx.wake)();
    }

    /// Counts `items` on a helper thread if the job is still running in a moment.
    fn count(&self, items: &[PathBuf]) {
        let totals = Arc::clone(&self.totals);
        let items = items.to_vec();
        std::thread::spawn(move || {
            std::thread::sleep(COUNT_AFTER);
            let (mut count, mut bytes) = (0, 0);
            for item in &items {
                let (i, b) = fs::measure(item, &totals.stop);
                count += i;
                bytes += b;
            }
            if !totals.stop.load(Ordering::Relaxed) {
                totals.bytes.store(bytes, Ordering::Relaxed);
                totals.items.store(count, Ordering::Relaxed);
            }
        });
    }

    fn fail(&mut self, verb: &str, item: &Path, rest: &str, err: &io::Error) {
        if err.kind() == io::ErrorKind::Interrupted {
            self.out.cancelled = true;
            return;
        }
        self.out.errors.push(format!(
            "Couldn’t {verb} “{}”{rest}: {}",
            leaf(item),
            reason(err)
        ));
    }

    /// Runs `work` on each item until cancelled, counting items.
    fn each(&mut self, items: &[PathBuf], mut work: impl FnMut(&mut Self, &Path)) {
        self.progress.items_total = items.len() as u64;
        for item in items {
            if self.stopped() {
                break;
            }
            self.report();
            work(self, item);
            self.progress.items_done += 1;
        }
    }

    fn transfer_all(&mut self, items: &[PathBuf], into: &Path, mode: Mode) {
        // A move on one volume is a rename per item: nothing worth counting.
        if mode == Mode::Copy || items.iter().any(|i| !fs::same_volume(i, into)) {
            self.count(items);
        } else {
            self.progress.items_total = items.len() as u64;
        }
        for item in items {
            if self.stopped() {
                break;
            }
            if item.parent().is_some_and(|p| fs::same_folder(p, into)) {
                if mode == Mode::Copy {
                    self.copy_beside(item, into);
                }
                continue;
            }
            if fs::contains(item, into) {
                let verb = if mode == Mode::Copy { "copy" } else { "move" };
                self.out
                    .errors
                    .push(format!("Couldn’t {verb} “{}” into itself.", leaf(item)));
                continue;
            }
            if let Some(dest) = self.transfer(item, into, mode) {
                self.out.placed.push(dest);
            }
        }
    }

    /// Copies `item` into its own folder under Finder's next copy name.
    fn copy_beside(&mut self, item: &Path, folder: &Path) {
        let (name, is_dir) = (leaf(item), fs::is_dir(item));
        let put = self.put_free(item, folder, Mode::Copy, 1, |n| {
            names::copy_name(&name, is_dir, n)
        });
        match put {
            Ok(dest) => self.out.placed.push(dest),
            Err(err) => self.fail("copy", item, "", &err),
        }
    }

    /// Puts `from` in folder `into`, settling any Name Clash. Where it ended up, or None when
    /// skipped, failed or cancelled.
    fn transfer(&mut self, from: &Path, into: &Path, mode: Mode) -> Option<PathBuf> {
        let name = from.file_name()?;
        let dest = into.join(name);
        let verb = if mode == Mode::Copy { "copy" } else { "move" };
        self.report();
        loop {
            if self.stopped() {
                return None;
            }
            if !fs::exists(&dest) {
                match self.put(from, &dest, mode) {
                    Ok(()) => return Some(dest),
                    // Something took the name in between: it is a clash after all.
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(err) => {
                        self.fail(verb, from, "", &err);
                        return None;
                    }
                }
            }
            let clash = Clash {
                name: leaf(from),
                into: into.to_path_buf(),
                incoming_is_dir: fs::is_dir(from),
                existing_is_dir: fs::is_dir(&dest),
            };
            let can_merge = clash.can_merge();
            let result = match self.choose(clash)? {
                Choice::Skip => return None,
                Choice::Replace | Choice::Merge if fs::contains(&dest, from) => {
                    self.out.errors.push(format!(
                        "Couldn’t {verb} “{}” over the folder that holds it.",
                        leaf(from)
                    ));
                    return None;
                }
                Choice::Merge if can_merge => {
                    self.merge(from, &dest, mode);
                    return Some(dest);
                }
                Choice::Replace => self.replace(from, &dest, mode).map(|()| dest.clone()),
                Choice::KeepBoth | Choice::Merge => {
                    let (name, is_dir) = (leaf(from), fs::is_dir(from));
                    self.put_free(from, into, mode, 2, |n| {
                        names::keep_both_name(&name, is_dir, n)
                    })
                }
            };
            return match result {
                Ok(dest) => Some(dest),
                Err(err) => {
                    self.fail(verb, from, "", &err);
                    None
                }
            };
        }
    }

    /// The standing answer, or the user's. None once cancelled.
    fn choose(&mut self, clash: Clash) -> Option<Choice> {
        if let Some(choice) = self.policy.standing(&clash) {
            return Some(choice);
        }
        self.send(Message::Clash(self.ctx.id, clash));
        // The queue drops its end to cancel, which ends this wait.
        let answer = self.ctx.answers.recv().ok();
        if self.stopped() {
            return None;
        }
        let Some(answer) = answer else {
            self.out.cancelled = true;
            return None;
        };
        if answer.apply_to_all {
            self.policy.remember(answer.choice);
        }
        Some(answer.choice)
    }

    /// Copies or moves `from` to the free path `to` and records it.
    fn put(&mut self, from: &Path, to: &Path, mode: Mode) -> io::Result<()> {
        match mode {
            Mode::Copy => {
                fs::copy_item(from, to, self)?;
                let id = fs::identity(to)?;
                self.out.steps.push(Step::Copied {
                    to: to.to_path_buf(),
                    id,
                });
            }
            Mode::Move => {
                let before = fs::identity(from)?;
                fs::move_item(from, to, self)?;
                let id = fs::identity(to)?;
                self.remap(before, id);
                self.out.steps.push(Step::Moved {
                    from: from.to_path_buf(),
                    to: to.to_path_buf(),
                    id,
                });
            }
        }
        Ok(())
    }

    /// `put` under the first free name `make` gives from `start` on.
    fn put_free(
        &mut self,
        from: &Path,
        folder: &Path,
        mode: Mode,
        start: u32,
        make: impl Fn(u32) -> String,
    ) -> io::Result<PathBuf> {
        let mut result = Err(io::ErrorKind::AlreadyExists.into());
        // A name can be taken between the check and the copy: then try the next one.
        for _ in 0..RACES {
            let to = names::first_free(folder, start, &make, fs::exists);
            result = self.put(from, &to, mode).map(|()| to);
            if !matches!(&result, Err(err) if err.kind() == io::ErrorKind::AlreadyExists) {
                break;
            }
        }
        result
    }

    /// Trashes `dest`, then puts `from` there; if that fails, `dest` comes straight back.
    fn replace(&mut self, from: &Path, dest: &Path, mode: Mode) -> io::Result<()> {
        let in_trash = self.trash(dest)?;
        let put = self.put(from, dest, mode);
        if put.is_err() && fs::rename_new(&in_trash, dest).is_ok() {
            self.out.steps.pop();
        }
        put
    }

    /// Puts each child of folder `from` into the existing folder `dest`; a move then removes
    /// `from` if that emptied it.
    fn merge(&mut self, from: &Path, dest: &Path, mode: Mode) {
        let children = match fs::children(from) {
            Ok(children) => children,
            Err(err) => return self.fail("read", from, "", &err),
        };
        for child in children {
            if self.stopped() {
                return;
            }
            // Finder's own view settings are never worth a question; the destination's stay.
            let settings = child.file_name().is_some_and(|n| n == ".DS_Store");
            if settings && fs::exists(&dest.join(".DS_Store")) {
                if mode == Mode::Move
                    && let Err(err) = self.trash(&child)
                {
                    self.fail("move", &child, "", &err);
                }
                continue;
            }
            self.transfer(&child, dest, mode);
        }
        if mode == Mode::Move
            && !self.stopped()
            && let Ok(id) = fs::identity(from)
            && fs::remove_empty_dir(from).is_ok()
        {
            self.out.steps.push(Step::Removed {
                path: from.to_path_buf(),
                id,
            });
        }
    }

    fn trash(&mut self, item: &Path) -> io::Result<PathBuf> {
        let before = fs::identity(item)?;
        let in_trash = fs::trash(item)?;
        self.out.steps.push(Step::Trashed {
            from: item.to_path_buf(),
            id: fs::identity(&in_trash).unwrap_or(before),
            in_trash: in_trash.clone(),
        });
        Ok(in_trash)
    }

    /// Renames each item to its new leaf name, or none of them if any name can't be used. A name
    /// one item gives up can go to another: whoever waits for it goes later, and a ring of them
    /// (`a` ↔ `b`) opens by moving one aside.
    fn batch_rename(&mut self, items: Vec<(PathBuf, String)>) -> Result<(), String> {
        let problems = names::batch_problems(&items, fs::exists);
        if let Some(at) = problems.iter().position(Option::is_some) {
            let why = problems[at].as_deref().unwrap_or_default();
            return Err(format!("“{}”: {why} Nothing was renamed.", items[at].1));
        }
        let mut pending = Vec::new();
        for (from, name) in items {
            let to = from.with_file_name(name);
            if from != to {
                let id = fs::identity(&from).map_err(|e| {
                    format!("“{}”: {}. Nothing was renamed.", leaf(&from), reason(&e))
                })?;
                pending.push((from, to, id));
            }
        }
        self.progress.items_total = pending.len() as u64;
        // The item moved aside: it never stays there.
        let mut aside: Option<(PathBuf, PathBuf)> = None;
        while !pending.is_empty() {
            // What is inside a folder goes before the folder.
            pending.sort_by_key(|(from, ..)| std::cmp::Reverse(from.components().count()));
            let before = pending.len();
            let mut waiting = Vec::new();
            for (from, to, id) in pending {
                if aside.is_none() && self.stopped() {
                    return Ok(());
                }
                if fs::identity(&from).ok() != Some(id) {
                    self.put_back(aside);
                    return Err(format!(
                        "“{}” changed, so the rest keep their names.",
                        leaf(&from)
                    ));
                }
                // A folder goes once nothing in it waits for a name, or the paths would be off.
                let inside = |(path, ..): &(PathBuf, _, _)| path.starts_with(&from);
                let depth = |path: &Path| path.components().count();
                let mut deeper = waiting.iter().take_while(|(p, ..): &&(PathBuf, _, _)| depth(p) > depth(&from));
                if deeper.any(inside) {
                    waiting.push((from, to, id));
                    continue;
                }
                match rename_item(&from, &to) {
                    Ok(()) => {
                        if aside.as_ref().is_some_and(|(at, _)| *at == from) {
                            aside = None;
                        }
                        self.out.placed.push(to.clone());
                        self.out.steps.push(Step::Moved { from, to, id });
                        self.progress.items_done += 1;
                        self.report();
                    }
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                        waiting.push((from, to, id));
                    }
                    Err(err) => {
                        self.put_back(aside);
                        return Err(format!(
                            "“{}”: {}. The rest keep their names.",
                            leaf(&from),
                            reason(&err)
                        ));
                    }
                }
            }
            // The other way round next: a run of numbers moves up or down in one pass.
            waiting.reverse();
            if waiting.len() == before {
                waiting.sort_by_key(|(from, ..)| std::cmp::Reverse(from.components().count()));
                let (from, to, id) = waiting.remove(0);
                if aside.is_some() {
                    self.put_back(aside);
                    return Err(format!(
                        "“{}” was taken meanwhile. The rest keep their names.",
                        leaf(&to)
                    ));
                }
                let folder = from.parent().unwrap_or(Path::new("/"));
                let at = names::first_free(folder, 1, |n| format!(".rename-{n}"), fs::exists);
                fs::rename_new(&from, &at)
                    .map_err(|e| format!("“{}”: {}", leaf(&from), reason(&e)))?;
                self.out.steps.push(Step::Moved {
                    from: from.clone(),
                    to: at.clone(),
                    id,
                });
                aside = Some((at.clone(), from));
                waiting.push((at, to, id));
            }
            pending = waiting;
        }
        Ok(())
    }

    /// Gives an item a batch had moved aside its old name again, or says where it is.
    fn put_back(&mut self, aside: Option<(PathBuf, PathBuf)>) {
        let Some((at, home)) = aside else { return };
        match fs::rename_new(&at, &home).and_then(|()| fs::identity(&home)) {
            Ok(id) => self.out.steps.push(Step::Moved {
                from: at,
                to: home,
                id,
            }),
            Err(_) => self
                .out
                .errors
                .push(format!("“{}” is now “{}”.", leaf(&home), leaf(&at))),
        }
    }

    fn rename(&mut self, item: &Path, to: &str) {
        if let Err(why) = names::check_leaf(to) {
            self.out.refused = Some(why.to_string());
            return;
        }
        let dest = item.with_file_name(to);
        if dest == item {
            self.out.placed.push(dest);
            return;
        }
        match rename_item(item, &dest) {
            Ok(()) => match fs::identity(&dest) {
                Ok(id) => {
                    self.out.steps.push(Step::Moved {
                        from: item.to_path_buf(),
                        to: dest.clone(),
                        id,
                    });
                    self.out.placed.push(dest);
                }
                Err(err) => self.fail("rename", item, "", &err),
            },
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                self.out.refused = Some(format!("“{to}” is already taken."));
            }
            Err(err) => self.out.refused = Some(format!("Couldn’t rename it: {}", reason(&err))),
        }
    }

    fn compress(&mut self, items: &[PathBuf], into: &Path) {
        self.count(items);
        match archive::compress(items, into, self) {
            Ok((path, left_out)) => {
                let why = |path| (path, "a ZIP can’t hold it".to_string());
                self.out.skipped = left_out.into_iter().map(why).collect();
                if let Err(err) = self.made(path) {
                    self.fail("compress", &items[0], "", &err);
                }
            }
            Err(err) => self.fail("compress", &items[0], "", &err),
        }
    }

    /// Records a new item that nothing was there before; undo moves it to the Trash.
    fn made(&mut self, path: PathBuf) -> io::Result<()> {
        let id = fs::identity(&path)?;
        self.out.steps.push(Step::Copied {
            to: path.clone(),
            id,
        });
        self.out.placed.push(path);
        Ok(())
    }

    fn new_folder(&mut self, into: &Path) {
        let path = names::first_free(into, 1, names::untitled_folder, fs::exists);
        match fs::create_dir(&path).and_then(|()| fs::identity(&path)) {
            Ok(id) => {
                self.out.steps.push(Step::Created {
                    path: path.clone(),
                    id,
                });
                self.out.placed.push(path);
            }
            Err(err) => self.fail("create", &path, "", &err),
        }
    }

    /// Reverses each of `record`'s steps, last first.
    fn revert(&mut self, record: &Record) {
        self.progress.items_total = record.steps.len() as u64;
        for step in record.steps.iter().rev() {
            if self.stopped() {
                self.out.remaining.push(step.clone());
                continue;
            }
            match self.reverse(step.clone()) {
                Ok(()) => {}
                Err(Stop::Skip(why)) => {
                    let item = step.item().to_path_buf();
                    self.out.skipped.push((item, why.to_string()));
                }
                Err(Stop::Failed(err)) => {
                    self.fail("restore", step.item(), "", &err);
                    self.out.remaining.push(step.clone());
                }
            }
            self.progress.items_done += 1;
            self.report();
        }
        self.out.remaining.reverse();
    }

    /// Runs the inverse of one step (the table in `undo`), recording what it did.
    fn reverse(&mut self, step: Step) -> Result<(), Stop> {
        let reversed = match step {
            Step::Moved { from, to, id } => Step::Moved {
                id: self.move_back(&to, &from, id)?,
                from: to,
                to: from,
            },
            Step::Trashed { from, in_trash, id } => Step::Untrashed {
                id: self.move_back(&in_trash, &from, id)?,
                in_trash,
                to: from,
            },
            Step::Copied { to, id } | Step::Untrashed { to, id, .. } => {
                unchanged(&to, id)?;
                self.trash(&to)?;
                return Ok(());
            }
            Step::Created { path, id } => {
                unchanged(&path, id)?;
                match fs::remove_empty_dir(&path) {
                    Ok(()) => Step::Removed { path, id },
                    Err(err) if err.raw_os_error() == Some(libc::ENOTEMPTY) => {
                        return Err(Stop::Skip("it’s no longer empty"));
                    }
                    Err(err) => return Err(err.into()),
                }
            }
            Step::Removed { path, id: was } => {
                fs::create_dir(&path).map_err(taken)?;
                let id = fs::identity(&path)?;
                self.remap(was, id);
                self.out.placed.push(path.clone());
                Step::Created { path, id }
            }
        };
        self.out.steps.push(reversed);
        Ok(())
    }

    /// Moves `from` back to `to` if it is still the item `expect`: never over anything, and not
    /// into a folder that is gone. Its identity there.
    fn move_back(&mut self, from: &Path, to: &Path, expect: FileId) -> Result<FileId, Stop> {
        unchanged(from, expect)?;
        if to.parent().is_some_and(|folder| !fs::exists(folder)) {
            return Err(Stop::Skip("the folder it was in is gone"));
        }
        match rename_item(from, to) {
            Err(err) if err.raw_os_error() == Some(libc::EXDEV) => {
                fs::move_item(from, to, self).map_err(taken)?
            }
            result => result.map_err(taken)?,
        }
        let id = fs::identity(to)?;
        self.remap(expect, id);
        self.out.placed.push(to.to_path_buf());
        Ok(id)
    }

    /// Notes that the item other records know as `was` is `now`.
    fn remap(&mut self, was: FileId, now: FileId) {
        if was != now {
            self.out.remapped.push((was, now));
        }
    }
}

/// Why one inverse didn't run.
enum Stop {
    /// Something else changed or moved the item since.
    Skip(&'static str),
    Failed(io::Error),
}

impl From<io::Error> for Stop {
    fn from(err: io::Error) -> Stop {
        Stop::Failed(err)
    }
}

fn taken(err: io::Error) -> Stop {
    if err.kind() == io::ErrorKind::AlreadyExists {
        Stop::Skip("something else is there now")
    } else {
        Stop::Failed(err)
    }
}

fn unchanged(path: &Path, expect: FileId) -> Result<(), Stop> {
    match fs::identity(path) {
        Ok(id) if id == expect => Ok(()),
        Ok(_) => Err(Stop::Skip("it has changed since")),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            Err(Stop::Skip("it’s no longer there"))
        }
        Err(err) => Err(Stop::Failed(err)),
    }
}

/// `fs::rename_new`, plus a change of letter case only (`a.txt` → `A.txt`), where a
/// case-insensitive volume says the new name is taken by the item itself.
fn rename_item(from: &Path, to: &Path) -> io::Result<()> {
    let same_item = from.parent() == to.parent()
        && leaf(from).to_lowercase() == leaf(to).to_lowercase()
        && fs::identity(to).is_ok_and(|id| fs::identity(from).is_ok_and(|from| from == id));
    if !same_item {
        return fs::rename_new(from, to);
    }
    let folder = from.parent().unwrap_or(Path::new("/"));
    let aside = names::first_free(folder, 1, |n| format!(".rename-{n}"), fs::exists);
    fs::rename_new(from, &aside)?;
    fs::rename_new(&aside, to).inspect_err(|_| {
        let _ = fs::rename_new(&aside, from);
    })
}

/// The system's message without Rust's "(os error 13)".
fn reason(err: &io::Error) -> String {
    let text = err.to_string();
    match text.find(" (os error") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}
