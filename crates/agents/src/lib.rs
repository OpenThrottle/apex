//! Typed agent CLI drivers (Claude Code first, ADR-20).
//!
//! An [`AgentDriver`] turns a CLI-neutral [`RunRequest`] into a typed [`CommandSpec`] (an argv,
//! never a shell string) and the CLI's stdout lines into CLI-neutral [`AgentEvent`]s. The
//! orchestrator (`ot-loop`) only ever sees those two types, so adding Codex or Gemini is a new
//! driver, not a change to the loop.
//!
//! [`claude`] holds the Claude Code driver and its full typed model of `--output-format
//! stream-json`. Every event the CLI might add later is kept: an unrecognised event, content block
//! or delta parses as [`Open::Unknown`] with its raw JSON, never dropped.

pub mod child_env;
pub mod claude;
mod driver;
mod drivers;
mod open;
pub mod process;
pub mod record;
pub mod replay;

pub use driver::{
    AgentDriver, AgentEvent, CommandSpec, Decoder, HostEnv, Outcome, PermissionMode, RunRequest,
    Session, UsageLimit,
};
pub use drivers::Drivers;
pub use open::Open;
pub use ot_api::domain::{ChatAccess, DriverCapabilities, ModelOption, TokenUsage};

// Placeholder edge: the api crate's run types arrive with the real loop.
use ot_api as _;
