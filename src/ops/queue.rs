//! The Operation Queue, the UI thread's side: each submitted request runs as one job on its own
//! worker thread, so a job paused on a Name Clash holds up only itself. Creating a `Queue`
//! starts nothing; the first `submit` starts the first thread.
//!
//! Protocol: a job sends `Message`s over one channel and calls the waker; `poll` drains them
//! (cheap, no system calls), keeps each job's `JobStatus` current and returns finished
//! outcomes. A job that meets a clash sends `Message::Clash` and blocks until `answer`; `cancel`
//! sets its flag, which also wakes a job blocked on a clash (it then stops as cancelled).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use rune::Waker;

use super::job;
use super::{Answer, Clash, Direction, Outcome, Progress, Request};

/// Names one job for the process's life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(pub u64);

/// What a job tells the queue.
#[derive(Debug)]
pub(super) enum Message {
    Progress(JobId, Progress),
    /// The job is paused until `Queue::answer`.
    Clash(JobId, Clash),
    Finished(JobId, Outcome),
}

/// A running job as the UI shows it.
#[derive(Debug)]
pub struct JobStatus {
    pub id: JobId,
    /// What it's doing, for the operations strip: "Copying 3 items to “Documents”".
    pub title: String,
    pub direction: Direction,
    pub progress: Progress,
    /// Set while the job waits for an answer.
    pub clash: Option<Clash>,
    pub started: Instant,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) answers: Sender<Answer>,
}

/// A finished job, as `poll` returns it.
#[derive(Debug)]
pub struct Finished {
    pub id: JobId,
    pub direction: Direction,
    /// How long it ran, waiting on clashes included.
    pub took: Duration,
    pub outcome: Outcome,
}

pub struct Queue {
    wake: Waker,
    next: u64,
    jobs: Vec<JobStatus>,
    /// Held by every worker thread, to tell when none is left (`cancel_all`).
    workers: Arc<()>,
    /// Created on the first submit.
    channel: Option<(Sender<Message>, Receiver<Message>)>,
}

impl Queue {
    /// Starts nothing.
    pub fn new(wake: Waker) -> Queue {
        Queue {
            wake,
            next: 1,
            jobs: Vec::new(),
            workers: Arc::new(()),
            channel: None,
        }
    }

    /// Replaces the waker (the app gets the real one in `setup`, after `init`).
    pub fn set_waker(&mut self, wake: Waker) {
        self.wake = wake;
    }

    /// Starts `request` on a new worker thread and returns its id. `direction` says what the
    /// Undo History does with its steps when it finishes; it doesn't change how it runs.
    pub fn submit(&mut self, request: Request, direction: Direction) -> JobId {
        let id = JobId(self.next);
        self.next += 1;
        let messages = self.channel.get_or_insert_with(mpsc::channel).0.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let (answers, answered) = mpsc::channel();
        self.jobs.push(JobStatus {
            id,
            title: job::title(&request),
            direction,
            progress: Progress::default(),
            clash: None,
            started: Instant::now(),
            cancel: Arc::clone(&cancel),
            answers,
        });
        let ctx = job::Ctx {
            id,
            cancel,
            messages,
            answers: answered,
            wake: Arc::clone(&self.wake),
        };
        let worker = Arc::clone(&self.workers);
        std::thread::spawn(move || {
            let _worker = worker;
            let outcome = job::run(request, &ctx);
            let _ = ctx.messages.send(Message::Finished(id, outcome));
            (ctx.wake)();
        });
        id
    }

