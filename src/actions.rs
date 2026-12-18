//! Every command the app has, in one table: its title, menu, shortcuts and what it does. The
//! menu bar, the command palette and key handling all read this table, so a shortcut is
//! defined once. Plain list keys (arrows, Home/End, Return, type-to-select) are not actions.

use std::path::PathBuf;

use rune::{Chord, ChordKey, ChordMod, KeyEvent, MenuItem, Tx};

use crate::app::{Overlay, State};
use crate::listing::Column;
use crate::path_bar::home;
use crate::tabs::Side;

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
    NewTab,
    CloseTab,
    NextTab,
    PreviousTab,
    /// Tab 1…8 (⌘1…⌘8); `Tab(9)` is the last Tab (⌘9), as in Safari and Finder.
    Tab(u8),
    ToggleSplit,
    FocusLeftPane,
    FocusRightPane,
    TogglePreview,
    MakeDefaultViewer,
    RestoreFinderViewer,
}

const fn key(key: ChordKey) -> Chord {
    Chord::new(key).with(ChordMod::Primary)
}

const fn cmd(c: char) -> Chord {
    key(ChordKey::Char(c))
}

const fn shift_cmd(c: char) -> Chord {
    cmd(c).with(ChordMod::Shift)
}

const fn alt_cmd(c: char) -> Chord {
    cmd(c).with(ChordMod::Alt)
}

const fn ctrl(key: ChordKey) -> Chord {
    Chord::new(key).with(ChordMod::Ctrl)
}

const TAB_TITLES: [&str; 9] = [
    "Show Tab 1",
    "Show Tab 2",
    "Show Tab 3",
    "Show Tab 4",
    "Show Tab 5",
    "Show Tab 6",
    "Show Tab 7",
    "Show Tab 8",
    "Show Last Tab",
];
const TAB_KEYS: [&[Chord]; 9] = [
    &[cmd('1')],
    &[cmd('2')],
    &[cmd('3')],
    &[cmd('4')],
    &[cmd('5')],
    &[cmd('6')],
    &[cmd('7')],
    &[cmd('8')],
    &[cmd('9')],
];

