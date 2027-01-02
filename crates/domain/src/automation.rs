//! Automation runs: a prompt an agent runs, or a command, on a clock or a webhook, with nobody watching.
//!
//! An automation says what to run ([`AutomationDraft`]) and when ([`AutomationSpec`]); each fire is a
//! [`AutomationRun`] that wraps one chat turn or one command ([`CommandRun`]). The types are plain data; computing the next fire
//! lives in `ot-automation`, and the daemon alone does it, so clients never reason about time zones.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{
    AutomationId, AutomationRunId, ChatAccess, ChatId, ChatTurnId, CheckoutId, CronFields,
    IssueTrackerKind, PreparedWorktreeId, RepositoryId, TurnStatus, UnixMillis, WebhookDeliveryId,
};

/// A stored automation value that is not one of the known names.
#[derive(Debug, thiserror::Error)]
#[error("not a known {what}: {value:?}")]
pub struct AutomationParseError {
    what: &'static str,
    value: String,
}

/// Defines a string-backed enum's `ALL`, `as_str`, `FromStr` and `Display`.
macro_rules! str_enum {
    ($name:ident, $what:literal, { $($variant:ident => $text:literal),+ $(,)? }) => {
        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// The stored and wire form.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
        }

        impl FromStr for $name {
            type Err = AutomationParseError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::ALL.iter().copied().find(|v| v.as_str() == s).ok_or_else(|| {
                    AutomationParseError { what: $what, value: s.to_owned() }
                })
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

/// A day of the week, Monday first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

str_enum!(Weekday, "weekday", {
    Mon => "mon", Tue => "tue", Wed => "wed", Thu => "thu", Fri => "fri", Sat => "sat",
    Sun => "sun",
});

impl Weekday {
    /// Monday to Friday.
    pub const WEEKDAYS: [Self; 5] = [Self::Mon, Self::Tue, Self::Wed, Self::Thu, Self::Fri];

    /// The full English name, plural: "Mondays".
    const fn plural(self) -> &'static str {
        match self {
            Self::Mon => "Mondays",
            Self::Tue => "Tuesdays",
            Self::Wed => "Wednesdays",
            Self::Thu => "Thursdays",
            Self::Fri => "Fridays",
            Self::Sat => "Saturdays",
            Self::Sun => "Sundays",
        }
    }

    /// The three-letter English name: "Mon".
    const fn short(self) -> &'static str {
        match self {
            Self::Mon => "Mon",
            Self::Tue => "Tue",
            Self::Wed => "Wed",
            Self::Thu => "Thu",
            Self::Fri => "Fri",
            Self::Sat => "Sat",
            Self::Sun => "Sun",
        }
    }
}

/// The unit of an interval automation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IntervalUnit {
    Minutes,
    Hours,
    Days,
}

str_enum!(IntervalUnit, "interval unit", {
    Minutes => "minutes", Hours => "hours", Days => "days",
});

impl IntervalUnit {
    /// Milliseconds in one of this unit.
    #[must_use]
    pub const fn millis(self) -> i64 {
        match self {
            Self::Minutes => 60_000,
            Self::Hours => 3_600_000,
            Self::Days => 86_400_000,
        }
    }

    const fn singular(self) -> &'static str {
        match self {
            Self::Minutes => "minute",
            Self::Hours => "hour",
            Self::Days => "day",
        }
    }
}

/// Whose issues or pull requests start an automation (plan a499dbeb, A9). Names are the service's own,
/// compared without regard to case.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ItemAuthors {
    /// Only the account signed in to the service.
    #[default]
    Me,
    /// The signed-in account, and these.
    MeAnd { names: Vec<String> },
    /// Whoever can open one: a stranger's text then reaches the agent.
    Anyone,
}

/// When an automation fires. Stored as JSON in `automations.spec`, tagged by `kind`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AutomationSpec {
    /// At a wall-clock `time` (`HH:MM`, 24-hour) in the automation's time zone, on each of the
    /// `weekdays` (at least one).
    AtTime {
        time: String,
        weekdays: Vec<Weekday>,
    },
    /// Once, at a civil date-time (`YYYY-MM-DDTHH:MM`) in the automation's time zone.
    Once { at: String },
    /// Every `every` `unit`s, counted from the automation's anchor.
    Interval { every: u32, unit: IntervalUnit },
    /// A 5-field cron expression (`minute hour day-of-month month day-of-week`) read in the
    /// automation's time zone, for patterns the other kinds cannot say. See [`CronFields`].
    Cron { expression: String },
    /// A delivery to the automation's relay URL (plan 01a2a1b8, W7). No clock: it never has a next
    /// fire. The endpoint and its [`WebhookConfig`] live in `automation_webhooks`.
    Webhook,
    /// An issue is opened in the workspace's repository (plan a499dbeb, A1). No clock.
    IssueOpened {
        #[serde(default)]
        authors: ItemAuthors,
        /// Only an issue with at least one of these labels; empty is every issue.
        #[serde(default)]
        labels: Vec<String>,
    },
    /// A pull request is opened in the workspace's repository, or a draft one is made ready. No clock.
    PullRequestOpened {
        #[serde(default)]
        authors: ItemAuthors,
        /// Only a pull request with at least one of these labels; empty is every one.
        #[serde(default)]
        labels: Vec<String>,
        /// Start the run's new worktree at the pull request's head instead of the base branch.
        #[serde(default)]
        check_out: bool,
        /// With `check_out`, also for a pull request from a fork: the worktree's setup commands then
        /// run a stranger's code (A13).
        #[serde(default)]
        from_forks: bool,
    },
}

impl AutomationSpec {
    /// The trigger of the runs that something outside this computer starts, for a spec that has no
    /// clock; `None` for a clock.
    #[must_use]
    pub const fn outside_trigger(&self) -> Option<AutomationRunTrigger> {
        match self {
            Self::AtTime { .. } | Self::Once { .. } | Self::Interval { .. } | Self::Cron { .. } => {
                None
            }
            Self::Webhook => Some(AutomationRunTrigger::Webhook),
            Self::IssueOpened { .. } => Some(AutomationRunTrigger::Issue),
            Self::PullRequestOpened { .. } => Some(AutomationRunTrigger::PullRequest),
        }
    }

    /// Whether new issues or pull requests start it. Only the user makes or changes such an
    /// automation, on this computer (plan a499dbeb, A11).
    #[must_use]
    pub const fn watches_items(&self) -> bool {
        matches!(
            self,
            Self::IssueOpened { .. } | Self::PullRequestOpened { .. }
        )
    }
}

/// What a fire does with its chat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Destination {
    /// A new chat per run.
    #[default]
    NewChat,
    /// One chat of the automation's own, made on its first fire; each run is a new turn in it.
    Chat,
}

str_enum!(Destination, "destination", { NewChat => "newChat", Chat => "chat" });

/// What a fire does when its own chat already has a running turn (plan 01a2a1b8, S1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WhenBusy {
    /// Wait behind the running turn.
    #[default]
    Queue,
    /// Send the prompt into the running turn; queue when the driver or the turn cannot be steered.
    Steer,
}

str_enum!(WhenBusy, "when busy", { Queue => "queue", Steer => "steer" });

/// Where a run works.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Workspace {
    /// An existing checkout of the repository.
    Checkout {
        repository_id: RepositoryId,
        checkout_id: CheckoutId,
    },
    /// A new git worktree per run, branched from `base_branch` (`None`: `origin/<default branch>`).
    NewWorktree {
        repository_id: RepositoryId,
        base_branch: Option<String>,
        /// More repositories that get a worktree on the same branch each run (OT plan a2a61f62,
        /// decision 7). Absent in an automation stored before, which reads as none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        additional_repositories: Vec<WorktreeRepository>,
    },
}

