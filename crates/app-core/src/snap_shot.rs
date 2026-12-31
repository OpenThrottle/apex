//! SnapShots: a global shortcut captures the window in front, in any app, for the current draft
//! (plan 01a2bf4e).
//!
//! The model is engine-neutral, as dictation is. A [`SnapShotEngine`] (the platform's) watches the
//! shortcut, takes the picture and answers for the system's permissions; it reports back through
//! the [`SnapShotSink`] it was handed, and each report becomes an [`Event`] of the app. With no
//! engine the feature is hidden ([`SnapShotsView::available`]) and its intents do nothing.
//!
//! - [`SnapShotPrefs`] are this device's settings, kept in [`ChatPrefs`](crate::ChatPrefs) and
//!   merged field by field between windows. SnapShots are off until the user turns them on, and
//!   while they are off the engine is never told to watch the keyboard.
//! - [`SnapShotShortcut`] is what starts a capture: a pair of modifiers or a chord.
//! - [`SnapShots`] is the state machine: what the permissions are, and the captures waiting to be
//!   put in a draft. Where one goes is the app's to say (`app::snap_shot_wiring`).
//!
//! With several windows there is one engine and one watch: the window group settles it, and hands
//! each press and capture to the window used last ([`crate::window_group`]).
//!
//! A captured picture, title and text are the user's screen and never reach a log.

mod fake;
mod page;
mod shortcut;

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

pub use fake::FakeSnapShotEngine;
pub use page::{
    SnapShotPermissionAction, SnapShotStatusView, SnapShotTestView, SnapShotsView, TestPicture,
};
pub use shortcut::{
    ShortcutCheck, SnapShotChord, SnapShotModifier, SnapShotShortcut, SnapShotShortcutError,
    recorded_shortcut,
};

use self::page::{Test, WatchError};
use crate::app;
use crate::common::Tone;
use crate::effect::Effect;
use crate::toasts::Toast;
use crate::window_group::{WindowGroup, pick};

/// Captures windows for the app. Implemented by a platform.
///
/// Every call must return quickly: the engine works on its own threads and reports through the
/// [`SnapShotSink`] it was given. One engine serves every window of the app.
pub trait SnapShotEngine: Send + Sync + 'static {
    /// What this engine can do here. Asked once, as a window starts.
    fn support(&self) -> SnapShotSupport;
    /// Report [`SnapShotSink::pressed`] each time `shortcut` is pressed, in any app, instead of
    /// any shortcut watched before. When it cannot be, go on with the one before and report
    /// [`SnapShotSink::watch_failed`]. It must not record which keys are typed.
    fn watch(&self, shortcut: &SnapShotShortcut, sink: SnapShotSink);
    /// Listen to nothing until the next [`Self::watch`], while the user records a shortcut. The one
    /// paused is still the one before.
    fn pause_watching(&self);
    /// Stop listening to the keyboard.
    fn stop_watching(&self);
    /// Capture the window in front as of this call, then report [`SnapShotSink::captured`] or
    /// [`SnapShotSink::failed`]. Captures asked for one after another are reported in that order:
    /// they go in the draft as they come.
    fn capture(&self, request: CaptureRequest, sink: SnapShotSink);
    /// Report where `permission` stands with [`SnapShotSink::permission`], asking nothing.
    fn check_permission(&self, permission: SnapShotPermission, sink: SnapShotSink);
    /// Have the system ask the user for `permission`, then report where it stands.
    fn ask_permission(&self, permission: SnapShotPermission, sink: SnapShotSink);
    /// Clear what the system remembers about Screen Recording for this app, have it ask again, then
    /// report where it stands, and [`SnapShotSink::reset_failed`] when it could not. Only ever for
    /// the user pressing the button for it: the entry is also `otd`'s.
    fn reset_screen_recording(&self, sink: SnapShotSink);
    /// Open the system's settings where the user switches `permission` on.
    fn open_settings(&self, permission: SnapShotPermission);
}

/// What an engine can do on this device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SnapShotSupport {
    /// It can read a window's accessibility text.
    pub app_text: bool,
    /// It can watch a pair of modifiers; without it only a chord works.
    pub modifier_pairs: bool,
}

