//! The embedding model's download (`model.status`, `model.fetch`, `model.subscribeFetch`): the
//! daemon fetches the pinned files itself, as a job, so closing the client that asked never stops
//! it. A second `model.fetch` while one runs joins it.

use serde::{Deserialize, Serialize};

/// Where a fetch stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFetchState {
    /// No fetch has run since the daemon started, or the last one finished and left nothing to say.
    Idle,
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl ModelFetchState {
    /// Queued or running: a `model.fetch` now joins it.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

/// How far a fetch has got, over every file together.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFetchProgress {
    /// What it is doing: `downloading`, `verifying` or `installing`.
    pub phase: String,
    /// The file it is on, relative to the model's folder.
    pub file: Option<String>,
    /// Bytes on disk so far, counting what a resumed download already had.
    pub downloaded_bytes: u64,
    /// Bytes the files add up to.
    pub total_bytes: u64,
}

impl ModelFetchProgress {
    /// Whole percent, 0 to 100.
    #[must_use]
    pub fn percent(&self) -> u8 {
        if self.total_bytes == 0 {
            return 0;
        }
        let percent = u128::from(self.downloaded_bytes.min(self.total_bytes)) * 100
            / u128::from(self.total_bytes);
        u8::try_from(percent).unwrap_or(100)
    }
}

/// `model.status`: the model on disk, where it comes from, and the fetch if one is running.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelStatus {
    /// The folder the model lives in.
    pub dir: String,
    /// Every file the model needs is in `dir`.
    pub present: bool,
    /// Total size of those files, in bytes; 0 when any is missing.
    pub size_bytes: u64,
    /// The embedder is in memory right now.
    pub loaded: bool,
    /// The Hugging Face revision the files are pinned to.
    pub revision: String,
    /// Where a fetch downloads from: the base URL files are requested under.
    pub source: String,
    /// A fetch is queued or running.
    pub fetching: bool,
    pub state: ModelFetchState,
    /// Progress of the running (or last) fetch.
    pub progress: Option<ModelFetchProgress>,
    /// Why the last fetch failed.
    pub error: Option<String>,
}

/// What `model.fetch` answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFetchOutcome {
    /// A fetch was queued.
    Started,
    /// One was already running: this call follows it.
    Joined,
    /// The model is on disk already: nothing to fetch.
    AlreadyPresent,
}

/// `model.fetch`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFetchStart {
    pub outcome: ModelFetchOutcome,
    /// The model as it stands after the call.
    pub status: ModelStatus,
}

/// One thing a fetch reports on `model.subscribeFetch`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ModelFetchEvent {
    /// Sent first, whenever you join: the model as it stands.
    Snapshot { status: ModelStatus },
    /// Bytes moved, or the phase changed.
    Progress { progress: ModelFetchProgress },
    /// Downloaded, verified and in place; the search index is catching up. The stream ends.
    Finished,
    /// Failed; nothing was installed. The stream ends.
    Failed { message: String },
    /// Cancelled; nothing was installed. The stream ends.
    Cancelled,
}
