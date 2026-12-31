//! macOS: where a SnapShot's picture flies to (plan 01a2bf4e): the composer of the window that
//! comes forward.

use std::sync::Mutex;

use dioxus::desktop::DesktopService;
use dioxus::desktop::tao::platform::macos::WindowExtMacOS as _;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::NSApplication;
use ot_snap_shot::{Landing, Place};

use crate::windows;

/// The composer's rectangle as parts of the page's, which holds at any zoom; null without one.
const COMPOSER: &str = r#"(() => {
  const at = document.querySelector('[data-slot="composer"]')?.getBoundingClientRect();
  return at && at.width && at.height
    ? [at.left / innerWidth, at.top / innerHeight, at.width / innerWidth, at.height / innerHeight]
    : null;
})()"#;

/// Where a page without a composer gets one: a new thread opens for the capture.
const LOWER_MIDDLE: [f64; 4] = [0.3, 0.8, 0.4, 0.12];

#[derive(Debug)]
pub(crate) struct AppLanding;

impl Landing for AppLanding {
    fn composer(&self, found: Box<dyn FnOnce(Place) + Send>) {
        let Some(window) = windows::last_open().and_then(windows::window_of) else {
            return;
        };
        if window.is_minimized() || !in_front_space(&window) {
            return;
        }
        let Some(frame) = windows::frame_of(&window) else {
            return;
        };
        let found = Mutex::new(Some(found));
        // A page that cannot answer has no flight.
        let _ = window
            .webview
            .evaluate_script_with_callback(COMPOSER, move |answer| {
                let parts = serde_json::from_str::<Option<[f64; 4]>>(&answer);
                let [x, y, width, height] = parts.ok().flatten().unwrap_or(LOWER_MIDDLE);
                let (across, down) = (f64::from(frame.width), f64::from(frame.height));
                let found = found.lock().ok().and_then(|mut found| found.take());
                if let Some(found) = found {
                    found(Place {
                        x: f64::from(frame.x) + x * across,
                        y: f64::from(frame.y) + y * down,
                        width: width * across,
                        height: height * down,
                    });
                }
            });
    }
}

/// Whether `window` is in the Space on screen. In another one the system slides there instead.
fn in_front_space(window: &DesktopService) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let wanted = window.ns_window();
    NSApplication::sharedApplication(mtm)
        .windows()
        .iter()
        .any(|window| Retained::as_ptr(&window).cast() == wanted && window.isOnActiveSpace())
}
