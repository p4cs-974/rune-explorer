//! The Dialog Helper: takes another app's Open or Save window to a folder chosen here, through
//! that window's own Go to Folder sheet. It never opens or saves anything; that stays the user's.
//!
//! What macOS 27 allows, checked against real panels: the sheet has a path field and a list of
//! matches, no Go button, and Accessibility can fill the field but not accept it (`AXConfirm` and
//! `AXOpen` report success and do nothing). So two keys are sent, only to the system process that
//! draws the panel, never to the app or to whatever has the keyboard:
//! - ⇧⌘G opens the sheet.
//! - ⇧Return accepts it. Plain Return would too, but if the sheet went away first it would press
//!   the panel's Open or Save button. Those buttons ignore ⇧Return, so it can't.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use rune::Tx;

use crate::app::{State, folder_title};

const NO_PERMISSION: &str = "The Dialog Helper needs permission: System Settings → Privacy & Security → Accessibility.";
/// Each try waits `Panels::pause`, 50 ms.
const TRIES: u32 = 30;

/// Another app's one open panel.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Panel {
    pid: i32,
    app: String,
    /// "Open" or "Save".
    kind: &'static str,
}

/// The panel's Go to Folder sheet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Sheet {
    path: String,
    /// The folder the first match leads to, which is the one accepting takes.
    first: Option<PathBuf>,
    has_keyboard: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keys {
    /// ⇧⌘G
    GoTo,
    /// ⇧Return
    Accept,
}

/// What steering needs from macOS; tests stand in for it.
trait Panels {
    fn trusted(&self) -> bool;
    /// Every standard Open and Save panel in other apps.
    fn panels(&mut self) -> Vec<Panel>;
    /// The processes that draw panels, newest first. Nothing says which panel is whose.
    fn services(&mut self) -> Vec<i32>;
    /// Brings the panel's app and window to the front; whether the panel has the keyboard yet.
    fn focus(&mut self, panel: &Panel) -> bool;
    fn sheet(&mut self, panel: &Panel) -> Option<Sheet>;
    fn type_path(&mut self, panel: &Panel, path: &str) -> bool;
    fn press(&mut self, service: i32, keys: Keys);
    fn pause(&mut self);
}

/// `check` until it answers, or None.
fn wait<P: Panels, T>(p: &mut P, tries: u32, mut check: impl FnMut(&mut P) -> Option<T>) -> Option<T> {
    for _ in 0..tries {
        if let Some(found) = check(p) {
            return Some(found);
        }
        p.pause();
    }
    None
}

fn steer<P: Panels>(p: &mut P, folder: &Path) -> Result<String, String> {
    if !p.trusted() {
        return Err(NO_PERMISSION.to_string());
    }
    let path = folder.to_str().filter(|path| !path.contains(char::is_control));
    let Some(path) = path else {
        return Err("That folder’s name can’t be typed into another app.".to_string());
    };
    let Ok(real) = folder.canonicalize() else {
        return Err(format!("“{}” is no longer there.", folder_title(folder)));
    };
    let panel = match p.panels().as_slice() {
        [] => return Err("No app has a standard Open or Save window up.".to_string()),
        [one] => one.clone(),
        _ => return Err("Several Open or Save windows are up. Close all but one.".to_string()),
    };
    let name = format!("{}’s {} window", panel.app, panel.kind);
    let gone = || format!("{name} closed or changed, so nothing was sent.");

    wait(p, TRIES, |p| p.focus(&panel).then_some(())).ok_or_else(gone)?;
    let services = p.services();
    let service = match (p.sheet(&panel), services.as_slice()) {
        (None, _) => services.into_iter().find(|&service| {
            p.press(service, Keys::GoTo);
            wait(p, TRIES, |p| p.sheet(&panel)).is_some()
        }),
        // Opened by hand, and only one process can be behind it.
        (Some(_), [one]) => Some(*one),
        (Some(_), _) => return Err(format!("Close Go to Folder in {name} and try again.")),
    };
    let Some(service) = service else {
        return Err(format!("{name} didn’t open Go to Folder."));
    };
    if !p.type_path(&panel, path) {
        return Err(gone());
    }
    let ready = wait(p, TRIES, |p| {
        let sheet = p.sheet(&panel)?;
        let leads_there = sheet.first.as_ref().is_some_and(|first| first.canonicalize().ok().as_ref() == Some(&real));
        (sheet.path == path && leads_there && sheet.has_keyboard).then_some(())
    });
    if ready.is_none() {
        return Err(format!("{name} didn’t offer that folder. Press Escape there to go on."));
    }
    if p.panels() != [panel.clone()] {
        return Err(gone());
    }
    p.press(service, Keys::Accept);
    let closed = wait(p, TRIES, |p| p.sheet(&panel).is_none().then_some(()));
    if closed.is_none() || p.panels() != [panel.clone()] {
        return Err(format!("{name} may not have changed folder. Look before you go on."));
    }
    Ok(format!("{name} is at “{}”.", folder_title(folder)))
}

