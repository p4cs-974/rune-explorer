//! The Settings page: it covers the window's Tabs and Panes, which stay as they are below it.
//! Every row shows its setting as it is now and changes it at once, in every window.

use rune::tok::{Theme, radius, type_};
use rune::{El, Key, KeyEvent, ScrollSpec, TextStyle, Tx, col, el, row, text};
use rune_kit_core::{Button, Kit, SegmentedControl, Switch};

use crate::actions::Action;
use crate::app::State;
use crate::search_bar;
use crate::view::TITLEBAR_H;
use crate::windows::Overlay;

const PAGE: &str = "settings";
/// The part with the settings, which ↑ and ↓ stay in.
const LIST: &str = "settings-list";
const WIDTH: f32 = 560.0;
const HELP: TextStyle = TextStyle::new(12.0, 400.0);

impl State {
    /// ⌘,: shows the page over this window.
    pub fn open_settings(&mut self, tx: &mut Tx) {
        self.commit_rename(tx);
        let back_to = tx.focused().filter(|_| search_bar::typing(tx)).map(str::to_string);
        self.win.overlay = Overlay::Settings { back_to, recording: None };
        self.read_viewer();
        self.look_at_blood();
        tx.instant();
    }
}

/// The keys the focused control leaves. None reaches the files behind the page.
pub fn on_key(s: &mut State, k: &KeyEvent, tx: &mut Tx) -> bool {
    if let Some(action) = s.shortcuts.action(k, tx) {
        action.run(s, tx);
        return true;
    }
    match k.key {
        Key::Escape => s.close_overlay(tx),
        _ => return move_focus(k, tx) || !k.mods.cmd,
    }
    true
}

/// ↑ and ↓ go from control to control.
fn move_focus(k: &KeyEvent, tx: &mut Tx) -> bool {
    match k.key {
        Key::Down if k.mods.is_empty() => tx.focus_next_in(LIST, true),
        Key::Up if k.mods.is_empty() => tx.focus_previous_in(LIST, true),
        _ => return false,
    }
    true
}

