//! Tabs and Split: a window has Tabs, each holding one Pane, or two side by side when its Split
//! is on. Exactly one Pane per window is focused: the active Tab's focused side.

use std::path::Path;

use crate::pane::{Pane, PaneId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// One Tab. `focus` is `Right` only while `right` holds a Pane.
pub struct Tab {
    left: Pane,
    right: Option<Pane>,
    focus: Side,
}

impl Tab {
    pub fn new(pane: Pane) -> Tab {
        Tab {
            left: pane,
            right: None,
            focus: Side::Left,
        }
    }

    pub fn focus(&self) -> Side {
        self.focus
    }

    pub fn focused(&self) -> &Pane {
        match (self.focus, &self.right) {
            (Side::Right, Some(right)) => right,
            _ => &self.left,
        }
    }

    pub fn focused_mut(&mut self) -> &mut Pane {
        match (self.focus, &mut self.right) {
            (Side::Right, Some(right)) => right,
            _ => &mut self.left,
        }
    }

    /// Focuses `side`; Right does nothing while the Tab isn't split.
    pub fn set_focus(&mut self, side: Side) {
        if side == Side::Left || self.right.is_some() {
            self.focus = side;
        }
    }

    pub fn is_split(&self) -> bool {
        self.right.is_some()
    }

    /// Split on adds a right Pane made by `make` from the Focused Pane's Location and focuses it;
    /// Split off keeps the Focused Pane (on the left) and drops the other.
    pub fn set_split(&mut self, on: bool, make: impl FnOnce(&Path) -> Pane) {
        match (on, self.right.take()) {
            (true, None) => {
                self.right = Some(make(self.focused().location()));
                self.focus = Side::Right;
            }
            (true, Some(right)) => self.right = Some(right),
            (false, Some(right)) => {
                if self.focus == Side::Right {
                    self.left = right;
                }
                self.focus = Side::Left;
            }
            (false, None) => {}
        }
    }

    pub fn panes(&self) -> impl Iterator<Item = (Side, &Pane)> {
        std::iter::once((Side::Left, &self.left))
            .chain(self.right.as_ref().map(|p| (Side::Right, p)))
    }

    pub fn panes_mut(&mut self) -> impl Iterator<Item = (Side, &mut Pane)> {
        std::iter::once((Side::Left, &mut self.left))
            .chain(self.right.as_mut().map(|p| (Side::Right, p)))
    }

    pub fn side_of(&self, id: PaneId) -> Option<Side> {
        self.panes().find(|(_, p)| p.id == id).map(|(side, _)| side)
    }
}

/// A window's Tabs; never empty.
pub struct Tabs {
    tabs: Vec<Tab>,
    active: usize,
}

impl Tabs {
    pub fn new(first: Tab) -> Tabs {
        Tabs {
            tabs: vec![first],
            active: 0,
        }
    }

    pub fn active(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn active_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter()
    }

    /// Adds `tab` right after the active Tab and makes it active.
    pub fn open(&mut self, tab: Tab) {
        self.active += 1;
        self.tabs.insert(self.active, tab);
    }

    /// Closes Tab `index`; false (and nothing closes) when it is the last Tab.
    pub fn close(&mut self, index: usize) -> bool {
        if self.tabs.len() == 1 || index >= self.tabs.len() {
            return false;
        }
        self.tabs.remove(index);
        if self.active > index || self.active == self.tabs.len() {
            self.active -= 1;
        }
        true
    }

    /// Makes Tab `index` active, clamped to the last Tab.
    pub fn select(&mut self, index: usize) {
        self.active = index.min(self.tabs.len() - 1);
    }

    pub fn next(&mut self) {
        self.active = (self.active + 1) % self.tabs.len();
    }

    pub fn previous(&mut self) {
        self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
    }

    pub fn pane(&self, id: PaneId) -> Option<&Pane> {
        self.tabs
            .iter()
            .flat_map(Tab::panes)
            .find(|(_, p)| p.id == id)
            .map(|(_, p)| p)
    }

    pub fn pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        self.panes_mut().find(|p| p.id == id)
    }

    pub fn panes_mut(&mut self) -> impl Iterator<Item = &mut Pane> {
        self.tabs
            .iter_mut()
            .flat_map(|t| t.panes_mut().map(|(_, p)| p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Saved;
    use std::path::PathBuf;
    use std::sync::Arc;

    fn pane(path: &str) -> Pane {
        Pane::new(PathBuf::from(path), &Saved::default(), Arc::new(|| {}))
    }

    #[test]
    fn split_off_keeps_the_focused_pane() {
        let mut tab = Tab::new(pane("/a"));
        assert!(!tab.is_split());
        tab.set_focus(Side::Right);
        assert_eq!(tab.focus(), Side::Left, "no right pane to focus");

        tab.set_split(true, |at| pane(at.to_str().unwrap()));
        assert!(tab.is_split());
        assert_eq!(tab.focus(), Side::Right);
        assert_eq!(tab.focused().location(), Path::new("/a"));
        let right = tab.focused().id;

        tab.set_split(false, |_| unreachable!());
        assert!(!tab.is_split());
        assert_eq!(tab.focus(), Side::Left);
        assert_eq!(tab.focused().id, right, "the focused right pane survives");

        tab.set_split(true, |_| pane("/b"));
        tab.set_focus(Side::Left);
        tab.set_split(false, |_| unreachable!());
        assert_eq!(tab.focused().id, right, "the focused left pane survives");
        assert_eq!(tab.panes().count(), 1);
    }

    #[test]
    fn tabs_open_after_active_close_and_cycle() {
        let mut tabs = Tabs::new(Tab::new(pane("/0")));
        assert!(!tabs.close(0), "the last tab stays");
        tabs.open(Tab::new(pane("/1")));
        tabs.open(Tab::new(pane("/2")));
        tabs.select(0);
        tabs.open(Tab::new(pane("/3"))); // after tab 0
        let order: Vec<_> = tabs
            .iter()
            .map(|t| t.focused().location().to_str().unwrap().to_string())
            .collect();
        assert_eq!(order, ["/0", "/3", "/1", "/2"]);
        assert_eq!(tabs.active_index(), 1);

        tabs.next();
        tabs.next();
        tabs.next();
        assert_eq!(tabs.active_index(), 0, "next wraps");
        tabs.previous();
        assert_eq!(tabs.active_index(), 3, "previous wraps");

        assert!(tabs.close(3));
        assert_eq!(tabs.active_index(), 2, "closing the last-positioned active tab moves left");
        tabs.select(2);
        assert!(tabs.close(0));
        assert_eq!(tabs.active_index(), 1, "closing a tab before the active one keeps it");
        assert_eq!(tabs.active().focused().location(), Path::new("/1"));
        tabs.select(99);
        assert_eq!(tabs.active_index(), 1);
    }
}
