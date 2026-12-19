//! The user's own shortcuts. One chosen in Settings takes the place of the action's built-in
//! ones; every other action keeps Finder's. Keys, the palette and the menu bar all ask here.

use rune::{Chord, ChordKey, ChordMod, El, Key, KeyEvent, KeyPlatform, Tx, tok::Theme};
use rune_kit_core::{Button, Kit};

use crate::{actions::Action, app::State, settings::Settings, settings_page::line, windows::Overlay};

const PREF: &str = "shortcuts";
/// macOS or the Edit menu answers these before, or whatever, the app does.
const RESERVED: [&str; 10] = [
    "mod+q", "mod+h", "mod+m", "mod+alt+h", "mod+alt+m", "mod+shift+q", "mod+ctrl+q",
    "mod+ctrl+f", "mod+space", "mod+tab",
];

fn same(a: &Chord, b: &Chord) -> bool {
    a.same_keys(b, KeyPlatform::Mac)
}

/// The action a shortcut is being recorded for, and what the row says meanwhile.
pub struct Recording {
    action: Action,
    message: String,
}

#[derive(Default)]
pub struct Shortcuts(Vec<(Action, Chord)>);

impl Shortcuts {
    pub fn load(settings: &Settings) -> Self {
        let saved: Vec<(String, String)> = settings.prefs.get(PREF).unwrap_or_default();
        let custom = saved.iter().filter_map(|(id, chord)| {
            let action = *Action::ALL.iter().find(|a| format!("{a:?}") == *id)?;
            Some((action, chord.parse().ok()?)).filter(|_| action.rebindable())
        });
        let mut keys = Self(custom.collect());
        // A file edited by hand, or a default a newer version gave away: the defaults win.
        while let Some(at) = (0..keys.0.len()).find(|&at| {
            let (action, chord) = keys.0[at];
            keys.0[..at].iter().any(|(a, _)| *a == action) || keys.refuse(action, &chord).is_some()
        }) {
            keys.0.remove(at);
        }
        keys
    }

    fn save(&self, settings: &mut Settings) -> Result<(), String> {
        let entries: Vec<_> = self.0.iter().map(|(a, c)| (format!("{a:?}"), c.to_string())).collect();
        settings.prefs.set(PREF, &entries).map_err(|e| format!("Couldn’t save it: {e:?}"))
    }

    fn custom(&self, action: Action) -> Option<&Chord> {
        self.0.iter().find(|(a, _)| *a == action).map(|(_, key)| key)
    }

    /// What `action` answers to now; the first is the one menus and the palette show.
    pub fn keys(&self, action: Action) -> &[Chord] {
        self.custom(action).map_or(action.keys(), std::slice::from_ref)
    }

    /// The action `event` runs now.
    pub fn action(&self, event: &KeyEvent, tx: &Tx) -> Option<Action> {
        let custom = self.0.iter().find(|(_, chord)| chord.matches_tx(event, tx));
        custom
            .map(|(a, _)| *a)
            .or_else(|| Action::for_key(event).filter(|a| self.custom(*a).is_none()))
    }

    /// Why `action` can't have `chord`.
    fn refuse(&self, action: Action, chord: &Chord) -> Option<String> {
        let function = matches!(chord.key(), ChordKey::Function(_));
        if !chord.has(ChordMod::Primary) && !function {
            return Some("Use ⌘ with another key, or a function key.".into());
        }
        if RESERVED.iter().any(|r| same(&r.parse().expect("reserved chord parses"), chord)) {
            return Some(format!("{} belongs to macOS.", chord.label()));
        }
        self.holder(action, chord).map(|a| format!("{} is used by {}.", chord.label(), a.title()))
    }

    /// The other action that answers to `chord` now.
    fn holder(&self, action: Action, chord: &Chord) -> Option<Action> {
        let mut others = Action::ALL.iter().copied().filter(|a| *a != action);
        others.find(|a| self.keys(*a).iter().any(|k| same(k, chord)))
    }

    fn assign(&mut self, action: Action, chord: Chord) -> Result<(), String> {
        if let Some(why) = self.refuse(action, &chord) {
            return Err(why);
        }
        self.0.retain(|(a, _)| *a != action);
        if !action.keys().first().is_some_and(|k| same(k, &chord)) {
            self.0.push((action, chord));
        }
        Ok(())
    }

    /// Back to the built-in shortcuts, unless another action has been given one of them since.
    fn reset(&mut self, action: Action) -> Result<(), String> {
        for chord in action.keys() {
            if let Some(holder) = self.holder(action, chord) {
                let (key, title) = (chord.label(), holder.title());
                return Err(format!("{key} is used by {title}. Change that one first."));
            }
        }
        self.0.retain(|(a, _)| *a != action);
        Ok(())
    }
}

