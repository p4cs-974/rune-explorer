//! File operations: what the user asks for (`Request`), the Operation Queue that runs each one
//! on its own thread with progress, cancel and Name Clash questions (`queue`), and the Undo
//! History that reverses them (`undo`). Nothing here runs or allocates threads until the first
//! request: the queue is off the startup path.
//!
//! Layering, inside out:
//! - `names`: pure naming rules (Finder's copy names, Keep Both names, valid leaf names).
//! - `fs`: the filesystem boundary, the only code here that makes system calls (macOS today).
//! - `undo`: pure Undo History and the inverse of every recorded `Step`.
//! - `job`: runs one `Request` (or one undo/redo) to an `Outcome` on a worker thread.
//! - `queue`: the UI thread's handle: submit, poll, answer a clash, cancel.

pub mod archive;
pub mod fs;
mod job;
pub mod names;
pub mod queue;
pub mod undo;

use std::path::PathBuf;

pub use fs::FileId;
pub use queue::{JobId, Queue};
pub use undo::{History, Record, Step};

/// What the user asked for. Every path is absolute and spelled as the user's Location spells
/// it (through symlinks); `into` is a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Copies `items` into `into`. An item whose parent already is `into` gets Finder's copy
    /// name (`a copy.txt`, then `a copy 2.txt`) and never asks; any other existing name asks.
    Copy { items: Vec<PathBuf>, into: PathBuf },
    /// Moves `items` into `into`: a rename on the same volume, copy then delete across volumes.
    /// An item already in `into` is left alone; an existing name asks.
    Move { items: Vec<PathBuf>, into: PathBuf },
    /// Copies each item beside itself with Finder's copy name (⌘D). Never asks.
    Duplicate { items: Vec<PathBuf> },
    /// Renames `item` to the leaf name `to` in the same folder. A taken name is refused
    /// (`Outcome::refused`), never asked about and never overwritten.
    Rename { item: PathBuf, to: String },
    BatchRename(Vec<(PathBuf, String)>),
    /// Creates `untitled folder` (then `untitled folder 2`, …) in `into`.
    NewFolder { into: PathBuf },
    /// Moves `items` to the Trash, keeping the URL the Trash gives back so undo can restore it.
    Trash { items: Vec<PathBuf> },
    /// Deletes `items` outright. Records nothing: it can't be undone.
    Delete { items: Vec<PathBuf> },
    /// Puts `items` in a new ZIP in `into`.
    Compress { items: Vec<PathBuf>, into: PathBuf },
    /// Extracts each ZIP into the folder it is in.
    Extract { items: Vec<PathBuf> },
    /// Reverses `Record::steps`, last first (an undo or a redo).
    Revert(Record),
}

/// What the Undo History does with a finished job's steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// A new operation: recorded for undo, and it clears redo.
    Forward,
    /// An undo: its steps become the redo record.
    Undo,
    /// A redo: its steps become the undo record again, keeping the rest of redo.
    Redo,
}

/// How a job ended. `steps` are exactly what changed on disk, in order, also after a cancel or
/// an error part way, so undo reverses only what happened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The verb for messages: "Copy", "Move", "Rename", "Duplicate",
    /// "New Folder", "Compress", "Extract", "Move to Trash", "Delete". "Replace" is never one (it
    /// is part of a copy).
    pub label: String,
    pub steps: Vec<Step>,
    /// Items the job put in place, for the UI to select: copies, moved items, the new folder,
    /// the renamed item, restored items. Empty for Trash and Delete.
    pub placed: Vec<PathBuf>,
    /// Items deleted outright: gone, so there is no step for them.
    pub deleted: Vec<PathBuf>,
    /// Items an undo or redo left alone because something else changed or moved them since,
    /// with a short reason ("changed since", "something else is there now").
    pub skipped: Vec<(PathBuf, String)>,
    /// Steps an undo or redo meant to reverse but couldn't (cancelled, or a failure worth trying
    /// again), in the record's order.
    pub remaining: Vec<Step>,
    /// Items that kept their meaning but not their identity (a move across volumes, a folder an
    /// undo made again), old to new, so the Undo History still recognises them.
    pub remapped: Vec<(FileId, FileId)>,
    /// Failures, one line each ("Couldn't copy “a.txt”: Permission denied").
    pub errors: Vec<String>,
    /// The user cancelled it part way.
    pub cancelled: bool,
    /// Rename only: why the name was refused ("“b.txt” is already taken."). Nothing changed.
    pub refused: Option<String>,
}

/// A Name Clash: an incoming item meets an existing one of the same name in the destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clash {
    /// The clashing leaf name.
    pub name: String,
    /// The destination folder.
    pub into: PathBuf,
    pub incoming_is_dir: bool,
    pub existing_is_dir: bool,
}

impl Clash {
    /// Merge is offered only when both are folders.
    pub fn can_merge(&self) -> bool {
        self.incoming_is_dir && self.existing_is_dir
    }
}

/// The answer to one `Clash`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The default: the incoming item takes `name 2.ext` (then `name 3.ext`, …).
    KeepBoth,
    /// The existing item goes to the Trash (so undo can bring it back); the incoming one takes
    /// its name.
    Replace,
    Skip,
    /// Folders only: the incoming folder's contents go into the existing folder, asking again
    /// for clashes inside.
    Merge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    pub choice: Choice,
    /// Use `choice` for the rest of this job's clashes: for folder-folder clashes if `choice`
    /// is Merge, for every clash otherwise.
    pub apply_to_all: bool,
}

/// A running job's progress. Totals are 0 until counted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub items_done: u64,
    pub items_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
}
