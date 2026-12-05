//! The embedding model's download: where the model stands (`model.status`), starting a fetch
//! (`model.fetch`), following its progress (`model.subscribeFetch`) and cancelling it
//! (`model.fetchCancel`).
//!
//! Search is full-text only until the model is on disk. [`ModelFetch`] is the one state machine
//! behind every place the apps say so: the ⌘K palette's and the Search screen's keyword-only
//! notice, and Settings › General › Search. Each draws the same [`ModelDownloadView`]. The download
//! is a job inside `otd`, so a quit app loses nothing: on the next connection `model.status` says it
//! is still running and the stream is followed again. When it ends, `otd` backfills the vectors
//! itself; the app only re-reads the status (so "Not installed" becomes "Installed") and asks the
//! search screens to run their query again.

use ot_client::{
    ModelFetchEvent, ModelFetchOutcome, ModelFetchProgress, ModelFetchStart, ModelFetchState,
    ModelStatus,
};

use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;

/// The download's size, for the offer before the daemon has said (the model's files add up to
/// this much).
pub const SIZE_LABEL: &str = "138 MB";

/// How many times a dropped stream is picked up again before the app stops following.
const REATTACH: u8 = 5;

/// What can happen to the download.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// `model.status` answered (also after a cancel).
    StatusLoaded(ModelStatus),
    /// `model.fetch` answered.
    Started(ModelFetchStart),
    /// `model.fetch` failed; `None` when the daemon is unreachable (the connection says so).
    StartFailed(Option<String>),
    /// An event of the followed fetch.
    Stream(ModelFetchEvent),
    /// The event stream ended.
    StreamEnded,
    /// The event stream could not be opened; `None` when the daemon is unreachable.
    StreamFailed(Option<String>),
}

/// Where the model stands, for a UI to draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelDownloadState {
    /// Not asked yet, or the daemon is unreachable.
    Unknown,
    /// On disk: search is hybrid.
    Present,
    /// Not on disk: search is full-text only, and a download fixes it.
    Missing,
    /// A download is queued or running.
    Downloading,
    /// The last download failed.
    Failed,
}

/// The model and its download, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelDownloadView {
    pub state: ModelDownloadState,
    /// The row's title: "Search model".
    pub title: String,
    /// Where it stands, in a few words: "Installed · 138.4 MB", "Downloading 42%".
    pub status_label: String,
    pub status_tone: Tone,
    /// One sentence under the status: what it means, how far along, or why it failed.
    pub detail: Option<String>,
    /// While downloading, how far in whole percent; `None` when it is not known (draw a spinner).
    pub percent: Option<u8>,
    /// The download button's label: "Download model (138 MB)" or "Retry".
    pub download_label: String,
    /// A download can be started now.
    pub can_download: bool,
    /// Why not, when the download is missing or failed and cannot start (offline).
    pub download_disabled_reason: Option<String>,
    /// A running download can be cancelled.
    pub can_cancel: bool,
    /// The keyword-only notices offer the download: the model is missing, or its download is
    /// running or has failed. False once it is installed, so a notice about a model that is merely
    /// loading shows no button.
    pub offer: bool,
}

/// The embedding model's download state machine. Methods return the [`Effect`]s to perform.
#[derive(Debug, Default)]
pub struct ModelFetch {
    status: Option<ModelStatus>,
    progress: Option<ModelFetchProgress>,
    /// Why the last attempt failed.
    error: Option<String>,
    /// `model.fetch` is on its way.
    starting: bool,
    /// A `subscribeFetch` stream is open.
    following: bool,
    /// How many times the stream was picked up again since it last made progress.
    reattach: u8,
    /// The daemon says a fetch is running but the stream could not be kept: stop showing it.
    lost: bool,
    /// The model became present since [`take_installed`](Self::take_installed) last asked.
    installed: bool,
}

impl ModelFetch {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Read `model.status` again, after (re)connecting or opening a screen that shows it. A
    /// stream the old connection held is gone, so the next status follows the fetch afresh.
    pub fn reload(&mut self) -> Vec<Effect> {
        self.following = false;
        self.lost = false;
        self.reattach = 0;
        vec![Effect::LoadModelStatus]
    }

