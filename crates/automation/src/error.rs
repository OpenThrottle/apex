//! Why an automation cannot be saved or computed.

use ot_domain::{CheckoutId, CronError, RepositoryId};

/// A rule an automation broke. Each is its own variant so the API layer maps it by type, never by
/// reading the message. The last few are only found with the database (the store raises them).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AutomationError {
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
    #[error("not a cron expression: {0}")]
    BadCron(CronError),
    #[error("that cron expression never fires (no such date)")]
    CronNeverFires,
    #[error("the automation's time is out of range")]
    OutOfRange,
    #[error("an automation needs a name")]
    EmptyName,
    #[error("an automation needs a prompt")]
    EmptyPrompt,
    #[error("the prompt's {{{{{name}}}}} is not known here: use {}", known_fields(.known))]
    UnknownItemField {
        name: String,
        known: Vec<&'static str>,
    },
    #[error("an automation that runs a command needs the command")]
    EmptyCommand,
    #[error("the command must be one line, with no line break or other control character")]
    CommandNotOneLine,
    #[error("the overlap limit must be 1 to {max} runs at once, not {got}")]
    BadOverlapLimit { got: u32, max: u32 },
    #[error("overlap: running several at once needs a new worktree per run")]
    ParallelNeedsNewWorktree,
    #[error("overlap: an automation that continues one chat cannot run several at once")]
    ParallelNeedsNewChat,
    #[error("the timeout must be 1 to {max} minutes, not {got}")]
    BadTimeout { got: u32, max: u32 },
    #[error("keep between 1 and {max} worktrees, not {got}")]
    BadKeepWorktrees { got: u32, max: u32 },
    #[error("the age limit must be 1 to {max} days, not {got}")]
    BadKeepDays { got: u32, max: u32 },
    #[error("at most {max} allowed commands, not {got}")]
    TooManyAllowedCommands { got: usize, max: usize },
    #[error("allowed command {command:?}: {reason}")]
    BadAllowedCommand { command: String, reason: String },
    #[error("continuing one chat needs an existing checkout, not a new worktree per run")]
    ChatNeedsCheckout,
    #[error("steering into a busy chat only applies to an automation that continues one chat")]
    SteerNeedsChat,
    #[error(
        "full access needs a new worktree per run; on an existing checkout an unattended run \
         is limited to accepting edits"
    )]
    FullAccessNeedsNewWorktree,
    #[error("{what} {name:?}: {reason}")]
    BadName {
        /// "author" or "label".
        what: &'static str,
        name: String,
        reason: &'static str,
    },
    #[error("at most {max} {what}, not {got}")]
    TooManyNames {
        /// "authors" or "labels".
        what: &'static str,
        got: usize,
        max: usize,
    },
    #[error("checking out the pull request needs a new worktree per run")]
    CheckOutNeedsNewWorktree,
    #[error("pull requests from forks only matter when the pull request is checked out")]
    ForksNeedCheckOut,
    #[error("at most {max} tags, not {got}")]
    TooManyTags { got: usize, max: usize },
    #[error("tag {tag:?}: {reason}")]
    BadTag { tag: String, reason: &'static str },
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

/// `item.key, item.title, …`.
fn known_fields(known: &[&str]) -> String {
    let names: Vec<String> = known.iter().map(|name| format!("item.{name}")).collect();
    names.join(", ")
}