pub fn view(s: &State, t: Theme, dark: bool) -> El {
    let mut kit = Kit::neutral(dark);
    if !dark {
        // The kit draws a switch that is off in white, which a white card swallows.
        kit.c.layer_04 = t.text.mix(t.card, 0.72);
    }
    let setting = |key: &str, title: &str, help: &str, on: bool, toggle: fn(&mut State, &mut Tx)| {
        let switch = Switch::new(on)
            .key(key)
            .label(title)
            .hide_label()
            .on_toggle_tx(toggle)
            .build(&kit);
        line(title, help, Some(switch), t)
    };

    let viewer = SegmentedControl::new(
        &["Finder", "Rune Explorer"],
        s.viewer.is_ours().map(usize::from),
    )
    .key("setting-viewer")
    .label("Default File Viewer")
    .width(Some(220.0))
    .on_pick(|s: &mut State, picked, _: &mut Tx| s.set_viewer(picked == 1))
    .build(&kit);
    let viewer_help = match &s.viewer.problem {
        Some(why) => format!("This couldn’t be read or changed. {why}"),
        None => "Opens for “Show in Finder” in other apps, once they restart.".to_string(),
    };

    let extension = Button::new("System Settings…")
        .on_press(|_: &mut State, _: &mut Tx| show_extensions())
        .build(&kit)
        .key("setting-extension");

    let mut search = vec![setting(
        "setting-blood",
        "Use the Blood Tools",
        "Closed-source bfd and bgrep, downloaded when you turn this on.",
        s.prefs.blood,
        |s, tx| s.toggle_blood(tx),
    )];
    if s.prefs.blood {
        search.push(blood_tools(s, t, &kit));
    }

    let steer = s.shortcuts.keys(Action::SteerDialog)[0].label();
    let dialog_help =
        format!("{steer} takes the one another app has up to this folder. It never opens or saves.");
    let mut dialog = vec![setting(
        "setting-dialog",
        "Send folders to Open and Save windows",
        &dialog_help,
        s.prefs.dialog,
        |s, _| {
            s.prefs.dialog = !s.prefs.dialog;
            s.save_settings();
        },
    )];
    if s.prefs.dialog && !crate::dialog::allowed() {
        let open = Button::new("System Settings…")
            .on_press(|_: &mut State, _: &mut Tx| crate::dialog::show_permission())
            .build(&kit)
            .key("setting-dialog-permission");
        let help = "macOS asks you to allow Rune Explorer under Privacy & Security → Accessibility.";
        dialog.push(line("Permission needed", help, Some(open), t));
    }

    let page = col()
        .w_full()
        .max_w(WIDTH)
        .px(20.0)
        .pt(8.0)
        .pb(28.0)
        .gap(22.0)
        .child(group(
            "General",
            vec![
                line("Default File Viewer", &viewer_help, Some(viewer), t),
                line(
                    "Finder Extension",
                    "Adds Rune Explorer to Finder’s right-click menu. Listed under File Providers.",
                    Some(extension),
                    t,
                ),
            ],
            t,
        ))
        .child(group(
            "Files",
            vec![
                setting("setting-hidden", "Show hidden files", "", s.prefs.show_hidden, |s, tx| {
                    s.toggle_hidden(tx)
                }),
                setting("setting-preview", "Show Preview Panel", "", s.prefs.preview, |s, tx| {
                    s.toggle_previews(tx)
                }),
                setting(
                    "setting-confirm",
                    "Ask before deleting immediately",
                    "Items deleted with ⌘⌫ skip the Trash.",
                    s.prefs.confirm_delete,
                    |s, _| s.toggle_confirm_delete(),
                ),
            ],
            t,
        ))
        .child(group("Search", search, t))
        .child(group("Windows", vec![
            setting("setting-restore", "Restore tabs and windows", "Reopen folders from the last quit. Turning this off clears saved paths.", s.prefs.restore, |s, _| {
                s.prefs.restore = !s.prefs.restore;
                s.save_settings();
                if !s.prefs.restore { s.save_session(); }
            }),
        ], t))
        .child(group("Dialog Helper", dialog, t))
        .child(group("Keyboard shortcuts", crate::shortcuts::rows(s, t, &kit), t));

    col()
        .key(PAGE)
        .role("dialog")
        .label("Settings")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(t.bg)
        .modal_tx(false, |s: &mut State, tx: &mut Tx| s.close_overlay(tx))
        // Before the focused control: a segmented control keeps ↑ and ↓ to itself.
        .on_key_preview(|s: &mut State, k: &KeyEvent, tx: &mut Tx| {
            crate::shortcuts::capture(s, k, tx) || move_focus(k, tx)
        })
        .child(title_band(t, &kit))
        .child(
            col()
                .key(LIST)
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_center()
                .scroll(ScrollSpec { stick_bottom: false })
                .child(page),
        )
}

/// Opens System Settings at its list of extensions, in General → Login Items & Extensions.
fn show_extensions() {
    const PLACE: &str = "x-apple.systempreferences:com.apple.ExtensionsPreferences?extensionPointIdentifier=com.apple.FinderSync";
    if !cfg!(test) {
        std::thread::spawn(|| std::process::Command::new("/usr/bin/open").arg(PLACE).status());
    }
}

fn title_band(t: Theme, kit: &Kit) -> El {
    let done = Button::new("Done")
        .on_press(|s: &mut State, tx: &mut Tx| s.close_overlay(tx))
        .build(kit)
        .key("settings-done");
    row()
        .w_full()
        .h(TITLEBAR_H)
        .px(10.0)
        .center_y()
        .window_drag()
        // As wide as the button's side, so that the title sits in the middle.
        .child(el().w(SIDE))
        .child(
            row()
                .grow(1.0)
                .center()
                .child(text("Settings").font(type_::TITLE).color(t.text)),
        )
        .child(row().w(SIDE).child(el().grow(1.0)).child(done))
}

const SIDE: f32 = 80.0;

