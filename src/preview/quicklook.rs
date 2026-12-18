//! Embedded macOS QuickLook (`QLPreviewView`) for types Rune can't draw itself.
//!
//! QuickLookUI is loaded with `dlopen` only when the first preview attaches, so launch never
//! loads or links that framework and `QuickLook::new` allocates nothing.

use std::cell::RefCell;
use std::ffi::CStr;
use std::path::{Path, PathBuf};

use rune::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rune::NativeView;
use rune_objc::app_kit::{NSAutoresizingMaskOptions, NSView};
use rune_objc::foundation::{NSString, NSURL};
use rune_objc::{AnyObject, Class, Retained};

const QUICKLOOK_UI: &CStr =
    c"/System/Library/Frameworks/Quartz.framework/Frameworks/QuickLookUI.framework/QuickLookUI";

#[derive(Default)]
struct Inner {
    slot: Option<NativeView>,
    /// The attached `QLPreviewView` (type-erased: QuickLookUI is not a compile-time link).
    view: Option<Retained<AnyObject>>,
    /// `QLPreviewView` class resolved from the dynamically loaded framework.
    class: Option<&'static Class>,
    framework_loaded: bool,
    unavailable: bool,
    /// Path currently set as `previewItem`.
    applied: Option<PathBuf>,
}

/// An embedded QuickLook view (QLPreviewView) for types Rune can't draw itself.
pub struct QuickLook {
    shown: Option<PathBuf>,
    inner: RefCell<Inner>,
}

impl QuickLook {
    /// Cheap: creates nothing (no NativeView, no framework load) until `show` first runs.
    pub fn new() -> QuickLook {
        QuickLook {
            shown: None,
            inner: RefCell::new(Inner::default()),
        }
    }

    /// Points the view at `path` (UI thread only). The first call creates the NativeView slot;
    /// the QLPreviewView is attached once the slot is backed (retry on later calls / in `el`).
    /// Calling it again with the same path does nothing.
    pub fn show(&mut self, path: &Path) {
        if self.shown.as_deref() == Some(path) {
            return;
        }
        self.shown = Some(path.to_path_buf());
        let mut inner = self.inner.borrow_mut();
        if inner.slot.is_none() {
            inner.slot = Some(NativeView::new());
        }
        sync(&mut inner, Some(path));
    }

    /// The element hosting the view (fills its parent). Empty `el()` if `show` never ran.
    pub fn el(&self) -> rune::El {
        let Some(shown) = self.shown.as_deref() else {
            return rune::el();
        };
        let mut inner = self.inner.borrow_mut();
        sync(&mut inner, Some(shown));
        if inner.unavailable {
            return rune::col()
                .key("quicklook-unavailable")
                .w_full()
                .h_full()
                .center()
                .child(rune::text("Preview unavailable"));
        }
        let Some(slot) = inner.slot.as_ref() else {
            return rune::el();
        };
        rune::el()
            .key("quicklook")
            .w_full()
            .h_full()
            .native_view(slot)
    }

    /// Whether this handle has created a `NativeView` or loaded QuickLookUI.
    #[cfg(test)]
    pub(crate) fn is_started(&self) -> bool {
        let inner = self.inner.borrow();
        inner.slot.is_some() || inner.framework_loaded || inner.view.is_some()
    }
}

