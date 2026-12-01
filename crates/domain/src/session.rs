//! Work sessions: the spans in which an agent works on one task.

use serde::{Deserialize, Serialize};

use crate::{AgentAccountRecord, PlanId, SessionId, TaskId, UnixMillis};

/// One span of work on a task. A plan has at most one open session at a time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSession {
    pub id: SessionId,
    pub plan_id: PlanId,
    pub task_id: TaskId,
    pub model: Option<String>,
    pub started_at: UnixMillis,
    /// `None` while the session is open.
    pub ended_at: Option<UnixMillis>,
    /// The account the session was billed to, resolved when it began; none when the agent's login
    /// could not be told, and for sessions that agents began themselves.
    #[serde(default)]
    pub agent_account: Option<AgentAccountRecord>,
}
