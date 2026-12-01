//! Dictation into the chat composer: speak instead of type.
//!
//! The model is engine-neutral. A [`DictationEngine`] (SpeechAnalyzer in the Apple apps, later
//! perhaps one backed by the daemon) is told to start, stop or cancel one numbered *session* and
//! reports back through the [`DictationSink`] it was handed: a running `partial` transcript, then
//! `finished` or `failed`. The sink turns each report into an [`Event`], which the app routes to
//! the composer.
//!
//! [`DictationScreen`] is the plain state machine behind it (idle, listening, stopping). It lives
//! inside the [`ComposerScreen`](crate::composer::ComposerScreen), which hands it the composer's
//! `can_edit` and inserts the finished transcript into the draft through its ordinary draft
//! change, so validation and the send button follow. Events for a session that is no longer the
//! current one are ignored. Transcript text is never logged.

use std::fmt;

use tokio::sync::mpsc::UnboundedSender;

use crate::app;
use crate::dictation_model::{DictationModelStatus, DictationModelView, ModelSink};
use crate::effect::Effect;

/// Performs dictation for the app. Implemented by a platform (Swift over UniFFI) or the daemon.
///
/// Every call must return quickly: the engine does its work on its own threads and reports
/// through the [`DictationSink`] it was given in [`start`](Self::start). Sessions are numbered
/// from 1 and only one is live at a time.
pub trait DictationEngine: Send + Sync + 'static {
    /// Begin listening for `session`. Report with `sink`.
    fn start(&self, session: u64, sink: DictationSink);
    /// Stop listening and finish: the engine must still deliver the final transcript with
    /// [`DictationSink::finished`] (or [`DictationSink::failed`]).
    fn stop(&self, session: u64);
    /// Discard `session`: the engine delivers nothing more for it.
    fn cancel(&self, session: u64);
    /// Say where the speech model stands, once, with [`ModelSink::status`] (or
    /// [`ModelSink::failed`]). See [`crate::dictation_model`].
    fn check_model(&self, sink: ModelSink);
    /// Download and install the speech model: report [`ModelSink::progress`] while it runs, then
    /// [`ModelSink::status`] with `Installed`, or [`ModelSink::failed`].
    fn install_model(&self, sink: ModelSink);
}

/// How an engine reports back for one session. Cheap to clone; usable from any thread.
#[derive(Clone)]
pub struct DictationSink {
    session: u64,
    events: UnboundedSender<app::Event>,
}

// Not derived: a sink is a channel, which has nothing worth printing.
impl fmt::Debug for DictationSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DictationSink")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl DictationSink {
    /// A sink for `session` that sends into `events`. The driver builds these; tests do too.
    #[must_use]
    pub const fn new(session: u64, events: UnboundedSender<app::Event>) -> Self {
        Self { session, events }
    }

    /// The session this sink reports for.
    #[must_use]
    pub const fn session(&self) -> u64 {
        self.session
    }

    fn send(&self, event: Event) {
        // Gone only once the UI dropped the app; nothing to do then.
        let _ = self.events.send(app::Event::Dictation(event));
    }

    /// The whole session's transcript so far, including the not-yet-final tail. Each call
    /// replaces the previous one.
    pub fn partial(&self, text: String) {
        self.send(Event::Partial {
            session: self.session,
            text,
        });
    }

    /// The final transcript: the session is over.
    pub fn finished(&self, text: String) {
        self.send(Event::Finished {
            session: self.session,
            text,
        });
    }

    /// The session is over with an error: permission denied, a model failed to download, no
    /// audio. `message` is shown to the user.
    pub fn failed(&self, message: String) {
        self.send(Event::Failed {
            session: self.session,
            message,
        });
    }
}

/// What an engine reports. Events for a session that is not the current one are ignored.
#[derive(Clone, PartialEq, Eq)]
pub enum Event {
    /// The transcript so far.
    Partial { session: u64, text: String },
    /// The final transcript.
    Finished { session: u64, text: String },
    /// The session failed.
    Failed { session: u64, message: String },
}

// Not derived: transcripts are the user's speech and must never reach a log.
impl fmt::Debug for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Partial { session, text } => f
                .debug_struct("Partial")
                .field("session", session)
                .field("chars", &text.chars().count())
                .finish(),
            Self::Finished { session, text } => f
                .debug_struct("Finished")
                .field("session", session)
                .field("chars", &text.chars().count())
                .finish(),
            Self::Failed { session, .. } => f
                .debug_struct("Failed")
                .field("session", session)
                .finish_non_exhaustive(),
        }
    }
}

impl Event {
    /// The session this report is for.
    pub(crate) const fn session(&self) -> u64 {
        match self {
            Self::Partial { session, .. }
            | Self::Finished { session, .. }
            | Self::Failed { session, .. } => *session,
        }
    }
}

