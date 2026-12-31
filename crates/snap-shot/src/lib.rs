//! The platform's side of SnapShots (plan 01a2bf4e): app-core's [`SnapShotEngine`] on macOS, which
//! captures the window in front, in any app. Elsewhere [`engine`] gives none and the feature is
//! hidden.
//!
//! - `window` picks the window from the system's list: a pure function, tested on every platform.
//! - `engine` keeps the captures in order on one thread of its own, each with a time limit.
//! - `pair` decides when two modifier keys count as a press: pure, tested on every platform.
//! - `watch` listens for the shortcut on a thread that lives only while SnapShots are on.
//! - `text` finds the captured window among the app's accessibility windows and walks its tree to
//!   compact text, within limits: pure, tested over a made-up tree.
//! - `feedback` says where the picture flies to: pure. `mac` plays the sound, the flash and the flight.
//! - `mac` reads the window list, the keyboard and the accessibility tree, and takes the picture. All the `unsafe` is there.
//!
//! # Why ScreenCaptureKit
//!
//! `SCScreenshotManager` is in macOS 14, the oldest this app runs on, so it is always there and no
//! fallback to `/usr/sbin/screencapture -l` is kept. It takes the one window whatever covers it,
//! scales while it captures, and hands the picture over in memory, where the command needs a file
//! of the user's screen on disk that has to be deleted on every path. It also fails with an error
//! when Screen Recording is not allowed, where the command may write a blank picture.
//!
//! # Feedback
//!
//! The sound and the flash come once the frame is taken, and the picture flies to the composer as the
//! capture is handed over. The flash cannot be in a picture: it starts after the frame, and a later
//! capture takes one window alone, which the overlay is not part of. Its windows never become key,
//! let every click through, and belong to a panel that does not activate the app.
//!
//! # Privacy
//!
//! A picture, an app's name and a window's title are the user's screen: none is logged, and none
//! touches the disk here. Listening for a pair of modifiers reads only which of the two are down and
//! how many keys were typed, never which, and nothing of it is kept, logged or passed on.
//!
//! A window's text is read only when the capture asks for it; without that no accessibility call is
//! made. A password field is skipped with all that is in it: what an element is gets asked first, and
//! its value only when it is not one.

use std::sync::Arc;

use ot_app_core::snap_shot::{SnapShotChord, SnapShotEngine};
use ot_permissions::Permissions;

#[cfg(any(target_os = "macos", test))]
mod engine;
#[cfg(any(target_os = "macos", test))]
mod feedback;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(any(target_os = "macos", test))]
mod pair;
#[cfg(any(target_os = "macos", test))]
mod text;
#[cfg(any(target_os = "macos", test))]
mod watch;
#[cfg(any(target_os = "macos", test))]
mod window;

#[cfg(target_os = "macos")]
pub use mac::chord_taken;

/// The app's global chords, which the system reports to its main thread. Both are called on the
/// engine's own thread and may wait for the main one.
pub trait Chords: Send + Sync + 'static {
    /// Call `pressed` each time `chord` is pressed, in any app. An error says why it cannot be, in
    /// words for the user.
    fn register(&self, chord: &SnapShotChord, pressed: Box<dyn Fn() + Send>) -> Result<(), String>;
    /// Give `chord` back.
    fn unregister(&self, chord: &SnapShotChord);
}

/// A rectangle in points, from the top left corner of the main display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The app's window, which the animation ends in.
pub trait Landing: Send + Sync + 'static {
    /// Pass `found` the place of the composer in the window that comes forward. Called on the main
    /// thread, and so is `found`. When that window is not on the Space in front there is nothing to
    /// fly to, and `found` is dropped.
    fn composer(&self, found: Box<dyn FnOnce(Place) + Send>);
}

/// The platform's engine, if it has one. Make one for the whole app: it has threads. Without
/// `chords` only a pair of modifiers can be the shortcut. `permissions` are the app's own, read
/// afresh each time ([`ot_permissions::from_app`]). Without `landing` there is no animation.
#[must_use]
pub fn engine(
    permissions: Arc<dyn Permissions>,
    chords: Option<Arc<dyn Chords>>,
    landing: Option<Arc<dyn Landing>>,
) -> Option<Arc<dyn SnapShotEngine>> {
    #[cfg(target_os = "macos")]
    {
        let keyboard = mac::MacKeyboard::default();
        Some(Arc::new(engine::Engine::new(
            mac::MacScreen,
            permissions,
            keyboard,
            chords,
            mac::MacFeedback::new(landing),
        )))
    }
    #[cfg(not(target_os = "macos"))]
    {
        drop((permissions, chords, landing));
        None
    }
}