impl Workspace {
    /// The repository the workspace belongs to.
    #[must_use]
    pub const fn repository_id(&self) -> RepositoryId {
        match self {
            Self::Checkout { repository_id, .. } | Self::NewWorktree { repository_id, .. } => {
                *repository_id
            }
        }
    }

    /// The existing checkout, for [`Workspace::Checkout`].
    #[must_use]
    pub const fn checkout_id(&self) -> Option<CheckoutId> {
        match self {
            Self::Checkout { checkout_id, .. } => Some(*checkout_id),
            Self::NewWorktree { .. } => None,
        }
    }
}

/// A new worktree an automation turn asks the chat runner for when it starts: stored on
/// `chat_turns.worktree`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRequest {
    pub repository_id: RepositoryId,
    /// The branch or ref to start from; `None` is `origin/<default branch>`.
    pub base: Option<String>,
    /// The new branch's name.
    pub branch: String,
    /// More repositories that get a worktree on the same branch (OT plan a2a61f62, decision 7).
    /// Absent in every request stored before multi-repo threads, which reads as none: no data
    /// migration, and an old client's request still parses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_repositories: Vec<WorktreeRepository>,
    /// The worktree made for this request while its message was typed. The turn takes it over if
    /// it is ready and still what the request asks for, and makes its own otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared: Option<PreparedWorktreeId>,
}

/// One more repository of a [`WorktreeRequest`], with its own base.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRepository {
    pub repository_id: RepositoryId,
    /// The branch or ref to start from; `None` is this repository's `origin/<default branch>`.
    #[serde(default)]
    pub base: Option<String>,
}

impl WorktreeRequest {
    /// The repositories the request names, in selection order (the first one's `repository_id`
    /// and `base`, then the additional ones), each once: a repeat is dropped.
    #[must_use]
    pub fn repositories(&self) -> Vec<WorktreeRepository> {
        let mut out = vec![WorktreeRepository {
            repository_id: self.repository_id,
            base: self.base.clone(),
        }];
        for more in &self.additional_repositories {
            if !out.iter().any(|r| r.repository_id == more.repository_id) {
                out.push(more.clone());
            }
        }
        out
    }
}

/// What to do about a fire that was missed (the Mac slept, or `otd` was off).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MisfirePolicy {
    /// One catch-up run, if the miss is recent; never a burst.
    #[default]
    RunOnce,
    Skip,
}

str_enum!(MisfirePolicy, "misfire policy", { RunOnce => "runOnce", Skip => "skip" });

/// What a fire does (plan 735b50a9, C1). Sent tagged by `kind`; a draft without one is a prompt, as
/// every automation was before commands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AutomationAction {
    /// Send [`AutomationDraft::prompt`] to an agent.
    #[default]
    Prompt,
    /// Run one shell line in the user's login shell.
    Command { command: String },
}

impl AutomationAction {
    /// The stored name, without the command.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::Command { .. } => "command",
        }
    }

    /// The timeout of a draft that names none: 15 minutes for a prompt, an hour for a command.
    #[must_use]
    pub const fn default_timeout_minutes(&self) -> u32 {
        match self {
            Self::Prompt => 15,
            Self::Command { .. } => 60,
        }
    }
}

/// What a fire does while an earlier run of the automation is still open (plan 735b50a9, C9).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Overlap {
    /// Record the fire as skipped. What a draft that does not say gets, webhook ones included:
    /// it is what every automation did before the setting existed.
    #[default]
    Skip,
    /// Wait for the open run to end.
    Queue,
    /// Run up to `limit` at once, each in a new worktree of its own.
    Parallel { limit: u32 },
}

impl Overlap {
    /// What a new automation starts with: a webhook, an issue or a pull request queues, since it
    /// does not come again, and a clock skips.
    #[must_use]
    pub const fn default_for(spec: &AutomationSpec) -> Self {
        if spec.outside_trigger().is_some() {
            Self::Queue
        } else {
            Self::Skip
        }
    }

    /// The stored name, without the limit.
    #[must_use]
    pub const fn kind(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::Queue => "queue",
            Self::Parallel { .. } => "parallel",
        }
    }

    /// How many runs may be open at once, for [`Overlap::Parallel`].
    #[must_use]
    pub const fn limit(self) -> Option<u32> {
        match self {
            Self::Parallel { limit } => Some(limit),
            Self::Skip | Self::Queue => None,
        }
    }
}

/// What becomes of a command run that a restart of the Mac or of `otd` cut off (C14).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IfInterrupted {
    /// Mark it interrupted; the user may resume it.
    #[default]
    Fail,
    /// Resume it, at most [`MAX_AUTO_RESUMES`] times.
    Resume,
}

str_enum!(IfInterrupted, "if-interrupted setting", { Fail => "fail", Resume => "resume" });

/// How many times an interrupted command run resumes by itself (C14).
pub const MAX_AUTO_RESUMES: u32 = 3;

/// Stands for "no timeout given" while a draft is read, until its action is known. Far past any
/// timeout a draft may ask for.
const TIMEOUT_NOT_GIVEN: u32 = u32::MAX;

const fn timeout_not_given() -> u32 {
    TIMEOUT_NOT_GIVEN
}

/// How many per-run worktrees an automation keeps unless it says otherwise.
pub const DEFAULT_KEEP_WORKTREES: u32 = 5;
/// The most per-run worktrees an automation may ask to keep.
pub const MAX_KEEP_WORKTREES: u32 = 50;
/// The longest age limit, in days, an automation may set for its per-run worktrees.
pub const MAX_KEEP_DAYS: u32 = 3650;

const fn default_keep_worktrees() -> u32 {
    DEFAULT_KEEP_WORKTREES
}

fn default_compact_between_runs() -> bool {
    true
}