/// Where a dictation is, for the control to draw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DictationPhase {
    /// Not dictating.
    #[default]
    Idle,
    /// Listening: the partial transcript is live.
    Listening,
    /// Stop was asked; waiting for the engine's final transcript.
    Stopping,
}

/// The dictation control, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DictationView {
    /// An engine is configured. The UI hides the control when it is not.
    pub available: bool,
    /// Idle, listening or waiting for the final transcript.
    pub phase: DictationPhase,
    /// The transcript so far while listening or stopping; empty otherwise.
    pub partial: String,
    /// Starting is allowed now.
    pub can_start: bool,
    /// Why it is not, when it is not allowed because of something the user can fix.
    pub start_disabled_reason: Option<String>,
    /// Stopping (and inserting the transcript) is allowed.
    pub can_stop: bool,
    /// Cancelling (inserting nothing) is allowed.
    pub can_cancel: bool,
    /// The last session's failure, until the next start.
    pub error: Option<String>,
    /// The engine's speech model: a session starts only once it is installed.
    pub model: DictationModelView,
    /// The model is missing, failed to download or has no language here: the mic opens
    /// Settings › Dictation instead of starting (`StartDictation` and `ToggleDictation` do that).
    pub needs_model: bool,
    /// What the mic says while it cannot dictate because of the model: why, and where it leads.
    pub model_hint: Option<String>,
}

#[derive(Debug, Default)]
enum State {
    #[default]
    Idle,
    Listening {
        session: u64,
        partial: String,
    },
    Stopping {
        session: u64,
        partial: String,
    },
}

/// The dictation state machine. Methods return the [`Effect`]s to perform; the driver hands them
/// to the [`DictationEngine`].
#[derive(Debug, Default)]
pub struct DictationScreen {
    available: bool,
    /// The last session number handed out; sessions start at 1.
    last_session: u64,
    state: State,
    error: Option<String>,
    /// The speech model, as the app's [`DictationModel`](crate::dictation_model::DictationModel)
    /// last reported it.
    model: DictationModelView,
}

impl DictationScreen {
    /// Dictation, with no engine until [`set_available`](Self::set_available).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether an engine is configured.
    pub fn set_available(&mut self, available: bool) {
        self.available = available;
    }

    /// Where the speech model stands: the app passes it on whenever it changes.
    pub fn set_model(&mut self, model: DictationModelView) {
        self.model = model;
    }

    fn model_installed(&self) -> bool {
        self.model.status == DictationModelStatus::Installed
    }

    /// The mic should lead to Settings › Dictation rather than start: an engine is there, nothing
    /// is being dictated, and the model is missing, failed or unsupported.
    #[must_use]
    pub fn needs_model(&self) -> bool {
        self.available
            && matches!(self.state, State::Idle)
            && matches!(
                self.model.status,
                DictationModelStatus::NotInstalled
                    | DictationModelStatus::Failed
                    | DictationModelStatus::Unsupported
            )
    }

    fn model_hint(&self) -> Option<String> {
        if !self.available || !matches!(self.state, State::Idle) {
            return None;
        }
        let hint = match self.model.status {
            DictationModelStatus::NotInstalled => {
                "Dictation needs a one-time download. Open Settings".to_owned()
            }
            DictationModelStatus::Failed => {
                "The speech model didn't download. Open Settings".to_owned()
            }
            DictationModelStatus::Unsupported => {
                "Dictation isn't available for this language. Open Settings".to_owned()
            }
            DictationModelStatus::Downloading => self.model.percent.map_or_else(
                || "Downloading the speech model…".to_owned(),
                |p| format!("Downloading the speech model… {p}%"),
            ),
            DictationModelStatus::Unknown | DictationModelStatus::Installed => return None,
        };
        Some(hint)
    }

    /// The session being listened to or finished, if any.
    pub(crate) const fn current_session(&self) -> Option<u64> {
        self.session()
    }

    const fn session(&self) -> Option<u64> {
        match self.state {
            State::Idle => None,
            State::Listening { session, .. } | State::Stopping { session, .. } => Some(session),
        }
    }

    /// Start a session: only from idle, with an engine whose model is installed, and when the
    /// composer `can_edit`.
    pub fn start(&mut self, can_edit: bool) -> Vec<Effect> {
        if !self.available
            || !self.model_installed()
            || !can_edit
            || !matches!(self.state, State::Idle)
        {
            return Vec::new();
        }
        self.last_session += 1;
        self.error = None;
        let session = self.last_session;
        self.state = State::Listening {
            session,
            partial: String::new(),
        };
        vec![Effect::StartDictation { session }]
    }

