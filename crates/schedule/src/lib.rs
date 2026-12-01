//! Schedule rules (plan 9be2c046, D6 and D13): when a schedule fires next, and whether one may be
//! saved. Pure and synchronous: no I/O, no clock (callers pass `now`), no database.
//!
//! Times cross this crate's boundary as [`UnixMillis`](ot_domain::UnixMillis), as everywhere else
//! in the daemon; `jiff` stays inside.

mod error;
mod next;
mod validate;

pub use error::ScheduleError;
pub use next::{next_fire, run_title, worktree_branch};
pub use validate::{
    MAX_INTERVAL_MINUTES, MAX_TIMEOUT_MINUTES, MIN_INTERVAL_MINUTES, check_access, validate,
    validate_draft,
};
