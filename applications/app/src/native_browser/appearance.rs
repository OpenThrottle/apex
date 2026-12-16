//! The colour scheme a native tab's page sees (`prefers-color-scheme`), from Settings › Browser:
//! on macOS the WKWebView's own `NSAppearance`, on Windows WebView2's preferred scheme. WebKitGTK
//! has no per-view setting, so a Linux page follows the system.

use super::platform::wry::WebView;

/// Show `webview`'s page dark, light, or (`None`) as the window and system have it.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub(super) fn set(webview: &WebView, dark: Option<bool>) {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    use super::platform::wry::WebViewExtMacOS as _;

    let view = webview.webview();
    let appearance: *mut AnyObject = match dark {
        None => std::ptr::null_mut(),
        Some(dark) => {
            let name = NSString::from_str(if dark {
                "NSAppearanceNameDarkAqua"
            } else {
                "NSAppearanceNameAqua"
            });
            // SAFETY: `+[NSAppearance appearanceNamed:]` takes an NSString and returns an
            // autoreleased NSAppearance, or nil for an unknown name; both names are AppKit's own.
            unsafe { msg_send![class!(NSAppearance), appearanceNamed: &*name] }
        }
    };
    // SAFETY: the WKWebView is an NSView, whose `appearance` takes an NSAppearance or nil (the
    // window's own); this runs on the main thread, where the webview lives.
    unsafe {
        let _: () = msg_send![&*view, setAppearance: appearance];
    }
}

#[cfg(target_os = "windows")]
pub(super) fn set(webview: &WebView, dark: Option<bool>) {
    use super::platform::wry::{Theme, WebViewExtWindows as _};
    let _ = webview.set_theme(match dark {
        Some(true) => Theme::Dark,
        Some(false) => Theme::Light,
        None => Theme::Auto,
    });
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(super) fn set(_webview: &WebView, _dark: Option<bool>) {}