/// The chord `event` types, named by the key's own character (⌥⌘B, whatever ⌥B types).
fn chord(event: &KeyEvent, tx: &Tx) -> Option<Chord> {
    let key = match &event.key {
        Key::Command(c) => ChordKey::Char(tx.key_base().unwrap_or(*c)),
        Key::Text(text) => ChordKey::Char(tx.key_base().or_else(|| text.chars().next())?),
        Key::Enter => ChordKey::Enter,
        Key::Backspace => ChordKey::Backspace,
        Key::Delete => ChordKey::Delete,
        Key::Tab => ChordKey::Tab,
        Key::Left => ChordKey::Left,
        Key::Right => ChordKey::Right,
        Key::Up => ChordKey::Up,
        Key::Down => ChordKey::Down,
        Key::Home => ChordKey::Home,
        Key::End => ChordKey::End,
        Key::PageUp => ChordKey::PageUp,
        Key::PageDown => ChordKey::PageDown,
        Key::Function(n) => ChordKey::Function(*n),
        _ => return None,
    };
    let held = [
        (event.mods.cmd, ChordMod::Primary),
        (event.mods.ctrl, ChordMod::Ctrl),
        (event.mods.alt, ChordMod::Alt),
        (event.mods.shift, ChordMod::Shift),
    ];
    let held = held.into_iter().filter(|(on, _)| *on);
    Some(held.fold(Chord::new(key), |chord, (_, m)| chord.with(m)))
}

/// Every key while a shortcut is being recorded: Escape stops, ⌫ goes back to the default.
pub fn capture(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    let Overlay::Settings { recording, .. } = &mut s.win.overlay else { return false };
    let Some(Recording { action, message }) = recording else { return false };
    let changed = match event.key {
        Key::Escape => {
            *recording = None;
            return true;
        }
        Key::Backspace if event.mods.is_empty() => s.shortcuts.reset(*action),
        _ => match chord(event, tx) {
            Some(chord) => s.shortcuts.assign(*action, chord),
            None => return true,
        },
    };
    match changed.and_then(|()| s.shortcuts.save(&mut s.settings)) {
        Ok(()) => {
            *recording = None;
            show_in_menus(s);
        }
        Err(why) => *message = why,
    }
    true
}

fn show_in_menus(s: &State) {
    if let Some(app) = crate::windows::APP.get()
        && let Err(e) = app.set_menu(crate::actions::menu_items(&s.shortcuts))
    {
        eprintln!("Could not update the menus: {e:?}");
    }
}

