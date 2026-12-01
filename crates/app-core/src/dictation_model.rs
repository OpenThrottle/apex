//! The dictation engine's speech model: whether it is on this device, and downloading it.
//!
//! An on-device engine needs a speech model before it can listen (Apple's `SpeechTranscriber`
//! downloads one per language). [`DictationModel`] is the state machine that says where that model
//! stands: not yet known, not installed, downloading (with progress when the platform gives any),
//! installed, unsupported for the device's language, or failed. The composer only starts a session
//! once the model is installed, and Settings › Dictation is where it is downloaded.
//!
//! Checking and installing are *requests* to the [`DictationEngine`](crate::DictationEngine),
//! numbered like dictation sessions. The engine answers through the [`ModelSink`] it was handed;
//! only the newest request's answers count, so a slow check cannot overwrite a download that
//! started after it.

use std::fmt;

use tokio::sync::mpsc::UnboundedSender;

use crate::app;
use crate::effect::Effect;

/// What an engine says about its speech model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelAvailability {
    /// The model can be downloaded but is not on this device.
    NotInstalled,
    /// The model is on this device: dictation can start.
    Installed,
    /// No model exists for the device's language.
    Unsupported,
}

/// How an engine reports on one model request. Cheap to clone; usable from any thread.
#[derive(Clone)]
pub struct ModelSink {
    request: u64,
    events: UnboundedSender<app::Event>,
}

// Not derived: a sink is a channel, which has nothing worth printing.
impl fmt::Debug for ModelSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelSink")
            .field("request", &self.request)
            .finish_non_exhaustive()
    }
}

impl ModelSink {
    /// A sink for `request` that sends into `events`. The driver builds these; tests do too.
    #[must_use]
    pub const fn new(request: u64, events: UnboundedSender<app::Event>) -> Self {
        Self { request, events }
    }

    /// The request this sink reports for.
    #[must_use]
    pub const fn request(&self) -> u64 {
        self.request
    }

    fn send(&self, event: ModelEvent) {
        // Gone only once the UI dropped the app; nothing to do then.
        let _ = self.events.send(app::Event::DictationModel(event));
    }

    /// Where the model stands, and the language it is for (a name to show, such as "English
    /// (United States)"). Ends a check; an install ends with `Installed`.
    pub fn status(&self, availability: ModelAvailability, language: Option<String>) {
        self.send(ModelEvent::Status {
            request: self.request,
            availability,
            language,
        });
    }

    /// How far a download has come, from 0 to 1, or `None` when the platform cannot tell.
    pub fn progress(&self, fraction: Option<f64>) {
        self.send(ModelEvent::Progress {
            request: self.request,
            percent: fraction.and_then(percent),
        });
    }

    /// The request failed: the check could not be made, or the download stopped. `message` is
    /// shown to the user.
    pub fn failed(&self, message: String) {
        self.send(ModelEvent::Failed {
            request: self.request,
            message,
        });
    }
}

/// A fraction as a whole percentage, clamped to 0–100; `None` when it is not a number.
fn percent(fraction: f64) -> Option<u8> {
    if !fraction.is_finite() {
        return None;
    }
    // Clamped to 0–100 first, so the cast cannot truncate or wrap.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let whole = (fraction.clamp(0.0, 1.0) * 100.0).round() as u8;
    Some(whole)
}

/// What an engine reports about its model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelEvent {
    /// Where the model stands.
    Status {
        request: u64,
        availability: ModelAvailability,
        language: Option<String>,
    },
    /// A download's progress, in whole percent, or `None` when unknown.
    Progress { request: u64, percent: Option<u8> },
    /// The request failed.
    Failed { request: u64, message: String },
}

impl ModelEvent {
    const fn request(&self) -> u64 {
        match self {
            Self::Status { request, .. }
            | Self::Progress { request, .. }
            | Self::Failed { request, .. } => *request,
        }
    }
}

