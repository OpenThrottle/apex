//! macOS: the window list from CoreGraphics, the app in front from `NSWorkspace`, the picture from
//! ScreenCaptureKit and its PNG from ImageIO, the keyboard in `keys`, a window's text in `tree` and what shows a
//! capture in `feedback`.
//! The only `unsafe` in this crate is here.

#![allow(unsafe_code)]

mod feedback;
mod keys;
mod tree;

use std::sync::mpsc::Sender;
use std::time::Instant;

use block2::RcBlock;
use objc2::AnyThread as _;
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::{
    CFArray, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFType, Type as _,
};
use objc2_core_graphics::{
    CGImage, CGPreflightScreenCaptureAccess, CGWindowListCopyWindowInfo, CGWindowListOption,
    kCGColorSpaceSRGB, kCGNullWindowID, kCGWindowAlpha, kCGWindowBounds, kCGWindowIsOnscreen,
    kCGWindowLayer, kCGWindowName, kCGWindowNumber, kCGWindowOwnerName, kCGWindowOwnerPID,
};
use objc2_foundation::NSError;
use objc2_image_io::CGImageDestination;
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
    SCStreamErrorCode, SCStreamErrorDomain, SCWindow,
};

pub(crate) use feedback::MacFeedback;
pub(crate) use keys::MacKeyboard;
pub use keys::chord_taken;

use crate::engine::{Picture, PictureError, Screen, Shot};
use crate::text::WindowText;
use crate::window::{Window, picture_size};

/// The Mac's screen.
#[derive(Debug)]
pub(crate) struct MacScreen;

/// A picture as ScreenCaptureKit gave it.
pub(crate) struct Image(CFRetained<CGImage>);

// SAFETY: a `CGImage` never changes once made, and may be used and released on any thread.
unsafe impl Send for Image {}

impl Screen for MacScreen {
    type Image = Image;

    fn permitted(&self) -> bool {
        CGPreflightScreenCaptureAccess()
    }

    fn front_app(&self) -> Option<i32> {
        autoreleasepool(|_| {
            NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .map(|app| app.processIdentifier())
        })
    }

    fn windows(&self) -> Vec<Window> {
        autoreleasepool(|_| {
            window_list(
                CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
            )
        })
    }

    fn picture(&self, id: u32, done: Sender<Picture<Image>>) {
        autoreleasepool(|_| {
            let found = RcBlock::new(
                move |content: *mut SCShareableContent, error: *mut NSError| {
                    // SAFETY: ScreenCaptureKit passes a valid object or null, alive for this call.
                    let (content, error) = unsafe { (content.as_ref(), error.as_ref()) };
                    let Some(content) = content else {
                        // Nobody listens once the time is up.
                        let _ = done.send(Err(refusal(error)));
                        return;
                    };
                    // SAFETY: plain getters of a valid object.
                    let window = unsafe { content.windows() }
                    .iter()
                    // SAFETY: as above.
                    .find(|window| unsafe { window.windowID() } == id);
                    match window {
                        Some(window) => capture(&window, id, done.clone()),
                        None => {
                            let _ = done.send(Err(PictureError::Closed));
                        }
                    }
                },
            );
            // Windows in other Spaces too: a capture before this one may have brought OpenThrottle
            // forward from a full-screen app's.
            // SAFETY: the block takes the arguments this method documents, and is copied by it.
            unsafe {
                SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                    true, false, &found,
                );
            }
        });
    }

    fn text_permitted(&self) -> bool {
        tree::permitted()
    }

    fn text(&self, window: &Window, deadline: Instant) -> Option<WindowText> {
        autoreleasepool(|_| tree::read(window, deadline))
    }
}