/// How to take one capture: the settings as they were when the shortcut was pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // One flag per setting.
pub struct CaptureRequest {
    /// Read the window's accessibility text too.
    pub include_text: bool,
    /// Each plays once the frame is taken, and none when the capture fails.
    pub sound: bool,
    /// Over the window alone, and never in a picture.
    pub flash: bool,
    /// Move the picture to the composer, unless the system asks for less motion.
    pub animation: bool,
    /// Pass over this app's own windows, to the one in front of all others: Take SnapShot is
    /// chosen in OpenThrottle, which is then in front itself. It need not hide for that.
    pub behind_app: bool,
}

/// A captured window.
#[derive(Clone, PartialEq, Eq)]
pub struct Capture {
    /// The picture, as a PNG file.
    pub png: Vec<u8>,
    /// The app the window belongs to. Like the title and the text, content from outside: a web
    /// page can name its window.
    pub app_name: String,
    pub window_title: String,
    /// The window's accessibility text, when it was asked for and could be read.
    pub text: Option<String>,
    /// The text was longer than what is kept.
    pub text_cut: bool,
}

// Not derived: it holds what was on the user's screen.
impl fmt::Debug for Capture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Capture")
            .field("png_bytes", &self.png.len())
            .field("text_bytes", &self.text.as_ref().map(String::len))
            .field("text_cut", &self.text_cut)
            .finish_non_exhaustive()
    }
}

/// Why a capture did not happen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureFailure {
    /// The system does not let this app record the screen.
    NotPermitted,
    /// It does now, but not until this app has started again.
    NeedsReopen,
    /// No window is in front.
    NoWindow,
    /// Anything else, in words for the user.
    Other(String),
}

impl CaptureFailure {
    /// The reason and, where there is one, what to do about it.
    fn message(&self) -> String {
        match self {
            Self::NotPermitted => {
                "OpenThrottle needs the Screen Recording permission to capture a \
                window. Turn it on in System Settings › Privacy & Security, then try again."
                    .to_owned()
            }
            Self::NeedsReopen => SCREEN_RECORDING_REOPEN.to_owned(),
            Self::NoWindow => {
                "There is no window to capture. Open one in another app, then try again.".to_owned()
            }
            Self::Other(message) => message.clone(),
        }
    }
}

/// A system permission SnapShots use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapShotPermission {
    /// To take the picture.
    ScreenRecording,
    /// To read the window's text; a capture works without it.
    Accessibility,
}

const SCREEN_RECORDING_REOPEN: &str = "macOS now allows OpenThrottle to record the screen, but \
    only after a restart of the app. Quit OpenThrottle and open it again.";
const ACCESSIBILITY_REOPEN: &str = "macOS now allows OpenThrottle to read other apps' text, but \
    only after a restart of the app. Quit OpenThrottle and open it again.";
const SCREEN_RECORDING_MISSING: &str = "Without it no window can be captured. Allow OpenThrottle in \
    the macOS prompt, or switch it on in System Settings › Privacy & Security › Screen & System \
    Audio Recording, then come back here.";
const ACCESSIBILITY_MISSING: &str = "Without it windows are captured with no app text. Allow \
    OpenThrottle in the macOS prompt, or switch it on for all apps in System Settings › Privacy & \
    Security › Accessibility, then come back here.";
const RESET_WARNING: &str = "If OpenThrottle is already switched on in System Settings, or no prompt \
    appears, its entry may be from an earlier version. Reset and ask clears that entry and asks \
    again. The screenshots your agents take use the same entry, so they stop working too until you \
    allow it.";

/// Where a permission stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SnapShotPermissionStatus {
    /// Not asked about yet.
    #[default]
    Unknown,
    Granted,
    NotGranted,
    /// The system allows it, and this app has to be started again to use it.
    NeedsReopen,
}

impl SnapShotPermissionStatus {
    /// In a word or two, for a pill.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Not checked",
            Self::Granted => "Allowed",
            Self::NotGranted => "Not allowed",
            Self::NeedsReopen => "Reopen needed",
        }
    }

    #[must_use]
    pub const fn tone(self) -> Tone {
        match self {
            Self::Unknown => Tone::Neutral,
            Self::Granted => Tone::Success,
            Self::NotGranted | Self::NeedsReopen => Tone::Warning,
        }
    }
}

/// How an engine reports back. Cheap to clone; usable from any thread.
#[derive(Clone)]
pub struct SnapShotSink(Route);