    /// The model is on disk.
    #[must_use]
    pub fn is_present(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.present)
    }

    /// Whether the model became present since this was last asked, once. The app uses it to run
    /// the open search again, so a keyword-only notice does not outlive the model.
    pub fn take_installed(&mut self) -> bool {
        std::mem::take(&mut self.installed)
    }

    fn fetching(&self) -> bool {
        self.starting || (self.status.as_ref().is_some_and(|s| s.fetching) && !self.lost)
    }

    /// Download the model. Only when it is missing and nothing is running.
    pub fn download(&mut self) -> Vec<Effect> {
        if self.is_present() || self.fetching() {
            return Vec::new();
        }
        self.starting = true;
        self.lost = false;
        self.error = None;
        self.reattach = 0;
        vec![Effect::StartModelFetch]
    }

    /// Stop a running download. Partial files are kept: the next download resumes.
    pub fn cancel(&mut self) -> Vec<Effect> {
        if self.status.as_ref().is_some_and(|s| s.fetching) {
            vec![Effect::CancelModelFetch]
        } else {
            Vec::new()
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::StatusLoaded(status) => self.apply(status, false),
            Event::Started(start) => {
                self.starting = false;
                self.reattach = 0;
                let join = start.outcome != ModelFetchOutcome::AlreadyPresent;
                self.apply(start.status, join)
            }
            Event::StartFailed(message) => {
                self.starting = false;
                self.error = message;
                Vec::new()
            }
            Event::Stream(event) => self.stream(event),
            Event::StreamEnded => {
                self.following = false;
                if self.status.as_ref().is_some_and(|s| s.fetching) {
                    vec![Effect::LoadModelStatus]
                } else {
                    Vec::new()
                }
            }
            Event::StreamFailed(message) => {
                self.following = false;
                if self.reattach >= REATTACH {
                    self.lost = true;
                    self.error = message.or(Some("Lost track of the download".to_owned()));
                    Vec::new()
                } else {
                    vec![Effect::LoadModelStatus]
                }
            }
        }
    }

    /// Take the daemon's word for where things stand. `join` opens the stream even when the
    /// status does not say a fetch is running (a fetch just started).
    fn apply(&mut self, status: ModelStatus, join: bool) -> Vec<Effect> {
        let was_present = self.status.as_ref().map(|s| s.present);
        if status.present && was_present == Some(false) {
            self.installed = true;
        }
        self.progress = status.progress.clone().filter(|_| status.fetching);
        self.error = (!status.fetching && status.state == ModelFetchState::Failed).then(|| {
            status
                .error
                .clone()
                .unwrap_or_else(|| "The download failed".to_owned())
        });
        let wants_stream = (status.fetching || join) && !self.following;
        self.status = Some(status);
        if wants_stream && self.reattach < REATTACH {
            self.reattach += 1;
            self.following = true;
            vec![Effect::SubscribeModelFetch]
        } else {
            if wants_stream {
                self.lost = true;
                self.error = Some("Lost track of the download".to_owned());
            }
            Vec::new()
        }
    }

    fn stream(&mut self, event: ModelFetchEvent) -> Vec<Effect> {
        match event {
            ModelFetchEvent::Snapshot { status } => {
                // The daemon ends a stream whose fetch is over right after this snapshot, without
                // telling the client: only a running fetch keeps it open.
                self.following = status.fetching;
                self.apply(status, false)
            }
            ModelFetchEvent::Progress { progress } => {
                self.reattach = 0;
                self.lost = false;
                self.error = None;
                if let Some(status) = &mut self.status {
                    status.fetching = true;
                    status.state = ModelFetchState::Running;
                }
                self.progress = Some(progress);
                Vec::new()
            }
            ModelFetchEvent::Finished => {
                self.following = false;
                let total = self.progress.take().map(|p| p.total_bytes);
                if let Some(status) = &mut self.status {
                    if !status.present {
                        self.installed = true;
                    }
                    // Shown as installed at once; the status read below fills in the size.
                    status.present = true;
                    status.fetching = false;
                    status.state = ModelFetchState::Completed;
                    status.size_bytes = total.unwrap_or(status.size_bytes);
                }
                self.error = None;
                vec![Effect::LoadModelStatus]
            }
            ModelFetchEvent::Failed { message } => {
                self.end(ModelFetchState::Failed);
                self.error = Some(message);
                Vec::new()
            }
            ModelFetchEvent::Cancelled => {
                self.end(ModelFetchState::Cancelled);
                self.error = None;
                Vec::new()
            }
        }
    }

    /// The fetch is over and its stream with it: the next fetch opens a new one.
    fn end(&mut self, state: ModelFetchState) {
        self.following = false;
        self.progress = None;
        if let Some(status) = &mut self.status {
            status.fetching = false;
            status.state = state;
        }
    }

    /// The download as a UI draws it; `online` is whether the daemon is reachable.
    #[must_use]
    pub fn view(&self, online: bool) -> ModelDownloadView {
        let fetching = self.fetching();
        let present = self.is_present();
        let state = if fetching {
            ModelDownloadState::Downloading
        } else if present {
            ModelDownloadState::Present
        } else if self.error.is_some() {
            ModelDownloadState::Failed
        } else if self.status.is_none() {
            ModelDownloadState::Unknown
        } else {
            ModelDownloadState::Missing
        };
        let progress = self.progress.as_ref();
        let percent = progress
            .filter(|p| p.phase == "downloading" && p.total_bytes > 0)
            .map(ModelFetchProgress::percent);
        let (status_label, status_tone, detail) = match state {
            ModelDownloadState::Unknown => ("Checking…".to_owned(), Tone::Neutral, None),
            ModelDownloadState::Present => {
                let bytes = self.status.as_ref().map_or(0, |s| s.size_bytes);
                (
                    if bytes > 0 {
                        format!("Installed · {}", size(bytes))
                    } else {
                        "Installed".to_owned()
                    },
                    Tone::Success,
                    Some("Search matches meaning as well as keywords.".to_owned()),
                )
            }
            ModelDownloadState::Missing => (
                "Not installed".to_owned(),
                Tone::Warning,
                Some(format!(
                    "Search matches keywords only. A one-time {SIZE_LABEL} download adds meaning."
                )),
            ),
            ModelDownloadState::Downloading => {
                let label = match progress {
                    None => "Starting…".to_owned(),
                    Some(p) if p.phase == "verifying" => "Verifying…".to_owned(),
                    Some(p) if p.phase == "installing" => "Installing…".to_owned(),
                    Some(_) => percent.map_or_else(
                        || "Downloading…".to_owned(),
                        |percent| format!("Downloading {percent}%"),
                    ),
                };
                let bytes = progress
                    .filter(|p| p.phase == "downloading" && p.total_bytes > 0)
                    .map(|p| {
                        format!(
                            "{} of {}",
                            size(p.downloaded_bytes.min(p.total_bytes)),
                            size(p.total_bytes)
                        )
                    });
                (label, Tone::Active, bytes)
            }
            ModelDownloadState::Failed => (
                "Download failed".to_owned(),
                Tone::Danger,
                self.error.clone(),
            ),
        };
        let can_start = matches!(
            state,
            ModelDownloadState::Missing | ModelDownloadState::Failed
        );
        ModelDownloadView {
            state,
            title: "Search model".to_owned(),
            status_label,
            status_tone,
            detail,
            percent,
            download_label: if state == ModelDownloadState::Failed {
                "Retry".to_owned()
            } else {
                format!("Download model ({SIZE_LABEL})")
            },
            can_download: can_start && online,
            download_disabled_reason: (can_start && !online).then(|| OFFLINE_REASON.to_owned()),
            can_cancel: fetching && !self.starting && online,
            offer: matches!(
                state,
                ModelDownloadState::Missing
                    | ModelDownloadState::Downloading
                    | ModelDownloadState::Failed
            ),
        }
    }
}

