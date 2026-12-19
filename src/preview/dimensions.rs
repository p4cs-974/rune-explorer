//! Image pixel dimensions read from the file header off the UI thread, without decoding pixels.
//!
//! macOS ImageIO (`CGImageSourceCreateWithURL` + `CGImageSourceCopyPropertiesAtIndex`) is
//! resolved with `dlopen`/`dlsym` only on the first image dimensions probe, so app launch links
//! and loads no new framework. The returned EXIF/ImageIO orientation is applied so a rotated
//! photo reports its displayed width × height; unknown dimensions return `None` (no row).

use std::ffi::{CStr, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::sync::OnceLock;

use rune_objc::cf::{
    CFDictionary, CFGetTypeID, CFNumber, CFNumberGetTypeID, CFString, CFURL, CfRef,
};

const IMAGE_IO: &CStr = c"/System/Library/Frameworks/ImageIO.framework/ImageIO";

struct ImageIo {
    // CGImageSourceCreateWithURL(CFURLRef, CFDictionaryRef) -> CGImageSourceRef
    // (ImageIO/CGImageSource.h:346).
    create_with_url: unsafe extern "C" fn(*const CFURL, *const c_void) -> *const c_void,
    // CGImageSourceCopyPropertiesAtIndex(CGImageSourceRef, size_t, CFDictionaryRef) -> CFDictionaryRef
    // (ImageIO/CGImageSource.h:414).
    copy_properties:
        unsafe extern "C" fn(*const c_void, usize, *const c_void) -> *const c_void,
}

fn image_io() -> Option<&'static ImageIo> {
    static IMAGE_IO_ONCE: OnceLock<Option<ImageIo>> = OnceLock::new();
    IMAGE_IO_ONCE
        .get_or_init(|| {
            // SAFETY: `IMAGE_IO` is a NUL-terminated system framework path; the handle stays open
            // for the process lifetime so the resolved function pointers remain valid.
            let handle = unsafe { libc::dlopen(IMAGE_IO.as_ptr(), libc::RTLD_LAZY) };
            if handle.is_null() {
                return None;
            }
            // SAFETY: `handle` is the live ImageIO handle above and both names are NUL-terminated
            // ImageIO exports; their signatures are recorded on `ImageIo`.
            unsafe fn symbol(handle: *mut c_void, name: &CStr) -> Option<*mut c_void> {
                // SAFETY: caller passes a live handle and a NUL-terminated symbol name.
                let ptr = unsafe { libc::dlsym(handle, name.as_ptr()) };
                (!ptr.is_null()).then_some(ptr)
            }
            let create = unsafe { symbol(handle, c"CGImageSourceCreateWithURL") }?;
            let props = unsafe { symbol(handle, c"CGImageSourceCopyPropertiesAtIndex") }?;
            // SAFETY: both pointers came from dlsym for these exact ImageIO C functions.
            let create_with_url =
                unsafe { std::mem::transmute::<*mut c_void, _>(create) };
            let copy_properties = unsafe { std::mem::transmute::<*mut c_void, _>(props) };
            Some(ImageIo {
                create_with_url,
                copy_properties,
            })
        })
        .as_ref()
}

/// Displayed pixel dimensions (EXIF/ImageIO orientation applied) read from `path`'s header;
/// `None` when the format/header is unknown or unreadable.
pub fn probe(path: &Path) -> Option<[u32; 2]> {
    let io = image_io()?;
    // `CFURL::from_file_system_representation` wraps CFURLCreateFromFileSystemRepresentation:
    // (crates/rune-objc/src/cf/objects.rs:72).
    let url = CFURL::from_file_system_representation(path.as_os_str().as_bytes(), false)?;
    // SAFETY: `url` is a live CFURL; options may be NULL; returns NULL or a +1 ImageIO source.
    let raw_source = unsafe { (io.create_with_url)(url.as_ptr(), ptr::null()) };
    // `CfRef::from_create_rule` adopts the +1 result and releases it on drop:
    // (crates/rune-objc/src/cf/mod.rs:40, `as_ptr` :63).
    let source = unsafe { CfRef::<c_void>::from_create_rule(raw_source) }?;
    // SAFETY: `source` is a live CGImageSourceRef; index 0 is the primary image; options may be
    // NULL; returns NULL or a +1 CFDictionary of header properties.
    let raw_props = unsafe { (io.copy_properties)(source.as_ptr(), 0, ptr::null()) };
    let props = unsafe { CfRef::<CFDictionary>::from_create_rule(raw_props.cast()) }?;
    let width = property_i64(&props, "PixelWidth")?;
    let height = property_i64(&props, "PixelHeight")?;
    let width = u32::try_from(width).ok().filter(|&v| v > 0)?;
    let height = u32::try_from(height).ok().filter(|&v| v > 0)?;
    let orientation = property_i64(&props, "Orientation").unwrap_or(1);
    Some(upright_size(width, height, orientation))
}

fn property_i64(props: &CFDictionary, name: &str) -> Option<i64> {
    // Property keys are kCGImagePropertyPixelWidth/Height/Orientation
    // (ImageIO/CGImageProperties.h:160,166,212); `CFString::from_str` creates the CF key
    // (crates/rune-objc/src/cf/string.rs:96), `as_type_ref` erases it (:75).
    let key = CFString::from_str(name);
    // SAFETY: `props` is a live ImageIO properties dictionary and `key` is a live CFString;
    // `CFDictionary::get_raw` checks presence before `CFDictionaryGetValue`
    // (crates/rune-objc/src/cf/values.rs:149).
    let value = unsafe { props.get_raw(key.as_type_ref()) }?;
    if value.is_null() {
        return None;
    }
    // SAFETY: `value` is owned by `props`; type-check before casting to CFNumber
    // (crates/rune-objc/src/cf/sys.rs:254, :303). `to_i64` reads it
    // (crates/rune-objc/src/cf/values.rs:254).
    if unsafe { CFGetTypeID(value) != CFNumberGetTypeID() } {
        return None;
    }
    let number = unsafe { &*value.cast::<CFNumber>() };
    number.to_i64()
}

/// EXIF/ImageIO orientation 5..=8 is a quarter-turn or transpose, which swaps width and height
/// (ImageIO/CGImageProperties.h:2211-2281).
fn upright_size(width: u32, height: u32, orientation: i64) -> [u32; 2] {
    if matches!(orientation, 5..=8) {
        [height, width]
    } else {
        [width, height]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upright_size_swaps_only_quarter_turn_orientations() {
        assert_eq!(upright_size(4032, 3024, 1), [4032, 3024]);
        assert_eq!(upright_size(4032, 3024, 3), [4032, 3024]);
        assert_eq!(upright_size(4032, 3024, 6), [3024, 4032]);
        assert_eq!(upright_size(4032, 3024, 8), [3024, 4032]);
    }
}