/// Where the speech model stands, for a UI to draw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DictationModelStatus {
    /// Not checked yet, or there is no engine.
    #[default]
    Unknown,
    /// Not on this device: it needs a download.
    NotInstalled,
    /// Being downloaded.
    Downloading,
    /// On this device: dictation can start.
    Installed,
    /// There is no model for this device's language.
    Unsupported,
    /// The last check or download failed.
    Failed,
}

/// The speech model, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DictationModelView {
    /// Where it stands.
    pub status: DictationModelStatus,
    /// While downloading, how far in whole percent; `None` when the platform cannot tell (draw a
    /// spinner).
    pub percent: Option<u8>,
    /// The language the model is for, once the engine has said.
    pub language: Option<String>,
    /// Why the last check or download failed.
    pub error: Option<String>,
    /// A download can be started now: the model is missing or the last attempt failed.
    pub can_install: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Unknown,
    NotInstalled,
    Downloading {
        percent: Option<u8>,
    },
    Installed,
    Unsupported,
    Failed {
        message: String,
    },
}

/// The speech model's state machine. Methods return the [`Effect`]s to perform; the driver hands
/// them to the engine.
#[derive(Debug, Default)]
pub struct DictationModel {
    available: bool,
    /// The last request number handed out; requests start at 1. Only its reports count.
    last_request: u64,
    state: State,
    language: Option<String>,
}

impl DictationModel {
    /// A model with no engine until [`set_available`](Self::set_available).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether an engine is configured. Without one the model stays unknown.
    pub fn set_available(&mut self, available: bool) {
        self.available = available;
    }

    /// The model is on this device, so dictation can start.
    #[must_use]
    pub fn is_installed(&self) -> bool {
        self.state == State::Installed
    }

    fn next_request(&mut self) -> u64 {
        self.last_request += 1;
        self.last_request
    }

    /// Ask the engine where the model stands. Not while it downloads: the download reports that.
    pub fn check(&mut self) -> Vec<Effect> {
        if !self.available || matches!(self.state, State::Downloading { .. }) {
            return Vec::new();
        }
        let request = self.next_request();
        vec![Effect::CheckDictationModel { request }]
    }

    /// Download the model: only when it is missing or the last attempt failed.
    pub fn install(&mut self) -> Vec<Effect> {
        if !self.available || !matches!(self.state, State::NotInstalled | State::Failed { .. }) {
            return Vec::new();
        }
        let request = self.next_request();
        self.state = State::Downloading { percent: None };
        vec![Effect::InstallDictationModel { request }]
    }

    /// Apply an engine report. Returns whether anything changed; a report for an older request
    /// changes nothing.
    pub fn update(&mut self, event: ModelEvent) -> bool {
        if event.request() != self.last_request {
            return false;
        }
        let before = (self.state.clone(), self.language.clone());
        match event {
            ModelEvent::Status {
                availability,
                language,
                ..
            } => {
                self.state = match availability {
                    ModelAvailability::NotInstalled => State::NotInstalled,
                    ModelAvailability::Installed => State::Installed,
                    ModelAvailability::Unsupported => State::Unsupported,
                };
                if language.is_some() {
                    self.language = language;
                }
            }
            ModelEvent::Progress { percent, .. } => {
                if let State::Downloading { percent: shown } = &mut self.state {
                    *shown = percent;
                }
            }
            ModelEvent::Failed { message, .. } => {
                self.state = State::Failed { message };
            }
        }
        before != (self.state.clone(), self.language.clone())
    }

