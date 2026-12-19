//! The Undo History: every file operation since the app opened, across all its windows, with
//! no step limit, kept in memory only (cleared on quit). Pure: it stores what jobs report and
//! says what reversing a record means; `job` does the reversing.
//!
//! Every change is one of six `Step`s, and the inverse of each is another of the six, so an
//! undo is a job that reverses a record last step first and whose own steps are the redo record,
//! and a redo is the same again:
//!
//! | Step            | Undo runs              | which records   |
//! |-----------------|------------------------|-----------------|
//! | Moved a → b     | move b → a             | Moved b → a     |
//! | Copied p        | trash p                | Trashed p → t   |
//! | Created p       | remove p if empty      | Removed p       |
//! | Removed p       | create folder p        | Created p       |
//! | Trashed p → t   | move t → p             | Untrashed t → p |
//! | Untrashed t → p | trash p                | Trashed p → t′  |
//!
//! Before each, the item must still be the one the step recorded (`FileId`), and the place it
//! goes must be free; otherwise that item is skipped and the outcome says why.

use std::path::{Path, PathBuf};

use super::fs::FileId;
use super::{Direction, Outcome};

/// One change a job made on disk. `id` is the item's identity where it ended up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Renamed or moved (any volume).
    Moved {
        from: PathBuf,
        to: PathBuf,
        id: FileId,
    },
    /// A copy was created at `to` (a duplicate, a paste, a drop), or an archive or what came
    /// out of one.
    Copied { to: PathBuf, id: FileId },
    /// A new empty folder.
    Created { path: PathBuf, id: FileId },
    /// An empty folder was removed (undoing `Created`, or a moved folder's emptied source after a
    /// Merge).
    Removed { path: PathBuf, id: FileId },
    /// Moved to the Trash; `in_trash` is where the Trash put it.
    Trashed {
        from: PathBuf,
        in_trash: PathBuf,
        id: FileId,
    },
    /// Put back from the Trash.
    Untrashed {
        in_trash: PathBuf,
        to: PathBuf,
        id: FileId,
    },
}

/// One undoable entry: the operation's verb and what it changed, in the order it changed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// "Copy", "Move", "Rename", "Duplicate", "New Folder", "Move to Trash": the Edit menu reads
    /// "Undo Copy", "Redo Move to Trash".
    pub label: String,
    pub steps: Vec<Step>,
}

/// Undo and redo stacks.
#[derive(Default)]
pub struct History {
    done: Vec<Record>,
    undone: Vec<Record>,
}

impl Step {
    /// The item, for messages: where reversing this finds it or puts it back, never the Trash.
    pub fn item(&self) -> &Path {
        match self {
            Step::Moved { to, .. } | Step::Copied { to, .. } | Step::Untrashed { to, .. } => to,
            Step::Created { path, .. } | Step::Removed { path, .. } => path,
            Step::Trashed { from, .. } => from,
        }
    }

    fn id_mut(&mut self) -> &mut FileId {
        match self {
            Step::Moved { id, .. }
            | Step::Copied { id, .. }
            | Step::Created { id, .. }
            | Step::Removed { id, .. }
            | Step::Trashed { id, .. }
            | Step::Untrashed { id, .. } => id,
        }
    }
}

impl History {
    /// An undo or redo recreated items (a new folder made again, a move back across volumes),
    /// so they have new identities: every record that knows an old one learns the new one. Without
    /// this, redoing New Folder and then Rename would find a folder it doesn't recognise.
    fn remap(&mut self, remapped: &[(FileId, FileId)]) {
        for &(was, now) in remapped {
            for record in self.done.iter_mut().chain(&mut self.undone) {
                for step in &mut record.steps {
                    let id = step.id_mut();
                    if *id == was {
                        *id = now;
                    }
                }
            }
        }
    }

    /// A new operation finished: push it for undo and clear redo. A record with no steps (a
    /// Delete, a fully skipped or failed job) is ignored and clears nothing.
    fn record(&mut self, record: Record) {
        if record.steps.is_empty() {
            return;
        }
        self.done.push(record);
        self.undone.clear();
    }

