//! Back/forward stacks of visited places: folders, and searches of them that were left with
//! results on screen, so going back brings the results back.

use std::path::{Path, PathBuf};

use crate::search::What;

/// A search as it was left.
pub struct PastSearch {
    pub text: String,
    pub what: What,
    /// Names of the selected results.
    pub selected: Vec<Box<str>>,
}

struct Place {
    path: PathBuf,
    search: Option<PastSearch>,
}

pub struct History {
    back: Vec<Place>,
    current: Place,
    forward: Vec<Place>,
}

impl History {
    pub fn new(start: PathBuf) -> History {
        History {
            back: Vec::new(),
            current: Place {
                path: start,
                search: None,
            },
            forward: Vec::new(),
        }
    }

    pub fn current(&self) -> &Path {
        &self.current.path
    }

    /// Records the search the current place is left with.
    pub fn keep_search(&mut self, search: Option<PastSearch>) {
        self.current.search = search;
    }

    /// The search the current place was left with, to run again.
    pub fn take_search(&mut self) -> Option<PastSearch> {
        self.current.search.take()
    }

    pub fn go(&mut self, to: PathBuf) {
        if to == self.current.path {
            self.current.search = None;
            return;
        }
        let to = Place {
            path: to,
            search: None,
        };
        let prev = std::mem::replace(&mut self.current, to);
        self.back.push(prev);
        self.forward.clear();
    }

    pub fn back(&mut self) -> bool {
        match self.back.pop() {
            Some(prev) => {
                let cur = std::mem::replace(&mut self.current, prev);
                self.forward.push(cur);
                true
            }
            None => false,
        }
    }

    pub fn forward(&mut self) -> bool {
        match self.forward.pop() {
            Some(next) => {
                let cur = std::mem::replace(&mut self.current, next);
                self.back.push(cur);
                true
            }
            None => false,
        }
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn go_back_forward_and_forward_cleared_on_go() {
        let mut h = History::new(p("/a"));
        assert_eq!(h.current(), Path::new("/a"));
        assert!(!h.can_back());
        assert!(!h.can_forward());
        assert!(!h.back());
        assert!(!h.forward());
        assert_eq!(h.current(), Path::new("/a"));

        h.go(p("/b"));
        h.go(p("/c"));
        assert_eq!(h.current(), Path::new("/c"));
        assert!(h.can_back());
        assert!(!h.can_forward());

        // Going to the current path is a no-op.
        h.go(p("/c"));
        assert_eq!(h.current(), Path::new("/c"));
        assert!(h.back());
        assert_eq!(h.current(), Path::new("/b"));
        assert!(h.can_back() && h.can_forward());

        assert!(h.back());
        assert_eq!(h.current(), Path::new("/a"));
        assert!(!h.can_back());
        assert!(h.can_forward());
        assert!(!h.back());
        assert_eq!(h.current(), Path::new("/a"));

        assert!(h.forward());
        assert_eq!(h.current(), Path::new("/b"));
        assert!(h.can_back() && h.can_forward());

        // A new go clears the forward stack.
        h.go(p("/d"));
        assert_eq!(h.current(), Path::new("/d"));
        assert!(!h.can_forward());
        assert!(!h.forward());
        assert!(h.back());
        assert_eq!(h.current(), Path::new("/b"));
        assert!(h.can_forward());
    }
}