/// Capture `window`, whose id is `id`, without its shadow or the pointer.
fn capture(window: &SCWindow, id: u32, done: Sender<Picture<Image>>) {
    // SAFETY: `window` is valid, and the filter retains it.
    let filter = unsafe {
        SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), window)
    };
    // SAFETY: plain getters of a valid object.
    let (size, scale) = unsafe { (filter.contentRect().size, filter.pointPixelScale()) };
    let (width, height) = picture_size(size.width, size.height, f64::from(scale));
    // SAFETY: a plain initialiser.
    let config: Retained<SCStreamConfiguration> = unsafe { SCStreamConfiguration::new() };
    // SAFETY: plain setters. The colour space's name is a constant, so it outlives `config`, which
    // does not retain it.
    unsafe {
        config.setWidth(width);
        config.setHeight(height);
        config.setScalesToFit(true);
        config.setShowsCursor(false);
        config.setIgnoreShadowsSingleWindow(true);
        config.setColorSpaceName(kCGColorSpaceSRGB);
    }
    let taken = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        // SAFETY: ScreenCaptureKit passes a valid object or null, alive for this call.
        let (image, error) = unsafe { (image.as_ref(), error.as_ref()) };
        let picture = match image {
            Some(image) => png(image)
                .map(|png| Shot {
                    png,
                    image: Image(image.retain()),
                })
                .ok_or_else(|| PictureError::Failed("the picture could not be saved.".to_owned())),
            None => Err(match refusal(error) {
                PictureError::Failed(_) if !exists(id) => PictureError::Closed,
                refusal => refusal,
            }),
        };
        // Nobody listens once the time is up.
        let _ = done.send(picture);
    });
    // SAFETY: the block takes the arguments this method documents, and is copied by it.
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &config,
            Some(&taken),
        );
    }
}

/// Why ScreenCaptureKit gave nothing.
fn refusal(error: Option<&NSError>) -> PictureError {
    let Some(error) = error else {
        return PictureError::Failed("it gave no reason.".to_owned());
    };
    // SAFETY: a constant string of the framework.
    let domain = unsafe { SCStreamErrorDomain };
    if *error.domain() == *domain && error.code() == SCStreamErrorCode::UserDeclined.0 {
        PictureError::NotPermitted
    } else {
        PictureError::Failed(error.localizedDescription().to_string())
    }
}

/// Whether there still is a window `id`, on screen or not.
fn exists(id: u32) -> bool {
    window_list(CGWindowListOption::OptionAll)
        .iter()
        .any(|window| window.id == id)
}

/// `image` as a PNG file, in memory.
fn png(image: &CGImage) -> Option<Vec<u8>> {
    let data = CFMutableData::new(None, 0)?;
    let kind = CFString::from_static_str("public.png");
    // SAFETY: `data` is empty and mutable, and no options are passed.
    let file = unsafe { CGImageDestination::with_data(&data, &kind, 1, None) }?;
    // SAFETY: one image, as announced, and no properties.
    unsafe { file.add_image(image, None) };
    // SAFETY: called once, after the one image.
    unsafe { file.finalize() }.then(|| data.to_vec())
}

type Info = CFDictionary<CFString, CFType>;

fn window_list(option: CGWindowListOption) -> Vec<Window> {
    let Some(list) = CGWindowListCopyWindowInfo(option, kCGNullWindowID) else {
        return Vec::new();
    };
    // SAFETY: documented as an array of dictionaries whose keys are strings. The values are only
    // taken as CFType, and each is checked for its type.
    let list: CFRetained<CFArray<Info>> = unsafe { CFRetained::cast_unchecked(list) };
    list.iter().filter_map(|info| read(&info)).collect()
}

