//! Scheduled runs: a prompt an agent runs on a clock, with nobody watching.
//!
//! A schedule says what to run ([`ScheduleDraft`]) and when ([`ScheduleSpec`]); each fire is a
//! [`ScheduleRun`] that wraps one chat turn. The types are plain data; computing the next fire
//! lives in `ot-schedule`, and the daemon alone does it, so clients never reason about time zones.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{
    ChatAccess, ChatId, ChatTurnId, CheckoutId, CronFields, RepositoryId, ScheduleId,
    ScheduleRunId, TurnStatus, UnixMillis,
};

/// A stored schedule value that is not one of the known names.
#[derive(Debug, thiserror::Error)]
#[error("not a known {what}: {value:?}")]
pub struct ScheduleParseError {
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
            type Err = ScheduleParseError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::ALL.iter().copied().find(|v| v.as_str() == s).ok_or_else(|| {
                    ScheduleParseError { what: $what, value: s.to_owned() }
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

/// The unit of an interval schedule.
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

/// When a schedule fires. Stored as JSON in `schedules.spec`, tagged by `kind`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ScheduleSpec {
    /// At a wall-clock `time` (`HH:MM`, 24-hour) in the schedule's time zone, on each of the
    /// `weekdays` (at least one).
    AtTime {
        time: String,
        weekdays: Vec<Weekday>,
    },
    /// Once, at a civil date-time (`YYYY-MM-DDTHH:MM`) in the schedule's time zone.
    Once { at: String },
    /// Every `every` `unit`s, counted from the schedule's anchor.
    Interval { every: u32, unit: IntervalUnit },
    /// A 5-field cron expression (`minute hour day-of-month month day-of-week`) read in the
    /// schedule's time zone, for patterns the other kinds cannot say. See [`CronFields`].
    Cron { expression: String },
}

/// What a fire does with its chat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Destination {
    /// A new chat per run.
    #[default]
    NewChat,
    /// One chat of the schedule's own, made on its first fire; each run is a new turn in it.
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
        /// decision 7). Absent in a schedule stored before, which reads as none.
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

/// A new worktree a scheduled turn asks the chat runner for when it starts: stored on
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

const fn default_timeout_minutes() -> u32 {
    15
}

/// How many per-run worktrees a schedule keeps unless it says otherwise.
pub const DEFAULT_KEEP_WORKTREES: u32 = 5;
/// The most per-run worktrees a schedule may ask to keep.
pub const MAX_KEEP_WORKTREES: u32 = 50;
/// The longest age limit, in days, a schedule may set for its per-run worktrees.
pub const MAX_KEEP_DAYS: u32 = 3650;

const fn default_keep_worktrees() -> u32 {
    DEFAULT_KEEP_WORKTREES
}

/// The editable part of a schedule: what `scheduling.create` takes and an edit replaces.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleDraft {
    pub name: String,
    pub prompt: String,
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
    pub workspace: Workspace,
    pub spec: ScheduleSpec,
    /// An IANA zone name such as `Europe/London`.
    pub timezone: String,
    #[serde(default)]
    pub misfire: MisfirePolicy,
    /// A run longer than this is cancelled (1 to 240).
    #[serde(default = "default_timeout_minutes")]
    pub timeout_minutes: u32,
    /// Notify when a run of it completes. Failures and usage limits notify without this (the apps'
    /// notification setting decides whether any do).
    #[serde(default)]
    pub notify_on_success: bool,
    /// Shell commands the run may use without asking, in OT's own format: literal words,
    /// optionally followed by a last word `*` for any arguments (`pnpm run social:x-post *`). Without full access a headless run refuses any command the
    /// project's settings do not allow, so a command a schedule depends on goes here. Only a driver
    /// whose [`DriverCapabilities::allowed_commands`](crate::DriverCapabilities) is true takes
    /// them. Checked by `ot_schedule::check_allowed_commands`.
    #[serde(default)]
    pub allowed_commands: Vec<String>,
    /// How many of its per-run worktrees to keep (1 to 50): after a run settles, older clean,
    /// fully pushed or merged ones are removed. Only applies to a schedule that makes a new
    /// worktree per run.
    #[serde(default = "default_keep_worktrees")]
    pub keep_worktrees: u32,
    /// Also remove clean, fully pushed or merged per-run worktrees older than this many days
    /// (1 to 3650); none means no age limit.
    #[serde(default)]
    pub keep_days: Option<u32>,
}

/// Who created a schedule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScheduleCreatedVia {
    /// A person, in an app or `ot`; also the v1 importer.
    #[default]
    App,
    /// An agent, through the `scheduling` toolset of `ot-mcp`. Agents may change or delete only
    /// these.
    Mcp,
}