    /// Answers job `id`'s pending clash; nothing if it has none.
    pub fn answer(&mut self, id: JobId, answer: Answer) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id)
            && job.clash.take().is_some()
        {
            let _ = job.answers.send(answer);
        }
    }

    /// Asks job `id` to stop at its next check (between items, during large files, or at once
    /// if it waits on a clash). It still finishes with the steps it made (`cancelled` set).
    pub fn cancel(&mut self, id: JobId) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
            job.cancel.store(true, Ordering::Relaxed);
            job.clash = None;
            // Dropping the sender ends a wait for an answer.
            job.answers = mpsc::channel().0;
        }
    }

    /// Cancels every job and returns a wait for them to have cleaned up (no half-copied file left
    /// behind), for quitting.
    pub fn cancel_all(&mut self) -> impl FnOnce() + Send + use<> {
        let ids: Vec<JobId> = self.jobs.iter().map(|j| j.id).collect();
        for id in ids {
            self.cancel(id);
        }
        let workers = Arc::clone(&self.workers);
        move || {
            // This closure and the queue hold the other two.
            while Arc::strong_count(&workers) > 2 {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Drains messages: updates statuses and returns the jobs that finished, oldest first.
    /// Returns `(changed, finished)`, `changed` when any status changed or a job finished.
    pub fn poll(&mut self) -> (bool, Vec<Finished>) {
        let mut changed = false;
        let mut finished = Vec::new();
        let Some((_, messages)) = &self.channel else {
            return (false, finished);
        };
        while let Ok(message) = messages.try_recv() {
            changed = true;
            match message {
                Message::Progress(id, progress) => {
                    if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
                        job.progress = progress;
                    }
                }
                Message::Clash(id, clash) => {
                    if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id)
                        && !job.cancel.load(Ordering::Relaxed)
                    {
                        job.clash = Some(clash);
                    }
                }
                Message::Finished(id, outcome) => {
                    if let Some(at) = self.jobs.iter().position(|j| j.id == id) {
                        let job = self.jobs.remove(at);
                        finished.push(Finished {
                            id,
                            direction: job.direction,
                            took: job.started.elapsed(),
                            outcome,
                        });
                    }
                }
            }
        }
        (changed, finished)
    }

    /// Running jobs, oldest first.
    pub fn jobs(&self) -> &[JobStatus] {
        &self.jobs
    }

    /// The oldest job waiting on a clash, if any: the one the clash prompt shows.
    pub fn pending_clash(&self) -> Option<(JobId, &Clash)> {
        self.jobs
            .iter()
            .find_map(|j| j.clash.as_ref().map(|c| (j.id, c)))
    }
}

#[cfg(test)]
mod tests {
    //! Real operations through the queue, on fixture folders under /tmp only. Anything a test
    //! sends to the Trash is deleted from there when its fixture drops.

    use super::*;
    use crate::ops::{Choice, History, Step};
    use std::fs;
    use std::path::{Path, PathBuf};

    struct Fixture {
        root: PathBuf,
        queue: Queue,
        history: History,
        trashed: Vec<PathBuf>,
    }

    impl Fixture {
        fn new(name: &str) -> Fixture {
            let root = PathBuf::from(format!("/tmp/rex-v03-queue-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Fixture {
                root,
                queue: Queue::new(Arc::new(|| {})),
                history: History::default(),
                trashed: Vec::new(),
            }
        }

        fn path(&self, relative: &str) -> PathBuf {
            self.root.join(relative)
        }

        /// Writes each file with its own path as contents, making its folders.
        fn files(&self, relative: &[&str]) {
            for f in relative {
                let path = self.path(f);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, f).unwrap();
            }
        }

        fn read(&self, relative: &str) -> String {
            fs::read_to_string(self.path(relative)).unwrap_or_else(|_| "(missing)".into())
        }

        /// Every path under the fixture, sorted.
        fn tree(&self) -> Vec<String> {
            fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
                for e in fs::read_dir(dir).unwrap() {
                    let path = e.unwrap().path();
                    out.push(path.strip_prefix(root).unwrap().to_str().unwrap().into());
                    if path.is_dir() && !path.is_symlink() {
                        walk(&path, root, out);
                    }
                }
            }
            let mut out = Vec::new();
            walk(&self.root, &self.root, &mut out);
            out.sort();
            out
        }

