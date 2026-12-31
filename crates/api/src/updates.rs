//! Wire types for the updater (`updates.status`, `updates.check`, `updates.apply`, OT plan
//! 01a2a1c2).

use ot_domain::UnixMillis;
use serde::{Deserialize, Serialize};

use crate::version::InstallMethod;

/// Where an update stands. Moves `UpToDate` or `Available`, then `Downloading` and `Ready`;
/// `updates.apply` moves it to `Installing`. `Failed` names why, and a new check clears it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum UpdateState {
    UpToDate,
    /// A newer release is on the track; nothing is downloaded yet.
    #[serde(rename_all = "camelCase")]
    Available {
        version: String,
        notes: String,
    },
    /// The download is running: `received_bytes` of `total_bytes`.
    #[serde(rename_all = "camelCase")]
    Downloading {
        version: String,
        received_bytes: u64,
        total_bytes: u64,
    },
    /// Downloaded and checked; `updates.apply` installs it.
    #[serde(rename_all = "camelCase")]
    Ready {
        version: String,
    },
    /// Installing; `otd` is about to stop and start again as the new version.
    #[serde(rename_all = "camelCase")]
    Installing {
        version: String,
        /// The latest line of what is happening (a Homebrew upgrade's output).
        #[serde(default)]
        message: String,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        reason: String,
    },
}

impl UpdateState {
    /// The version an update is for, in any state that has one.
    #[must_use]
    pub fn version(&self) -> Option<&str> {
        match self {
            Self::Available { version, .. }
            | Self::Downloading { version, .. }
            | Self::Ready { version }
            | Self::Installing { version, .. } => Some(version),
            Self::UpToDate | Self::Failed { .. } => None,
        }
    }
}

/// `updates.status`, and each item of `updates.subscribe`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub state: UpdateState,
    /// The running version.
    pub current_version: String,
    /// The track being followed: `stable` or `nightly`.
    pub track: String,
    pub install_method: InstallMethod,
    /// Whether otd checks by itself (at start and every 6 hours).
    pub check_automatically: bool,
    /// When the feed was last read successfully.
    #[serde(default)]
    pub checked_at: Option<UnixMillis>,
    /// What updating means here, shown with a failure or when apex cannot update itself: the
    /// command that updates this install, when there is one.
    #[serde(default)]
    pub command: Option<String>,
    /// While `Installing`: the automations whose commands it waits for before it starts, by name.
    /// Empty once it has started. `updates.apply` with `now` goes ahead without them.
    #[serde(default)]
    pub waiting_for: Vec<String>,
}

/// The track names `updates.check` and the `updates.track` setting accept.
pub const UPDATE_TRACKS: [&str; 2] = ["stable", "nightly"];