#[derive(Clone)]
enum Route {
    App(UnboundedSender<app::Event>),
    Windows(Arc<WindowGroup>),
    /// The settings page's test capture: back to the window that asked, for no draft.
    Test(UnboundedSender<app::Event>),
}

// Not derived: a sink is a channel, which has nothing worth printing.
impl fmt::Debug for SnapShotSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapShotSink").finish_non_exhaustive()
    }
}

impl SnapShotSink {
    /// A sink for an app with one window. The driver builds these; tests do too.
    #[must_use]
    pub const fn new(events: UnboundedSender<app::Event>) -> Self {
        Self(Route::App(events))
    }

    /// A sink for the windows of `group`, whichever are open when a report comes.
    pub(crate) const fn for_windows(group: Arc<WindowGroup>) -> Self {
        Self(Route::Windows(group))
    }

    /// A sink for the test capture an app's settings page asked for.
    pub(crate) const fn for_test(events: UnboundedSender<app::Event>) -> Self {
        Self(Route::Test(events))
    }

    fn send(&self, event: Event) {
        match &self.0 {
            Route::Test(events) => {
                let event = match event {
                    Event::Captured(capture) => Event::Tested(Ok(capture)),
                    Event::Failed(failure) => Event::Tested(Err(failure)),
                    other => other,
                };
                drop(events.send(app::Event::SnapShot(event)));
            }
            // Gone only once the UI dropped the app; nothing to do then.
            Route::App(events) => drop(events.send(app::Event::SnapShot(event))),
            Route::Windows(group) => group.snap_shot(event),
        }
    }

    /// The watched shortcut was pressed.
    pub fn pressed(&self) {
        self.send(Event::Pressed);
    }

    /// `shortcut` cannot be watched, such as a chord another app holds, and `kept`, the one before,
    /// goes on. `message` is shown to the user.
    pub fn watch_failed(
        &self,
        shortcut: SnapShotShortcut,
        kept: Option<SnapShotShortcut>,
        message: String,
    ) {
        self.send(Event::WatchFailed {
            shortcut,
            kept,
            message,
        });
    }

    /// The window in front, captured.
    pub fn captured(&self, capture: Capture) {
        self.send(Event::Captured(capture));
    }

    /// The capture did not happen.
    pub fn failed(&self, failure: CaptureFailure) {
        self.send(Event::Failed(failure));
    }

    /// Where `permission` stands.
    pub fn permission(&self, permission: SnapShotPermission, status: SnapShotPermissionStatus) {
        self.send(Event::Permission { permission, status });
    }

    /// Screen Recording could not be reset. `message` is shown to the user.
    pub fn reset_failed(&self, message: String) {
        self.send(Event::ResetFailed(message));
    }
}

/// What an engine reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The watched shortcut was pressed.
    Pressed,
    /// `shortcut` cannot be watched; `kept`, the one before it, still is.
    WatchFailed {
        shortcut: SnapShotShortcut,
        kept: Option<SnapShotShortcut>,
        message: String,
    },
    /// A window was captured.
    Captured(Capture),
    /// A capture did not happen.
    Failed(CaptureFailure),
    /// The settings page's test capture is done.
    Tested(Result<Capture, CaptureFailure>),
    /// Where a permission stands.
    Permission {
        permission: SnapShotPermission,
        status: SnapShotPermissionStatus,
    },
    /// Screen Recording could not be reset, and why.
    ResetFailed(String),
}

impl Event {
    /// Whether every window takes this in, rather than the one used last: it is about the
    /// device, not about one capture.
    pub(crate) const fn for_every_window(&self) -> bool {
        matches!(
            self,
            Self::Permission { .. } | Self::ResetFailed(_) | Self::WatchFailed { .. }
        )
    }
}

/// This device's SnapShots settings, kept in [`ChatPrefs`](crate::ChatPrefs).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools)] // One switch each.
pub struct SnapShotPrefs {
    /// Off by default: nothing listens to the keyboard until it is on.
    pub enabled: bool,
    /// Attach the window's accessibility text.
    pub include_text: bool,
    pub sound: bool,
    pub flash: bool,
    pub animation: bool,
    /// Both Shift keys by default. One that cannot be read is the default again, so it never
    /// costs the rest of the file.
    #[serde(deserialize_with = "shortcut::stored_or_default")]
    pub shortcut: SnapShotShortcut,
}