    /// The model as a UI draws it.
    #[must_use]
    pub fn view(&self) -> DictationModelView {
        let (status, percent, error) = match &self.state {
            State::Unknown => (DictationModelStatus::Unknown, None, None),
            State::NotInstalled => (DictationModelStatus::NotInstalled, None, None),
            State::Downloading { percent } => (DictationModelStatus::Downloading, *percent, None),
            State::Installed => (DictationModelStatus::Installed, None, None),
            State::Unsupported => (DictationModelStatus::Unsupported, None, None),
            State::Failed { message } => {
                (DictationModelStatus::Failed, None, Some(message.clone()))
            }
        };
        DictationModelView {
            status,
            percent,
            language: self.language.clone(),
            error,
            can_install: self.available
                && matches!(
                    status,
                    DictationModelStatus::NotInstalled | DictationModelStatus::Failed
                ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> DictationModel {
        let mut m = DictationModel::new();
        m.set_available(true);
        m
    }

    fn status(request: u64, availability: ModelAvailability) -> ModelEvent {
        ModelEvent::Status {
            request,
            availability,
            language: Some("English (United States)".to_owned()),
        }
    }

    #[test]
    fn a_check_reports_where_the_model_stands() {
        let mut m = model();
        assert_eq!(m.view().status, DictationModelStatus::Unknown);
        assert_eq!(m.check(), [Effect::CheckDictationModel { request: 1 }]);
        assert!(m.update(status(1, ModelAvailability::NotInstalled)));
        let v = m.view();
        assert_eq!(v.status, DictationModelStatus::NotInstalled);
        assert_eq!(v.language.as_deref(), Some("English (United States)"));
        assert!(v.can_install);
        assert!(!m.is_installed());
    }

    #[test]
    fn an_install_downloads_with_progress_then_installs() {
        let mut m = model();
        m.check();
        m.update(status(1, ModelAvailability::NotInstalled));
        assert_eq!(m.install(), [Effect::InstallDictationModel { request: 2 }]);
        let v = m.view();
        assert_eq!(v.status, DictationModelStatus::Downloading);
        assert_eq!(v.percent, None);
        assert!(!v.can_install);
        assert!(m.update(ModelEvent::Progress {
            request: 2,
            percent: Some(40)
        }));
        assert_eq!(m.view().percent, Some(40));
        // A second press while it downloads does nothing, and nor does a check.
        assert!(m.install().is_empty());
        assert!(m.check().is_empty());
        assert!(m.update(status(2, ModelAvailability::Installed)));
        assert!(m.is_installed());
        assert!(!m.view().can_install);
    }

    #[test]
    fn a_failed_download_can_be_retried() {
        let mut m = model();
        m.check();
        m.update(status(1, ModelAvailability::NotInstalled));
        m.install();
        m.update(ModelEvent::Failed {
            request: 2,
            message: "The network connection was lost.".to_owned(),
        });
        let v = m.view();
        assert_eq!(v.status, DictationModelStatus::Failed);
        assert_eq!(v.error.as_deref(), Some("The network connection was lost."));
        assert!(v.can_install);
        assert_eq!(m.install(), [Effect::InstallDictationModel { request: 3 }]);
    }

    #[test]
    fn a_report_for_an_older_request_is_stale() {
        let mut m = model();
        m.check();
        m.update(status(1, ModelAvailability::NotInstalled));
        m.check();
        m.install();
        // The check (request 2) answers after the download (request 3) began.
        assert!(!m.update(status(2, ModelAvailability::NotInstalled)));
        assert_eq!(m.view().status, DictationModelStatus::Downloading);
    }

    #[test]
    fn without_an_engine_nothing_is_asked() {
        let mut m = DictationModel::new();
        assert!(m.check().is_empty());
        assert!(m.install().is_empty());
        assert!(!m.view().can_install);
    }

    #[test]
    fn install_needs_a_missing_model() {
        let mut m = model();
        assert!(m.install().is_empty(), "not known yet");
        m.check();
        m.update(status(1, ModelAvailability::Installed));
        assert!(m.install().is_empty(), "already installed");
        m.check();
        m.update(status(2, ModelAvailability::Unsupported));
        assert_eq!(m.view().status, DictationModelStatus::Unsupported);
        assert!(m.install().is_empty(), "no model for the language");
    }

    #[test]
    fn progress_is_clamped_and_rounded() {
        assert_eq!(percent(0.404), Some(40));
        assert_eq!(percent(1.7), Some(100));
        assert_eq!(percent(-0.2), Some(0));
        assert_eq!(percent(f64::NAN), None);
    }
}