/// What is installed, how that goes, and the button that changes it.
fn blood_tools(s: &State, t: Theme, kit: &Kit) -> El {
    let blood = &s.blood;
    let installed = blood.version.as_deref();
    let status = match (&blood.problem, blood.newer) {
        _ if blood.busy => "This takes a moment.".to_string(),
        (Some(why), _) if installed.is_some() => format!("They couldn’t be updated. {why}"),
        (Some(why), _) => format!("They couldn’t be installed, so search stays built in. {why}"),
        (None, Some(true)) => "An update is available.".to_string(),
        (None, Some(false)) => "Up to date.".to_string(),
        (None, None) => String::new(),
    };
    let title = match installed {
        Some(_) if blood.busy => "Updating the Blood Tools…",
        None if blood.busy => "Installing the Blood Tools…",
        Some(version) => version,
        None => "Not installed",
    };
    let button = (!blood.busy).then(|| {
        Button::new(if installed.is_some() { "Update" } else { "Install" })
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.update_blood();
                // The button goes away while it works.
                tx.focus("setting-blood", tx.by_keys());
            })
            .build(kit)
            .key("setting-blood-update")
    });
    line(title, &status, button, t)
}

fn group(title: &str, lines: Vec<El>, t: Theme) -> El {
    let mut card = col()
        .w_full()
        .radius(radius::LG)
        .fill(t.card)
        .border(1.0, t.card_border);
    for (i, line) in lines.into_iter().enumerate() {
        if i > 0 {
            card = card.child(row().w_full().px(14.0).child(el().h(1.0).grow(1.0).fill(t.separator)));
        }
        card = card.child(line);
    }
    col()
        .w_full()
        .gap(8.0)
        .child(
            text(title)
                .font(type_::SECTION)
                .color(t.text_secondary)
                .ml(14.0),
        )
        .child(card)
}

