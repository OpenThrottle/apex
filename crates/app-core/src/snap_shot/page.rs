//! Settings › SnapShots as a UI draws it, and the page's own state: the recorder's words and the
//! test capture, which goes when the page is left.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use super::{
    ACCESSIBILITY_MISSING, ACCESSIBILITY_REOPEN, Capture, CaptureFailure, RESET_WARNING,
    SCREEN_RECORDING_MISSING, SCREEN_RECORDING_REOPEN, ShortcutCheck, SnapShotModifier,
    SnapShotPermissionStatus, SnapShotPrefs, SnapShotShortcut, SnapShotSupport, SnapShots,
    can_watch,
};
use crate::common::Tone;

/// The one button of a missing permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapShotPermissionAction {
    /// Have the system ask.
    Ask,
    /// It was asked already, and the system asks once: its settings are where to go now.
    OpenSettings,
}

impl SnapShotPermissionAction {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask for access",
            Self::OpenSettings => "Open System Settings",
        }
    }
}

/// Whether SnapShots work now, and what to do when they do not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapShotStatusView {
    pub label: String,
    pub detail: String,
    pub tone: Tone,
}

impl Default for SnapShotStatusView {
    fn default() -> Self {
        Self {
            label: String::new(),
            detail: String::new(),
            tone: Tone::Neutral,
        }
    }
}

/// The window the test captured. Its picture is `Controller::snap_shot_test_picture`.
#[derive(Clone, PartialEq, Eq)]
pub struct SnapShotTestView {
    /// Tells one test from the next.
    pub id: u64,
    pub app_name: String,
    pub window_title: String,
    pub text: Option<String>,
    /// Why there is no text, or that it was cut.
    pub text_note: Option<String>,
}

// Not derived: it holds what was on the user's screen.
impl fmt::Debug for SnapShotTestView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapShotTestView")
            .field("id", &self.id)
            .field("text_bytes", &self.text.as_ref().map(String::len))
            .field("text_note", &self.text_note)
            .finish_non_exhaustive()
    }
}

/// SnapShots, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // One per switch.
pub struct SnapShotsView {
    /// An engine is configured. The UI hides SnapShots when it is not.
    pub available: bool,
    /// What the engine can do here.
    pub support: SnapShotSupport,
    pub status: SnapShotStatusView,
    pub enabled: bool,
    pub include_text: bool,
    pub sound: bool,
    pub flash: bool,
    pub animation: bool,
    /// The shortcut in its text form, as [`SnapShotInput::SetShortcut`](super::SnapShotInput)
    /// takes it.
    pub shortcut: String,
    /// The shortcut in words: "Both Shift keys", "⌥⌘S".
    pub shortcut_label: String,
    /// It is not the default, so it can be reset.
    pub can_reset_shortcut: bool,
    /// What the shortcut gets in the way of.
    pub shortcut_warning: Option<String>,
    /// Why the shortcut does nothing, or why the one last chosen was not taken.
    pub shortcut_error: Option<String>,
    /// The page listens for a new shortcut.
    pub recording: bool,
    /// What the recorder says now, also to a screen reader.
    pub recorder_note: Option<String>,
    pub screen_recording: SnapShotPermissionStatus,
    pub accessibility: SnapShotPermissionStatus,
    /// What to do about Screen Recording, when something is.
    pub screen_recording_note: Option<String>,
    /// The same for Accessibility.
    pub accessibility_note: Option<String>,
    pub screen_recording_action: Option<SnapShotPermissionAction>,
    pub accessibility_action: Option<SnapShotPermissionAction>,
    /// **Reset and ask** is offered, with this said beside it. Only once asking plainly has not
    /// helped.
    pub reset_warning: Option<String>,
    /// Why the last reset did not work.
    pub reset_error: Option<String>,
    /// A test capture is being taken.
    pub testing: bool,
    /// Why Test capture cannot be pressed.
    pub test_disabled_reason: Option<String>,
    /// Why the last test captured nothing.
    pub test_error: Option<String>,
    /// What it captured.
    pub tested: Option<SnapShotTestView>,
}

impl SnapShotsView {
    /// The key pairs to choose from, in words and in text form; none where only a chord works.
    #[must_use]
    pub fn pairs(&self) -> Vec<(&'static str, String)> {
        if !self.support.modifier_pairs {
            return Vec::new();
        }
        SnapShotModifier::ALL
            .into_iter()
            .map(|pair| (pair.name(), SnapShotShortcut::Pair(pair).to_string()))
            .collect()
    }
}