/// Finder's Sort By chords.
const fn ctrl_alt_cmd(c: char) -> Chord {
    cmd(c).with(ChordMod::Ctrl).with(ChordMod::Alt)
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
        Action::NewTab,
        Action::CloseTab,
        Action::NextTab,
        Action::PreviousTab,
        Action::Tab(1),
        Action::Tab(2),
        Action::Tab(3),
        Action::Tab(4),
        Action::Tab(5),
        Action::Tab(6),
        Action::Tab(7),
        Action::Tab(8),
        Action::Tab(9),
        Action::ToggleSplit,
        Action::FocusLeftPane,
        Action::FocusRightPane,
        Action::TogglePreview,
        Action::MakeDefaultViewer,
        Action::RestoreFinderViewer,
    ];

    /// The table: title, menu-bar menu ("" is the app menu) and shortcuts, the first of which
    /// menus and the palette show. Finder's shortcuts wherever Finder has one.
    fn row(self) -> (&'static str, &'static str, &'static [Chord]) {
        use Action::*;
        match self {
            CommandPalette => (
                "Command Palette…",
                "View",
                const { &[cmd('k')] },
            ),
            Open => (
                "Open",
                "File",
                const { &[key(ChordKey::Down), cmd('o')] },
            ),
            CopyPath => ("Copy Path", "Edit", const { &[alt_cmd('c')] }),
            ToggleHidden => (
                "Show or Hide Hidden Files",
                "View",
                const { &[shift_cmd('.')] },
            ),
            SortByName => ("Sort by Name", "View", const { &[ctrl_alt_cmd('1')] }),
            SortByKind => ("Sort by Kind", "View", const { &[ctrl_alt_cmd('2')] }),
            SortBySize => ("Sort by Size", "View", const { &[ctrl_alt_cmd('6')] }),
            SortByModified => (
                "Sort by Date Modified",
                "View",
                const { &[ctrl_alt_cmd('5')] },
            ),
            Back => (
                "Back",
                "Go",
                const { &[cmd('['), key(ChordKey::Left)] },
            ),
            Forward => (
                "Forward",
                "Go",
                const { &[cmd(']'), key(ChordKey::Right)] },
            ),
            EnclosingFolder => ("Enclosing Folder", "Go", const { &[key(ChordKey::Up)] }),
            Computer => ("Computer", "Go", const { &[shift_cmd('c')] }),
            Home => ("Home", "Go", const { &[shift_cmd('h')] }),
            Desktop => ("Desktop", "Go", const { &[shift_cmd('d')] }),
            Documents => ("Documents", "Go", const { &[shift_cmd('o')] }),
            Downloads => ("Downloads", "Go", const { &[alt_cmd('l')] }),
            Applications => ("Applications", "Go", const { &[shift_cmd('a')] }),
            Utilities => ("Utilities", "Go", const { &[shift_cmd('u')] }),
            GoToFolder => ("Go to Folder…", "Go", const { &[shift_cmd('g')] }),
            NewTab => ("New Tab", "File", const { &[cmd('t')] }),
            CloseTab => ("Close Tab", "File", const { &[cmd('w')] }),
            NextTab => (
                "Show Next Tab",
                "Window",
                const { &[ctrl(ChordKey::Tab), shift_cmd(']')] },
            ),
            PreviousTab => (
                "Show Previous Tab",
                "Window",
                const { &[ctrl(ChordKey::Tab).with(ChordMod::Shift), shift_cmd('[')] },
            ),
            Tab(n) => (TAB_TITLES[n as usize - 1], "Window", TAB_KEYS[n as usize - 1]),
            ToggleSplit => ("Split or Unsplit Tab", "View", const { &[cmd('\\')] }),
            FocusLeftPane => (
                "Focus Left Pane",
                "View",
                const { &[key(ChordKey::Left).with(ChordMod::Alt)] },
            ),
            FocusRightPane => (
                "Focus Right Pane",
                "View",
                const { &[key(ChordKey::Right).with(ChordMod::Alt)] },
            ),
            TogglePreview => (
                "Show or Hide Preview",
                "View",
                const { &[shift_cmd('p')] },
            ),
            MakeDefaultViewer => ("Make Rune Explorer the Default File Viewer", "", &[]),
            RestoreFinderViewer => ("Make Finder the Default File Viewer", "", &[]),
        }
    }

    pub fn title(self) -> &'static str {
        self.row().0
    }

    /// The menu-bar menu it sits in: "File", "Edit", "View", "Go", "Window", or "" for the app
    /// menu.
    pub fn menu(self) -> &'static str {
        self.row().1
    }

    /// Its shortcuts; the first is the one menus and the palette show. Empty: none.
    pub fn keys(self) -> &'static [Chord] {
        self.row().2
    }

    /// Whether it can run now (Back with no history can't).
    pub fn enabled(self, s: &State) -> bool {
        match self {
            Action::Back => s.pane().history.can_back(),
            Action::Forward => s.pane().history.can_forward(),
            Action::EnclosingFolder => s.location().parent().is_some(),
            Action::Open => s.pane().listing.selected().is_some(),
            Action::NextTab | Action::PreviousTab => s.tabs.len() > 1,
            Action::Tab(n) => (n as usize) <= s.tabs.len() || n == 9,
            Action::FocusLeftPane => s.tabs.active().focus() == Side::Right,
            Action::FocusRightPane => {
                s.tabs.active().is_split() && s.tabs.active().focus() == Side::Left
            }
            _ => true,
        }
    }

    pub fn run(self, s: &mut State, tx: &mut Tx) {
        match self {
            Action::CommandPalette => {
                if matches!(s.overlay, Overlay::Palette(_)) {
                    s.close_overlay(tx);
                } else {
                    s.open_palette(tx);
                }
            }
            Action::Open => s.open_selected(tx),
            Action::CopyPath => s.copy_path(tx),
            Action::ToggleHidden => s.toggle_hidden(tx),
            Action::SortByName => s.sort_by(Column::Name, tx),
            Action::SortByKind => s.sort_by(Column::Kind, tx),
            Action::SortBySize => s.sort_by(Column::Size, tx),
            Action::SortByModified => s.sort_by(Column::Modified, tx),
            Action::Back => s.back(tx),
            Action::Forward => s.forward(tx),
            Action::EnclosingFolder => s.parent(tx),
            Action::Computer => s.navigate(PathBuf::from("/"), tx),
            Action::Home => s.navigate(home(), tx),
            Action::Desktop => s.navigate(home().join("Desktop"), tx),
            Action::Documents => s.navigate(home().join("Documents"), tx),
            Action::Downloads => s.navigate(home().join("Downloads"), tx),
            Action::Applications => s.navigate(PathBuf::from("/Applications"), tx),
            Action::Utilities => s.navigate(PathBuf::from("/Applications/Utilities"), tx),
            Action::GoToFolder => s.start_go_to(tx),
            Action::NewTab => s.new_tab(tx),
            Action::CloseTab => s.close_tab(tx),
            Action::NextTab => s.next_tab(tx),
            Action::PreviousTab => s.previous_tab(tx),
            Action::Tab(9) => s.select_tab(usize::MAX, tx),
            Action::Tab(n) => {
                if (n as usize) <= s.tabs.len() {
                    s.select_tab(n as usize - 1, tx);
                }
            }
            Action::ToggleSplit => s.toggle_split(tx),
            Action::FocusLeftPane => s.focus_side(Side::Left, tx),
            Action::FocusRightPane => s.focus_side(Side::Right, tx),
            Action::TogglePreview => s.toggle_preview(tx),
            Action::MakeDefaultViewer => s.set_default_viewer(true),
            Action::RestoreFinderViewer => s.set_default_viewer(false),
        }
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
    Action::ALL
        .iter()
        .map(|&action| {
            let mut item =
                MenuItem::with_action(action.title(), move |s: &mut State, tx: &mut Tx| {
                    action.run(s, tx)
                })
                .id(format!("{action:?}"))
                .keys_first();
            if !action.menu().is_empty() {
                item = item.menu(action.menu());
            }
            if let Some(primary) = action.keys().first() {
                item = item.key_equivalent(
                    primary.to_string().parse().expect("action shortcut parses"),
                );
            }
            item
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{test_runtime, wait_loaded};
    use rune::{Key, Mods};

    fn mods(cmd: bool, shift: bool) -> Mods {
        Mods {
            cmd,
            shift,
            ..Mods::default()
        }
    }

    fn press(rt: &mut rune::Runtime<State>, key: Key, mods: Mods) {
        rt.key(KeyEvent { key, mods });
        rt.frame(1.0 / 60.0);
    }


    fn temp_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "rune_explorer_actions_{tag}_{}_{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("sub")).unwrap();
        root
    }

    #[test]
    fn shortcuts_are_unique_and_labels_and_shortcuts_are_valid() {
        let mut seen: Vec<Chord> = Vec::new();
        for &action in Action::ALL {
            for &k in action.keys() {
                assert!(
                    !seen.contains(&k),
                    "{} shares shortcut {:?}",
                    action.title(),
                    k
                );
                seen.push(k);
                assert!(!k.label().is_empty(), "{} has empty label", action.title());
                let _: rune::Shortcut = k.to_string().parse().expect("shortcut parses");
            }
        }
        assert_eq!(Action::CommandPalette.keys()[0].label(), "⌘K");
        assert_eq!(Action::ToggleHidden.keys()[0].label(), "⇧⌘.");
        assert_eq!(Action::SortByName.keys()[0].label(), "⌃⌥⌘1");
        assert_eq!(Action::EnclosingFolder.keys()[0].label(), "⌘↑");
        assert_eq!(Action::Back.keys()[0].label(), "⌘[");
    }

    #[test]
    fn toggle_hidden_matches_both_encodings_and_requires_shift() {
        let k = Action::ToggleHidden.keys()[0];
        let with_shift = mods(true, true);
        assert!(k.matches(&KeyEvent {
            key: Key::Command('.'),
            mods: with_shift,
        }));
        assert!(k.matches(&KeyEvent {
            key: Key::Command('>'),
            mods: with_shift,
        }));
        assert!(!k.matches(&KeyEvent {
            key: Key::Command('.'),
            mods: mods(true, false),
        }));
        assert!(!k.matches(&KeyEvent {
            key: Key::Command('>'),
            mods: mods(true, false),
        }));

        let sort = Action::SortByName.keys()[0];
        let chord = Mods {
            ctrl: true,
            alt: true,
            cmd: true,
            ..Mods::default()
        };
        assert!(sort.matches(&KeyEvent {
            key: Key::Command('1'),
            mods: chord,
        }));
        assert_eq!(
            Action::for_key(&KeyEvent {
                key: Key::Command('>'),
                mods: with_shift,
            }),
            Some(Action::ToggleHidden)
        );
    }

    #[test]
    fn headless_shortcuts_navigate_and_palette_runs_top_match() {
        let root = temp_root("nav");
        let sub = root.join("sub");

        let mut rt = test_runtime(sub.clone());

        // ⌘↑ goes to the parent.
        press(&mut rt, Key::Up, mods(true, false));
        wait_loaded(&mut rt);
        assert_eq!(rt.state.location(), root.as_path());

        // ⌘[ goes back.
        press(&mut rt, Key::Command('['), mods(true, false));
        wait_loaded(&mut rt);
        assert_eq!(rt.state.location(), sub.as_path());

        // ⌘K opens the palette; typing "enclosing" + Return goes to the parent.
        press(&mut rt, Key::Command('k'), mods(true, false));
        assert!(matches!(rt.state.overlay, Overlay::Palette(_)));
        rt.frame(1.0 / 60.0);
        for ch in "enclosing".chars() {
            rt.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);
        }
        match &rt.state.overlay {
            Overlay::Palette(p) => assert_eq!(p.query.text, "enclosing"),
            _ => panic!("palette closed while typing"),
        }
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        wait_loaded(&mut rt);
        assert!(matches!(rt.state.overlay, Overlay::None));
        assert_eq!(rt.state.location(), root.as_path());

        std::fs::remove_dir_all(&root).unwrap();
    }
}
