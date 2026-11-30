//! Events pushed to subscribers.

use ot_domain::{PlanId, TaskId, UnixMillis, WorkStatus};
use serde::{Deserialize, Serialize};

/// A task moved to a new status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStatusChanged {
    /// The event's position in the durable log: pass the last one seen as `since` to resume.
    pub event_id: i64,
    pub task_id: TaskId,
    pub plan_id: PlanId,
    pub status: WorkStatus,
    pub at: UnixMillis,
}