/// Why the shortcut chosen cannot be watched.
#[derive(Debug)]
pub(super) struct WatchError {
    pub(super) message: String,
    /// The one before still works.
    pub(super) works: bool,
}

/// Where the test's picture is kept for the UI to read, apart from the view, which is copied and
/// compared for every frame.
#[derive(Clone, Default)]
pub struct TestPicture(Arc<Mutex<Option<Held>>>);

/// A test's id and its PNG file.
type Held = (u64, Arc<Vec<u8>>);

// Not derived: see `SnapShotTestView`.
impl fmt::Debug for TestPicture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestPicture").finish_non_exhaustive()
    }
}

impl TestPicture {
    /// The picture of the test `id`, as a PNG file.
    pub(crate) fn get(&self, id: u64) -> Option<Arc<Vec<u8>>> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.as_ref()
            .filter(|(of, _)| *of == id)
            .map(|(_, png)| Arc::clone(png))
    }

    fn set(&self, picture: Option<Held>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = picture;
    }
}

/// The page's test capture.
#[derive(Debug, Default)]
pub(super) struct Test {
    running: bool,
    count: u64,
    /// The last one, without its picture.
    result: Option<Result<Capture, String>>,
    picture: TestPicture,
}

impl Test {
    pub(super) fn new(picture: TestPicture) -> Self {
        Self {
            picture,
            ..Self::default()
        }
    }

    pub(super) fn start(&mut self) {
        self.clear();
        self.running = true;
    }

    /// One that comes after the page was left is dropped.
    pub(super) fn finish(&mut self, result: Result<Capture, CaptureFailure>) {
        if !std::mem::take(&mut self.running) {
            return;
        }
        self.count += 1;
        self.result = Some(match result {
            Ok(mut capture) => {
                let png = std::mem::take(&mut capture.png);
                self.picture.set(Some((self.count, Arc::new(png))));
                Ok(capture)
            }
            Err(failure) => Err(failure.message()),
        });
    }

    pub(super) fn clear(&mut self) {
        self.running = false;
        self.result = None;
        self.picture.set(None);
    }
}

