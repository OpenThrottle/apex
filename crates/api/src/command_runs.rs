//! Wire types of reading an automation's command run: what `commandRuns.get`, `commandRuns.log` and
//! `commandRuns.subscribeLog` answer (plan 735b50a9).

use ot_domain::{AutomationRun, ChatListItem, CommandQuestion, UnixMillis};
use serde::{Deserialize, Serialize};

use crate::Base64Bytes;

/// The page size `commandRuns.log` uses when the caller names no limit, in bytes.
pub const COMMAND_LOG_PAGE_DEFAULT: u32 = 64 * 1024;
/// The most bytes one `commandRuns.log` call returns.
pub const COMMAND_LOG_PAGE_MAX: u32 = 1024 * 1024;

/// The page size `commandRuns.log` uses for a requested `limit`.
#[must_use]
pub fn command_log_page_limit(limit: Option<u32>) -> u32 {
    limit.map_or(COMMAND_LOG_PAGE_DEFAULT, |limit| {
        limit.clamp(1, COMMAND_LOG_PAGE_MAX)
    })
}

/// A command run with everything it left but its log and its steps' output.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandRunDetail {
    pub run: AutomationRun,
    #[serde(flatten, with = "ot_domain::former_names::automation_name")]
    pub automation_name: String,
    /// By when each finished, failed or started, oldest first.
    pub steps: Vec<CommandStepItem>,
    /// In the order it asked them, each with its answer once there is one.
    pub questions: Vec<CommandQuestion>,
    /// The threads its script started, as `commandRuns.chats`.
    pub chats: Vec<ChatListItem>,
}

/// A step of a command run, without its output (`commandRuns.stepOutput` has it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandStepItem {
    pub name: String,
    /// Not known of a step that runs for the first time.
    pub command: Option<String>,
    pub state: CommandStepState,
    /// When it finished, last failed, or started.
    pub at: UnixMillis,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CommandStepState {
    Running,
    /// A resumed run skips it.
    #[serde(rename_all = "camelCase")]
    Finished {
        /// How much of its output was saved.
        output_bytes: u64,
        /// It printed more than was saved.
        truncated: bool,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        exit_code: i32,
    },
}

/// What a finished step printed on stdout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandStepOutput {
    pub output: Base64Bytes,
    /// It printed more than was saved.
    pub truncated: bool,
}

/// The most of a run's event `commandRuns.event` returns, in bytes.
pub const COMMAND_EVENT_MAX: usize = 256 * 1024;

/// What started a command run, as its `OT_EVENT_FILE` holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandRunEvent {
    /// The file's JSON; none once the file was deleted, 7 days after the run was made.
    pub text: Option<String>,
    /// The file holds more than [`COMMAND_EVENT_MAX`].
    pub truncated: bool,
}

/// A part of a run's log. Offsets count from the first byte the run ever printed, so they stay
/// true when the oldest part of a long log is dropped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandLogPage {
    /// The offset of the first byte of `data`: pass it as `before` for the page before.
    pub start: u64,
    /// The offset after its last byte: follow the log from here.
    pub end: u64,
    /// Bytes, since a command may print anything. It starts at the start of a line where it can.
    pub data: Base64Bytes,
    /// The offset of the oldest byte still kept. There is no page before one that starts here.
    pub first: u64,
}

/// One message of `commandRuns.subscribeLog`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CommandLogEvent {
    /// More of the log. `start` is where the message before ended, unless what was between was
    /// dropped before it could be sent.
    Data { start: u64, data: Base64Bytes },
    /// The run has ended and all of its log was sent; the stream ends too. A run that is resumed
    /// goes on in the same log: follow it again.
    Ended,
}