/// Bytes for people, in decimal units as `ot model` shows them: `138.4 MB`.
#[allow(clippy::cast_precision_loss)]
fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(present: bool, fetching: bool, state: ModelFetchState) -> ModelStatus {
        ModelStatus {
            dir: "/models".to_owned(),
            present,
            size_bytes: if present { 138_400_000 } else { 0 },
            loaded: false,
            revision: "abc".to_owned(),
            source: "https://example.test".to_owned(),
            fetching,
            state,
            progress: None,
            error: None,
        }
    }

    fn missing() -> ModelStatus {
        status(false, false, ModelFetchState::Idle)
    }

    fn running() -> ModelStatus {
        status(false, true, ModelFetchState::Running)
    }

    fn progress(done: u64) -> ModelFetchProgress {
        ModelFetchProgress {
            phase: "downloading".to_owned(),
            file: Some("model.onnx".to_owned()),
            downloaded_bytes: done,
            total_bytes: 138_000_000,
        }
    }

    fn loaded(status: ModelStatus) -> ModelFetch {
        let mut model = ModelFetch::new();
        model.update(Event::StatusLoaded(status));
        model
    }

    #[test]
    fn a_missing_model_offers_the_download() {
        let mut model = ModelFetch::new();
        assert_eq!(model.view(true).state, ModelDownloadState::Unknown);
        assert_eq!(model.reload(), [Effect::LoadModelStatus]);
        assert!(model.update(Event::StatusLoaded(missing())).is_empty());
        let view = model.view(true);
        assert_eq!(view.state, ModelDownloadState::Missing);
        assert_eq!(view.status_label, "Not installed");
        assert_eq!(view.download_label, "Download model (138 MB)");
        assert!(view.can_download && view.offer && !view.can_cancel);
    }

    #[test]
    fn an_installed_model_shows_its_size_and_offers_nothing() {
        let model = loaded(status(true, false, ModelFetchState::Idle));
        let view = model.view(true);
        assert_eq!(view.state, ModelDownloadState::Present);
        assert_eq!(view.status_label, "Installed · 138.4 MB");
        assert_eq!(view.status_tone, Tone::Success);
        assert!(!view.can_download && !view.offer && !view.can_cancel);
    }

    #[test]
    fn a_download_starts_follows_progress_and_installs() {
        let mut model = loaded(missing());
        assert_eq!(model.download(), [Effect::StartModelFetch]);
        assert_eq!(model.view(true).status_label, "Starting…");
        assert!(model.download().is_empty(), "a second press does nothing");
        let effects = model.update(Event::Started(ModelFetchStart {
            outcome: ModelFetchOutcome::Started,
            status: status(false, true, ModelFetchState::Queued),
        }));
        assert_eq!(effects, [Effect::SubscribeModelFetch]);
        model.update(Event::Stream(ModelFetchEvent::Snapshot {
            status: status(false, true, ModelFetchState::Queued),
        }));
        model.update(Event::Stream(ModelFetchEvent::Progress {
            progress: progress(57_960_000),
        }));
        let view = model.view(true);
        assert_eq!(view.state, ModelDownloadState::Downloading);
        assert_eq!(view.percent, Some(42));
        assert_eq!(view.status_label, "Downloading 42%");
        assert_eq!(view.detail.as_deref(), Some("58.0 MB of 138.0 MB"));
        assert!(view.can_cancel && !view.can_download);
        let effects = model.update(Event::Stream(ModelFetchEvent::Finished));
        assert_eq!(effects, [Effect::LoadModelStatus]);
        assert_eq!(model.view(true).state, ModelDownloadState::Present);
        assert!(model.take_installed());
        assert!(!model.take_installed(), "only once");
        model.update(Event::StatusLoaded(status(
            true,
            false,
            ModelFetchState::Completed,
        )));
        assert_eq!(model.view(true).status_label, "Installed · 138.4 MB");
        assert!(!model.take_installed(), "the status read adds nothing new");
    }

    #[test]
    fn a_failure_shows_the_reason_and_retry_starts_again() {
        let mut model = loaded(running());
        model.update(Event::Stream(ModelFetchEvent::Failed {
            message: "checksum mismatch".to_owned(),
        }));
        let view = model.view(true);
        assert_eq!(view.state, ModelDownloadState::Failed);
        assert_eq!(view.detail.as_deref(), Some("checksum mismatch"));
        assert_eq!(view.download_label, "Retry");
        assert!(view.can_download && view.offer);
        assert_eq!(model.download(), [Effect::StartModelFetch]);
        assert_eq!(model.view(true).state, ModelDownloadState::Downloading);
    }

    #[test]
    fn a_failed_start_shows_why() {
        let mut model = loaded(missing());
        model.download();
        model.update(Event::StartFailed(Some("disk full".to_owned())));
        let view = model.view(true);
        assert_eq!(view.state, ModelDownloadState::Failed);
        assert_eq!(view.detail.as_deref(), Some("disk full"));
    }

    #[test]
    fn a_cancelled_download_is_missing_again() {
        let mut model = loaded(running());
        assert_eq!(model.cancel(), [Effect::CancelModelFetch]);
        model.update(Event::Stream(ModelFetchEvent::Cancelled));
        assert_eq!(model.view(true).state, ModelDownloadState::Missing);
        assert!(model.cancel().is_empty(), "nothing to cancel");
    }

    /// As otd runs it: the cancel's reply, read before the fetch stopped, lands after the
    /// stream said Cancelled, so the app follows again and gets a snapshot of the ended fetch.
    /// That stream is over even though nothing says it closed: the next download follows anew.
    #[test]
    fn a_download_after_a_cancel_that_raced_its_reply_is_followed() {
        let mut model = loaded(running());
        assert_eq!(model.cancel(), [Effect::CancelModelFetch]);
        model.update(Event::Stream(ModelFetchEvent::Cancelled));
        assert_eq!(
            model.update(Event::StatusLoaded(running())),
            [Effect::SubscribeModelFetch]
        );
        model.update(Event::Stream(ModelFetchEvent::Snapshot {
            status: status(false, false, ModelFetchState::Cancelled),
        }));
        assert_eq!(model.view(true).state, ModelDownloadState::Missing);
        assert_eq!(model.download(), [Effect::StartModelFetch]);
        let effects = model.update(Event::Started(ModelFetchStart {
            outcome: ModelFetchOutcome::Started,
            status: status(false, true, ModelFetchState::Queued),
        }));
        assert_eq!(effects, [Effect::SubscribeModelFetch]);
    }

    #[test]
    fn a_download_already_running_is_followed_after_a_reconnect() {
        let mut model = loaded(missing());
        model.reload();
        let mut running = running();
        running.progress = Some(progress(13_800_000));
        assert_eq!(
            model.update(Event::StatusLoaded(running)),
            [Effect::SubscribeModelFetch]
        );
        assert_eq!(model.view(true).percent, Some(10));
    }

    #[test]
    fn a_dropped_stream_is_picked_up_again_a_few_times_then_given_up() {
        let mut model = loaded(running());
        // loaded() subscribed once.
        for _ in 1..REATTACH {
            assert_eq!(model.update(Event::StreamEnded), [Effect::LoadModelStatus]);
            assert_eq!(
                model.update(Event::StatusLoaded(running())),
                [Effect::SubscribeModelFetch]
            );
        }
        assert_eq!(model.update(Event::StreamEnded), [Effect::LoadModelStatus]);
        assert!(model.update(Event::StatusLoaded(running())).is_empty());
        let view = model.view(true);
        assert_eq!(view.state, ModelDownloadState::Failed);
        assert_eq!(view.detail.as_deref(), Some("Lost track of the download"));
    }

    #[test]
    fn a_failure_the_daemon_remembers_shows_after_a_reload() {
        let mut failed = status(false, false, ModelFetchState::Failed);
        failed.error = Some("offline".to_owned());
        let model = loaded(failed);
        let view = model.view(true);
        assert_eq!(view.state, ModelDownloadState::Failed);
        assert_eq!(view.detail.as_deref(), Some("offline"));
    }

    #[test]
    fn offline_the_download_cannot_start_and_says_why() {
        let model = loaded(missing());
        let view = model.view(false);
        assert!(!view.can_download);
        assert_eq!(
            view.download_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
    }

    #[test]
    fn verifying_and_installing_have_no_percent() {
        let mut model = loaded(running());
        model.update(Event::Stream(ModelFetchEvent::Progress {
            progress: ModelFetchProgress {
                phase: "verifying".to_owned(),
                file: None,
                downloaded_bytes: 138_000_000,
                total_bytes: 138_000_000,
            },
        }));
        let view = model.view(true);
        assert_eq!(view.status_label, "Verifying…");
        assert_eq!(view.percent, None);
    }

    #[test]
    fn a_model_that_is_there_cannot_be_downloaded() {
        let mut model = loaded(status(true, false, ModelFetchState::Idle));
        assert!(model.download().is_empty());
    }
}