    /// Stop listening and wait for the final transcript.
    pub fn stop(&mut self) -> Vec<Effect> {
        match std::mem::take(&mut self.state) {
            State::Listening { session, partial } => {
                self.state = State::Stopping { session, partial };
                vec![Effect::StopDictation { session }]
            }
            other => {
                self.state = other;
                Vec::new()
            }
        }
    }

    /// Discard the session, inserting nothing.
    pub fn cancel(&mut self) -> Vec<Effect> {
        match self.session() {
            Some(session) => {
                self.state = State::Idle;
                vec![Effect::CancelDictation { session }]
            }
            None => Vec::new(),
        }
    }

    /// The keyboard shortcut: start when idle, stop when listening, nothing while stopping.
    pub fn toggle(&mut self, can_edit: bool) -> Vec<Effect> {
        match self.state {
            State::Idle => self.start(can_edit),
            State::Listening { .. } => self.stop(),
            State::Stopping { .. } => Vec::new(),
        }
    }

    /// Apply an engine report. Returns the transcript to insert into the draft: trimmed, and only
    /// when the session finished with something said.
    pub fn update(&mut self, event: Event) -> Option<String> {
        let (Event::Partial { session, .. }
        | Event::Finished { session, .. }
        | Event::Failed { session, .. }) = &event;
        if self.session() != Some(*session) {
            return None;
        }
        match event {
            Event::Partial { text, .. } => {
                match &mut self.state {
                    State::Listening { partial, .. } | State::Stopping { partial, .. } => {
                        *partial = text;
                    }
                    State::Idle => {}
                }
                None
            }
            Event::Finished { text, .. } => {
                self.state = State::Idle;
                let text = text.trim();
                (!text.is_empty()).then(|| text.to_owned())
            }
            Event::Failed { message, .. } => {
                self.state = State::Idle;
                self.error = Some(message);
                None
            }
        }
    }

    /// The control as a UI draws it. `can_edit` is the composer's; `offline_reason` says why not.
    #[must_use]
    pub fn view(&self, can_edit: bool, reason: Option<&str>) -> DictationView {
        let (phase, partial) = match &self.state {
            State::Idle => (DictationPhase::Idle, String::new()),
            State::Listening { partial, .. } => (DictationPhase::Listening, partial.clone()),
            State::Stopping { partial, .. } => (DictationPhase::Stopping, partial.clone()),
        };
        let idle = phase == DictationPhase::Idle;
        DictationView {
            available: self.available,
            phase,
            partial,
            can_start: self.available && self.model_installed() && idle && can_edit,
            start_disabled_reason: (self.available && idle && !can_edit)
                .then(|| reason.map(str::to_owned))
                .flatten(),
            can_stop: phase == DictationPhase::Listening,
            can_cancel: !idle,
            error: self.error.clone(),
            model: self.model.clone(),
            needs_model: self.needs_model(),
            model_hint: self.model_hint(),
        }
    }
}

