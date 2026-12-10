//! What `run.settle` answers (OT plan 01a25266): the run as it now is, and whether the call
//! changed it.

use serde::{Deserialize, Serialize};

use crate::domain::{PlanRun, Task};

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

/// The reply to `task.next`: the task a plan loop works on next, and how many tasks are open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NextTask {
    /// The lowest-`sortOrder` `IN_PROGRESS` task, else the lowest-`sortOrder` `PENDING` or
    /// `QUEUED` one; `None` when nothing is open. `BLOCKED`, `BACKLOG` and resolved tasks are
    /// never returned.
    pub task: Option<Task>,
    /// How many tasks of the plan are `PENDING`, `QUEUED` or `IN_PROGRESS`.
    pub open_count: u32,
}
