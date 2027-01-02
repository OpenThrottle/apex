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

pub mod account;
pub mod acp;
mod allowed_command;
pub mod antigravity;
mod argv;
pub mod browser_grant;
pub mod child_env;
pub mod claude;
pub mod cline;
pub mod codex;
pub mod copilot;
pub mod cursor;
pub mod device_grant;
mod driver;
mod drivers;
pub mod goose;
pub mod grok;
mod guard;
pub mod hermes;
pub mod install_method;
pub mod local;
pub mod mcp;
mod model_overrides;
mod open;
pub mod opencode;
pub mod pi;
pub mod priority;
pub mod process;
pub mod record;
pub mod replay;
mod resolver;
pub mod search_path;
pub mod secrets;
mod sqlite;
pub mod subagents;
pub mod testing;
pub mod turn_grant;

pub use account::AccountSource;
pub use account::limits::{LimitsAnswer, LimitsSource};
pub use allowed_command::{AllowedCommandForm, express_allowed_command};
pub use argv::{MAX_ONE_BYTES, MAX_TOTAL_BYTES, arguments_fit};
pub use driver::{
    AgentDriver, AgentEvent, Binary, CommandSpec, Decoder, DriverTraits, HostEnv, Install, Outcome,
    PermissionDecision, PermissionMode, RunRequest, Session, SessionIds, StagedImages, Steer,
    SubagentOutcome, SystemPrompt, UsageLimit, is_context_overflow, prefixed_prompt,
};
pub use drivers::Drivers;
pub use guard::{
    DriverGuard, GuardMechanism, HERMES_DENY_COMMANDS, HERMES_ENV_FILE_REGEX, coverage_table,
    driver_guard,
};
pub use open::Open;
pub use ot_api::domain::{ChatAccess, DriverCapabilities, ModelOption, TokenUsage};
pub use resolver::AccountResolver;
pub use secrets::{SecretError, SecretStatus, SecretStore, SecretValue};

// Placeholder edge: the api crate's run types arrive with the real loop.
use ot_api as _;
