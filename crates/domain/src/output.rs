//! Plan output: the narration a running plan appends as it works.

use serde::{Deserialize, Serialize};

use crate::{PlanId, TaskId, UnixMillis};

/// One appended chunk. `id` is a plan-independent, ever-increasing cursor: pass the last one seen
/// as `after` to read only what came since.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputChunk {
    pub id: i64,
    pub plan_id: PlanId,
    pub task_id: Option<TaskId>,
    pub iteration: Option<i64>,
    pub content: String,
    pub created_at: UnixMillis,
}
