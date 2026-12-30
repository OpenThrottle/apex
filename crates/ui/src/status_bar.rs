//! iOS: the status bar's text, light or dark by the theme on screen. By itself it follows the system,
//! and is dark on dark once the app is in another scheme than the phone.

use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2::ffi::class_addMethod;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_ui_kit::{UIApplication, UIStatusBarStyle};

/// Whether the page is dark, so the text is light.
static ON_DARK: AtomicBool = AtomicBool::new(false);

extern "C-unwind" fn preferred_style(_: &AnyObject, _: Sel) -> UIStatusBarStyle {
    if ON_DARK.load(Ordering::Relaxed) {
        UIStatusBarStyle::LightContent
    } else {
        UIStatusBarStyle::DarkContent
    }
}

/// tao's view controller does not say which style it wants; UIKit asks it, so it gets the answer here.
#[allow(unsafe_code)]
fn answer_uikit() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let Some(class) = AnyClass::get(c"TaoUIViewController") else {
            eprintln!("ot-app: no view controller to set the status bar's style on");
            return;
        };
        // SAFETY: the method takes no arguments and returns an NSInteger, as `q@:` says and as
        // `-[UIViewController preferredStatusBarStyle]` does. Adding a method to a live class is allowed.
        unsafe {
            let imp: Imp = std::mem::transmute(
                preferred_style as extern "C-unwind" fn(&AnyObject, Sel) -> UIStatusBarStyle,
            );
            class_addMethod(
                std::ptr::from_ref(class).cast_mut(),
                sel!(preferredStatusBarStyle),
                imp,
                c"q@:".as_ptr(),
            );
        }
    });
}

pub(crate) fn set_on_dark(on_dark: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    ON_DARK.store(on_dark, Ordering::Relaxed);
    answer_uikit();
    #[allow(deprecated)]
    let window = UIApplication::sharedApplication(mtm).keyWindow();
    if let Some(root) = window.and_then(|window| window.rootViewController()) {
        root.setNeedsStatusBarAppearanceUpdate();
    }
}
