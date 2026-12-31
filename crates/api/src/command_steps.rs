//! Wire types of the `commandRuns.*` methods: the steps of an automation's command run, as `ot step`
//! starts and ends them (plan 735b50a9).

use ot_domain::AutomationRunId;
use serde::{Deserialize, Serialize};

use crate::Base64Bytes;

/// A step of a command run, as `ot step` names it to `otd`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandStepCall {
    pub run_id: AutomationRunId,
    /// Unique in the run.
    pub name: String,
    /// The program and its arguments as one shell-quoted line: a finished step's is compared with
    /// it, so two different commands never read the same.
    pub command: String,
    /// The `ot step` process. While it lives nobody else may run a step of this name; one that was
    /// killed holds nothing.
    pub pid: u32,
}

/// What `commandRuns.startStep` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CommandStepStart {
    /// Not finished yet: run the command, then call `commandRuns.endStep`.
    Run,
    /// It has finished with this command: print this instead of running it.
    Finished {
        output: Base64Bytes,
        /// It printed more than was kept.
        truncated: bool,
    },
}

/// How a step's command ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CommandStepEnd {
    /// It exited 0, so it never runs again in this run.
    Finished {
        /// Its stdout, at most `MAX_STEP_OUTPUT_BYTES`.
        output: Base64Bytes,
        /// It printed more than `output` holds.
        truncated: bool,
    },
    /// Nothing of it is saved; the failure is recorded to show.
    #[serde(rename_all = "camelCase")]
    Failed {
        /// As a shell reports it: 128 + n for signal n.
        exit_code: i32,
    },
}