/// The editable part of an automation: what `automation.create` takes and an edit replaces.
///
/// For a [`AutomationAction::Command`] the fields of a prompt mean nothing and may be left out:
/// `prompt`, `driver`, `model`, `effort`, `access`, `destination`, `whenBusy`,
/// `compactBetweenRuns` and `allowedCommands`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
// `remote = "Self"` makes the derives inherent functions, which the trait impls below wrap: the
// default timeout depends on the action.
#[serde(rename_all = "camelCase", remote = "Self")]
pub struct AutomationDraft {
    pub name: String,
    #[serde(default)]
    pub action: AutomationAction,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub driver: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub access: ChatAccess,
    #[serde(default)]
    pub destination: Destination,
    /// What to do when the chat is mid-turn at a fire. Only with [`Destination::Chat`].
    #[serde(default)]
    pub when_busy: WhenBusy,
    /// Compact the chat right after a run when the next fire would miss the driver's prompt
    /// cache. Only with [`Destination::Chat`].
    #[serde(default = "default_compact_between_runs")]
    pub compact_between_runs: bool,
    pub workspace: Workspace,
    pub spec: AutomationSpec,
    /// An IANA zone name such as `Europe/London`.
    pub timezone: String,
    #[serde(default)]
    pub misfire: MisfirePolicy,
    /// What to do when it fires while already running.
    #[serde(default)]
    pub overlap: Overlap,
    /// What to do with a command a restart cut off. Only with [`AutomationAction::Command`].
    #[serde(default)]
    pub if_interrupted: IfInterrupted,
    /// The most access an agent started by the command's script may have (C10). It prevents
    /// accidents; the script itself has the user's own permissions. Only with
    /// [`AutomationAction::Command`]; a prompt's agent has `access`.
    #[serde(default)]
    pub agent_access: ChatAccess,
    /// A run longer than this is cancelled: 1 to 240 for a prompt (15 when absent), 1 to 1440 for
    /// a command (60 when absent), not counting time spent waiting on a question.
    #[serde(default = "timeout_not_given")]
    pub timeout_minutes: u32,
    /// Notify when a run of it completes. Failures and usage limits notify without this (the apps'
    /// notification setting decides whether any do).
    #[serde(default)]
    pub notify_on_success: bool,
    /// Shell commands the run may use without asking, in OT's own format: literal words,
    /// optionally followed by a last word `*` for any arguments (`pnpm run social:x-post *`). Without full access a headless run refuses any command the
    /// project's settings do not allow, so a command an automation depends on goes here. Only a driver
    /// whose [`DriverCapabilities::allowed_commands`](crate::DriverCapabilities) is true takes
    /// them. Checked by `ot_automation::check_allowed_commands`.
    #[serde(default)]
    pub allowed_commands: Vec<String>,
    /// How many of its per-run worktrees to keep (1 to 50): after a run settles, older clean,
    /// fully pushed or merged ones are removed. Only applies to an automation that makes a new
    /// worktree per run.
    #[serde(default = "default_keep_worktrees")]
    pub keep_worktrees: u32,
    /// Also remove clean, fully pushed or merged per-run worktrees older than this many days
    /// (1 to 3650); none means no age limit.
    #[serde(default)]
    pub keep_days: Option<u32>,
    /// Tags every run of it gets, at most [`MAX_RUN_TAGS`] (plan a499dbeb, A15).
    #[serde(default)]
    pub tags: Vec<String>,
}

impl Serialize for AutomationDraft {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // The derive's inherent function, not this one.
        Self::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for AutomationDraft {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // The derive's inherent function, not this one.
        let mut draft = Self::deserialize(deserializer)?;
        if draft.timeout_minutes == TIMEOUT_NOT_GIVEN {
            draft.timeout_minutes = draft.action.default_timeout_minutes();
        }
        Ok(draft)
    }
}

impl AutomationDraft {
    /// The shell line it runs; none for a prompt.
    #[must_use]
    pub fn command(&self) -> Option<&str> {
        match &self.action {
            AutomationAction::Prompt => None,
            AutomationAction::Command { command } => Some(command),
        }
    }

    /// Whether going from this draft to `new` changes what a person approved of a command (C5):
    /// the command itself, what starts it, or where it runs.
    #[must_use]
    pub fn command_needs_approval_again(&self, new: &Self) -> bool {
        (self.command().is_some() || new.command().is_some())
            && (self.action != new.action
                || self.spec != new.spec
                || self.timezone != new.timezone
                || self.workspace != new.workspace)
    }
}

/// Who created an automation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutomationCreatedVia {
    /// A person, in an app or `ot`; also the v1 importer.
    #[default]
    App,
    /// An agent, through the `automations` toolset of `ot-mcp`. Agents may change or delete only
    /// these.
    Mcp,
}

str_enum!(AutomationCreatedVia, "creator", { App => "app", Mcp => "mcp" });

/// Whether a person has accepted an automation an agent made. Only [`AutomationCreatedVia::Mcp`]
/// automations start `Pending`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalState {
    #[default]
    Approved,
    /// Waiting for the user: the automation stays disabled and cannot run, not even by "run now".
    Pending,
}

str_enum!(ApprovalState, "approval state", { Approved => "approved", Pending => "pending" });

/// An automation to create. The id is optional so the v1 importer can keep v1's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewAutomation {
    #[serde(default)]
    pub id: Option<AutomationId>,
    #[serde(flatten)]
    pub draft: AutomationDraft,
    /// Whether it starts enabled (the importer creates them disabled).
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    /// A v1 cron expression that could not be translated (shown on the detail screen).
    #[serde(default)]
    pub imported_cron: Option<String>,
    /// A caller-chosen key that makes a retried create return the automation the first try made.
    /// An agent must give one; the daemon ignores it from anyone else.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

const fn enabled_by_default() -> bool {
    true
}

/// An automation as stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Automation {
    pub id: AutomationId,
    #[serde(flatten)]
    pub draft: AutomationDraft,
    /// For [`Destination::Chat`]: the automation's own chat, set on its first fire. Cleared when
    /// the chat is deleted, so the next fire makes a new one.
    pub chat_id: Option<ChatId>,
    /// The instant interval fires count from: when the automation was created, enabled or edited.
    pub anchor_at: UnixMillis,
    pub enabled: bool,
    /// When it fires next; `None` while disabled, or after a `once` automation has fired.
    pub next_fire_at: Option<UnixMillis>,
    pub last_fired_at: Option<UnixMillis>,
    pub imported_cron: Option<String>,
    /// Who made it. Decided by the daemon from the connection, never taken from a request.
    #[serde(default)]
    pub created_via: AutomationCreatedVia,
    /// `Pending` until the user approves an agent-made automation in an app.
    #[serde(default)]
    pub approval_state: ApprovalState,
    pub deleted_at: Option<UnixMillis>,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

/// Why a run exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutomationRunTrigger {
    /// The clock reached its fire time.
    Schedule,
    /// A missed fire, run late.
    CatchUp,
    /// The user asked for it now.
    RunNow,
    /// A continuation of a run that stopped on a usage limit, started after the limit lifted.
    Resume,
    /// A delivery to the automation's webhook URL (or `ot automation fire`).
    Webhook,
    /// An issue was opened.
    Issue,
    /// A pull request was opened.
    PullRequest,
}

str_enum!(AutomationRunTrigger, "run trigger", {
    Schedule => "schedule", CatchUp => "catchUp", RunNow => "runNow", Resume => "resume",
    Webhook => "webhook", Issue => "issue", PullRequest => "pullRequest",
});

impl AutomationRunTrigger {
    /// Whether something outside this computer started the run, so what it was given is untrusted
    /// and cannot be made again from what is stored.
    #[must_use]
    pub const fn is_outside(self) -> bool {
        matches!(self, Self::Webhook | Self::Issue | Self::PullRequest)
    }
}

/// The most tags a run has, its automation's fixed ones included (plan a499dbeb, A15).
pub const MAX_RUN_TAGS: usize = 10;

/// The most keys an automation's saved state has (`ot state`, plan 01a2cfe3, B4).
pub const MAX_STATE_KEYS: usize = 100;
/// The longest key of an automation's saved state, in characters.
pub const MAX_STATE_KEY_CHARS: usize = 100;
/// The largest value of an automation's saved state, in bytes.
pub const MAX_STATE_VALUE_BYTES: usize = 64 * 1024;

/// What an automation run is about (plan a499dbeb, A15): one per run. Stored as JSON in
/// `automation_runs.subject`, and found by its [`RunSubject::reference`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RunSubject {
    /// `title` and `url` are as they were when it was set; no title when the service could not be asked.
    Issue {
        repository_id: RepositoryId,
        tracker: IssueTrackerKind,
        /// What the tracker calls it: `42` on a forge, `ENG-42` on Linear or Jira.
        key: String,
        title: String,
        url: String,
    },
    PullRequest {
        repository_id: RepositoryId,
        number: u64,
        title: String,
        url: String,
    },
    Thread {
        chat_id: ChatId,
    },
    Url {
        url: String,
    },
}