impl Default for SnapShotPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            include_text: true,
            sound: true,
            flash: true,
            animation: true,
            shortcut: SnapShotShortcut::default(),
        }
    }
}

impl SnapShotPrefs {
    /// Merge a window's save three ways, each setting on its own (see [`crate::chat_prefs::merge`]).
    pub(crate) fn merge(base: &Self, mine: &Self, theirs: &Self) -> Self {
        Self {
            enabled: pick(&base.enabled, &mine.enabled, &theirs.enabled),
            include_text: pick(&base.include_text, &mine.include_text, &theirs.include_text),
            sound: pick(&base.sound, &mine.sound, &theirs.sound),
            flash: pick(&base.flash, &mine.flash, &theirs.flash),
            animation: pick(&base.animation, &mine.animation, &theirs.animation),
            shortcut: pick(&base.shortcut, &mine.shortcut, &theirs.shortcut),
        }
    }

    /// The shortcut to watch on an engine with `support`: none while SnapShots are off.
    #[must_use]
    pub fn watched(&self, support: SnapShotSupport) -> Option<&SnapShotShortcut> {
        (self.enabled && can_watch(&self.shortcut, support)).then_some(&self.shortcut)
    }
}

const fn can_watch(shortcut: &SnapShotShortcut, support: SnapShotSupport) -> bool {
    support.modifier_pairs || matches!(shortcut, SnapShotShortcut::Chord(_))
}

/// The shortcut `text` names, or why it cannot be used on an engine with `support`.
fn accepted(text: &str, support: SnapShotSupport) -> Result<SnapShotShortcut, String> {
    let shortcut: SnapShotShortcut = text
        .parse()
        .map_err(|err: SnapShotShortcutError| err.to_string())?;
    match shortcut.check() {
        ShortcutCheck::Refused(why) => Err(why),
        _ if !can_watch(&shortcut, support) => {
            Err("Only a chord with a key works on this computer.".to_owned())
        }
        ShortcutCheck::Fine | ShortcutCheck::Warned(_) => Ok(shortcut),
    }
}

/// What the user can do in Settings › SnapShots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapShotInput {
    /// Turn SnapShots on, which asks for Screen Recording if it is missing, or off. Accessibility
    /// is not asked for here, though Include app text is on from the start.
    SetEnabled {
        on: bool,
    },
    /// Attach the window's text, which asks for Accessibility if it is missing, or leave it out.
    SetIncludeText {
        on: bool,
    },
    SetSound {
        on: bool,
    },
    SetFlash {
        on: bool,
    },
    SetAnimation {
        on: bool,
    },
    /// Start captures with another shortcut, in its text form (`both-shift`, `cmd+alt+s`). One
    /// that cannot be read, or that [`SnapShotShortcut::check`] refuses, changes nothing and says
    /// why.
    SetShortcut {
        shortcut: String,
    },
    /// The settings page records a new shortcut, or is done: nothing is watched meanwhile, so the
    /// keys pressed reach the page and capture nothing.
    RecordShortcut {
        on: bool,
    },
    /// A shortcut was pressed in the recorder, in its text form ([`recorded_shortcut`]). One that
    /// can be used is, which ends the recording; another says why and goes on recording. Nothing
    /// while not recording.
    Recorded {
        shortcut: String,
    },
    /// Ask again where the permissions stand: the app came to the front. Nothing while off.
    CheckPermissions,
    /// Have the system ask for a permission, clearing nothing.
    AskPermission {
        permission: SnapShotPermission,
    },
    /// Open the system's settings where a permission is switched on.
    OpenPermissionSettings {
        permission: SnapShotPermission,
    },
    /// Capture the window behind this app and show it on the page, in no draft.
    TestCapture,
    /// **Reset and ask** for Screen Recording. Nothing unless it is offered
    /// ([`SnapShotsView::reset_warning`]).
    ResetScreenRecording,
}

/// The state machine. Methods return the [`Effect`]s to perform; the driver hands them to the
/// [`SnapShotEngine`]. The settings are the app's, which passes them in.
#[derive(Debug, Default)]
pub struct SnapShots {
    /// What the engine can do; `None` with no engine.
    support: Option<SnapShotSupport>,
    screen_recording: SnapShotPermissionStatus,
    accessibility: SnapShotPermissionStatus,
    /// Screen Recording was asked for since the app started: a reset may be offered.
    asked: bool,
    /// The same for Accessibility: the system shows its prompt once, then only its settings help.
    asked_text: bool,
    reset_error: Option<String>,
    watch_error: Option<WatchError>,
    /// The settings page records a shortcut.
    recording: bool,
    /// What the recorder says: why a chord was refused, or how the recording ended.
    recorder_note: Option<String>,
    test: Test,
    /// The captures no draft has taken yet, oldest first.
    captured: VecDeque<Capture>,
}