    /// Every step either way, for tests that clean up after themselves.
    #[cfg(test)]
    pub fn steps(&self) -> impl Iterator<Item = &Step> {
        self.done.iter().chain(&self.undone).flat_map(|r| &r.steps)
    }

    /// The label the Edit menu shows after "Undo ", if anything can be undone.
    pub fn undo_label(&self) -> Option<&str> {
        self.done.last().map(|r| r.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.undone.last().map(|r| r.label.as_str())
    }

    /// Takes the newest record to undo; the caller runs `Request::Revert` with it and hands the
    /// result to `undone` when it finishes.
    pub fn take_undo(&mut self) -> Option<Record> {
        self.done.pop()
    }

    /// Takes the newest record to redo; the result goes to `redone`.
    pub fn take_redo(&mut self) -> Option<Record> {
        self.undone.pop()
    }

    /// Puts back a record taken for undo, or what is left of one (a cancelled undo, a step that
    /// failed), keeping redo.
    fn redone(&mut self, record: Record) {
        if !record.steps.is_empty() {
            self.done.push(record);
        }
    }

    /// An undo finished, having made `record`'s steps: they are what a redo reverses.
    fn undone(&mut self, record: Record) {
        if !record.steps.is_empty() {
            self.undone.push(record);
        }
    }

    /// Files away a finished job: a new operation, or an undo or redo whose steps go on the
    /// other stack and whose unfinished part goes back where it came from.
    pub fn settle(&mut self, direction: Direction, outcome: Outcome) {
        let Outcome {
            label,
            steps,
            remaining,
            remapped,
            ..
        } = outcome;
        let made = Record {
            label: label.clone(),
            steps,
        };
        let left = Record {
            label,
            steps: remaining,
        };
        match direction {
            Direction::Forward => self.record(made),
            Direction::Undo => {
                self.redone(left);
                self.undone(made);
            }
            Direction::Redo => {
                self.undone(left);
                self.redone(made);
            }
        }
        self.remap(&remapped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(ino: u64) -> FileId {
        FileId {
            dev: 1,
            ino,
            size: 0,
            mtime_ns: 0,
        }
    }

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    fn rec(label: &str, steps: Vec<Step>) -> Record {
        Record {
            label: label.to_string(),
            steps,
        }
    }

    #[test]
    fn record_and_undo_stack() {
        let mut h = History::default();
        assert_eq!(h.undo_label(), None);
        assert_eq!(h.redo_label(), None);
        assert_eq!(h.take_undo(), None);
        assert_eq!(h.take_redo(), None);

        h.record(rec(
            "Copy",
            vec![Step::Copied {
                to: p("/a"),
                id: id(1),
            }],
        ));
        h.record(rec(
            "Move",
            vec![Step::Moved {
                from: p("/a"),
                to: p("/b"),
                id: id(1),
            }],
        ));
        assert_eq!(h.undo_label(), Some("Move"));
        assert_eq!(h.redo_label(), None);

        let record = h.take_undo().unwrap();
        assert_eq!(record.label, "Move");
        assert_eq!(h.undo_label(), Some("Copy"));
        h.undone(record);
        assert_eq!(h.redo_label(), Some("Move"));

        let record = h.take_undo().unwrap();
        assert_eq!(record.label, "Copy");
        assert_eq!(h.undo_label(), None);
        h.undone(record);
        assert_eq!(h.redo_label(), Some("Copy"));

        let record = h.take_redo().unwrap();
        assert_eq!(record.label, "Copy");
        assert_eq!(h.redo_label(), Some("Move"));
        h.redone(record);
        assert_eq!(h.undo_label(), Some("Copy"));
        assert_eq!(h.redo_label(), Some("Move"));

        let record = h.take_redo().unwrap();
        assert_eq!(record.label, "Move");
        h.redone(record);
        assert_eq!(h.undo_label(), Some("Move"));
        assert_eq!(h.redo_label(), None);
    }

    #[test]
    fn new_record_clears_redo() {
        let mut h = History::default();
        h.record(rec(
            "Copy",
            vec![Step::Copied {
                to: p("/a"),
                id: id(1),
            }],
        ));
        let record = h.take_undo().unwrap();
        h.undone(record);
        assert_eq!(h.redo_label(), Some("Copy"));

        h.record(rec(
            "New Folder",
            vec![Step::Created {
                path: p("/n"),
                id: id(2),
            }],
        ));
        assert_eq!(h.redo_label(), None);
        assert_eq!(h.take_redo(), None);
        assert_eq!(h.undo_label(), Some("New Folder"));
    }

    #[test]
    fn redone_keeps_rest_of_redo() {
        let mut h = History::default();
        let a = rec(
            "Copy",
            vec![Step::Copied {
                to: p("/a"),
                id: id(1),
            }],
        );
        let b = rec(
            "Move",
            vec![Step::Moved {
                from: p("/a"),
                to: p("/b"),
                id: id(1),
            }],
        );
        h.record(a);
        h.record(b);
        let b = h.take_undo().unwrap();
        let a = h.take_undo().unwrap();
        h.undone(a.clone());
        h.undone(b.clone());
        assert_eq!(h.redo_label(), Some("Move"));

        let first = h.take_redo().unwrap();
        assert_eq!(first, b);
        h.redone(first);
        assert_eq!(h.undo_label(), Some("Move"));
        assert_eq!(h.redo_label(), Some("Copy"));
        assert_eq!(h.take_redo(), Some(a));
    }

    #[test]
    fn empty_records_are_ignored() {
        let mut h = History::default();
        h.record(rec("Delete", vec![]));
        assert_eq!(h.undo_label(), None);
        assert_eq!(h.take_undo(), None);

        h.record(rec(
            "Copy",
            vec![Step::Copied {
                to: p("/a"),
                id: id(1),
            }],
        ));
        let record = h.take_undo().unwrap();
        h.undone(record);
        assert_eq!(h.redo_label(), Some("Copy"));

        h.record(rec("Delete", vec![]));
        assert_eq!(h.redo_label(), Some("Copy"));

        h.undone(rec("Copy", vec![]));
        assert_eq!(h.take_redo().unwrap().label, "Copy");
        assert_eq!(h.take_redo(), None);

        h.redone(rec("Copy", vec![]));
        assert_eq!(h.undo_label(), None);
    }

    /// New Folder then Rename, both undone, then both redone: the folder made again has a new
    /// identity, and the Rename record must follow it.
    #[test]
    fn remapped_identities_reach_every_record() {
        let mut h = History::default();
        let outcome = Outcome {
            label: "New Folder".into(),
            steps: vec![Step::Created {
                path: p("/n"),
                id: id(8),
            }],
            remapped: vec![(id(1), id(8))],
            ..Outcome::default()
        };
        h.undone(rec(
            "Rename",
            vec![Step::Moved {
                from: p("/m"),
                to: p("/n"),
                id: id(1),
            }],
        ));
        h.settle(Direction::Redo, outcome);
        assert_eq!(
            h.take_redo().unwrap().steps,
            [Step::Moved {
                from: p("/m"),
                to: p("/n"),
                id: id(8)
            }]
        );
    }

    #[test]
    fn an_unfinished_undo_keeps_what_is_left() {
        let mut h = History::default();
        let outcome = Outcome {
            label: "Copy".into(),
            steps: vec![Step::Trashed {
                from: p("/b"),
                in_trash: p("/t/b"),
                id: id(2),
            }],
            remaining: vec![Step::Copied {
                to: p("/a"),
                id: id(1),
            }],
            cancelled: true,
            ..Outcome::default()
        };
        h.settle(Direction::Undo, outcome.clone());
        assert_eq!(h.take_undo().unwrap().steps, outcome.remaining);
        assert_eq!(h.take_redo().unwrap().steps, outcome.steps);
    }
}