impl RunSubject {
    /// What two runs about the same thing share, whatever its title was: `issue:<repository>:42`.
    #[must_use]
    pub fn reference(&self) -> String {
        match self {
            Self::Issue {
                repository_id, key, ..
            } => format!("issue:{repository_id}:{key}"),
            Self::PullRequest {
                repository_id,
                number,
                ..
            } => format!("pullRequest:{repository_id}:{number}"),
            Self::Thread { chat_id } => format!("thread:{chat_id}"),
            Self::Url { url } => format!("url:{url}"),
        }
    }
}

/// Where an automation run is. `Queued`, `Running` and `Waiting` are open; the rest are settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AutomationRunStatus {
    Queued,
    Running,
    /// A command waiting for a person to answer its question: its timeout is paused.
    Waiting,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
    /// The turn ended on a subscription usage limit.
    UsageLimited,
    /// The scheduler chose not to run it (a missed fire, or the previous run was still going).
    Skipped,
}

str_enum!(AutomationRunStatus, "run status", {
    Queued => "QUEUED", Running => "RUNNING", Waiting => "WAITING", Completed => "COMPLETED",
    Failed => "FAILED", Cancelled => "CANCELLED", Interrupted => "INTERRUPTED", UsageLimited => "USAGE_LIMITED",
    Skipped => "SKIPPED",
});

impl AutomationRunStatus {
    /// Whether the run is still going: waiting for its turn, running, or waiting for an answer.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Waiting)
    }

    /// The run status mirroring a turn's.
    #[must_use]
    pub const fn from_turn(status: TurnStatus) -> Self {
        match status {
            TurnStatus::Queued => Self::Queued,
            TurnStatus::Running => Self::Running,
            TurnStatus::Completed => Self::Completed,
            TurnStatus::Failed => Self::Failed,
            TurnStatus::Cancelled => Self::Cancelled,
            TurnStatus::Interrupted => Self::Interrupted,
        }
    }
}

/// One fire of an automation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRun {
    pub id: AutomationRunId,
    #[serde(flatten, with = "crate::former_names::automation_id")]
    pub automation_id: AutomationId,
    pub trigger: AutomationRunTrigger,
    pub status: AutomationRunStatus,
    /// The chat and turn that ran it; none for a skipped run, or once the chat is hard-deleted.
    pub chat_id: Option<ChatId>,
    pub turn_id: Option<ChatTurnId>,
    /// The checkout it worked in and its path, as they were when it fired. A new worktree is only
    /// known once the turn starts.
    pub checkout_id: Option<CheckoutId>,
    pub checkout_path: Option<String>,
    /// The fire time this run is for.
    pub scheduled_for: UnixMillis,
    /// How it ended, in a line.
    pub outcome: Option<String>,
    pub usage_limit_window: Option<String>,
    /// When the usage limit lifts, in Unix seconds (as the agent reports it).
    pub usage_limit_resets_at: Option<i64>,
    pub created_at: UnixMillis,
    pub started_at: Option<UnixMillis>,
    pub finished_at: Option<UnixMillis>,
    /// For a `resume` run: the usage-limited run it continues.
    #[serde(default)]
    pub resume_of: Option<AutomationRunId>,
    /// For a `USAGE_LIMITED` run that was left as it is: why it was not resumed.
    #[serde(default)]
    pub held_reason: Option<String>,
    /// How many tool calls were refused for lack of permission while the run went: by the CLI, or
    /// by otd because nobody answered (questions included). A run that settled `COMPLETED` with
    /// some did not do what it was asked to: the agent reports success either way, so apps warn
    /// on it.
    #[serde(default)]
    pub permission_denials: u32,
    /// What the first [`MAX_REFUSED_COMMANDS`] requests nobody answered asked for, oldest first,
    /// each on one short line ([`crate::PermissionRequest::asked_for`]). `permission_denials` counts these and
    /// the rest; a refusal by the CLI is only counted, as it does not say what the call was.
    #[serde(default)]
    pub refused_commands: Vec<String>,
    /// What its turn cost in US dollars, once the agent reported it. Carried on the run so an
    /// automation's history shows costs without reading each turn (plan f7745a8b).
    #[serde(default)]
    pub cost_usd: Option<f64>,
    /// The run completed with nothing to report (an empty reply or only [`QUIET_TOKEN`]): its chat
    /// was settled and nobody was notified.
    #[serde(default)]
    pub quiet: bool,
    /// Why a `QUEUED` run waits: its automation's earlier runs or its checkout have to be free first
    /// ([`Overlap`]), or a Steer automation's prompt could not join the running turn.
    #[serde(default)]
    pub queued_reason: Option<String>,
    /// What a command run has that a prompt run does not; none for a prompt.
    #[serde(default)]
    pub command: Option<CommandRun>,
    /// What it is about; none when nothing said.
    #[serde(default)]
    pub subject: Option<RunSubject>,
    /// At most [`MAX_RUN_TAGS`], in the order they were added.
    #[serde(default)]
    pub tags: Vec<String>,
}

/// The most [`AutomationRun::refused_commands`] holds.
pub const MAX_REFUSED_COMMANDS: u32 = 3;

impl AutomationRun {
    /// How many refusals [`AutomationRun::refused_commands`] does not name.
    #[must_use]
    pub fn refused_unnamed(&self) -> u32 {
        let named = u32::try_from(self.refused_commands.len()).unwrap_or(u32::MAX);
        self.permission_denials.saturating_sub(named)
    }

    /// The refused commands in a line: "`git fetch`, `gh pr list` and 2 more". `None` when there
    /// is none to name.
    #[must_use]
    pub fn refused_line(&self) -> Option<String> {
        if self.refused_commands.is_empty() {
            return None;
        }
        let named: Vec<String> = self
            .refused_commands
            .iter()
            .map(|command| format!("`{command}`"))
            .collect();
        let named = named.join(", ");
        Some(match self.refused_unnamed() {
            0 => named,
            rest => format!("{named} and {rest} more"),
        })
    }

    /// How long it has run by `now`, in milliseconds, leaving out the time it waited on questions
    /// (C8): what its timeout is compared with. `None` before it starts.
    #[must_use]
    pub fn running_ms(&self, now: UnixMillis) -> Option<i64> {
        let until = self.finished_at.unwrap_or(now).0;
        let total = until.saturating_sub(self.started_at?.0);
        let paused = self.command.as_ref().map_or(0, |command| {
            let open = command
                .waiting_since
                .map_or(0, |since| until.saturating_sub(since.0).max(0));
            command.paused_ms.saturating_add(open)
        });
        Some(total.saturating_sub(paused))
    }
}

/// The command half of a [`AutomationRun`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandRun {
    /// The shell line, as the automation had it when it fired.
    pub command: String,
    /// The process that leads its process group, once started.
    pub pid: Option<u32>,
    /// When that process started: tells it from a later one given the same pid.
    pub process_started_at: Option<UnixMillis>,
    pub exit_code: Option<i32>,
    /// How many times it was resumed by itself after an interruption, at most [`MAX_AUTO_RESUMES`].
    /// Resuming it by hand starts the count again.
    pub resume_count: u32,
    /// Milliseconds spent waiting on questions that are over.
    pub paused_ms: i64,
    /// Since when it waits on the question open now; set exactly while `WAITING`.
    pub waiting_since: Option<UnixMillis>,
    pub log_path: Option<String>,
    /// The finished step whose name came back with another command, which stopped the run (C15).
    /// Such a run cannot be resumed, only started over.
    #[serde(default)]
    pub changed_step: Option<String>,
    /// When its log, steps and questions were deleted: 30 days after it ended, or with its
    /// automation. Such a run cannot be resumed, only started over.
    #[serde(default)]
    pub cleaned_at: Option<UnixMillis>,
}