/// Join a transcript onto a draft: one space between them unless the draft is empty or already
/// ends in whitespace.
#[must_use]
pub fn insert_into(draft: &str, transcript: &str) -> String {
    let separator = if draft.is_empty() || draft.ends_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    format!("{draft}{separator}{transcript}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> DictationScreen {
        let mut screen = DictationScreen::new();
        screen.set_available(true);
        screen.set_model(DictationModelView {
            status: DictationModelStatus::Installed,
            ..DictationModelView::default()
        });
        screen
    }

    #[test]
    fn start_needs_the_model_installed() {
        let mut s = screen();
        s.set_model(DictationModelView {
            status: DictationModelStatus::NotInstalled,
            can_install: true,
            ..DictationModelView::default()
        });
        assert!(s.start(true).is_empty());
        assert!(s.toggle(true).is_empty());
        let v = s.view(true, None);
        assert!(!v.can_start);
        assert_eq!(v.model.status, DictationModelStatus::NotInstalled);
        assert!(v.needs_model);
        assert_eq!(
            v.model_hint.as_deref(),
            Some("Dictation needs a one-time download. Open Settings")
        );
    }

    #[test]
    fn a_download_disables_the_mic_and_shows_its_progress() {
        let mut s = screen();
        s.set_model(DictationModelView {
            status: DictationModelStatus::Downloading,
            percent: Some(40),
            ..DictationModelView::default()
        });
        let v = s.view(true, None);
        assert!(!v.can_start && !v.needs_model);
        assert_eq!(
            v.model_hint.as_deref(),
            Some("Downloading the speech model… 40%")
        );
    }

    #[test]
    fn an_installed_model_needs_nothing() {
        let v = screen().view(true, None);
        assert!(v.can_start && !v.needs_model && v.model_hint.is_none());
    }

    fn finished(session: u64, text: &str) -> Event {
        Event::Finished {
            session,
            text: text.to_owned(),
        }
    }

    #[test]
    fn a_session_runs_start_partial_stop_finished() {
        let mut s = screen();
        assert_eq!(s.start(true), [Effect::StartDictation { session: 1 }]);
        assert_eq!(s.view(true, None).phase, DictationPhase::Listening);
        assert_eq!(
            s.update(Event::Partial {
                session: 1,
                text: "hello wor".to_owned()
            }),
            None
        );
        assert_eq!(s.view(true, None).partial, "hello wor");
        assert_eq!(s.stop(), [Effect::StopDictation { session: 1 }]);
        let v = s.view(true, None);
        assert_eq!(v.phase, DictationPhase::Stopping);
        assert!(!v.can_stop && v.can_cancel && !v.can_start);
        assert_eq!(
            s.update(finished(1, "  hello world \n")),
            Some("hello world".to_owned())
        );
        assert_eq!(s.view(true, None).phase, DictationPhase::Idle);
        assert_eq!(s.start(true), [Effect::StartDictation { session: 2 }]);
    }

    #[test]
    fn an_empty_transcript_inserts_nothing() {
        let mut s = screen();
        s.start(true);
        assert_eq!(s.update(finished(1, "  \n")), None);
        assert_eq!(s.view(true, None).phase, DictationPhase::Idle);
    }

    #[test]
    fn cancel_discards_and_a_late_result_is_stale() {
        let mut s = screen();
        s.start(true);
        assert_eq!(s.cancel(), [Effect::CancelDictation { session: 1 }]);
        assert_eq!(s.cancel(), []);
        assert_eq!(s.update(finished(1, "late")), None);
        s.start(true);
        s.stop();
        assert_eq!(s.cancel(), [Effect::CancelDictation { session: 2 }]);
    }

    #[test]
    fn events_for_other_sessions_are_ignored() {
        let mut s = screen();
        s.start(true);
        s.cancel();
        s.start(true);
        assert_eq!(s.update(finished(1, "old")), None);
        assert_eq!(s.view(true, None).phase, DictationPhase::Listening);
        s.update(Event::Failed {
            session: 1,
            message: "old".to_owned(),
        });
        assert_eq!(s.view(true, None).error, None);
        assert_eq!(s.update(finished(9, "future")), None);
        assert_eq!(s.update(finished(2, "now")), Some("now".to_owned()));
    }

    #[test]
    fn a_failure_is_sticky_until_the_next_start() {
        let mut s = screen();
        s.start(true);
        s.update(Event::Failed {
            session: 1,
            message: "Microphone access is off".to_owned(),
        });
        let v = s.view(true, None);
        assert_eq!(v.phase, DictationPhase::Idle);
        assert_eq!(v.error.as_deref(), Some("Microphone access is off"));
        s.start(true);
        assert_eq!(s.view(true, None).error, None);
    }

    #[test]
    fn start_needs_an_engine_an_idle_screen_and_an_editable_composer() {
        let mut s = DictationScreen::new();
        assert_eq!(s.start(true), [], "no engine");
        assert!(!s.view(true, None).available);
        s.set_available(true);
        assert_eq!(s.start(false), [], "composer cannot edit");
        let v = s.view(false, Some("Offline"));
        assert!(!v.can_start);
        assert_eq!(v.start_disabled_reason.as_deref(), Some("Offline"));
        s.start(true);
        assert_eq!(s.start(true), [], "already listening");
        assert_eq!(s.view(true, None).start_disabled_reason, None);
    }

    #[test]
    fn toggle_starts_stops_then_waits() {
        let mut s = screen();
        assert_eq!(s.toggle(true), [Effect::StartDictation { session: 1 }]);
        assert_eq!(s.toggle(true), [Effect::StopDictation { session: 1 }]);
        assert_eq!(s.toggle(true), []);
        assert_eq!(s.view(true, None).phase, DictationPhase::Stopping);
    }

    #[test]
    fn a_transcript_joins_the_draft_with_one_space() {
        assert_eq!(insert_into("", "hi"), "hi");
        assert_eq!(insert_into("fix", "the bug"), "fix the bug");
        assert_eq!(insert_into("fix ", "the bug"), "fix the bug");
        assert_eq!(insert_into("fix\n", "the bug"), "fix\nthe bug");
    }

    #[test]
    fn the_sink_sends_events_for_its_session_and_never_prints_text() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink = DictationSink::new(3, tx);
        sink.partial("secret words".to_owned());
        sink.finished("secret words".to_owned());
        sink.failed("nope".to_owned());
        let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(
            events,
            [
                app::Event::Dictation(Event::Partial {
                    session: 3,
                    text: "secret words".to_owned()
                }),
                app::Event::Dictation(finished(3, "secret words")),
                app::Event::Dictation(Event::Failed {
                    session: 3,
                    message: "nope".to_owned()
                }),
            ]
        );
        assert!(!format!("{events:?}").contains("secret"));
    }
}
