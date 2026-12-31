//! An engine that captures nothing, for tests.

use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{
    Capture, CaptureRequest, SnapShotEngine, SnapShotPermission, SnapShotPermissionStatus,
    SnapShotShortcut, SnapShotSink, SnapShotSupport,
};

/// Records what it is told, as short lines ("watch both-shift", "stop", "capture"), and keeps the
/// newest sink so a test can report through it. Every permission is granted once asked for. One made
/// with [`Self::sampling`] answers each capture at once, for a scripted app (`verify-app`).
#[derive(Debug, Default)]
pub struct FakeSnapShotEngine {
    calls: Mutex<Vec<String>>,
    sink: Mutex<Option<SnapShotSink>>,
    sample: Option<Capture>,
    /// See [`Self::asking`].
    asking: bool,
    granted: Mutex<Vec<SnapShotPermission>>,
}

/// The chord [`FakeSnapShotEngine::asking`] says another app holds.
const TAKEN: &str = "cmd+ctrl+u";

impl FakeSnapShotEngine {
    /// One that answers each capture with a made-up window.
    #[must_use]
    pub fn sampling() -> Self {
        Self {
            sample: Some(crate::script::sample_window(true, false)),
            ..Self::default()
        }
    }

    /// The same on a Mac that allows nothing yet: asking for Screen Recording does not help until
    /// it is reset, asking for Accessibility does, and another app holds ⌃⌘U.
    #[must_use]
    pub fn asking() -> Self {
        Self {
            asking: true,
            ..Self::sampling()
        }
    }

    fn standing(&self, permission: SnapShotPermission) -> SnapShotPermissionStatus {
        if !self.asking || lock(&self.granted).contains(&permission) {
            SnapShotPermissionStatus::Granted
        } else {
            SnapShotPermissionStatus::NotGranted
        }
    }

    fn grant(&self, permission: SnapShotPermission, sink: &SnapShotSink) {
        lock(&self.granted).push(permission);
        sink.permission(permission, SnapShotPermissionStatus::Granted);
    }

    /// What it was told, oldest first.
    #[must_use]
    pub fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }

    /// The sink of the newest call that had one.
    #[must_use]
    pub fn sink(&self) -> Option<SnapShotSink> {
        lock(&self.sink).clone()
    }

    fn record(&self, call: String, sink: Option<SnapShotSink>) {
        lock(&self.calls).push(call);
        if sink.is_some() {
            *lock(&self.sink) = sink;
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SnapShotEngine for FakeSnapShotEngine {
    fn support(&self) -> SnapShotSupport {
        SnapShotSupport {
            app_text: true,
            modifier_pairs: true,
        }
    }

    fn watch(&self, shortcut: &SnapShotShortcut, sink: SnapShotSink) {
        self.record(format!("watch {shortcut}"), Some(sink.clone()));
        if self.asking && shortcut.to_string() == TAKEN {
            sink.watch_failed(
                shortcut.clone(),
                Some(SnapShotShortcut::default()),
                format!("Another app uses {}.", shortcut.label()),
            );
        }
    }

    fn pause_watching(&self) {
        self.record("pause".to_owned(), None);
    }

    fn stop_watching(&self) {
        self.record("stop".to_owned(), None);
    }

    fn capture(&self, request: CaptureRequest, sink: SnapShotSink) {
        let text = if request.include_text {
            " with text"
        } else {
            ""
        };
        let behind = if request.behind_app {
            " behind the app"
        } else {
            ""
        };
        self.record(format!("capture{text}{behind}"), Some(sink.clone()));
        if let Some(sample) = &self.sample {
            let mut sample = sample.clone();
            sample.text = sample.text.filter(|_| {
                request.include_text
                    && self.standing(SnapShotPermission::Accessibility)
                        == SnapShotPermissionStatus::Granted
            });
            sink.captured(sample);
        }
    }

    fn check_permission(&self, permission: SnapShotPermission, sink: SnapShotSink) {
        self.record(format!("check {permission:?}"), Some(sink.clone()));
        if self.asking {
            sink.permission(permission, self.standing(permission));
        }
    }

    fn ask_permission(&self, permission: SnapShotPermission, sink: SnapShotSink) {
        self.record(format!("ask {permission:?}"), Some(sink.clone()));
        if self.asking && permission == SnapShotPermission::ScreenRecording {
            sink.permission(permission, self.standing(permission));
        } else {
            self.grant(permission, &sink);
        }
    }

    fn reset_screen_recording(&self, sink: SnapShotSink) {
        self.record("reset ScreenRecording".to_owned(), Some(sink.clone()));
        self.grant(SnapShotPermission::ScreenRecording, &sink);
    }

    fn open_settings(&self, permission: SnapShotPermission) {
        self.record(format!("open settings {permission:?}"), None);
    }
}