/// How long the log, steps and questions of a command run stay after it ended (C13).
pub const COMMAND_RUN_RETENTION_MILLIS: i64 = 30 * 24 * 60 * 60 * 1000;

/// The most of a step's output that is saved (C13).
pub const MAX_STEP_OUTPUT_BYTES: usize = 1024 * 1024;

/// A finished step of a command run (`ot step`). A resumed run gets its output back instead of
/// running it again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandStep {
    pub run_id: AutomationRunId,
    /// Unique in the run.
    pub name: String,
    /// The command it ran. The same name with another command stops the run (C15).
    pub command: String,
    /// What it printed, at most [`MAX_STEP_OUTPUT_BYTES`]. Bytes: a command may print anything.
    pub output: Vec<u8>,
    /// Whether it printed more than was kept.
    pub output_truncated: bool,
    pub finished_at: UnixMillis,
}

/// The last failure of a step that has not finished (`ot step`): shown, never acted on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandStepFailure {
    pub run_id: AutomationRunId,
    pub name: String,
    pub command: String,
    /// As a shell reports it: 128 + n when signal n ended it.
    pub exit_code: i32,
    pub failed_at: UnixMillis,
}

/// A question a command run asks a person (`ot ask`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewCommandQuestion {
    pub run_id: AutomationRunId,
    /// Unique in the run.
    pub name: String,
    pub title: String,
    /// The answers to pick from, at least one.
    pub choices: Vec<String>,
    /// When it stops waiting; none waits for as long as it takes.
    #[serde(default)]
    pub deadline: Option<UnixMillis>,
}

/// A [`NewCommandQuestion`] as stored, with its answer once there is one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandQuestion {
    #[serde(flatten)]
    pub question: NewCommandQuestion,
    pub asked_at: UnixMillis,
    pub answer: Option<CommandAnswer>,
}

/// A person's answer to a [`CommandQuestion`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandAnswer {
    /// One of the question's choices.
    pub choice: String,
    pub note: Option<String>,
    pub answered_at: UnixMillis,
    pub answered_by: AnsweredBy,
}

/// Where a person answered a [`CommandQuestion`]. Agents cannot (C12).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AnsweredBy {
    /// The app on the daemon's computer.
    App,
    /// A paired device.
    Phone,
    /// The `ot` command line.
    Cli,
}

str_enum!(AnsweredBy, "answer source", { App => "app", Phone => "phone", Cli => "cli" });

/// What an automation run's agent replies with when it has nothing to report.
pub const QUIET_TOKEN: &str = "[[quiet]]";

/// The line every automation run's prompt starts with, telling the agent about [`QUIET_TOKEN`].
pub const QUIET_PREAMBLE: &str = "This is an unattended automation run. If there is nothing to report, reply with only [[quiet]].";

/// Whether a run's reply says nothing: empty, or only [`QUIET_TOKEN`].
#[must_use]
pub fn reply_is_quiet(reply: &str) -> bool {
    let reply = reply.trim();
    reply.is_empty() || reply == QUIET_TOKEN
}

/// What starts an automation, in words: "Weekdays at 09:00", "Every 30 minutes", "Once on 3 Dec at 14:00".
#[must_use]
pub fn describe(spec: &AutomationSpec) -> String {
    match spec {
        AutomationSpec::AtTime { time, weekdays } => {
            format!("{} at {time}", describe_days(weekdays))
        }
        AutomationSpec::Once { at } => describe_once(at),
        AutomationSpec::Interval { every: 1, unit } => format!("Every {}", unit.singular()),
        AutomationSpec::Interval { every, unit } => {
            format!("Every {every} {}", unit.as_str())
        }
        AutomationSpec::Cron { expression } => describe_cron(expression),
        AutomationSpec::Webhook => "On webhook".to_owned(),
        AutomationSpec::IssueOpened { .. } => "When an issue is opened".to_owned(),
        AutomationSpec::PullRequestOpened { .. } => "When a pull request is opened".to_owned(),
    }
}

/// [`describe`] with the automation's time zone: "Weekdays at 09:00 (Europe/London)".
#[must_use]
pub fn describe_in_zone(spec: &AutomationSpec, timezone: &str) -> String {
    match spec {
        // An interval is a length of time, so a zone says nothing about it.
        AutomationSpec::Interval { .. } => describe(spec),
        _ if spec.outside_trigger().is_some() => describe(spec),
        _ => format!("{} ({timezone})", describe(spec)),
    }
}

/// A cron expression in words when it has a plain shape ("Weekdays at 09:00", "Every 15 minutes",
/// "On day 1 of each month at 03:00"), else `Cron <expression>`.
fn describe_cron(expression: &str) -> String {
    CronFields::parse(expression)
        .ok()
        .and_then(|fields| describe_fields(&fields))
        .unwrap_or_else(|| {
            format!(
                "Cron {}",
                expression.split_whitespace().collect::<Vec<_>>().join(" ")
            )
        })
}

fn describe_fields(f: &CronFields) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let minutes = f.minute_list();
    let hours = f.hour_list();
    let every_hour = hours.len() == 24;
    let every_month = f.months.count_ones() == 12;

    // The day part. `None` when it needs more than words can say here.
    let both = f.days_restricted && f.weekdays_restricted;
    if both {
        return None;
    }
    let mut days = if f.days_restricted {
        let list = (1..=31u32)
            .filter(|d| f.days & (1 << d) != 0)
            .map(|d| d.to_string())
            .collect::<Vec<_>>();
        let plural = if list.len() == 1 { "day" } else { "days" };
        format!("On {plural} {} of the month", list.join(", "))
    } else if f.weekdays_restricted {
        let list: Vec<Weekday> = [
            (1, Weekday::Mon),
            (2, Weekday::Tue),
            (3, Weekday::Wed),
            (4, Weekday::Thu),
            (5, Weekday::Fri),
            (6, Weekday::Sat),
            (0, Weekday::Sun),
        ]
        .into_iter()
        .filter(|(bit, _)| f.weekdays & (1 << bit) != 0)
        .map(|(_, day)| day)
        .collect();
        describe_days(&list)
    } else {
        "Every day".to_owned()
    };
    if !every_month {
        let list = (1..=12usize)
            .filter(|m| f.months & (1 << m) != 0)
            .filter_map(|m| MONTHS.get(m - 1).copied())
            .collect::<Vec<_>>();
        days = format!("{days} in {}", list.join(", "));
    }
    let plain_days = !f.days_restricted && !f.weekdays_restricted && every_month;

    // A step that divides the hour, from minute 0: "Every 15 minutes".
    if every_hour && minutes.len() > 1 && minutes.first() == Some(&0) {
        let step = minutes.get(1).copied()?;
        let even = 60 % step == 0
            && minutes.len() == usize::try_from(60 / step).ok()?
            && minutes.iter().zip(0u32..).all(|(m, i)| *m == i * step);
        if even && plain_days {
            return Some(format!("Every {step} minutes"));
        }
    }
    let at = |m: u32, h: u32| format!("{h:02}:{m:02}");
    if every_hour {
        let list = minutes
            .iter()
            .map(|m| format!(":{m:02}"))
            .collect::<Vec<_>>();
        let hourly = format!("Hourly at {}", list.join(", "));
        return Some(if plain_days {
            hourly
        } else {
            format!("{days}, {}", hourly.to_lowercase())
        });
    }
    if minutes.len() * hours.len() > 6 {
        return None;
    }
    let times = hours
        .iter()
        .flat_map(|h| minutes.iter().map(move |m| at(*m, *h)))
        .collect::<Vec<_>>();
    Some(format!("{days} at {}", times.join(", ")))
}

