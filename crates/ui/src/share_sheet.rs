//! iOS: the system share sheet (`UIActivityViewController`) for a file saved in the app's
//! temporary folder, so the user picks Save to Files, AirDrop and so on.

use std::path::Path;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSString, NSURL};
use objc2_ui_kit::{UIActivityViewController, UIApplication, UIPopoverArrowDirection};

/// Show the share sheet for `path` over the key window. `false` when there is no window yet or
/// this is not the main thread.
#[allow(unsafe_code)]
pub(crate) fn present(path: &Path) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(path) = path.to_str() else {
        return false;
    };
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    let items: Retained<NSArray<AnyObject>> =
        NSArray::from_retained_slice(&[Retained::into_super(Retained::into_super(url))]);
    #[allow(deprecated)]
    let Some(window) = UIApplication::sharedApplication(mtm).keyWindow() else {
        return false;
    };
    let Some(root) = window.rootViewController() else {
        return false;
    };
    // Whatever the root has already presented sits on top of it.
    let mut top = root;
    while let Some(next) = top.presentedViewController() {
        top = next;
    }
    // SAFETY: the items are NSURLs, which the sheet accepts.
    let sheet = unsafe {
        UIActivityViewController::initWithActivityItems_applicationActivities(
            mtm.alloc(),
            &items,
            None,
        )
    };
    // An iPad shows it as a popover, which crashes without an anchor: the window's centre.
    if let Some(popover) = sheet.popoverPresentationController() {
        let bounds: CGRect = window.bounds();
        let anchor = CGRect::new(
            CGPoint::new(bounds.size.width / 2.0, bounds.size.height / 2.0),
            CGSize::new(1.0, 1.0),
        );
        popover.setSourceView(Some(&window));
        popover.setSourceRect(anchor);
        popover.setPermittedArrowDirections(UIPopoverArrowDirection::empty());
    }
    top.presentViewController_animated_completion(&sheet, true, None);
    true
}
