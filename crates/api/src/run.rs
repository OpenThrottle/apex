//! What `run.settle` answers (OT plan 01a25266): the run as it now is, and whether the call
//! changed it.

use serde::{Deserialize, Serialize};

use crate::domain::PlanRun;

/// The reply to `run.settle`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSettled {
    pub run: PlanRun,
    /// `false` when the run was already settled and the call changed nothing: settling a settled
    /// run is a no-op, except recovering a `FAILED` one as `COMPLETED` with its commit and pull
    /// request.
    pub changed: bool,
}