fn describe_days(weekdays: &[Weekday]) -> String {
    let mut days = weekdays.to_vec();
    days.sort_unstable();
    days.dedup();
    match days.as_slice() {
        [] => "Never".to_owned(),
        [day] => day.plural().to_owned(),
        days if days.len() == 7 => "Every day".to_owned(),
        days if *days == Weekday::WEEKDAYS => "Weekdays".to_owned(),
        [Weekday::Sat, Weekday::Sun] => "Weekends".to_owned(),
        days => days
            .iter()
            .map(|day| day.short())
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// "Once on 3 Dec at 14:00" from `YYYY-MM-DDTHH:MM`; a value in another shape is shown as it is.
fn describe_once(at: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let parsed = at.split_once('T').and_then(|(date, time)| {
        let mut parts = date.split('-');
        let (_year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
        let month: usize = month.parse().ok()?;
        let day: u32 = day.parse().ok()?;
        let month = MONTHS.get(month.checked_sub(1)?)?;
        Some(format!("Once on {day} {month} at {time}"))
    });
    parsed.unwrap_or_else(|| format!("Once at {at}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_each_kind() {
        let at_time = |weekdays: &[Weekday]| AutomationSpec::AtTime {
            time: "09:00".to_owned(),
            weekdays: weekdays.to_vec(),
        };
        assert_eq!(describe(&at_time(&Weekday::WEEKDAYS)), "Weekdays at 09:00");
        assert_eq!(
            describe(&at_time(&[Weekday::Sun, Weekday::Sat])),
            "Weekends at 09:00"
        );
        assert_eq!(describe(&at_time(&[Weekday::Mon])), "Mondays at 09:00");
        assert_eq!(
            describe(&at_time(&[Weekday::Fri, Weekday::Mon, Weekday::Wed])),
            "Mon, Wed, Fri at 09:00"
        );
        assert_eq!(describe(&at_time(Weekday::ALL)), "Every day at 09:00");
        assert_eq!(
            describe(&AutomationSpec::Interval {
                every: 30,
                unit: IntervalUnit::Minutes
            }),
            "Every 30 minutes"
        );
        assert_eq!(
            describe(&AutomationSpec::Interval {
                every: 1,
                unit: IntervalUnit::Hours
            }),
            "Every hour"
        );
        assert_eq!(
            describe(&AutomationSpec::Once {
                at: "2026-12-03T14:00".to_owned()
            }),
            "Once on 3 Dec at 14:00"
        );
        assert_eq!(
            describe_in_zone(&at_time(&Weekday::WEEKDAYS), "Europe/London"),
            "Weekdays at 09:00 (Europe/London)"
        );
    }

    #[test]
    fn describes_cron_in_words_where_it_can() {
        let cron = |expression: &str| {
            describe(&AutomationSpec::Cron {
                expression: expression.to_owned(),
            })
        };
        assert_eq!(cron("30 9 * * 1-5"), "Weekdays at 09:30");
        assert_eq!(cron("0 8 * * 0"), "Sundays at 08:00");
        assert_eq!(cron("0 9,17 * * *"), "Every day at 09:00, 17:00");
        assert_eq!(cron("*/15 * * * *"), "Every 15 minutes");
        assert_eq!(cron("0,30 * * * *"), "Every 30 minutes");
        assert_eq!(cron("0,20 * * * *"), "Hourly at :00, :20");
        assert_eq!(cron("0 3 1 * *"), "On day 1 of the month at 03:00");
        assert_eq!(
            cron("0 3 1,15 jan,jul *"),
            "On days 1, 15 of the month in Jan, Jul at 03:00"
        );
        assert_eq!(cron("0 9 * 6 mon"), "Mondays in Jun at 09:00");
        // Beyond words: the expression itself, normalised.
        assert_eq!(cron("0 9 13 * fri"), "Cron 0 9 13 * fri");
        assert_eq!(cron("*/7  9-17  * * *"), "Cron */7 9-17 * * *");
        assert_eq!(cron("* * * * *"), "Cron * * * * *");
        assert_eq!(cron("nonsense"), "Cron nonsense");
    }

    #[test]
    fn a_cron_spec_is_tagged_by_kind() -> Result<(), serde_json::Error> {
        let json = r#"{"kind":"cron","expression":"0 9 * * 1-5"}"#;
        let spec: AutomationSpec = serde_json::from_str(json)?;
        assert_eq!(
            spec,
            AutomationSpec::Cron {
                expression: "0 9 * * 1-5".to_owned()
            }
        );
        assert_eq!(serde_json::to_string(&spec)?, json);
        Ok(())
    }

    #[test]
    fn a_spec_is_tagged_by_kind() -> Result<(), serde_json::Error> {
        let json = r#"{"kind":"atTime","time":"09:00","weekdays":["mon","tue"]}"#;
        let spec: AutomationSpec = serde_json::from_str(json)?;
        assert_eq!(
            spec,
            AutomationSpec::AtTime {
                time: "09:00".to_owned(),
                weekdays: vec![Weekday::Mon, Weekday::Tue]
            }
        );
        assert_eq!(serde_json::to_string(&spec)?, json);
        let interval = r#"{"kind":"interval","every":30,"unit":"minutes"}"#;
        let spec: AutomationSpec = serde_json::from_str(interval)?;
        assert_eq!(serde_json::to_string(&spec)?, interval);
        Ok(())
    }

    /// A draft as a client or a store wrote it before commands existed.
    const OLD_DRAFT: &str = r#"{"name":"Triage","prompt":"Look","driver":"claude",
        "workspace":{"kind":"newWorktree","repositoryId":"01a2785b-0000-7000-8000-0000000000a1",
                     "baseBranch":null},
        "spec":{"kind":"webhook"},"timezone":"UTC"}"#;

    #[test]
    fn a_draft_from_before_commands_is_a_prompt_that_skips() -> Result<(), serde_json::Error> {
        let draft: AutomationDraft = serde_json::from_str(OLD_DRAFT)?;
        assert_eq!(draft.action, AutomationAction::Prompt);
        assert_eq!(draft.overlap, Overlap::Skip, "a webhook one included");
        assert_eq!(draft.if_interrupted, IfInterrupted::Fail);
        assert_eq!(draft.agent_access, ChatAccess::Supervised);
        assert_eq!(draft.timeout_minutes, 15);
        // Flattened into a new automation, as it is sent, and back.
        let new: NewAutomation = serde_json::from_str(OLD_DRAFT)?;
        assert_eq!(new.draft, draft);
        let again: NewAutomation = serde_json::from_str(&serde_json::to_string(&new)?)?;
        assert_eq!(again, new);
        Ok(())
    }

    #[test]
    fn the_item_specs_and_tags_round_trip() -> Result<(), serde_json::Error> {
        let issue = r#"{"kind":"issueOpened","authors":{"kind":"meAnd","names":["octocat"]},"labels":["bug"]}"#;
        let pull = r#"{"kind":"pullRequestOpened","authors":{"kind":"anyone"},"labels":[],"checkOut":true,"fromForks":true}"#;
        for (json, trigger, words) in [
            (
                issue,
                AutomationRunTrigger::Issue,
                "When an issue is opened",
            ),
            (
                pull,
                AutomationRunTrigger::PullRequest,
                "When a pull request is opened",
            ),
        ] {
            let spec: AutomationSpec = serde_json::from_str(json)?;
            assert_eq!(serde_json::to_string(&spec)?, json);
            assert_eq!(spec.outside_trigger(), Some(trigger));
            assert!(spec.watches_items() && trigger.is_outside());
            assert_eq!(Overlap::default_for(&spec), Overlap::Queue);
            assert_eq!(describe_in_zone(&spec, "UTC"), words);
        }
        // Only the user's own, whatever the label, and no code of the pull request, unless it says.
        assert_eq!(
            serde_json::from_str::<AutomationSpec>(r#"{"kind":"pullRequestOpened"}"#)?,
            AutomationSpec::PullRequestOpened {
                authors: ItemAuthors::Me,
                labels: Vec::new(),
                check_out: false,
                from_forks: false,
            }
        );

        let mut draft: AutomationDraft = serde_json::from_str(OLD_DRAFT)?;
        assert!(draft.tags.is_empty(), "a draft from before tags");
        draft.tags = vec!["triage".to_owned()];
        let again: AutomationDraft = serde_json::from_str(&serde_json::to_string(&draft)?)?;
        assert_eq!(again, draft);
        Ok(())
    }

    #[test]
    fn a_subject_is_found_whatever_its_title_was() -> Result<(), serde_json::Error> {
        let repository_id = RepositoryId::new_v7();
        let issue = |title: &str| RunSubject::Issue {
            repository_id,
            tracker: IssueTrackerKind::GitHub,
            key: "42".to_owned(),
            title: title.to_owned(),
            url: "https://github.com/a/b/issues/42".to_owned(),
        };
        let pull = RunSubject::PullRequest {
            repository_id,
            number: 42,
            title: "Fix".to_owned(),
            url: "https://github.com/a/b/pull/42".to_owned(),
        };
        assert_eq!(issue("Old").reference(), issue("New").reference());
        assert_ne!(issue("Old").reference(), pull.reference());
        let chat_id = ChatId::new_v7();
        let url = "https://example.com".to_owned();
        for subject in [
            issue("Old"),
            pull,
            RunSubject::Thread { chat_id },
            RunSubject::Url { url },
        ] {
            let again: RunSubject = serde_json::from_str(&serde_json::to_string(&subject)?)?;
            assert_eq!(again, subject);
        }
        Ok(())
    }

    #[test]
    fn a_command_draft_needs_no_prompt_fields() -> Result<(), serde_json::Error> {
        let json = r#"{"name":"Build","action":{"kind":"command","command":"make"},
            "overlap":{"kind":"parallel","limit":3},"ifInterrupted":"resume",
            "workspace":{"kind":"newWorktree","repositoryId":"01a2785b-0000-7000-8000-0000000000a1",
                         "baseBranch":null},
            "spec":{"kind":"cron","expression":"0 9 * * *"},"timezone":"UTC"}"#;
        let draft: AutomationDraft = serde_json::from_str(json)?;
        assert_eq!(draft.command(), Some("make"));
        assert_eq!(draft.overlap, Overlap::Parallel { limit: 3 });
        assert_eq!(draft.if_interrupted, IfInterrupted::Resume);
        assert_eq!(draft.timeout_minutes, 60, "an hour unless it says");
        let again: AutomationDraft = serde_json::from_str(&serde_json::to_string(&draft)?)?;
        assert_eq!(again, draft);
        assert_eq!(Overlap::default_for(&draft.spec), Overlap::Skip);
        assert_eq!(
            Overlap::default_for(&AutomationSpec::Webhook),
            Overlap::Queue
        );
        Ok(())
    }

    #[test]
    fn a_run_names_its_refused_commands_and_counts_the_rest() -> Result<(), serde_json::Error> {
        // As an otd from before `refusedCommands` sends it.
        let mut run: AutomationRun = serde_json::from_value(serde_json::json!({
            "id": AutomationRunId::new_v7(), "automationId": AutomationId::new_v7(),
            "trigger": "schedule", "status": "COMPLETED", "scheduledFor": 0, "createdAt": 0,
            "permissionDenials": 2,
        }))?;
        assert!(run.subject.is_none() && run.tags.is_empty());
        assert_eq!(run.refused_line(), None, "the CLI's refusals have no name");
        run.refused_commands = vec!["git fetch".to_owned(), "gh pr list".to_owned()];
        assert_eq!(
            run.refused_line().as_deref(),
            Some("`git fetch`, `gh pr list`")
        );
        run.permission_denials = 5;
        assert_eq!(
            run.refused_line().as_deref(),
            Some("`git fetch`, `gh pr list` and 3 more")
        );
        Ok(())
    }

    #[test]
    fn time_waiting_on_a_question_is_not_running_time() {
        let mut run = AutomationRun {
            id: AutomationRunId::new_v7(),
            automation_id: AutomationId::new_v7(),
            trigger: AutomationRunTrigger::Schedule,
            status: AutomationRunStatus::Waiting,
            chat_id: None,
            turn_id: None,
            checkout_id: None,
            checkout_path: None,
            scheduled_for: UnixMillis(0),
            outcome: None,
            usage_limit_window: None,
            usage_limit_resets_at: None,
            created_at: UnixMillis(0),
            started_at: None,
            finished_at: None,
            resume_of: None,
            held_reason: None,
            permission_denials: 0,
            refused_commands: Vec::new(),
            cost_usd: None,
            quiet: false,
            queued_reason: None,
            subject: None,
            tags: Vec::new(),
            command: Some(CommandRun {
                command: "make".to_owned(),
                pid: None,
                process_started_at: None,
                exit_code: None,
                resume_count: 0,
                paused_ms: 200,
                waiting_since: Some(UnixMillis(1_600)),
                log_path: None,
                changed_step: None,
                cleaned_at: None,
            }),
        };
        assert!(run.status.is_open());
        assert_eq!(run.running_ms(UnixMillis(5_000)), None, "not started");
        run.started_at = Some(UnixMillis(1_000));
        // 600 ms before the open question, less 200 ms on an earlier one.
        assert_eq!(run.running_ms(UnixMillis(5_000)), Some(400));
        assert_eq!(run.running_ms(UnixMillis(9_000)), Some(400), "paused");
        run.command = None;
        assert_eq!(run.running_ms(UnixMillis(5_000)), Some(4_000));
    }

    #[test]
    fn statuses_round_trip_as_text() -> Result<(), AutomationParseError> {
        for status in AutomationRunStatus::ALL {
            assert_eq!(status.as_str().parse::<AutomationRunStatus>()?, *status);
        }
        assert_eq!(AutomationRunStatus::UsageLimited.as_str(), "USAGE_LIMITED");
        assert!("nope".parse::<AutomationRunStatus>().is_err());
        Ok(())
    }
}

// ---- Webhook automations (plan 01a2a1b8, W7 to W10) -----------------------------------------------

/// The most conditions a webhook filter holds (W9).
pub const WEBHOOK_MAX_CONDITIONS: usize = 16;
/// The longest a signed timestamp may be from now, in seconds, unless the automation says otherwise.
pub const WEBHOOK_DEFAULT_TOLERANCE_SECS: u32 = 300;
/// Default rate caps per automation (W9).
pub const WEBHOOK_DEFAULT_PER_MINUTE: u32 = 10;
pub const WEBHOOK_DEFAULT_PER_HOUR: u32 = 100;
/// How long a delivery's body and rendered prompt are kept, and how long its outcome row is (W10).
/// The relay inbox's copy of a delivery is kept as long as its body, counted from when it was
/// handled.
pub const WEBHOOK_BODY_RETENTION_MILLIS: i64 = 7 * 24 * 60 * 60 * 1000;
pub const WEBHOOK_ROW_RETENTION_MILLIS: i64 = 30 * 24 * 60 * 60 * 1000;
/// How many deliveries the view lists, newest first (W10).
pub const WEBHOOK_VIEW_LIMIT: u32 = 200;

/// How a sender signs its requests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WebhookPreset {
    /// HMAC-SHA256 over `<timestamp>.<body>`, the timestamp in a header.
    #[default]
    Generic,
    /// GitHub's `X-Hub-Signature-256`; it has no timestamp, so `X-GitHub-Delivery` dedupes.
    Github,
}

str_enum!(WebhookPreset, "webhook preset", { Generic => "generic", Github => "github" });

/// Where a condition or a key reads its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WebhookSource {
    /// A request header, by name (case-insensitive).
    Header,
    /// A path into the JSON body, `a.b.0.c`.
    Body,
}

str_enum!(WebhookSource, "webhook source", { Header => "header", Body => "body" });

/// How a condition compares (W9: no regex).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WebhookOperator {
    Equals,
    Contains,
    Exists,
}