/// Loads QuickLookUI on first attach and resolves `QLPreviewView`. On failure sets
/// `unavailable` so `el()` can show a message instead of retrying or panicking.
fn ensure_quicklook_class(inner: &mut Inner) -> bool {
    if inner.class.is_some() {
        return true;
    }
    if inner.unavailable {
        return false;
    }
    if !inner.framework_loaded {
        // SAFETY: `QUICKLOOK_UI` is a valid NUL-terminated path. The handle is intentionally kept
        // open for the process lifetime: classes and messages loaded through it stay in use by
        // any created QLPreviewView.
        let handle = unsafe { libc::dlopen(QUICKLOOK_UI.as_ptr(), libc::RTLD_LAZY) };
        if handle.is_null() {
            inner.unavailable = true;
            return false;
        }
        inner.framework_loaded = true;
    }
    // SAFETY: rune-objc's lookup_class calls objc_getClass with a valid C string and returns
    // None when the class is not registered (crates/rune-objc/src/sel.rs:30-37,
    // crates/rune-objc/src/runtime/mod.rs:386).
    let Some(class) = rune_objc::lookup_class(c"QLPreviewView") else {
        inner.unavailable = true;
        return false;
    };
    inner.class = Some(class);
    true
}

/// Attaches the QLPreviewView to the slot's NSView container once the slot is backed, then
/// points it at `path` if the preview item changed. Safe to call repeatedly.
fn sync(inner: &mut Inner, path: Option<&Path>) {
    let Some(path) = path else { return };
    if inner.unavailable {
        return;
    }
    let Some(slot) = inner.slot.clone() else {
        return;
    };
    if inner.view.is_none() {
        if !slot.is_backed() || !ensure_quicklook_class(inner) {
            return;
        }
        let Ok(handle) = slot.window_handle() else {
            return;
        };
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return;
        };
        // Rune's macOS NativeView exposes its live container NSView through the AppKit window
        // handle while backed (crates/rune-shell/src/native_view/macos/backend.rs:212-224).
        // SAFETY: `appkit.ns_view` is a live NSView owned by the slot; retain it for this call.
        let raw_container = appkit.ns_view.as_ptr().cast::<NSView>();
        let Some(container) = (unsafe { Retained::retain_raw(raw_container) }) else {
            return;
        };
        let frame = container.bounds();
        let Some(class) = inner.class else {
            return;
        };
        // SAFETY: main-thread messages to QLPreviewView via rune-objc's msg_send!
        // (crates/rune-objc/src/lib.rs:288): +alloc and -initWithFrame:style: (style 0 = Normal).
        let alloc: *mut AnyObject = unsafe { rune_objc::msg_send![class, alloc] };
        if alloc.is_null() {
            inner.unavailable = true;
            return;
        }
        let raw_view: *mut AnyObject =
            unsafe { rune_objc::msg_send![alloc, initWithFrame: frame, style: 0isize] };
        let Some(view) = (unsafe { Retained::from_retained(raw_view) }) else {
            inner.unavailable = true;
            return;
        };
        let mask = (NSAutoresizingMaskOptions::ViewWidthSizable
            | NSAutoresizingMaskOptions::ViewHeightSizable)
            .bits();
        // SAFETY: main-thread NSView/QLPreviewView messages; `view` is retained above and is a
        // QLPreviewView (a subclass of NSView); `container` is the slot's live container.
        let _: () = unsafe { rune_objc::msg_send![&view, setAutoresizingMask: mask] };
        let _: () = unsafe { rune_objc::msg_send![&container, addSubview: view.as_ptr()] };
        inner.view = Some(view);
    }

    if inner.applied.as_deref() != Some(path) {
        let Some(view) = inner.view.as_ref() else {
            return;
        };
        // `NSURL::file_url_with_path` wraps +alloc/-initFileURLWithPath:
        // (crates/rune-objc/src/foundation/url.rs:34).
        let url = NSURL::file_url_with_path(&NSString::from_str(&path.to_string_lossy()));
        // SAFETY: main-thread QLPreviewView -setPreviewItem:; NSURL conforms to QLPreviewItem.
        let _: () = unsafe { rune_objc::msg_send![view, setPreviewItem: url.as_objc_ptr()] };
        inner.applied = Some(path.to_path_buf());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_and_el_before_show_create_no_view_or_framework_load() {
        let quicklook = QuickLook::new();
        let _ = quicklook.el();
        assert!(!quicklook.is_started());
    }
}