impl SnapShots {
    /// Why a test capture cannot be taken now.
    pub(super) fn test_refused(&self, prefs: &SnapShotPrefs) -> Option<&'static str> {
        use SnapShotPermissionStatus::{Granted, NeedsReopen, NotGranted, Unknown};
        if !prefs.enabled {
            return Some("Turn on SnapShots first");
        }
        match self.screen_recording {
            NotGranted => Some("Allow Screen Recording first"),
            NeedsReopen => Some("Quit OpenThrottle and open it again first"),
            Unknown | Granted => self.test.running.then_some("Capturing…"),
        }
    }

    fn status(&self, prefs: &SnapShotPrefs, support: SnapShotSupport) -> SnapShotStatusView {
        use SnapShotPermissionStatus::{Granted, NeedsReopen, NotGranted, Unknown};
        let say = |label: &str, detail: String, tone| SnapShotStatusView {
            label: label.to_owned(),
            detail,
            tone,
        };
        if !prefs.enabled {
            return say(
                "Off",
                "Nothing listens to the keyboard and nothing is captured.".to_owned(),
                Tone::Neutral,
            );
        }
        match self.screen_recording {
            NotGranted => {
                return say(
                    "Permission missing",
                    "macOS does not let OpenThrottle capture windows yet. Allow Screen Recording \
                     under Setup."
                        .to_owned(),
                    Tone::Warning,
                );
            }
            NeedsReopen => {
                return say(
                    "Reopen needed",
                    "macOS allows it now. Quit OpenThrottle and open it again to start capturing."
                        .to_owned(),
                    Tone::Warning,
                );
            }
            Unknown | Granted => {}
        }
        let unwatched = self.watch_error.as_ref().is_some_and(|error| !error.works);
        if unwatched || !can_watch(&prefs.shortcut, support) {
            return say(
                "Shortcut not working",
                "Choose another shortcut below. Until then only File › Take SnapShot captures a \
                 window."
                    .to_owned(),
                Tone::Warning,
            );
        }
        if self.screen_recording == Unknown {
            return say(
                "Checking",
                "Asking macOS whether OpenThrottle may capture windows.".to_owned(),
                Tone::Neutral,
            );
        }
        let mut detail = format!(
            "Press {} in any app to put its front window in your draft.",
            prefs.shortcut.in_sentence()
        );
        if prefs.include_text && support.app_text && self.accessibility != Granted {
            detail.push_str(" Its text is left out until Accessibility is allowed.");
        }
        say("Ready", detail, Tone::Success)
    }

    fn tested(&self, prefs: &SnapShotPrefs) -> Option<SnapShotTestView> {
        let capture = self.test.result.as_ref()?.as_ref().ok()?;
        let text_note = if capture.text.is_some() {
            capture
                .text_cut
                .then_some("The window has more text than is kept: this is its first part.")
        } else if !prefs.include_text {
            Some("No app text: Include app text is off.")
        } else if self.accessibility == SnapShotPermissionStatus::Granted {
            Some("No app text: this window gave none.")
        } else {
            Some("No app text: Accessibility is not allowed.")
        };
        Some(SnapShotTestView {
            id: self.test.count,
            app_name: capture.app_name.clone(),
            window_title: capture.window_title.clone(),
            text: capture.text.clone(),
            text_note: text_note.map(str::to_owned),
        })
    }

    /// SnapShots as a UI draws them.
    #[must_use]
    pub fn view(&self, prefs: &SnapShotPrefs) -> SnapShotsView {
        let Some(support) = self.support else {
            return SnapShotsView::default();
        };
        let recorder_note = self.recorder_note.clone().or_else(|| {
            self.recording
                .then(|| "Recording. Press the new shortcut, or Esc to cancel.".to_owned())
        });
        SnapShotsView {
            available: true,
            support,
            status: self.status(prefs, support),
            enabled: prefs.enabled,
            include_text: prefs.include_text,
            sound: prefs.sound,
            flash: prefs.flash,
            animation: prefs.animation,
            shortcut: prefs.shortcut.to_string(),
            shortcut_label: prefs.shortcut.label(),
            can_reset_shortcut: support.modifier_pairs
                && prefs.shortcut != SnapShotShortcut::default(),
            shortcut_warning: match prefs.shortcut.check() {
                ShortcutCheck::Fine => None,
                ShortcutCheck::Warned(why) | ShortcutCheck::Refused(why) => Some(why),
            },
            shortcut_error: self.watch_error.as_ref().map(|error| error.message.clone()),
            recording: self.recording,
            recorder_note,
            screen_recording: self.screen_recording,
            accessibility: self.accessibility,
            screen_recording_note: note(
                self.screen_recording,
                SCREEN_RECORDING_MISSING,
                SCREEN_RECORDING_REOPEN,
            ),
            accessibility_note: note(
                self.accessibility,
                ACCESSIBILITY_MISSING,
                ACCESSIBILITY_REOPEN,
            ),
            screen_recording_action: action(self.screen_recording, prefs.enabled, self.asked),
            accessibility_action: action(
                self.accessibility,
                prefs.enabled && prefs.include_text && support.app_text,
                self.asked_text,
            ),
            reset_warning: self.offers_reset().then(|| RESET_WARNING.to_owned()),
            reset_error: self.reset_error.clone(),
            testing: self.test.running,
            test_disabled_reason: self.test_refused(prefs).map(str::to_owned),
            test_error: match &self.test.result {
                Some(Err(why)) => Some(why.clone()),
                _ => None,
            },
            tested: self.tested(prefs),
        }
    }
}

/// What to do about a permission in `status`.
fn note(status: SnapShotPermissionStatus, missing: &str, reopen: &str) -> Option<String> {
    match status {
        SnapShotPermissionStatus::NotGranted => Some(missing.to_owned()),
        SnapShotPermissionStatus::NeedsReopen => Some(reopen.to_owned()),
        SnapShotPermissionStatus::Unknown | SnapShotPermissionStatus::Granted => None,
    }
}

/// The button of a permission in `status`: none while it is not `needed`.
fn action(
    status: SnapShotPermissionStatus,
    needed: bool,
    asked: bool,
) -> Option<SnapShotPermissionAction> {
    (needed && status == SnapShotPermissionStatus::NotGranted).then_some(if asked {
        SnapShotPermissionAction::OpenSettings
    } else {
        SnapShotPermissionAction::Ask
    })
}