str_enum!(WebhookOperator, "webhook operator", {
    Equals => "equals", Contains => "contains", Exists => "exists",
});

/// One filter condition: all of an automation's conditions must match for a delivery to run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookCondition {
    pub source: WebhookSource,
    pub path: String,
    pub operator: WebhookOperator,
    /// The value compared with; none for `exists`.
    #[serde(default)]
    pub value: Option<String>,
}

/// A header or body path whose value identifies a delivery for dedupe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookKeyPath {
    pub source: WebhookSource,
    pub path: String,
}

/// A webhook automation's settings, stored as JSON in `automation_webhooks.config`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebhookConfig {
    pub preset: WebhookPreset,
    /// How far a signed timestamp may be from now, in seconds.
    pub timestamp_tolerance_secs: u32,
    pub conditions: Vec<WebhookCondition>,
    /// Where a duplicate key is read from; remembered for 7 days. None turns dedupe off (the
    /// `github` preset defaults it to `X-GitHub-Delivery`).
    pub dedupe_key: Option<WebhookKeyPath>,
    /// After a delivery fires, later ones inside this many seconds are recorded as coalesced.
    /// 0 is off.
    pub coalesce_window_secs: u32,
    pub rate_per_minute: u32,
    pub rate_per_hour: u32,
}