impl SnapShots {
    /// SnapShots on an engine with `support`, or with none.
    #[must_use]
    pub fn new(support: Option<SnapShotSupport>) -> Self {
        Self::with_picture(support, TestPicture::default())
    }

    /// The same, with the test capture's picture kept in `picture` for the UI to read.
    pub(crate) fn with_picture(support: Option<SnapShotSupport>, picture: TestPicture) -> Self {
        Self {
            support,
            test: Test::new(picture),
            ..Self::default()
        }
    }

    /// Whether there is an engine, and so a Settings › SnapShots page.
    pub(crate) const fn available(&self) -> bool {
        self.support.is_some()
    }

    /// The app started: watch the shortcut and look at the permissions, when SnapShots are on.
    #[must_use]
    pub fn start(&self, prefs: &SnapShotPrefs) -> Vec<Effect> {
        let mut effects = Vec::new();
        if let Some(shortcut) = self.support.and_then(|support| prefs.watched(support)) {
            effects.push(Effect::WatchSnapShots {
                shortcut: Some(shortcut.clone()),
            });
        }
        effects.extend(self.check_permissions(prefs));
        effects
    }

    /// Apply `input` to `prefs`: the settings after it, and what to do once they are saved.
    pub fn input(
        &mut self,
        prefs: &SnapShotPrefs,
        input: SnapShotInput,
    ) -> (SnapShotPrefs, Vec<Effect>) {
        let mut next = prefs.clone();
        let Some(support) = self.support else {
            return (next, Vec::new());
        };
        let mut effects = Vec::new();
        let was_recording = self.recording;
        match input {
            SnapShotInput::SetEnabled { on } => next.enabled = on,
            SnapShotInput::SetIncludeText { on } => next.include_text = on,
            SnapShotInput::SetSound { on } => next.sound = on,
            SnapShotInput::SetFlash { on } => next.flash = on,
            SnapShotInput::SetAnimation { on } => next.animation = on,
            SnapShotInput::SetShortcut { shortcut } => match accepted(&shortcut, support) {
                Ok(shortcut) => {
                    self.recorded(&shortcut);
                    next.shortcut = shortcut;
                }
                Err(why) => effects.push(Effect::Toast(
                    Toast::warning("Shortcut not changed")
                        .with_body(why)
                        .with_key("snap-shot-shortcut"),
                )),
            },
            SnapShotInput::RecordShortcut { on } => {
                if on != self.recording {
                    self.recording = on;
                    self.recorder_note = (!on).then(|| {
                        format!("Not changed. It is still {}.", prefs.shortcut.in_sentence())
                    });
                    if on {
                        effects.push(pause(true, prefs, support));
                    }
                }
            }
            SnapShotInput::Recorded { shortcut } => {
                if self.recording {
                    match accepted(&shortcut, support) {
                        Ok(shortcut) => {
                            self.recorded(&shortcut);
                            next.shortcut = shortcut;
                        }
                        Err(why) => {
                            self.recorder_note =
                                Some(format!("{why} Press another, or Esc to cancel."));
                        }
                    }
                }
            }
            SnapShotInput::CheckPermissions => effects.extend(self.check_permissions(prefs)),
            SnapShotInput::AskPermission { permission } => {
                effects.push(Effect::AskSnapShotPermission { permission });
            }
            SnapShotInput::OpenPermissionSettings { permission } => {
                effects.push(Effect::OpenSnapShotSettings { permission });
            }
            SnapShotInput::TestCapture => {
                if self.test_refused(prefs).is_none() {
                    self.test.start();
                    effects.push(Effect::TestSnapShot {
                        // Its picture goes on the page, not to a composer it could fly to.
                        request: CaptureRequest {
                            animation: false,
                            ..request(prefs, support, true)
                        },
                    });
                }
            }
            // Not over an entry that works, such as one granted since the button was drawn.
            SnapShotInput::ResetScreenRecording => {
                if self.offers_reset() {
                    self.reset_error = None;
                    effects.push(Effect::ResetSnapShotScreenRecording);
                }
            }
        }
        let watched = next.watched(support);
        if watched != prefs.watched(support) {
            self.watch_error = None;
            effects.push(Effect::WatchSnapShots {
                shortcut: watched.cloned(),
            });
        } else if was_recording && !self.recording {
            // A new watch ends the pause by itself.
            effects.push(pause(false, prefs, support));
        }
        // Each is asked for only by the switch that is about it. Turning SnapShots on with the text
        // on as well, its default, looks at Accessibility without a second prompt.
        for permission in needed(&next, support) {
            if !needed(prefs, support).any(|before| before == permission) {
                let own_switch = match permission {
                    SnapShotPermission::ScreenRecording => next.enabled != prefs.enabled,
                    SnapShotPermission::Accessibility => next.include_text != prefs.include_text,
                };
                effects.push(if own_switch {
                    Effect::AskSnapShotPermission { permission }
                } else {
                    Effect::CheckSnapShotPermission { permission }
                });
            }
        }
        for effect in &effects {
            match effect {
                Effect::AskSnapShotPermission {
                    permission: SnapShotPermission::ScreenRecording,
                } => self.asked = true,
                Effect::AskSnapShotPermission {
                    permission: SnapShotPermission::Accessibility,
                } => self.asked_text = true,
                _ => {}
            }
        }
        (next, effects)
    }