/// One entry of the list; `None` without the fields every window has.
fn read(info: &Info) -> Option<Window> {
    // SAFETY: constant strings of the framework, here and below.
    let keys = unsafe {
        (
            kCGWindowNumber,
            kCGWindowOwnerPID,
            kCGWindowLayer,
            kCGWindowBounds,
        )
    };
    // SAFETY: as above.
    let more = unsafe {
        (
            kCGWindowOwnerName,
            kCGWindowName,
            kCGWindowAlpha,
            kCGWindowIsOnscreen,
        )
    };
    let bounds = info.get(keys.3)?.downcast::<CFDictionary>().ok()?;
    // SAFETY: documented as a rectangle's dictionary form: string keys, and values checked below.
    let bounds: CFRetained<Info> = unsafe { CFRetained::cast_unchecked(bounds) };
    let side = |name| number(&bounds, &CFString::from_static_str(name))?.as_f64();
    Some(Window {
        id: u32::try_from(number(info, keys.0)?.as_i64()?).ok()?,
        pid: i32::try_from(number(info, keys.1)?.as_i64()?).ok()?,
        layer: number(info, keys.2)?.as_i64()?,
        x: side("X")?,
        y: side("Y")?,
        width: side("Width")?,
        height: side("Height")?,
        app_name: text(info, more.0),
        title: text(info, more.1),
        alpha: number(info, more.2)
            .and_then(|alpha| alpha.as_f64())
            .unwrap_or(1.0),
        // Left out of the entry when it is not.
        on_screen: info.get(more.3).is_some(),
    })
}

fn number(info: &Info, key: &CFString) -> Option<CFRetained<CFNumber>> {
    info.get(key)?.downcast().ok()
}

/// The string under `key`, or an empty one.
fn text(info: &Info, key: &CFString) -> String {
    info.get(key)
        .and_then(|value| value.downcast::<CFString>().ok())
        .map(|value| value.to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use ot_app_core::app;
    use ot_app_core::snap_shot::{CaptureRequest, Event, SnapShotEngine as _, SnapShotSink};

    use super::*;
    use crate::engine::Engine;
    use crate::window::{Wanted, choose};

    /// The width and height in a PNG's header.
    fn png_size(png: &[u8]) -> (u32, u32) {
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let side = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
        (side(16), side(20))
    }

    /// Set `OT_SNAP_SHOT_OUT` to a file to look at the picture.
    #[test]
    #[ignore = "captures a real window: needs Screen Recording and a window on screen"]
    fn live_the_front_window_is_captured() {
        assert!(
            MacScreen.permitted(),
            "Screen Recording is not allowed here"
        );
        let own = i32::try_from(std::process::id()).unwrap();
        let window = choose(&MacScreen.windows(), Wanted::Behind(own))
            .cloned()
            .unwrap();
        let (out, mut events) = tokio::sync::mpsc::unbounded_channel();
        let started = std::time::Instant::now();
        Engine::new(
            MacScreen,
            ot_permissions::system(),
            MacKeyboard::default(),
            None,
            MacFeedback::new(None),
        )
        .capture(
            CaptureRequest {
                include_text: false,
                sound: false,
                flash: false,
                animation: false,
                behind_app: true,
            },
            SnapShotSink::new(out),
        );
        let Some(app::Event::SnapShot(Event::Captured(capture))) = events.blocking_recv() else {
            panic!("not captured");
        };
        let (width, height) = png_size(&capture.png);
        eprintln!(
            "{width} x {height}, {} bytes, {:?}",
            capture.png.len(),
            started.elapsed()
        );
        assert!(width <= 2560 && height <= 1600);
        // The window alone: its own proportions, so neither its shadow nor the screen.
        let off = f64::from(width) / f64::from(height) - window.width / window.height;
        assert!(off.abs() < 0.02, "{width} x {height}");
        assert_eq!(capture.app_name, window.app_name);
        if let Some(file) = std::env::var_os("OT_SNAP_SHOT_OUT") {
            std::fs::write(file, &capture.png).unwrap();
        }
    }

    #[test]
    #[ignore = "asks ScreenCaptureKit: needs Screen Recording"]
    fn live_a_window_that_is_gone_is_reported_as_closed() {
        let (done, picture) = std::sync::mpsc::channel();
        MacScreen.picture(u32::MAX, done);
        let picture = picture.recv_timeout(std::time::Duration::from_secs(5));
        assert!(matches!(picture, Ok(Err(PictureError::Closed))));
    }
}
