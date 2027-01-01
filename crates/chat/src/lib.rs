//! Chat turns in the daemon (ADR-24): the `chat_turn` job's handler.
//!
//! ```text
//! claim ── turn settled (cancelled before it started)? ──▶ complete the job, a no-op
//!   │      turn RUNNING (a lease expired mid-turn, otd died)? ──▶ settle INTERRUPTED, never re-run
//!   │      another turn of this chat RUNNING (send-now)? ──▶ wait for it
//!   ▼
//! start the turn ── turnUpdated ── RunRequest (resume the chat's session, cwd = first target,
//!   │                              add_dirs = the rest) ── process::run
//!   │   TextDelta ──▶ Store::publish_delta only (live, never stored)
//!   │   ToolOutput ──▶ Store::publish_tool_output only (live, never stored, rate limited)
//!   │   every other complete event ──▶ chat_events (ChatAgentEvent)
//!   │   cancel requested (polled) / lease lost ──▶ child killed, settle CANCELLED / INTERRUPTED
//!   ▼
//! settle ── turnUpdated ── COMPLETED: enqueue the next queued turn's job
//!                           FAILED, CANCELLED, INTERRUPTED: the queue pauses
//! ```
//!
//! A turn that carries a worktree request (an automation run on a new worktree) first creates it,
//! before the agent runs: see [`worktrees`]. The agent learns its chat and turn from
//! [`CHAT_ID_ENV`] and [`CHAT_TURN_ID_ENV`], so a `delegate_chat` or `delegate_task` call can name its parent.
//!
//! The chat title comes from the first prompt when the API creates the chat. After the first turn
//! completes, the runner asks [`ChatConfig::textgen`] for a better one in the background (plan
//! 01a23a7f); a name the user chose always stays. A new worktree whose branch nobody named
//! is named for the prompt the same way, as the repository's branch naming setting asks.

pub mod added_repositories;
pub mod apps;
pub mod automation_worktrees;
mod brief;
pub mod handoff;
mod linked_issues;
pub mod prepared;
mod prompt_file;
mod runner;
mod scrub_event;
pub mod secret_files;
pub mod snapshots;
mod text_attachments;
mod turn_files;
pub mod user_edits;
pub mod worktrees;

pub use ot_store::CHAT_TURN_JOB;

/// The variable every chat turn's agent process gets with its chat's id (plan 01a2344c): the
/// `delegate_chat` and `delegate_task` tools read it to name the child's parent. `ot-mcp` repeats the name.
pub const CHAT_ID_ENV: &str = "OT_CHAT_ID";
/// The variable every chat turn's agent process gets with the turn's id.
pub const CHAT_TURN_ID_ENV: &str = "OT_CHAT_TURN_ID";
pub use brief::task_brief;
pub use linked_issues::{IssueReader, linked_issue_block, with_linked_issues};
pub use runner::{ChatConfig, ChatRunner, ChatTurnPayload, SUMMARY_PROMPT, working_directories};
