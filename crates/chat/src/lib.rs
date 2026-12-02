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
//!   │   every other complete event ──▶ chat_events (ChatAgentEvent)
//!   │   cancel requested (polled) / lease lost ──▶ child killed, settle CANCELLED / INTERRUPTED
//!   ▼
//! settle ── turnUpdated ── COMPLETED: enqueue the next queued turn's job
//!                           FAILED, CANCELLED, INTERRUPTED: the queue pauses
//! ```
//!
//! A turn that carries a worktree request (a scheduled run on a new worktree) first creates it,
//! before the agent runs: see [`worktrees`].
//!
//! The chat title comes from the first prompt when the API creates the chat; the runner never
//! touches it, so a name the user chose stays.

pub mod apps;
mod runner;
pub mod scheduled_worktrees;
pub mod worktrees;

pub use ot_store::CHAT_TURN_JOB;
pub use runner::{ChatConfig, ChatRunner, ChatTurnPayload, SUMMARY_PROMPT};
