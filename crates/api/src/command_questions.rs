//! Wire types of the questions an automation's command run asks (`ot ask`, plan 735b50a9).

use ot_domain::{AutomationId, AutomationRunId, CommandAnswer, CommandQuestion, UnixMillis};
use serde::{Deserialize, Serialize};

/// A question as `ot ask` puts it to `otd`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandAsk {
    pub run_id: AutomationRunId,
    /// Unique in the run.
    pub name: String,
    pub title: String,
    pub choices: Vec<String>,
    /// How long to wait for an answer, counted from when it was first asked; none waits for as long
    /// as it takes.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// The `ot ask` process: once it has gone, the run no longer waits on this question.
    pub pid: u32,
}

/// What `commandRuns.ask` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CommandAskState {
    /// Nobody has answered yet: call again.
    Open {
        #[serde(default)]
        deadline: Option<UnixMillis>,
    },
    Answered {
        answer: CommandAnswer,
    },
    /// Its deadline passed without an answer.
    TimedOut,
    /// The run has ended, or is being stopped.
    Stopped,
}

/// A question that waits for a person, and the automation whose run asked it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenCommandQuestion {
    #[serde(flatten)]
    pub question: CommandQuestion,
    #[serde(flatten, with = "ot_domain::former_names::automation_id")]
    pub automation_id: AutomationId,
    #[serde(flatten, with = "ot_domain::former_names::automation_name")]
    pub automation_name: String,
}