/// One row: what it sets, a line of help where the name isn't enough, and its control.
pub(crate) fn line(title: &str, help: &str, control: Option<El>, t: Theme) -> El {
    let help = (!help.is_empty())
        .then(|| text(help).font(HELP).color(t.text_secondary).wrap());
    row()
        .w_full()
        .min_h(44.0)
        .px(14.0)
        .py(9.0)
        .gap(16.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(text(title).font(type_::BODY).color(t.text))
                .children(help),
        )
        .children(control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{test_app, wait_loaded};
    use crate::blood_switch::Source;
    use crate::blood_tools::Builds;
    use rune::{Mods, Runtime};
    use std::fs;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    const PLAIN: Mods = mods(false, false);
    const CMD: Mods = mods(true, false);
    const SHIFT: Mods = mods(false, true);

    const fn mods(cmd: bool, shift: bool) -> Mods {
        Mods { cmd, shift, alt: false, ctrl: false, logo: false }
    }

    struct Window {
        rt: Runtime<State>,
        root: PathBuf,
    }

    impl Window {
        fn new(name: &str) -> Window {
            let root = PathBuf::from(format!("/tmp/rex-v04-set-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("sub")).unwrap();
            for file in ["a.txt", "b.txt", ".secret"] {
                fs::write(root.join(file), file).unwrap();
            }
            let rt = test_app(root.clone());
            Window { rt, root }
        }

        fn press(&mut self, key: Key, mods: Mods) {
            self.rt.key(KeyEvent { key, mods });
            self.rt.frame(1.0 / 60.0);
            self.rt.frame(1.0 / 60.0);
        }

        fn cmd(&mut self, c: char) {
            self.press(Key::Command(c), CMD);
        }

        fn until(&mut self, what: &str, done: impl Fn(&Window) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !done(self) {
                assert!(Instant::now() < deadline, "never: {what}");
                std::thread::sleep(Duration::from_millis(1));
                self.rt.frame(1.0 / 60.0);
            }
        }

        fn focused(&mut self) -> Option<String> {
            let mut key = None;
            self.rt.update(|_, tx| key = tx.focused().map(str::to_string));
            key
        }

        /// Moves to the control `key`; ↓ goes round from the last to the first.
        fn down_to(&mut self, key: &str) {
            for _ in 0..100 {
                if self.focused().is_some_and(|at| at.contains(key)) {
                    return;
                }
                self.press(Key::Down, PLAIN);
            }
            panic!("↓ never reached {key}, but {:?}", self.focused());
        }

        fn shows(&self, text: &str) -> bool {
            let has = |shown: &str| shown.contains(text);
            self.rt.elements().iter().any(|e| e.text.as_deref().is_some_and(has))
        }

        fn on_disk(&self) -> Vec<String> {
            let names = fs::read_dir(&self.root).unwrap();
            let mut names: Vec<_> =
                names.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn no_file_shortcut_reaches_the_files_behind_the_page() {
        let mut w = Window::new("keys");
        w.rt.state.select("a.txt");
        w.cmd('c');
        w.cmd(',');
        assert!(w.shows("Ask before deleting immediately"));
        let before = w.on_disk();
        for focus in ["nothing", "a switch"] {
            for &action in Action::ALL {
                use Action::*;
                let stays = [Settings, CommandPalette, NewWindow, CloseTab, ToggleHidden, TogglePreview];
                if stays.contains(&action) {
                    continue;
                }
                w.rt.update(|s, tx| action.run(s, tx));
                assert!(!action.enabled(&w.rt.state), "{action:?}");
            }
            for (key, mods) in [
                (Key::Backspace, PLAIN),
                (Key::Backspace, CMD),
                (Key::Command('v'), CMD),
                (Key::Command('d'), CMD),
                (Key::Command('x'), CMD),
                (Key::Command('t'), CMD),
                (Key::Command('\\'), CMD),
                (Key::Command('n'), mods(true, true)),
                (Key::Up, CMD),
                (Key::Down, CMD),
                (Key::Enter, SHIFT),
                (Key::Text("b".into()), PLAIN),
            ] {
                w.press(key.clone(), mods);
                let s = &w.rt.state;
                assert!(s.win.in_settings(), "{key:?} with focus on {focus}");
                assert!(!s.prompting() && !s.ops.is_running(), "{key:?} with focus on {focus}");
                assert!(s.win.rename.is_none(), "{key:?} with focus on {focus}");
                assert_eq!(s.location(), w.root, "{key:?} with focus on {focus}");
                assert_eq!(s.win.tabs.len(), 1, "{key:?} with focus on {focus}");
                assert_eq!(s.pane().listing.selected(), Some("a.txt"));
            }
            w.down_to("setting-confirm");
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(w.on_disk(), before);
        w.press(Key::Escape, PLAIN);
        w.press(Key::Enter, PLAIN);
        assert!(w.rt.state.win.rename.is_some(), "Return renames again");
    }

    #[test]
    fn the_page_goes_away_and_everything_is_as_it_was() {
        let mut w = Window::new("back");
        w.cmd('t');
        wait_loaded(&mut w.rt);
        w.rt.state.select("b.txt");
        for how in ["Escape", "⌘,", "⌘W", "Done"] {
            w.cmd(',');
            assert!(w.rt.state.win.in_settings(), "{how}");
            match how {
                "Escape" => w.press(Key::Escape, PLAIN),
                "⌘," => w.cmd(','),
                "⌘W" => w.cmd('w'),
                _ => {
                    w.press(Key::Tab, PLAIN);
                    assert!(w.focused().unwrap().contains("settings-done"));
                    w.press(Key::Enter, PLAIN);
                }
            }
            let s = &w.rt.state;
            assert!(!s.win.in_settings(), "{how}");
            assert_eq!(s.win.tabs.len(), 2, "{how}");
            assert_eq!(s.pane().listing.selected(), Some("b.txt"), "{how}");
            assert_eq!(w.focused(), None, "{how}: keys go to the files again");
        }

        // A search field keeps its text and the keyboard.
        w.cmd('f');
        w.press(Key::Text("a".into()), PLAIN);
        w.until("results", |w| !w.rt.state.pane().is_searching());
        w.cmd(',');
        w.press(Key::Text("x".into()), PLAIN);
        w.press(Key::Escape, PLAIN);
        w.press(Key::Text(".".into()), PLAIN);
        let search = w.rt.state.pane().search.as_ref().unwrap();
        assert_eq!(search.edit.text, "a.");
    }

    #[test]
    fn the_keyboard_changes_every_setting_in_every_window() {
        let mut w = Window::new("change");
        w.cmd('n');
        assert_eq!(w.rt.state.others.len(), 1);
        w.cmd(',');
        w.down_to("setting-hidden");
        w.press(Key::Text(" ".into()), PLAIN);
        assert!(w.rt.state.prefs.show_hidden);
        for window in w.rt.state.windows() {
            let pane = window.tabs.active().focused();
            assert!(pane.listing.show_hidden());
        }
        w.press(Key::Tab, PLAIN);
        w.press(Key::Enter, PLAIN);
        assert!(w.rt.state.prefs.preview);
        assert!(w.rt.state.windows().all(|w| w.preview_shown));
        w.down_to("setting-confirm");
        w.press(Key::Enter, PLAIN);
        assert!(!w.rt.state.prefs.confirm_delete);
        w.press(Key::Up, PLAIN);
        assert!(w.focused().unwrap().contains("setting-preview"));
        w.press(Key::Enter, PLAIN);
        assert!(w.rt.state.windows().all(|w| !w.preview_shown));
    }

    #[test]
    fn the_default_file_viewer_is_read_changed_and_given_back() {
        let mut w = Window::new("viewer");
        w.cmd(',');
        w.until("Finder has the role", |w| w.rt.state.viewer.is_ours() == Some(false));
        w.press(Key::Down, PLAIN);
        w.press(Key::Right, PLAIN);
        w.until("the role is ours", |w| w.rt.state.viewer.is_ours() == Some(true));
        w.press(Key::Down, PLAIN);
        assert_eq!(w.focused().as_deref(), Some("setting-extension"), "↓ leaves it as it is");
        assert_eq!(w.rt.state.viewer.is_ours(), Some(true));
        w.press(Key::Up, PLAIN);
        w.press(Key::Left, PLAIN);
        w.until("Finder has it again", |w| w.rt.state.viewer.is_ours() == Some(false));
        assert_eq!(w.rt.state.viewer.problem, None);
    }

    fn builds(name: &str) -> Builds {
        Builds { bfd: name.to_string(), bgrep: name.to_string() }
    }

    #[test]
    fn the_blood_tools_install_update_and_say_what_went_wrong() {
        let mut w = Window::new("blood");
        let done = |w: &Window| !w.rt.state.blood.busy;
        w.cmd(',');
        w.down_to("setting-blood");
        w.press(Key::Enter, PLAIN);
        w.until("the failure", done);
        w.rt.frame(1.0 / 60.0);
        assert!(w.rt.state.prefs.blood);
        assert!(w.shows("Not installed"));
        assert!(w.shows("so search stays built in. No network."));

        // The button tries again.
        w.rt.state.blood.source = Source {
            installed: || Some(builds("one")),
            version: || Some("bfd 1, bgrep 1".to_string()),
            update: || Ok(builds("one")),
            latest: || Ok(builds("two")),
        };
        w.press(Key::Down, PLAIN);
        assert!(w.focused().unwrap().contains("setting-blood-update"));
        w.press(Key::Enter, PLAIN);
        assert!(!w.rt.state.win.in_settings() || w.focused().unwrap().contains("setting-blood"));
        w.until("the install", done);
        w.until("the check", |w| w.rt.state.blood.newer == Some(false));
        w.rt.frame(1.0 / 60.0);
        assert!(w.shows("bfd 1, bgrep 1") && w.shows("Up to date."));

        // A day later the tap has another build, and an update that works is the newest.
        let offered = builds("two");
        w.rt.update(|s, _| {
            s.save_blood_check(&crate::blood_switch::Check { at: 0, offered });
            s.look_at_blood();
        });
        w.until("the newer build", |w| w.rt.state.blood.newer == Some(true));
        w.rt.frame(1.0 / 60.0);
        assert!(w.shows("An update is available."));
        w.rt.state.blood.source = Source {
            installed: || Some(builds("two")),
            version: || Some("bfd 2, bgrep 2".to_string()),
            update: || Ok(builds("two")),
            latest: || Err("not asked twice a day".to_string()),
        };
        w.rt.update(|s, _| s.update_blood());
        w.until("the update", done);
        w.until("the check after it", |w| w.rt.state.blood.newer == Some(false));
        w.rt.frame(1.0 / 60.0);
        assert!(w.shows("bfd 2, bgrep 2"));

        // Off: nothing more about them.
        w.down_to("setting-blood");
        w.press(Key::Enter, PLAIN);
        assert!(!w.rt.state.prefs.blood);
        w.until("the tools’ row gone", |w| !w.shows("bfd 2"));
    }
}
