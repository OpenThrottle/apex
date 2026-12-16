//! Screen recordings (plan 01a27bad): record the selected streamed tab, and attach the file to
//! the composer when it stops.
//!
//! The toolbar's Record button ([`BrowserPaneInput::ToggleRecording`]) asks otd to start
//! (`browser.tabs.recordStart`); otd takes the tab's screencast frames at the frame rate Settings
//! › Browser sets, drawing key presses and clicks into them when that is on. While it records, a
//! row under the toolbar shows a red dot, the time since it started (the UI counts from
//! [`BrowserRecorderView::started_at_ms`]) and Stop. Stop, or the length cap
//! ([`BrowserPaneInput::RecordingLimitReached`]), asks otd to save it
//! (`browser.tabs.recordStop`), and the saved file's path goes to the composer of the thread as
//! an `@` mention ([`BrowserPaneCommand::AttachRecording`]): the composer takes images only, so a
//! recording goes in the way an `@` folder mention does.
//!
//! Only a streamed tab records: a native tab's page is drawn by the app's own webview, which has
//! no frames to take. Switching tabs, the stream ending or the pane hiding stops the recording,
//! which is still saved and attached; so is one the thread's pane moved away from.

use ot_client::domain::{BrowserTabId, ChatId};
use ot_client::{BrowserRecording, BrowserRecordingStarted};

use super::{BrowserEngine, BrowserPaneCommand, BrowserPaneModel};

/// The Record button's label.
pub const RECORD_LABEL: &str = "Record this tab";
/// Its label when the selected tab is drawn by the app's own webview.
pub const RECORD_NATIVE_LABEL: &str =
    "Recording needs the tab streamed from the profile: use Open in signed-in profile";

/// A recording of a tab, from the moment it is asked for until it is saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Recording {
    tab_id: BrowserTabId,
    /// The thread whose composer the file goes to.
    chat_id: ChatId,
    phase: Phase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// `recordStart` was sent; `stop` once the tab went before it answered.
    Starting { stop: bool },
    /// Recording since `at` (Unix milliseconds), for at most `started.max_seconds`.
    On {
        started: BrowserRecordingStarted,
        at: i64,
    },
    /// `recordStop` was sent.
    Saving,
}

/// The row under the toolbar while a tab is recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserRecorderView {
    /// Frames are being taken: the dot shows and the time counts.
    pub on: bool,
    /// When it started, in Unix milliseconds: the UI shows the time since, with
    /// [`elapsed_label`], and sends [`BrowserPaneInput::RecordingLimitReached`] at
    /// `max_seconds`.
    pub started_at_ms: Option<i64>,
    pub max_seconds: u32,
    /// "Recording", "Starting the recording…", "Saving the recording…".
    pub status: String,
    /// "10 fps · keys and clicks shown".
    pub detail: Option<String>,
    /// "Stop", while it can be stopped.
    pub stop_label: Option<String>,
}

