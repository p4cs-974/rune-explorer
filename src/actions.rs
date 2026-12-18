//! Every command the app has, in one table: its title, menu, shortcuts and what it does. The
//! menu bar, the command palette and key handling all read this table, so a shortcut is
//! defined once. Plain list keys (arrows, Home/End, Return, type-to-select) are not actions.

use std::path::PathBuf;

use rune::{Key, KeyEvent, MenuItem, Tx};

use crate::app::{Overlay, State};
use crate::listing::Column;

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

const fn cmd(key: Base) -> Keys {
    Keys {
        ctrl: false,
        alt: false,
        shift: false,
        cmd: true,
        key,
    }
}

const fn shift_cmd(c: char) -> Keys {
    Keys {
        shift: true,
        ..cmd(Base::Char(c))
    }
}

const fn alt_cmd(c: char) -> Keys {
    Keys {
        alt: true,
        ..cmd(Base::Char(c))
    }
}

/// Finder's Sort By chords.
const fn ctrl_alt_cmd(c: char) -> Keys {
    Keys {
        ctrl: true,
        alt: true,
        ..cmd(Base::Char(c))
    }
}

/// The unshifted US key for a character typed with Shift: AppKit's
/// `charactersIgnoringModifiers` keeps Shift, so ⇧⌘. can arrive as `Command('>')`.
fn us_unshifted(c: char) -> Option<char> {
    const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";
    const PLAIN: &str = "`1234567890-=[]\\;',./";
    SHIFTED
        .chars()
        .zip(PLAIN.chars())
        .find(|&(shifted, _)| shifted == c)
        .map(|(_, plain)| plain)
}

impl Keys {
    /// Whether `k` is this shortcut. Modifiers must match exactly (`logo` mirrors ⌘).
    pub fn matches(&self, k: &KeyEvent) -> bool {
        let m = &k.mods;
        if m.cmd != self.cmd || m.shift != self.shift || m.alt != self.alt || m.ctrl != self.ctrl {
            return false;
        }
        match self.key {
            Base::Up => k.key == Key::Up,
            Base::Down => k.key == Key::Down,
            Base::Left => k.key == Key::Left,
            Base::Right => k.key == Key::Right,
            Base::Char(want) => {
                let Key::Command(c) = &k.key else {
                    return false;
                };
                let c = c.to_ascii_lowercase();
                c == want || (self.shift && us_unshifted(c) == Some(want))
            }
        }
    }

    /// The label macOS menus print, modifiers in ⌃⌥⇧⌘ order: "⌘K", "⇧⌘.", "⌃⌥⌘1", "⌘↑".
    pub fn label(&self) -> String {
        let mut s = String::new();
        for (on, glyph) in [
            (self.ctrl, '⌃'),
            (self.alt, '⌥'),
            (self.shift, '⇧'),
            (self.cmd, '⌘'),
        ] {
            if on {
                s.push(glyph);
            }
        }
        s.push(match self.key {
            Base::Char(c) => c.to_ascii_uppercase(),
            Base::Up => '↑',
            Base::Down => '↓',
            Base::Left => '←',
            Base::Right => '→',
        });
        s
    }

    /// The same shortcut as a menu key equivalent.
    pub fn shortcut(&self) -> rune::Shortcut {
        let mut s = String::new();
        for (on, name) in [
            (self.ctrl, "ctrl+"),
            (self.alt, "alt+"),
            (self.shift, "shift+"),
            (self.cmd, "mod+"),
        ] {
            if on {
                s.push_str(name);
            }
        }
        match self.key {
            Base::Char(c) => s.push(c),
            Base::Up => s.push_str("up"),
            Base::Down => s.push_str("down"),
            Base::Left => s.push_str("left"),
            Base::Right => s.push_str("right"),
        }
        s.parse().expect("action shortcut parses")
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

    /// The table: title, menu-bar menu ("" is the app menu) and shortcuts, the first of which
    /// menus and the palette show. Finder's shortcuts wherever Finder has one.
    fn row(self) -> (&'static str, &'static str, &'static [Keys]) {
        use Action::*;
        match self {
            CommandPalette => (
                "Command Palette…",
                "View",
                const { &[cmd(Base::Char('k'))] },
            ),
            Open => (
                "Open",
                "File",
                const { &[cmd(Base::Down), cmd(Base::Char('o'))] },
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
                const { &[cmd(Base::Char('[')), cmd(Base::Left)] },
            ),
            Forward => (
                "Forward",
                "Go",
                const { &[cmd(Base::Char(']')), cmd(Base::Right)] },
            ),
            EnclosingFolder => ("Enclosing Folder", "Go", const { &[cmd(Base::Up)] }),
            Computer => ("Computer", "Go", const { &[shift_cmd('c')] }),
            Home => ("Home", "Go", const { &[shift_cmd('h')] }),
            Desktop => ("Desktop", "Go", const { &[shift_cmd('d')] }),
            Documents => ("Documents", "Go", const { &[shift_cmd('o')] }),
            Downloads => ("Downloads", "Go", const { &[alt_cmd('l')] }),
            Applications => ("Applications", "Go", const { &[shift_cmd('a')] }),
            Utilities => ("Utilities", "Go", const { &[shift_cmd('u')] }),
            GoToFolder => ("Go to Folder…", "Go", const { &[shift_cmd('g')] }),
            MakeDefaultViewer => ("Make Rune Explorer the Default File Viewer", "", &[]),
            RestoreFinderViewer => ("Make Finder the Default File Viewer", "", &[]),
        }
    }

    pub fn title(self) -> &'static str {
        self.row().0
    }

    /// The menu-bar menu it sits in: "File", "Edit", "View", "Go", or "" for the app menu.
    pub fn menu(self) -> &'static str {
        self.row().1
    }

    /// Its shortcuts; the first is the one menus and the palette show. Empty: none.
    pub fn keys(self) -> &'static [Keys] {
        self.row().2
    }

    /// Whether it can run now (Back with no history can't).
    pub fn enabled(self, s: &State) -> bool {
        match self {
            Action::Back => s.history.can_back(),
            Action::Forward => s.history.can_forward(),
            Action::EnclosingFolder => s.location().parent().is_some(),
            Action::Open => s.listing.selected().is_some(),
            _ => true,
        }
    }

    pub fn run(self, s: &mut State, tx: &mut Tx) {
        let home = || std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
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
                item = item.key_equivalent(primary.shortcut());
            }
            item
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_runtime;
    use crate::listing::LoadState;
    use rune::Mods;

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

    fn wait_loaded(rt: &mut rune::Runtime<State>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while matches!(rt.state.listing.load_state(), LoadState::Loading) {
            assert!(
                std::time::Instant::now() < deadline,
                "listing never finished loading"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
            rt.frame(1.0 / 60.0);
        }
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
        let mut seen: Vec<Keys> = Vec::new();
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
                let _ = k.shortcut();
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