pub fn rows(s: &State, t: Theme, kit: &Kit) -> Vec<El> {
    let reset = Button::new("Reset All")
        .disabled(s.shortcuts.0.is_empty())
        .on_press(|s: &mut State, _: &mut Tx| {
            s.shortcuts = Shortcuts::default();
            if let Err(why) = s.shortcuts.save(&mut s.settings) {
                s.win.notice = Some(why);
            }
            if let Overlay::Settings { recording, .. } = &mut s.win.overlay {
                *recording = None;
            }
            show_in_menus(s);
        })
        .build(kit)
        .key("reset-shortcuts");
    let help = "Press one to change it, then type the new keys. ⌫ brings the default back.";
    let mut rows = vec![line("Your own shortcuts", help, Some(reset), t)];
    for &action in Action::ALL.iter().filter(|a| a.rebindable()) {
        let keys = s.shortcuts.keys(action);
        let label = keys.iter().map(Chord::label).collect::<Vec<_>>().join("  ");
        let recording = match &s.win.overlay {
            Overlay::Settings { recording: Some(r), .. } if r.action == action => Some(&r.message),
            _ => None,
        };
        let was = s.shortcuts.custom(action).map(|_| match action.keys().first() {
            Some(key) => format!("Default: {}", key.label()),
            None => "No default".to_string(),
        });
        let button = match recording {
            Some(_) => Button::new("Type keys…"),
            None if label.is_empty() => Button::new("Add…"),
            None => Button::new(label),
        };
        let button = button
            .on_press(move |s: &mut State, _: &mut Tx| {
                if let Overlay::Settings { recording, .. } = &mut s.win.overlay {
                    let message = "Esc cancels.".to_string();
                    *recording = Some(Recording { action, message });
                }
            })
            .build(kit)
            .key(format!("shortcut-{action:?}"));
        let help = recording.cloned().or(was).unwrap_or_default();
        rows.push(line(action.title(), &help, Some(button), t));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_runtime;
    use rune::{Mods, Runtime};

    fn cmd(shift: bool) -> Mods {
        Mods { cmd: true, shift, ..Mods::default() }
    }

    fn press(rt: &mut Runtime<State>, key: Key, mods: Mods) {
        rt.key(KeyEvent { key, mods });
        rt.frame(1.0 / 60.0);
    }

    fn record(rt: &mut Runtime<State>, action: Action, key: Key, mods: Mods) -> Option<String> {
        rt.update(|s, tx| {
            s.open_settings(tx);
            if let Overlay::Settings { recording, .. } = &mut s.win.overlay {
                *recording = Some(Recording { action, message: String::new() });
            }
        });
        rt.frame(1.0 / 60.0);
        press(rt, key, mods);
        let mut refused = None;
        rt.update(|s, tx| {
            if let Overlay::Settings { recording: Some(r), .. } = &s.win.overlay {
                refused = Some(r.message.clone());
            }
            s.close_overlay(tx);
        });
        rt.frame(1.0 / 60.0);
        refused
    }

    #[test]
    fn a_recorded_shortcut_replaces_the_default_until_it_is_reset() {
        let mut rt = test_runtime(std::env::temp_dir());
        let tabs = |rt: &Runtime<State>| rt.state.win.tabs.len();

        assert_eq!(record(&mut rt, Action::NewTab, Key::Command('j'), cmd(false)), None);
        press(&mut rt, Key::Command('t'), cmd(false));
        assert_eq!(tabs(&rt), 1, "the default is free");
        press(&mut rt, Key::Command('j'), cmd(false));
        assert_eq!(tabs(&rt), 2);

        // The next launch reads the same.
        let loaded = Shortcuts::load(&rt.state.settings);
        assert_eq!(loaded.0, rt.state.shortcuts.0);
        assert_eq!(loaded.keys(Action::NewTab)[0].label(), "⌘J");

        assert_eq!(record(&mut rt, Action::NewTab, Key::Backspace, Mods::default()), None);
        press(&mut rt, Key::Command('t'), cmd(false));
        assert_eq!(tabs(&rt), 3);
        assert!(Shortcuts::load(&rt.state.settings).0.is_empty());
    }

    #[test]
    fn taken_and_reserved_keys_are_refused_with_the_reason() {
        let mut rt = test_runtime(std::env::temp_dir());
        let refused = |rt: &mut _, action, key, mods| record(rt, action, key, mods).unwrap();
        let why = refused(&mut rt, Action::NewTab, Key::Command('d'), cmd(false));
        assert_eq!(why, "⌘D is used by Duplicate.");
        assert!(refused(&mut rt, Action::NewTab, Key::Command('q'), cmd(false)).contains("macOS"));
        assert!(refused(&mut rt, Action::NewTab, Key::Text("j".into()), Mods::default()).contains("⌘"));
        // The Edit menu's own.
        assert!(refused(&mut rt, Action::NewTab, Key::Command('v'), cmd(false)).contains("Paste"));

        // A freed default can be given away, and then can't be taken back by a reset.
        assert_eq!(record(&mut rt, Action::Duplicate, Key::Command('j'), cmd(true)), None);
        assert_eq!(record(&mut rt, Action::NewTab, Key::Command('d'), cmd(false)), None);
        let why = refused(&mut rt, Action::Duplicate, Key::Backspace, Mods::default());
        assert_eq!(why, "⌘D is used by New Tab. Change that one first.");
        assert_eq!(Shortcuts::load(&rt.state.settings).0.len(), 2, "the swap survives a launch");
    }

    #[test]
    fn saved_shortcuts_that_clash_or_make_no_sense_are_dropped() {
        let mut settings = Settings::memory();
        let saved = [
            ("NewTab", "mod+j"),
            ("Duplicate", "mod+j"),
            ("NewFolder", "mod+w"),
            ("Paste", "mod+b"),
            ("Open", "x"),
            ("Nothing", "mod+e"),
            ("Rename", "not keys"),
        ];
        let saved: Vec<_> = saved.iter().map(|(a, k)| (a.to_string(), k.to_string())).collect();
        settings.prefs.set(PREF, &saved).unwrap();
        let keys = Shortcuts::load(&settings);
        let kept: Vec<_> = keys.0.iter().map(|(a, _)| *a).collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
    }

    #[test]
    fn a_key_menus_cannot_show_still_works_and_the_app_opens_again() {
        let mut rt = test_runtime(std::env::temp_dir());
        assert_eq!(record(&mut rt, Action::NewTab, Key::Command('ç'), cmd(false)), None);
        let loaded = Shortcuts::load(&rt.state.settings);
        assert_eq!(loaded.keys(Action::NewTab)[0].to_string(), "mod+ç");
        crate::actions::menu_items(&loaded);
        press(&mut rt, Key::Escape, Mods::default());
        press(&mut rt, Key::Command('ç'), cmd(false));
        rt.update(|s, _| assert_eq!(s.win.tabs.len(), 2));
    }
}
