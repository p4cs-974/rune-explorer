//! Every command the app has, in one table: its title, menu, shortcuts and what it does. The
//! menu bar, the command palette and key handling all read this table, so a shortcut is
//! defined once. Plain list keys (arrows, Home/End, Return, type-to-select) are not actions.

use rune::{KeyEvent, MenuItem, Tx};

use crate::app::State;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    CommandPalette,
    Open,
    CopyPath,
    ToggleHidden,
    SortByName,
    SortByKind,
    SortBySize,
    SortByModified,
    Back,
    Forward,
    EnclosingFolder,
    Computer,
    Home,
    Desktop,
    Documents,
    Downloads,
    Applications,
    Utilities,
    GoToFolder,
    MakeDefaultViewer,
    RestoreFinderViewer,
}

/// The key a shortcut uses, as printed on a US keyboard without Shift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// A lowercase letter, digit or punctuation: 'k', '[', '.', '1'.
    Char(char),
    Up,
    Down,
    Left,
    Right,
}

/// One shortcut: modifiers plus a base key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keys {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub cmd: bool,
    pub key: Base,
}

impl Keys {
    /// Whether `k` is this shortcut, however Rune reports the key: ⌘⇧. arrives as
    /// `Command('.')` with shift or as `Command('>')`, ⌥ may change the character.
    pub fn matches(&self, k: &KeyEvent) -> bool {
        let _ = k;
        todo!("W1")
    }

    /// The label macOS menus print, modifiers in ⌃⌥⇧⌘ order: "⌘K", "⌘⇧.", "⌃⌥⌘1", "⌘↑".
    pub fn label(&self) -> String {
        todo!("W1")
    }

    /// The same shortcut as a menu key equivalent.
    pub fn shortcut(&self) -> rune::Shortcut {
        todo!("W1")
    }
}

impl Action {
    /// Every action in menu and palette order.
    pub const ALL: &'static [Action] = &[
        Action::CommandPalette,
        Action::Open,
        Action::CopyPath,
        Action::ToggleHidden,
        Action::SortByName,
        Action::SortByKind,
        Action::SortBySize,
        Action::SortByModified,
        Action::Back,
        Action::Forward,
        Action::EnclosingFolder,
        Action::Computer,
        Action::Home,
        Action::Desktop,
        Action::Documents,
        Action::Downloads,
        Action::Applications,
        Action::Utilities,
        Action::GoToFolder,
        Action::MakeDefaultViewer,
        Action::RestoreFinderViewer,
    ];

    pub fn title(self) -> &'static str {
        todo!("W1")
    }

    /// The menu-bar menu it sits in: "File", "Edit", "View", "Go", or "" for the app menu.
    pub fn menu(self) -> &'static str {
        todo!("W1")
    }

    /// Its shortcuts; the first is the one menus and the palette show. Empty: none.
    pub fn keys(self) -> &'static [Keys] {
        &[] // W1
    }

    /// Whether it can run now (Back with no history can't).
    pub fn enabled(self, s: &State) -> bool {
        let _ = s;
        todo!("W1")
    }

    pub fn run(self, s: &mut State, tx: &mut Tx) {
        let _ = (s, tx);
        todo!("W1")
    }

    /// The action whose shortcut `k` is.
    pub fn for_key(k: &KeyEvent) -> Option<Action> {
        Action::ALL
            .iter()
            .copied()
            .find(|a| a.keys().iter().any(|keys| keys.matches(k)))
    }
}

/// The menu bar: one item per action, in its menu. Items are `keys_first`, so a focused text
/// field and `on_key` see a shortcut before the menu does; picking an item runs the action.
pub fn menu_items() -> Vec<MenuItem<State>> {
    Vec::new() // W1
}