str_enum!(ScheduleCreatedVia, "creator", { App => "app", Mcp => "mcp" });

/// Whether a person has accepted a schedule an agent made. Only [`ScheduleCreatedVia::Mcp`]
/// schedules start `Pending`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalState {
    #[default]
    Approved,
    /// Waiting for the user: the schedule stays disabled and cannot run, not even by "run now".
    Pending,
}

str_enum!(ApprovalState, "approval state", { Approved => "approved", Pending => "pending" });

/// A schedule to create. The id is optional so the v1 importer can keep v1's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSchedule {
    #[serde(default)]
    pub id: Option<ScheduleId>,
    #[serde(flatten)]
    pub draft: ScheduleDraft,
    /// Whether it starts enabled (the importer creates them disabled).
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    /// A v1 cron expression that could not be translated (shown on the detail screen).
    #[serde(default)]
    pub imported_cron: Option<String>,
    /// A caller-chosen key that makes a retried create return the schedule the first try made.
    /// An agent must give one; the daemon ignores it from anyone else.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

const fn enabled_by_default() -> bool {
    true
}

/// A schedule as stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub id: ScheduleId,
    #[serde(flatten)]
    pub draft: ScheduleDraft,
    /// For [`Destination::Chat`]: the schedule's own chat, set on its first fire. Cleared when
    /// the chat is deleted, so the next fire makes a new one.
    pub chat_id: Option<ChatId>,
    /// The instant interval fires count from: when the schedule was created, enabled or edited.
    pub anchor_at: UnixMillis,
    pub enabled: bool,
    /// When it fires next; `None` while disabled, or after a `once` schedule has fired.
    pub next_fire_at: Option<UnixMillis>,
    pub last_fired_at: Option<UnixMillis>,
    pub imported_cron: Option<String>,
    /// Who made it. Decided by the daemon from the connection, never taken from a request.
    #[serde(default)]
    pub created_via: ScheduleCreatedVia,
    /// `Pending` until the user approves an agent-made schedule in an app.
    #[serde(default)]
    pub approval_state: ApprovalState,
    pub deleted_at: Option<UnixMillis>,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

/// Why a run exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScheduleRunTrigger {
    /// The clock reached its fire time.
    Schedule,
    /// A missed fire, run late.
    CatchUp,
    /// The user asked for it now.
    RunNow,
    /// A continuation of a run that stopped on a usage limit, started after the limit lifted.
    Resume,
}

str_enum!(ScheduleRunTrigger, "run trigger", {
    Schedule => "schedule", CatchUp => "catchUp", RunNow => "runNow", Resume => "resume",
});

/// Where a scheduled run is. `Queued` and `Running` are open; the rest are settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ScheduleRunStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
    /// The turn ended on a subscription usage limit.
    UsageLimited,
    /// The scheduler chose not to run it (a missed fire, or the previous run was still going).
    Skipped,
}

str_enum!(ScheduleRunStatus, "run status", {
    Queued => "QUEUED", Running => "RUNNING", Completed => "COMPLETED", Failed => "FAILED",
    Cancelled => "CANCELLED", Interrupted => "INTERRUPTED", UsageLimited => "USAGE_LIMITED",
    Skipped => "SKIPPED",
});

impl ScheduleRunStatus {
    /// Whether the run is still going: waiting for its turn, or running it.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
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

/// One fire of a schedule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRun {
    pub id: ScheduleRunId,
    pub schedule_id: ScheduleId,
    pub trigger: ScheduleRunTrigger,
    pub status: ScheduleRunStatus,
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
    pub resume_of: Option<ScheduleRunId>,
    /// For a `USAGE_LIMITED` run that was left as it is: why it was not resumed.
    #[serde(default)]
    pub held_reason: Option<String>,
    /// How many tool calls the CLI refused for lack of permission while the run went. A run that
    /// settled `COMPLETED` with some did not do what it was asked to: the agent reports success
    /// either way, so apps warn on it.
    #[serde(default)]
    pub permission_denials: u32,
    /// What its turn cost in US dollars, once the agent reported it. Carried on the run so a
    /// schedule's history shows costs without reading each turn (plan f7745a8b).
    #[serde(default)]
    pub cost_usd: Option<f64>,
    /// The run completed with nothing to report (an empty reply or only [`QUIET_TOKEN`]): its chat
    /// was settled and nobody was notified.
    #[serde(default)]
    pub quiet: bool,
    /// For a run of a Steer schedule that queued instead: why it could not join the running turn.
    #[serde(default)]
    pub queued_reason: Option<String>,
}