        /// Runs `request`, giving `answers` to its clashes in order; returns the outcome and the
        /// clashes asked.
        fn run_as(
            &mut self,
            request: Request,
            direction: Direction,
            answers: &[(Choice, bool)],
        ) -> (Outcome, Vec<Clash>) {
            self.queue.submit(request, direction);
            let mut answers = answers.iter();
            let mut asked = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                assert!(Instant::now() < deadline, "the job never finished");
                let (_, mut finished) = self.queue.poll();
                if let Some(done) = finished.pop() {
                    for step in &done.outcome.steps {
                        if let Step::Trashed { in_trash, .. } = step {
                            self.trashed.push(in_trash.clone());
                        }
                    }
                    self.history.settle(done.direction, done.outcome.clone());
                    assert_eq!(answers.next(), None, "a clash was not asked about");
                    return (done.outcome, asked);
                }
                if let Some((id, clash)) = self.queue.pending_clash() {
                    asked.push(clash.clone());
                    let &(choice, apply_to_all) = answers.next().expect("an unexpected clash");
                    self.queue.answer(
                        id,
                        Answer {
                            choice,
                            apply_to_all,
                        },
                    );
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn run(&mut self, request: Request, answers: &[(Choice, bool)]) -> Outcome {
            self.run_as(request, Direction::Forward, answers).0
        }

        fn undo(&mut self) -> Outcome {
            let record = self.history.take_undo().expect("nothing to undo");
            self.run_as(Request::Revert(record), Direction::Undo, &[]).0
        }

        fn redo(&mut self) -> Outcome {
            let record = self.history.take_redo().expect("nothing to redo");
            self.run_as(Request::Revert(record), Direction::Redo, &[]).0
        }

        fn copy(&self, items: &[&str], into: &str) -> Request {
            let items = items.iter().map(|i| self.path(i)).collect();
            Request::Copy {
                items,
                into: self.path(into),
            }
        }

        fn mv(&self, items: &[&str], into: &str) -> Request {
            let items = items.iter().map(|i| self.path(i)).collect();
            Request::Move {
                items,
                into: self.path(into),
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
            for item in &self.trashed {
                // Only what this test's own steps put there.
                let _ = if item.is_dir() && !item.is_symlink() {
                    fs::remove_dir_all(item)
                } else {
                    fs::remove_file(item)
                };
            }
        }
    }

    fn clean(outcome: &Outcome) {
        assert_eq!(outcome.errors, [""; 0]);
        assert_eq!(outcome.skipped, []);
        assert!(!outcome.cancelled);
        assert_eq!(outcome.refused, None);
    }

    #[test]
    fn copies_in_the_same_folder_take_finders_names_and_never_ask() {
        let mut f = Fixture::new("same-folder");
        f.files(&["a.txt", "dir/x"]);
        let items = vec![f.path("a.txt"), f.path("dir")];
        clean(&f.run(Request::Duplicate { items }, &[]));
        clean(&f.run(f.copy(&["a.txt"], ""), &[]));
        assert_eq!(
            f.tree(),
            [
                "a copy 2.txt",
                "a copy.txt",
                "a.txt",
                "dir",
                "dir copy",
                "dir copy/x",
                "dir/x"
            ]
        );
        clean(&f.undo());
        clean(&f.undo());
        assert_eq!(f.tree(), ["a.txt", "dir", "dir/x"]);
        clean(&f.redo());
        assert_eq!(
            f.tree(),
            [
                "a copy.txt",
                "a.txt",
                "dir",
                "dir copy",
                "dir copy/x",
                "dir/x"
            ]
        );
        assert_eq!(f.read("dir copy/x"), "dir/x");
    }

    #[test]
    fn each_answer_to_a_clash_and_its_undo() {
        for (choice, tree, contents) in [
            (
                Choice::KeepBoth,
                vec!["a.txt", "to", "to/a 2.txt", "to/a.txt"],
                "to/a.txt",
            ),
            (Choice::Replace, vec!["a.txt", "to", "to/a.txt"], "a.txt"),
            (Choice::Skip, vec!["a.txt", "to", "to/a.txt"], "to/a.txt"),
        ] {
            let mut f = Fixture::new(&format!("clash-{choice:?}"));
            f.files(&["a.txt", "to/a.txt"]);
            let request = f.copy(&["a.txt"], "to");
            let (outcome, asked) = f.run_as(request, Direction::Forward, &[(choice, false)]);
            clean(&outcome);
            assert_eq!(asked.len(), 1);
            assert_eq!(
                (asked[0].name.as_str(), asked[0].can_merge()),
                ("a.txt", false)
            );
            assert_eq!(f.tree(), tree, "{choice:?}");
            assert_eq!(f.read("to/a.txt"), contents, "{choice:?}");
            if choice != Choice::Skip {
                clean(&f.undo());
            }
            assert_eq!(f.tree(), ["a.txt", "to", "to/a.txt"], "{choice:?} undone");
            assert_eq!(f.read("to/a.txt"), "to/a.txt", "{choice:?} undone");
        }
    }

    #[test]
    fn apply_to_all_answers_the_rest_but_only_folders_merge() {
        let mut f = Fixture::new("apply-all");
        f.files(&["a", "b", "c", "to/a", "to/b", "to/c"]);
        let request = f.copy(&["a", "b", "c"], "to");
        let (_, asked) = f.run_as(
            request,
            Direction::Forward,
            &[(Choice::Skip, false), (Choice::KeepBoth, true)],
        );
        assert_eq!(asked.len(), 2);
        assert!(!f.path("to/a 2").exists());
        assert!(f.path("to/b 2").exists() && f.path("to/c 2").exists());

        let mut f = Fixture::new("apply-all-merge");
        f.files(&["d/sub/x", "d/same", "to/d/sub/y", "to/d/same"]);
        let before = f.tree();
        let request = f.mv(&["d"], "to");
        let (outcome, asked) = f.run_as(
            request,
            Direction::Forward,
            &[(Choice::Merge, true), (Choice::Replace, false)],
        );
        clean(&outcome);
        assert_eq!(
            asked.len(),
            2,
            "the folders merge at once; the file still asks"
        );
        assert_eq!(
            f.tree(),
            [
                "to",
                "to/d",
                "to/d/same",
                "to/d/sub",
                "to/d/sub/x",
                "to/d/sub/y"
            ],
            "a merged move empties and removes its source folders"
        );
        assert_eq!(f.read("to/d/same"), "d/same");
        clean(&f.undo());
        assert_eq!(f.tree(), before);
        assert_eq!(f.read("to/d/same"), "to/d/same");
        assert_eq!(f.read("d/same"), "d/same");
        clean(&f.redo());
        assert_eq!(f.read("to/d/same"), "d/same");
        clean(&f.undo());
        assert_eq!(f.tree(), before);
    }

    #[test]
    fn rename_refuses_taken_and_invalid_names_but_allows_a_case_change() {
        let mut f = Fixture::new("rename");
        f.files(&["a.txt", "b.txt"]);
        let rename = |f: &Fixture, to: &str| Request::Rename {
            item: f.path("a.txt"),
            to: to.into(),
        };
        for bad in ["b.txt", "B.TXT", "", "x/y", ".."] {
            let outcome = f.run(rename(&f, bad), &[]);
            assert!(outcome.refused.is_some(), "{bad:?} was not refused");
            assert_eq!(outcome.steps, []);
        }
        assert_eq!(f.tree(), ["a.txt", "b.txt"]);
        clean(&f.run(rename(&f, "A.txt"), &[]));
        assert_eq!(f.tree(), ["A.txt", "b.txt"]);
        clean(&f.undo());
        assert_eq!(f.tree(), ["a.txt", "b.txt"]);
    }

    /// The folder made again by the redo is a new one on disk; the later records follow it.
    #[test]
    fn a_whole_session_undoes_and_redoes() {
        let mut f = Fixture::new("session");
        f.files(&["a.txt"]);
        let start = f.tree();
        let into = f.root.clone();
        clean(&f.run(Request::NewFolder { into }, &[]));
        let item = f.path("untitled folder");
        clean(&f.run(
            Request::Rename {
                item,
                to: "box".into(),
            },
            &[],
        ));
        clean(&f.run(f.mv(&["a.txt"], "box"), &[]));
        clean(&f.run(
            Request::Trash {
                items: vec![f.path("box/a.txt")],
            },
            &[],
        ));
        let end = f.tree();
        assert_eq!(end, ["box"]);
        for _ in 0..2 {
            for _ in 0..4 {
                clean(&f.undo());
            }
            assert_eq!(f.tree(), start);
            assert_eq!(f.read("a.txt"), "a.txt");
            for _ in 0..4 {
                clean(&f.redo());
            }
            assert_eq!(f.tree(), end);
        }
    }

    #[test]
    fn undo_leaves_alone_what_something_else_changed() {
        let mut f = Fixture::new("changed-since");
        f.files(&["a", "b", "c", "to/z"]);
        clean(&f.run(f.mv(&["a", "b", "c"], "to"), &[]));
        fs::write(f.path("to/a"), "edited since").unwrap();
        fs::remove_file(f.path("to/b")).unwrap();
        fs::write(f.path("c"), "a newcomer").unwrap();
        let outcome = f.undo();
        let why: Vec<_> = outcome
            .skipped
            .iter()
            .map(|(_, why)| why.as_str())
            .collect();
        assert_eq!(
            why,
            [
                "something else is there now",
                "it’s no longer there",
                "it has changed since"
            ]
        );
        assert_eq!(f.tree(), ["c", "to", "to/a", "to/c", "to/z"]);
        assert_eq!(f.read("c"), "a newcomer");

        let into = f.root.clone();
        clean(&f.run(Request::NewFolder { into }, &[]));
        f.files(&["untitled folder/kept"]);
        assert_eq!(
            f.undo().skipped.len(),
            1,
            "a folder with something in it stays"
        );
        assert_eq!(f.read("untitled folder/kept"), "untitled folder/kept");
    }

    #[test]
    fn a_folder_never_goes_into_itself_or_over_what_holds_it() {
        let mut f = Fixture::new("into-itself");
        f.files(&["b/b/x", "b/y"]);
        let before = f.tree();
        std::os::unix::fs::symlink(f.path("b"), f.path("link")).unwrap();
        for request in [
            f.copy(&["b"], "b/b"),
            f.mv(&["b"], "b"),
            f.mv(&["b"], "link/b"),
        ] {
            assert_eq!(f.run(request, &[]).errors.len(), 1);
        }
        fs::remove_file(f.path("link")).unwrap();
        // b/b moved up meets b, the folder it is in: replacing that would trash b/b too.
        for choice in [Choice::Replace, Choice::Merge] {
            assert_eq!(
                f.run(f.mv(&["b/b"], ""), &[(choice, false)]).errors.len(),
                1
            );
        }
        assert_eq!(f.tree(), before);
    }

    #[test]
    fn delete_is_outright_and_records_nothing() {
        let mut f = Fixture::new("delete");
        f.files(&["d/x", "keep/y"]);
        std::os::unix::fs::symlink(f.path("keep"), f.path("d/link")).unwrap();
        let outcome = f.run(
            Request::Delete {
                items: vec![f.path("d")],
            },
            &[],
        );
        clean(&outcome);
        assert_eq!(outcome.deleted, [f.path("d")]);
        assert_eq!(
            f.tree(),
            ["keep", "keep/y"],
            "a link inside is not followed"
        );
        assert_eq!(f.history.undo_label(), None);
    }

    #[test]
    fn a_paused_job_holds_up_only_itself_and_cancels() {
        let mut f = Fixture::new("paused");
        f.files(&["a", "b", "to/a"]);
        let paused = f
            .queue
            .submit(f.copy(&["a", "b"], "to"), Direction::Forward);
        while f.queue.pending_clash().is_none() {
            f.queue.poll();
        }
        let into = f.root.clone();
        let other = f
            .queue
            .submit(Request::NewFolder { into }, Direction::Forward);
        let wait = |f: &mut Fixture| loop {
            if let Some(done) = f.queue.poll().1.pop() {
                return done;
            }
        };
        assert_eq!(wait(&mut f).id, other, "the other job ran meanwhile");
        f.queue.cancel(paused);
        let done = wait(&mut f);
        assert_eq!(done.id, paused);
        assert!(done.outcome.cancelled);
        assert_eq!(done.outcome.steps, []);
        assert_eq!(f.tree(), ["a", "b", "to", "to/a", "untitled folder"]);
    }
}