impl Default for WebhookConfig {
    fn default() -> Self {
        Self {
            preset: WebhookPreset::Generic,
            timestamp_tolerance_secs: WEBHOOK_DEFAULT_TOLERANCE_SECS,
            conditions: Vec::new(),
            dedupe_key: None,
            coalesce_window_secs: 0,
            rate_per_minute: WEBHOOK_DEFAULT_PER_MINUTE,
            rate_per_hour: WEBHOOK_DEFAULT_PER_HOUR,
        }
    }
}

impl WebhookConfig {
    /// Whether the config is allowed: at most [`WEBHOOK_MAX_CONDITIONS`] conditions, each with a
    /// path, and a value unless it is `exists`; rate caps above zero.
    ///
    /// # Errors
    /// A line saying what is wrong.
    pub fn validate(&self) -> Result<(), String> {
        if self.conditions.len() > WEBHOOK_MAX_CONDITIONS {
            return Err(format!(
                "a webhook filter holds at most {WEBHOOK_MAX_CONDITIONS} conditions"
            ));
        }
        for condition in &self.conditions {
            if condition.path.trim().is_empty() {
                return Err("a condition needs a header name or body path".to_owned());
            }
            if condition.operator != WebhookOperator::Exists && condition.value.is_none() {
                return Err(format!(
                    "{} needs a value to compare with",
                    condition.operator
                ));
            }
        }
        if self
            .dedupe_key
            .as_ref()
            .is_some_and(|key| key.path.trim().is_empty())
        {
            return Err("the dedupe key needs a header name or body path".to_owned());
        }
        if self.rate_per_minute == 0 || self.rate_per_hour == 0 {
            return Err("a rate cap must be at least 1".to_owned());
        }
        if self.timestamp_tolerance_secs == 0 {
            return Err("the timestamp tolerance must be at least 1 second".to_owned());
        }
        Ok(())
    }
}

/// What became of one delivery. Exactly one per delivery; only `Accepted` writes a run (W9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeliveryOutcome {
    Accepted,
    BadSignature,
    StaleTimestamp,
    Filtered,
    Duplicate,
    Coalesced,
    RateLimited,
    /// The automation's previous run was still going.
    Overlapping,
    /// Over the relay's body cap: metadata only.
    TooLarge,
    InvalidJson,
    /// Held at the relay past its 24 hours before otd pulled it.
    Expired,
}

str_enum!(DeliveryOutcome, "delivery outcome", {
    Accepted => "accepted", BadSignature => "badSignature", StaleTimestamp => "staleTimestamp",
    Filtered => "filtered", Duplicate => "duplicate", Coalesced => "coalesced",
    RateLimited => "rateLimited", Overlapping => "overlapping", TooLarge => "tooLarge",
    InvalidJson => "invalidJson", Expired => "expired",
});

/// An automation's relay endpoint. The secret itself is in the Keychain; `secret_ref` names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookEndpoint {
    #[serde(alias = "scheduleId")]
    pub automation_id: AutomationId,
    /// The relay's id for the endpoint (the account it belongs to).
    pub relay_endpoint_id: String,
    /// sha256 of the URL's token, hex; the token itself is never stored.
    pub token_hash: String,
    /// The Keychain item holding the HMAC secret.
    pub secret_ref: String,
    pub config: WebhookConfig,
    /// When the token or secret last changed.
    pub rotated_at: UnixMillis,
}

/// A delivery as recorded, for the deliveries view (W10).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookDelivery {
    pub id: WebhookDeliveryId,
    #[serde(alias = "scheduleId")]
    pub automation_id: AutomationId,
    /// The relay's id for the delivery; recording one twice is refused.
    pub relay_delivery_id: String,
    pub received_at: UnixMillis,
    pub outcome: DeliveryOutcome,
    pub reason: Option<String>,
    /// The request's headers as `[name, value]` pairs, secrets already redacted.
    pub headers: Vec<(String, String)>,
    /// The payload; none once pruned (7 days) or for `tooLarge`.
    pub body: Option<Vec<u8>>,
    /// The prompt the run got; none unless accepted, once pruned, or when `runs_command`.
    pub rendered_prompt: Option<String>,
    /// The delivery started a command, which reads it from its event file and has no prompt.
    #[serde(default)]
    pub runs_command: bool,
    pub run_id: Option<AutomationRunId>,
}

/// A delivery to record. The store assigns its id; `outcome` is anything but `Accepted` for
/// `record_webhook_delivery`, and ignored (it is `Accepted`) for `fire_webhook_automation`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewWebhookDelivery {
    pub relay_delivery_id: String,
    pub received_at: UnixMillis,
    pub outcome: DeliveryOutcome,
    pub reason: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// The value of the automation's dedupe key for this delivery, when it has one.
    pub dedupe_key: Option<String>,
}
