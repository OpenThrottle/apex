//! Why a schedule cannot be saved or computed.

use ot_domain::{CheckoutId, RepositoryId};

/// A rule a schedule broke. Each is its own variant so the API layer maps it by type, never by
/// reading the message. The last few are only found with the database (the store raises them).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ScheduleError {
    #[error("{0:?} is not a known time zone")]
    BadTimezone(String),
    #[error("{0:?} is not a time of day: use HH:MM")]
    BadTime(String),
    #[error("{0:?} is not a date and time: use YYYY-MM-DDTHH:MM")]
    BadDateTime(String),
    #[error("pick at least one weekday")]
    NoWeekdays,
    #[error("that time has already passed")]
    OnceInPast,
    #[error("an interval must be at least {min} minutes")]
    IntervalTooShort { min: i64 },
    #[error("an interval must be at most {max} minutes (7 days)")]
    IntervalTooLong { max: i64 },
    #[error("the schedule's time is out of range")]
    OutOfRange,
    #[error("a schedule needs a name")]
    EmptyName,
    #[error("a schedule needs a prompt")]
    EmptyPrompt,
    #[error("the timeout must be 1 to {max} minutes, not {got}")]
    BadTimeout { got: u32, max: u32 },
    #[error("continuing one chat needs an existing checkout, not a new worktree per run")]
    ChatNeedsCheckout,
    #[error(
        "full access needs a new worktree per run; on an existing checkout an unattended run \
         is limited to accepting edits"
    )]
    FullAccessNeedsNewWorktree,
    #[error("repository {0} is not registered")]
    UnknownRepository(RepositoryId),
    #[error("repository {0} is archived")]
    ArchivedRepository(RepositoryId),
    #[error("checkout {0} is not registered")]
    UnknownCheckout(CheckoutId),
    #[error("checkout {checkout_id} does not belong to repository {repository_id}")]
    CheckoutNotInRepository {
        repository_id: RepositoryId,
        checkout_id: CheckoutId,
    },
}