    /// The settings page has a new shortcut: the recording is over.
    fn recorded(&mut self, shortcut: &SnapShotShortcut) {
        self.recording = false;
        self.recorder_note = Some(format!("Set to {}.", shortcut.in_sentence()));
    }

    /// The settings page went off screen: its recording ends, and its test capture goes.
    pub(crate) fn page_left(&mut self, prefs: &SnapShotPrefs) -> Vec<Effect> {
        self.recorder_note = None;
        self.test.clear();
        match self.support {
            Some(support) if std::mem::take(&mut self.recording) => {
                vec![pause(false, prefs, support)]
            }
            _ => Vec::new(),
        }
    }

    fn offers_reset(&self) -> bool {
        self.asked && self.screen_recording == SnapShotPermissionStatus::NotGranted
    }

    /// Where the permissions in use stand, asking the user nothing.
    pub(crate) fn check_permissions(&self, prefs: &SnapShotPrefs) -> Vec<Effect> {
        self.support
            .into_iter()
            .flat_map(|support| needed(prefs, support))
            .map(|permission| Effect::CheckSnapShotPermission { permission })
            .collect()
    }

    /// Another window changed the settings from `before` to `after`.
    pub(crate) fn adopted(&mut self, before: &SnapShotPrefs, after: &SnapShotPrefs) {
        if (before.enabled, &before.shortcut) != (after.enabled, &after.shortcut) {
            self.watch_error = None;
        }
    }

    /// The settings after `event`: a shortcut that cannot be watched gives way to the one the
    /// engine kept, so they always name the one that works.
    pub(crate) fn fallen_back(prefs: &SnapShotPrefs, event: &Event) -> Option<SnapShotPrefs> {
        match event {
            Event::WatchFailed {
                shortcut,
                kept: Some(kept),
                ..
            } if *shortcut == prefs.shortcut => Some(SnapShotPrefs {
                shortcut: kept.clone(),
                ..prefs.clone()
            }),
            _ => None,
        }
    }