/// `0:07`, `1:30`: a recording's length so far, from `elapsed_ms`.
#[must_use]
pub fn elapsed_label(elapsed_ms: i64) -> String {
    let seconds = elapsed_ms.max(0) / 1_000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

impl BrowserPaneModel {
    /// The selected tab can be recorded now: it is streamed and its stream is attached.
    pub(super) fn can_record(&self) -> bool {
        self.recording.is_none()
            && self.selected().is_some_and(|tab| {
                self.engine(tab) == BrowserEngine::Streamed
                    && self
                        .stream
                        .is_some_and(|stream| stream.tab_id == tab.id && stream.viewer.is_some())
            })
    }

    /// Record: start a recording of the selected tab, or stop the one going.
    pub(super) fn toggle_recording(&mut self) -> Vec<BrowserPaneCommand> {
        if self.recording.is_some() {
            return self.stop_recording();
        }
        if !self.can_record() {
            return Vec::new();
        }
        let (Some(tab_id), Some(chat_id)) = (self.selected_id(), self.chat_id) else {
            return Vec::new();
        };
        self.recording = Some(Recording {
            tab_id,
            chat_id,
            phase: Phase::Starting { stop: false },
        });
        vec![BrowserPaneCommand::RecordStart { tab_id }]
    }

    /// Stop the recording going; one starting stops once it has.
    pub(super) fn stop_recording(&mut self) -> Vec<BrowserPaneCommand> {
        let Some(recording) = self.recording.as_mut() else {
            return Vec::new();
        };
        match recording.phase {
            Phase::Starting { .. } => {
                recording.phase = Phase::Starting { stop: true };
                Vec::new()
            }
            Phase::On { .. } => {
                recording.phase = Phase::Saving;
                vec![BrowserPaneCommand::RecordStop {
                    tab_id: recording.tab_id,
                }]
            }
            Phase::Saving => Vec::new(),
        }
    }

    /// Stop the recording when what it records is gone: another tab, no stream, no pane.
    pub(super) fn check_recording(&mut self) -> Vec<BrowserPaneCommand> {
        let Some(recording) = &self.recording else {
            return Vec::new();
        };
        let still = self.visible()
            && self.selected_id() == Some(recording.tab_id)
            && self
                .stream
                .is_some_and(|stream| stream.tab_id == recording.tab_id);
        if still {
            Vec::new()
        } else {
            self.stop_recording()
        }
    }

    /// otd answered `recordStart`, at `at` (Unix milliseconds).
    pub(super) fn record_started(
        &mut self,
        tab_id: BrowserTabId,
        at: i64,
        answer: Result<BrowserRecordingStarted, String>,
    ) -> Vec<BrowserPaneCommand> {
        let Some(recording) = self
            .recording
            .as_mut()
            .filter(|recording| recording.tab_id == tab_id)
        else {
            return Vec::new();
        };
        let Phase::Starting { stop } = recording.phase else {
            return Vec::new();
        };
        match answer {
            Ok(started) => {
                recording.phase = Phase::On { started, at };
                if stop {
                    return self.stop_recording();
                }
                Vec::new()
            }
            Err(message) => {
                self.recording = None;
                self.error = Some(format!("The recording could not start: {message}"));
                Vec::new()
            }
        }
    }

    /// otd answered `recordStop`: the file goes to the composer.
    pub(super) fn record_stopped(
        &mut self,
        tab_id: BrowserTabId,
        answer: Result<BrowserRecording, String>,
    ) -> Vec<BrowserPaneCommand> {
        let Some(recording) = self
            .recording
            .take_if(|recording| recording.tab_id == tab_id && recording.phase == Phase::Saving)
        else {
            return Vec::new();
        };
        match answer {
            Ok(saved) => vec![BrowserPaneCommand::AttachRecording {
                chat_id: recording.chat_id,
                path: saved.path,
            }],
            Err(message) => {
                self.error = Some(format!("The recording could not be saved: {message}"));
                Vec::new()
            }
        }
    }

    pub(super) fn recorder_view(&self) -> Option<BrowserRecorderView> {
        let recording = self.recording.as_ref()?;
        Some(match recording.phase {
            Phase::Starting { .. } => BrowserRecorderView {
                on: false,
                started_at_ms: None,
                max_seconds: 0,
                status: "Starting the recording\u{2026}".to_owned(),
                detail: None,
                stop_label: None,
            },
            Phase::On { started, at } => BrowserRecorderView {
                on: true,
                started_at_ms: Some(at),
                max_seconds: started.max_seconds,
                status: "Recording".to_owned(),
                detail: Some(format!(
                    "{} fps \u{b7} {}",
                    started.fps,
                    if started.show_input {
                        "keys and clicks shown"
                    } else {
                        "keys and clicks hidden"
                    }
                )),
                stop_label: Some("Stop".to_owned()),
            },
            Phase::Saving => BrowserRecorderView {
                on: false,
                started_at_ms: None,
                max_seconds: 0,
                status: "Saving the recording\u{2026}".to_owned(),
                detail: None,
                stop_label: None,
            },
        })
    }
}
