//! A PNG of part of a native tab's page, for a region annotation's crop (plan 01a27bad): WebKit's
//! own snapshot on macOS (`takeSnapshotWithConfiguration`), at the screen's scale. Elsewhere the
//! webviews offer none, and the region goes without one.

use super::platform::wry::WebView;

/// Snapshot `webview`'s area at (`x`, `y`), `width` × `height` in its own points, and hand the PNG,
/// or `None`, to `done` once WebKit answers (on the main thread, after this returns).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)] // WebKit's snapshot call and its completion block.
pub(super) fn take(
    webview: &WebView,
    (x, y, width, height): (f64, f64, f64, f64),
    done: impl FnOnce(Option<Vec<u8>>) + 'static,
) {
    use std::cell::RefCell;

    use super::platform::wry::WebViewExtMacOS as _;
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSImage;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::NSError;
    use objc2_web_kit::WKSnapshotConfiguration;

    let (Some(mtm), true) = (MainThreadMarker::new(), width >= 1.0 && height >= 1.0) else {
        done(None);
        return;
    };
    let done = RefCell::new(Some(done));
    let block = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
        // SAFETY: WebKit hands over a valid image or null, and keeps it alive for the call.
        let png = unsafe { image.as_ref() }.and_then(encode);
        if let Some(done) = done.borrow_mut().take() {
            done(png);
        }
    });
    let view = webview.webview();
    // SAFETY: main-thread WebKit calls; WebKit keeps the block until it has answered.
    unsafe {
        let config = WKSnapshotConfiguration::new(mtm);
        config.setRect(CGRect::new(CGPoint::new(x, y), CGSize::new(width, height)));
        view.takeSnapshotWithConfiguration_completionHandler(Some(&config), &block);
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn take(
    _webview: &WebView,
    _rect: (f64, f64, f64, f64),
    done: impl FnOnce(Option<Vec<u8>>) + 'static,
) {
    done(None);
}

/// `image` as PNG bytes.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)] // AppKit's PNG encoding.
fn encode(image: &objc2_app_kit::NSImage) -> Option<Vec<u8>> {
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    use objc2_foundation::NSDictionary;

    let tiff = image.TIFFRepresentation()?;
    let rep = NSBitmapImageRep::imageRepWithData(&tiff)?;
    // SAFETY: an empty property dictionary is valid for every file type.
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(png.to_vec())
}
