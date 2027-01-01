//! Automation rules (plan 9be2c046, D6 and D13): when an automation fires next, and whether one may be
//! saved. Pure and synchronous: no I/O, no clock (callers pass `now`), no database.
//!
//! Times cross this crate's boundary as [`UnixMillis`](ot_domain::UnixMillis), as everywhere else
//! in the daemon; `jiff` stays inside.

mod command;
mod error;
mod next;
mod resume;
mod validate;

pub use command::{
    ANY_ARGUMENTS, command_matches, entry_for_rule, entry_matches, migrate_allowed_command,
    migrate_allowed_commands,
};
pub use error::AutomationError;
pub use next::{
    WORKTREE_BRANCH_PREFIX, WORKTREE_BRANCH_PREFIXES, is_worktree_branch, next_fire, run_title,
    worktree_branch,
};
pub use resume::{
    AutomationState, ChatState, Decision, Hold, Limited, MAX_LIMITED_IN_CHAIN, MAX_RESET_AHEAD_MS,
    MAX_RESET_PAST_MS, RESUME_DELAY_MS, decide,
};
pub use validate::{
    MAX_ALLOWED_COMMAND_CHARS, MAX_ALLOWED_COMMANDS, MAX_COMMAND_TIMEOUT_MINUTES,
    MAX_INTERVAL_MINUTES, MAX_ITEM_NAME_CHARS, MAX_ITEM_NAMES, MAX_PARALLEL_RUNS, MAX_TAG_CHARS,
    MAX_TIMEOUT_MINUTES, MIN_INTERVAL_MINUTES, check_access, check_allowed_commands, check_tags,
    effective_access, validate, validate_draft,
};