/// The folder on its way to another app, if any.
#[derive(Default)]
pub struct Helper(Option<Receiver<Result<String, String>>>);

impl State {
    /// Sends the selected folder, or the Location, to the Open or Save window another app has up.
    pub fn steer_dialog(&mut self, _: &mut Tx) {
        if !self.prefs.dialog {
            self.win.notice = Some("Turn on the Dialog Helper in Settings first.".to_string());
            return;
        }
        if self.dialog.0.is_some() {
            return;
        }
        let folder = self.pane().selected_items();
        let folder = match folder.as_slice() {
            [one] if one.is_dir() => one.clone(),
            _ => self.location().to_path_buf(),
        };
        self.win.notice = Some("Looking for an Open or Save window…".to_string());
        let (done, result) = mpsc::channel();
        let wake = self.wakers.all();
        self.dialog.0 = Some(result);
        std::thread::spawn(move || {
            let _ = done.send(steer(&mut system(), &folder));
            wake();
        });
    }

    pub fn poll_dialog(&mut self) -> bool {
        let Some(result) = &self.dialog.0 else { return false };
        let said = match result.try_recv() {
            Ok(said) => said,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("The Dialog Helper stopped.".to_string()),
        };
        self.dialog.0 = None;
        self.home_of_mut(None).notice = Some(said.unwrap_or_else(|why| why));
        true
    }
}

/// Whether macOS lets this app work in other apps' windows. Only asks; never prompts.
pub fn allowed() -> bool {
    system().trusted()
}

/// Opens System Settings where the user can allow it.
pub fn show_permission() {
    const PLACE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
    if !cfg!(test) {
        std::thread::spawn(|| std::process::Command::new("/usr/bin/open").arg(PLACE).status());
    }
}

#[cfg(not(test))]
fn system() -> impl Panels {
    mac::System
}

/// Tests never look at the Mac's own windows.
#[cfg(test)]
fn system() -> impl Panels {
    tests::Fake::default()
}

#[cfg_attr(test, allow(dead_code))]
mod mac {
    use super::{Keys, Panel, Panels, Sheet};
    use core::ffi::{c_int, c_void};
    use rune_objc::app_kit::NSWorkspace;
    use rune_objc::cf::{
        CFArray, CFArrayGetCount, CFArrayGetTypeID, CFArrayGetValueAtIndex, CFBooleanGetTypeID,
        CFBooleanGetValue, CFGetTypeID, CFRelease, CFRetain, CFString, CFStringGetTypeID, CFTypeRef,
    };
    use rune_objc::foundation::{NSArray, NSString};
    use rune_objc::{AnyObject, Retained, autoreleasepool, msg_send};
    use std::path::PathBuf;
    use std::time::Duration;

