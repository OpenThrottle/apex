//! Writes a PNG to the macOS pasteboard, natively: the web view may refuse to once the click that
//! asked is over.

// AppKit's pasteboard type is an `extern` static; the `unsafe` block says why reading it is sound.
#![allow(unsafe_code)]

use objc2::AllocAnyThread;
use objc2_app_kit::{NSBitmapImageRep, NSPasteboard, NSPasteboardTypePNG};
use objc2_foundation::NSData;

/// Puts `png` on the general pasteboard. Call it on the main thread.
pub(crate) fn copy(png: &[u8]) -> Result<(), String> {
    let data = NSData::with_bytes(png);
    if NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &data).is_none() {
        return Err("The picture could not be read".to_owned());
    }
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    // SAFETY: a constant AppKit defines.
    let png_type = unsafe { NSPasteboardTypePNG };
    if pasteboard.setData_forType(Some(&data), png_type) {
        Ok(())
    } else {
        Err("macOS refused the picture".to_owned())
    }
}