    /// Apply an engine report.
    pub fn update(&mut self, prefs: &SnapShotPrefs, event: Event) -> Vec<Effect> {
        match event {
            // A press may still be on its way as SnapShots are turned off.
            Event::Pressed => match self.support {
                Some(support) if prefs.enabled => vec![Effect::CaptureSnapShot {
                    request: request(prefs, support, false),
                }],
                _ => Vec::new(),
            },
            Event::WatchFailed {
                shortcut,
                kept,
                message,
            } => {
                // Not one the user has moved on from.
                if shortcut == prefs.shortcut {
                    self.recorder_note = None;
                    self.watch_error = Some(WatchError {
                        works: kept.is_some(),
                        message: match kept {
                            Some(kept) => {
                                format!("{message} The shortcut is still {}.", kept.in_sentence())
                            }
                            None => message,
                        },
                    });
                }
                Vec::new()
            }
            Event::Captured(capture) => {
                self.add_capture(capture);
                vec![Effect::BringForward]
            }
            Event::Failed(failure) => {
                self.learn_from(&failure);
                // Forward too: the user is in another app, where the toast would not be seen.
                vec![
                    Effect::BringForward,
                    Effect::Toast(
                        Toast::error("Window not captured", failure.message())
                            .with_key("snap-shot-failed"),
                    ),
                ]
            }
            Event::Tested(result) => {
                if let Err(failure) = &result {
                    self.learn_from(failure);
                }
                self.test.finish(result);
                Vec::new()
            }
            Event::Permission { permission, status } => {
                match permission {
                    SnapShotPermission::ScreenRecording => self.screen_recording = status,
                    SnapShotPermission::Accessibility => self.accessibility = status,
                }
                if self.screen_recording != SnapShotPermissionStatus::NotGranted {
                    self.reset_error = None;
                }
                Vec::new()
            }
            Event::ResetFailed(message) => {
                self.reset_error = Some(message);
                Vec::new()
            }
        }
    }

    /// What a failed capture says about Screen Recording.
    fn learn_from(&mut self, failure: &CaptureFailure) {
        match failure {
            CaptureFailure::NotPermitted => {
                self.screen_recording = SnapShotPermissionStatus::NotGranted;
            }
            CaptureFailure::NeedsReopen => {
                self.screen_recording = SnapShotPermissionStatus::NeedsReopen;
            }
            CaptureFailure::NoWindow | CaptureFailure::Other(_) => {}
        }
    }

    /// Take SnapShot, chosen in the app: capture the window in front of all others, or say why not.
    #[must_use]
    pub fn take(&self, prefs: &SnapShotPrefs) -> Vec<Effect> {
        match (self.support, off_reason(prefs)) {
            (None, _) => Vec::new(),
            (Some(_), Some(why)) => vec![Effect::Toast(
                Toast::info("SnapShots are off")
                    .with_body(why)
                    .with_key("snap-shot-off"),
            )],
            (Some(support), None) => vec![Effect::CaptureSnapShot {
                request: request(prefs, support, true),
            }],
        }
    }

    /// Whether Take SnapShot is offered, and can be used: `None` with no engine.
    pub(crate) fn command(&self, prefs: &SnapShotPrefs) -> Option<Result<(), String>> {
        self.support?;
        Some(off_reason(prefs).map_or(Ok(()), |why| Err(why.to_owned())))
    }

    /// `capture` waits for a draft, after those already waiting.
    pub(crate) fn add_capture(&mut self, capture: Capture) {
        self.captured.push_back(capture);
    }

    /// Whether a capture waits for a draft.
    pub(crate) fn has_capture(&self) -> bool {
        !self.captured.is_empty()
    }

    /// The oldest capture waiting for a draft, once.
    pub fn take_capture(&mut self) -> Option<Capture> {
        self.captured.pop_front()
    }
}

/// Why nothing is captured: SnapShots are off.
const fn off_reason(prefs: &SnapShotPrefs) -> Option<&'static str> {
    if prefs.enabled {
        None
    } else {
        Some("Turn on SnapShots in Settings first")
    }
}

const fn request(
    prefs: &SnapShotPrefs,
    support: SnapShotSupport,
    behind_app: bool,
) -> CaptureRequest {
    CaptureRequest {
        include_text: prefs.include_text && support.app_text,
        sound: prefs.sound,
        flash: prefs.flash,
        animation: prefs.animation,
        behind_app,
    }
}

/// Listen to nothing while a shortcut is recorded, or go on.
fn pause(on: bool, prefs: &SnapShotPrefs, support: SnapShotSupport) -> Effect {
    Effect::PauseSnapShots {
        on,
        shortcut: prefs.watched(support).cloned(),
    }
}

/// The permissions `prefs` need: none while SnapShots are off, and Accessibility only for the text.
fn needed(
    prefs: &SnapShotPrefs,
    support: SnapShotSupport,
) -> impl Iterator<Item = SnapShotPermission> + use<> {
    let screen = prefs.enabled;
    let text = prefs.enabled && prefs.include_text && support.app_text;
    [
        screen.then_some(SnapShotPermission::ScreenRecording),
        text.then_some(SnapShotPermission::Accessibility),
    ]
    .into_iter()
    .flatten()
}

#[cfg(test)]
mod tests;
