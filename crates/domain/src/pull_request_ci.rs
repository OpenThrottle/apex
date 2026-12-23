//! A pull request's CI jobs on a forge that runs them as a pipeline (GitLab, plan 01a2a1b0): the
//! jobs by stage with status and duration, one job's log, and a retry of one job.

use serde::{Deserialize, Serialize};

/// Where one CI job stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CiJobStatus {
    /// Created or waiting for a runner.
    Pending,
    Running,
    Passed,
    Failed,
    Cancelled,
    Skipped,
    /// Waiting for someone to start it.
    Manual,
}

impl CiJobStatus {
    /// A job that is still moving, whose log keeps growing.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Pending | Self::Running)
    }

    /// A job a retry restarts.
    #[must_use]
    pub const fn can_retry(self) -> bool {
        matches!(self, Self::Failed | Self::Cancelled)
    }
}

/// One CI job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiJob {
    /// The forge's id for it, a decimal number as text.
    pub id: String,
    pub name: String,
    pub status: CiJobStatus,
    /// How long it ran, in seconds, once it has started.
    #[serde(default)]
    pub duration_secs: Option<u64>,
    /// Its page on the forge.
    #[serde(default)]
    pub url: Option<String>,
}

/// The jobs of one stage, in the order the forge ran them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiStage {
    pub name: String,
    pub jobs: Vec<CiJob>,
}

/// The newest pipeline of a pull request, by stage.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiPipeline {
    #[serde(default)]
    pub url: Option<String>,
    pub stages: Vec<CiStage>,
}

/// The end of one job's log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiJobLog {
    pub job_id: String,
    /// The last lines, with terminal colours and section markers removed.
    pub text: String,
    /// The log is longer than `text`: only its tail was read.
    pub truncated: bool,
    /// The job has not finished, so reading again shows more.
    pub active: bool,
}

/// What `pullRequests.ci` asks of the forge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum CiAction {
    /// The pull request's newest pipeline.
    Jobs,
    /// The tail of one job's log.
    Log { job_id: String },
    /// Restart one failed or cancelled job.
    Retry { job_id: String },
}

/// What `pullRequests.ci` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum CiOutcome {
    /// The forge has no CI jobs to show (or the pull request has no pipeline yet).
    Jobs {
        pipeline: Option<CiPipeline>,
    },
    Log {
        log: CiJobLog,
    },
    /// The job a retry started.
    Retried {
        job: CiJob,
    },
}