/// What a scheduled run's agent replies with when it has nothing to report.
pub const QUIET_TOKEN: &str = "[[quiet]]";

/// The line every scheduled run's prompt starts with, telling the agent about [`QUIET_TOKEN`].
pub const QUIET_PREAMBLE: &str = "This is an unattended scheduled run. If there is nothing to report, reply with only [[quiet]].";

/// Whether a run's reply says nothing: empty, or only [`QUIET_TOKEN`].
#[must_use]
pub fn reply_is_quiet(reply: &str) -> bool {
    let reply = reply.trim();
    reply.is_empty() || reply == QUIET_TOKEN
}

/// A schedule in words: "Weekdays at 09:00", "Every 30 minutes", "Once on 3 Dec at 14:00".
#[must_use]
pub fn describe(spec: &ScheduleSpec) -> String {
    match spec {
        ScheduleSpec::AtTime { time, weekdays } => {
            format!("{} at {time}", describe_days(weekdays))
        }
        ScheduleSpec::Once { at } => describe_once(at),
        ScheduleSpec::Interval { every: 1, unit } => format!("Every {}", unit.singular()),
        ScheduleSpec::Interval { every, unit } => {
            format!("Every {every} {}", unit.as_str())
        }
        ScheduleSpec::Cron { expression } => describe_cron(expression),
    }
}

/// [`describe`] with the schedule's time zone: "Weekdays at 09:00 (Europe/London)".
#[must_use]
pub fn describe_in_zone(spec: &ScheduleSpec, timezone: &str) -> String {
    match spec {
        // An interval is a length of time, so a zone says nothing about it.
        ScheduleSpec::Interval { .. } => describe(spec),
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
        let at_time = |weekdays: &[Weekday]| ScheduleSpec::AtTime {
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
            describe(&ScheduleSpec::Interval {
                every: 30,
                unit: IntervalUnit::Minutes
            }),
            "Every 30 minutes"
        );
        assert_eq!(
            describe(&ScheduleSpec::Interval {
                every: 1,
                unit: IntervalUnit::Hours
            }),
            "Every hour"
        );
        assert_eq!(
            describe(&ScheduleSpec::Once {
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
            describe(&ScheduleSpec::Cron {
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
        let spec: ScheduleSpec = serde_json::from_str(json)?;
        assert_eq!(
            spec,
            ScheduleSpec::Cron {
                expression: "0 9 * * 1-5".to_owned()
            }
        );
        assert_eq!(serde_json::to_string(&spec)?, json);
        Ok(())
    }

    #[test]
    fn a_spec_is_tagged_by_kind() -> Result<(), serde_json::Error> {
        let json = r#"{"kind":"atTime","time":"09:00","weekdays":["mon","tue"]}"#;
        let spec: ScheduleSpec = serde_json::from_str(json)?;
        assert_eq!(
            spec,
            ScheduleSpec::AtTime {
                time: "09:00".to_owned(),
                weekdays: vec![Weekday::Mon, Weekday::Tue]
            }
        );
        assert_eq!(serde_json::to_string(&spec)?, json);
        let interval = r#"{"kind":"interval","every":30,"unit":"minutes"}"#;
        let spec: ScheduleSpec = serde_json::from_str(interval)?;
        assert_eq!(serde_json::to_string(&spec)?, interval);
        Ok(())
    }

    #[test]
    fn statuses_round_trip_as_text() -> Result<(), ScheduleParseError> {
        for status in ScheduleRunStatus::ALL {
            assert_eq!(status.as_str().parse::<ScheduleRunStatus>()?, *status);
        }
        assert_eq!(ScheduleRunStatus::UsageLimited.as_str(), "USAGE_LIMITED");
        assert!("nope".parse::<ScheduleRunStatus>().is_err());
        Ok(())
    }
}