    /// Draws every standard panel, whichever app asked for it.
    const SERVICE: &str = "com.apple.appkit.xpc.openAndSavePanelService";

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanTrue: CFTypeRef;
        fn AXIsProcessTrusted() -> u8;
        fn AXUIElementCreateApplication(pid: c_int) -> CFTypeRef;
        fn AXUIElementCopyAttributeValue(e: CFTypeRef, name: CFTypeRef, value: *mut CFTypeRef) -> c_int;
        fn AXUIElementSetAttributeValue(e: CFTypeRef, name: CFTypeRef, value: CFTypeRef) -> c_int;
        fn AXUIElementPerformAction(e: CFTypeRef, action: CFTypeRef) -> c_int;
        fn AXUIElementSetMessagingTimeout(e: CFTypeRef, seconds: f32) -> c_int;
        fn AXUIElementGetTypeID() -> usize;
        fn CGEventCreateKeyboardEvent(source: *const c_void, key: u16, down: bool) -> CFTypeRef;
        fn CGEventSetFlags(event: CFTypeRef, flags: u64);
        fn CGEventPostToPid(pid: c_int, event: CFTypeRef);
    }

    /// An owned reference to a Core Foundation object, never null.
    struct Cf(CFTypeRef);

    impl Cf {
        /// Takes over a `+1` reference.
        fn owned(raw: CFTypeRef) -> Option<Cf> {
            (!raw.is_null()).then(|| Cf(raw))
        }
        fn is(&self, kind: usize) -> bool {
            // SAFETY: a live object.
            unsafe { CFGetTypeID(self.0) == kind }
        }
    }

    impl Drop for Cf {
        fn drop(&mut self) {
            // SAFETY: the one release of the reference this holds.
            unsafe { CFRelease(self.0) }
        }
    }

    /// An element of another app's window. A window that is gone has no attributes.
    struct Element(Cf);

    impl Element {
        fn app(pid: i32) -> Option<Element> {
            // SAFETY: returns a `+1` reference; a hung app then costs half a second per question.
            let app = Cf::owned(unsafe { AXUIElementCreateApplication(pid) })?;
            unsafe { AXUIElementSetMessagingTimeout(app.0, 0.5) };
            Some(Element(app))
        }

        fn get(&self, name: &str) -> Option<Cf> {
            let name = CFString::from_str(name);
            let mut value = std::ptr::null();
            // SAFETY: both objects are live, and a value comes back as `+1`.
            unsafe { AXUIElementCopyAttributeValue(self.0.0, name.as_ptr().cast(), &raw mut value) };
            Cf::owned(value)
        }

        fn set(&self, name: &str, value: CFTypeRef) -> bool {
            let name = CFString::from_str(name);
            // SAFETY: all three objects are live for the call.
            unsafe { AXUIElementSetAttributeValue(self.0.0, name.as_ptr().cast(), value) == 0 }
        }

        fn text(&self, name: &str) -> Option<String> {
            // SAFETY: the type is checked before it is read as a string.
            let value = self.get(name).filter(|v| v.is(unsafe { CFStringGetTypeID() }))?;
            Some(unsafe { CFString::read_ptr(value.0.cast::<CFString>()) })
        }

        fn flag(&self, name: &str) -> bool {
            // SAFETY: the type is checked before it is read as a boolean.
            let value = self.get(name).filter(|v| v.is(unsafe { CFBooleanGetTypeID() }));
            value.is_some_and(|v| unsafe { CFBooleanGetValue(v.0.cast()) != 0 })
        }

        fn element(&self, name: &str) -> Option<Element> {
            // SAFETY: a type check.
            self.get(name).filter(|v| v.is(unsafe { AXUIElementGetTypeID() })).map(Element)
        }

        fn elements(&self, name: &str) -> Vec<Element> {
            // SAFETY: type checks, then reads within the array's bounds; each element is retained
            // before the array goes.
            unsafe {
                let Some(list) = self.get(name).filter(|v| v.is(CFArrayGetTypeID())) else {
                    return Vec::new();
                };
                let array = list.0.cast::<CFArray>();
                (0..CFArrayGetCount(array))
                    .filter_map(|i| Cf::owned(CFRetain(CFArrayGetValueAtIndex(array, i))))
                    .filter(|item| item.is(AXUIElementGetTypeID()))
                    .map(Element)
                    .collect()
            }
        }

        fn id(&self) -> Option<String> {
            self.text("AXIdentifier")
        }

        /// The first element below this one that `wanted` picks, at most `depth` levels down.
        fn find(&self, depth: u32, wanted: &impl Fn(&Element) -> bool) -> Option<Element> {
            self.elements("AXChildren").into_iter().find_map(|child| {
                if wanted(&child) {
                    return Some(child);
                }
                (depth > 1).then(|| child.find(depth - 1, wanted)).flatten()
            })
        }

        /// "Open" or "Save" when this is a standard panel.
        fn panel(&self) -> Option<&'static str> {
            match self.id()?.as_str() {
                "open-panel" => Some("Open"),
                "save-panel" => Some("Save"),
                _ => None,
            }
        }
    }

    /// The panel and its kind, as a window of its own or a sheet on one, in app `pid`.
    fn panels_of(pid: i32) -> Vec<(Element, &'static str)> {
        let windows = Element::app(pid).map_or(Vec::new(), |app| app.elements("AXWindows"));
        let mut found = Vec::new();
        for window in windows {
            match window.panel() {
                Some(kind) => found.push((window, kind)),
                None => found.extend(
                    window
                        .elements("AXChildren")
                        .into_iter()
                        .filter(|child| child.text("AXRole").as_deref() == Some("AXSheet"))
                        .filter_map(|sheet| sheet.panel().map(|kind| (sheet, kind))),
                ),
            }
        }
        found
    }

    fn go_to_sheet(panel: &Panel) -> Option<Element> {
        let (element, _) = panels_of(panel.pid).pop()?;
        element.elements("AXChildren").into_iter().find(|c| c.id().as_deref() == Some("GoToWindow"))
    }

    fn path_field(sheet: &Element) -> Option<Element> {
        sheet.find(2, &|e| e.id().as_deref() == Some("PathTextField"))
    }

    /// (pid, bundle id, name) of every other running app, oldest first.
    fn apps() -> Vec<(i32, String, String)> {
        autoreleasepool(|| {
            let workspace = NSWorkspace::shared_workspace();
            // SAFETY: `runningApplications` may be read off the main thread and returns an
            // autoreleased array of NSRunningApplication; the strings are borrowed and nullable.
            unsafe {
                let raw: *mut NSArray = msg_send![workspace.as_objc_ptr(), runningApplications];
                let Some(list) = Retained::<NSArray>::retain_raw(raw) else {
                    return Vec::new();
                };
                let read = |text: *const AnyObject| {
                    NSString::retain_ptr(text).map(|t| t.to_string_utf8()).unwrap_or_default()
                };
                let apps = list.to_vec().into_iter().map(|app| {
                    let app: &AnyObject = &app;
                    let pid: i32 = msg_send![app, processIdentifier];
                    (pid, read(msg_send![app, bundleIdentifier]), read(msg_send![app, localizedName]))
                });
                apps.filter(|(pid, ..)| *pid > 0 && *pid != std::process::id() as i32).collect()
            }
        })
    }

    pub struct System;

    impl Panels for System {
        fn trusted(&self) -> bool {
            // SAFETY: only reads whether the permission is there.
            unsafe { AXIsProcessTrusted() != 0 }
        }

        fn panels(&mut self) -> Vec<Panel> {
            let apps = apps();
            if !apps.iter().any(|(_, id, _)| id == SERVICE) {
                return Vec::new();
            }
            let apps = apps.into_iter().filter(|(_, id, _)| id != SERVICE);
            apps.flat_map(|(pid, _, app)| {
                let of = move |(_, kind)| Panel { pid, app: app.clone(), kind };
                panels_of(pid).into_iter().map(of)
            })
            .collect()
        }

        fn services(&mut self) -> Vec<i32> {
            let mut pids: Vec<i32> =
                apps().into_iter().filter(|(_, id, _)| id == SERVICE).map(|(pid, ..)| pid).collect();
            pids.reverse();
            pids
        }

        fn focus(&mut self, panel: &Panel) -> bool {
            let Some(app) = Element::app(panel.pid) else { return false };
            let has_it = |e: &Element| e.panel().is_some() || e.id().as_deref() == Some("GoToWindow");
            if app.flag("AXFrontmost") && app.element("AXFocusedWindow").is_some_and(|w| has_it(&w)) {
                return true;
            }
            // SAFETY: a constant, live for the process.
            app.set("AXFrontmost", unsafe { kCFBooleanTrue });
            if let Some((window, _)) = panels_of(panel.pid).pop() {
                let raise = CFString::from_str("AXRaise");
                // SAFETY: both objects are live. Raising a window only orders it to the front.
                unsafe { AXUIElementPerformAction(window.0.0, raise.as_ptr().cast()) };
            }
            false
        }

        fn sheet(&mut self, panel: &Panel) -> Option<Sheet> {
            let sheet = go_to_sheet(panel)?;
            let field = path_field(&sheet)?;
            // Each match is a list named by the folder it leads to.
            let first = sheet.find(6, &|e| e.text("AXRole").as_deref() == Some("AXList"));
            Some(Sheet {
                path: field.text("AXValue").unwrap_or_default(),
                first: first.and_then(|list| list.id()).map(PathBuf::from),
                has_keyboard: field.flag("AXFocused"),
            })
        }

        fn type_path(&mut self, panel: &Panel, path: &str) -> bool {
            let text = CFString::from_str(path);
            let field = go_to_sheet(panel).and_then(|sheet| path_field(&sheet));
            field.is_some_and(|field| field.set("AXValue", text.as_type_ref()))
        }

        fn press(&mut self, service: i32, keys: Keys) {
            const SHIFT: u64 = 0x2_0000;
            const COMMAND: u64 = 0x10_0000;
            let (key, flags) = match keys {
                Keys::GoTo => (5, SHIFT | COMMAND),
                Keys::Accept => (36, SHIFT),
            };
            for down in [true, false] {
                // SAFETY: an owned event, posted to one process and released.
                unsafe {
                    if let Some(event) = Cf::owned(CGEventCreateKeyboardEvent(std::ptr::null(), key, down)) {
                        CGEventSetFlags(event.0, flags);
                        CGEventPostToPid(service, event.0);
                    }
                }
            }
        }

        fn pause(&mut self) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Other apps' panels, and the keys that reached them.
    #[derive(Default)]
    pub struct Fake {
        denied: bool,
        panels: Vec<Panel>,
        /// The process behind the panel, and others left from before.
        service: i32,
        stale: Vec<i32>,
        sheet: Option<Sheet>,
        /// What the sheet offers instead of the typed folder.
        offers: Option<PathBuf>,
        closes_after_typing: bool,
        pressed: Vec<(i32, Keys)>,
        at: Option<PathBuf>,
    }

    impl Panels for Fake {
        fn trusted(&self) -> bool {
            !self.denied
        }
        fn panels(&mut self) -> Vec<Panel> {
            self.panels.clone()
        }
        fn services(&mut self) -> Vec<i32> {
            self.stale.iter().copied().chain([self.service]).collect()
        }
        fn focus(&mut self, _: &Panel) -> bool {
            true
        }
        fn sheet(&mut self, _: &Panel) -> Option<Sheet> {
            self.sheet.clone()
        }
        fn type_path(&mut self, _: &Panel, path: &str) -> bool {
            let first = self.offers.clone().unwrap_or_else(|| path.into());
            self.sheet = Some(Sheet { path: path.into(), first: Some(first), has_keyboard: true });
            if self.closes_after_typing {
                self.panels.clear();
            }
            true
        }
        fn press(&mut self, service: i32, keys: Keys) {
            self.pressed.push((service, keys));
            if service == self.service {
                match keys {
                    Keys::GoTo => self.sheet = Some(Sheet::default()),
                    Keys::Accept => self.at = self.sheet.take().and_then(|s| s.first),
                }
            }
        }
        fn pause(&mut self) {}
    }

    fn panel(pid: i32) -> Panel {
        Panel { pid, app: "Editor".into(), kind: "Save" }
    }

    fn one() -> Fake {
        Fake { panels: vec![panel(7)], service: 70, ..Fake::default() }
    }

    #[test]
    fn the_one_open_panel_goes_to_the_folder() {
        let folder = std::env::temp_dir();
        let mut mac = Fake { stale: vec![50], ..one() };
        let said = steer(&mut mac, &folder).unwrap();
        assert!(said.starts_with("Editor’s Save window is at"), "{said}");
        assert_eq!(mac.at.as_deref(), Some(folder.as_path()));
        // Accepted only where the sheet answered.
        assert_eq!(mac.pressed, [(50, Keys::GoTo), (70, Keys::GoTo), (70, Keys::Accept)]);
    }

    #[test]
    fn a_sheet_already_open_is_used_when_it_can_only_be_one_process() {
        let mut mac = Fake { sheet: Some(Sheet::default()), ..one() };
        steer(&mut mac, &std::env::temp_dir()).unwrap();
        assert_eq!(mac.pressed, [(70, Keys::Accept)]);

        let mut mac = Fake { sheet: Some(Sheet::default()), stale: vec![50], ..one() };
        assert!(steer(&mut mac, &std::env::temp_dir()).unwrap_err().contains("Close Go to Folder"));
        assert!(mac.pressed.is_empty());
    }

    #[test]
    fn nothing_is_sent_without_permission_or_one_clear_panel() {
        let folder = std::env::temp_dir();
        let refused = |mut mac: Fake, folder: &Path| {
            let why = steer(&mut mac, folder).unwrap_err();
            assert!(mac.pressed.is_empty() && mac.sheet.is_none(), "{why}");
            why
        };
        assert!(refused(Fake { denied: true, ..one() }, &folder).contains("Accessibility"));
        assert!(refused(Fake::default(), &folder).contains("No app"));
        let two = Fake { panels: vec![panel(7), panel(8)], ..one() };
        assert!(refused(two, &folder).contains("Several"));
        assert!(refused(one(), &folder.join("rex-not-there")).contains("no longer there"));
        assert!(refused(one(), Path::new("/tmp/a\nb")).contains("typed"));
    }

    #[test]
    fn the_sheet_is_not_accepted_when_it_leads_elsewhere_or_the_panel_is_gone() {
        for mut mac in [
            Fake { offers: Some("/usr".into()), ..one() },
            Fake { closes_after_typing: true, ..one() },
        ] {
            steer(&mut mac, &std::env::temp_dir()).unwrap_err();
            assert_eq!(mac.pressed, [(70, Keys::GoTo)]);
            assert_eq!(mac.at, None);
        }
    }

    /// Against a real panel put up by a throwaway app: RUNE_STEER_TO is the folder. Needs the
    /// Accessibility permission, and brings that app to the front.
    #[test]
    #[ignore]
    fn steers_the_panel_that_is_up() {
        let folder = PathBuf::from(std::env::var_os("RUNE_STEER_TO").expect("RUNE_STEER_TO"));
        println!("{:?}", steer(&mut mac::System, &folder));
    }
}
