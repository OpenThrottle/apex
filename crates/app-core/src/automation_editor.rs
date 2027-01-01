//! The automation editor (plan 9be2c046): creates an automation (no id) or edits one, as a sheet over
//! the list or the detail.
//!
//! The draft lives here, so both UIs share the rules the daemon also enforces at save (D4, D13):
//! "continue one chat" has no new worktree (a worktree per run would lose the session), full
//! access is only for a new worktree, and the supervised warning. The daemon stays the authority:
//! its `ApiError::Field` answers come back as [`ClientFailure::field`] and are shown beside the
//! field they name, any other failure as the banner.
//!
//! Next fire times come from `automation.preview`, requested whenever a timing field or the
//! timezone changes (no debounce); an answer for an older request is ignored. The base branch is
//! free text with the default as its placeholder: no API lists branches yet.
//!
//! The timezone starts as the device's (see [`device_timezone`]); native shells that know better
//! send `Intent::SetDeviceTimezone`, and the field itself is `Intent::SetAutomationTimezone`.

use std::collections::HashMap;

use ot_client::domain::{
    AgentsOff, ApprovalState, AutomationDraft, AutomationId, AutomationSpec, ChatAccess,
    CheckoutId, CheckoutKind, CronFields, Destination, DriverCapabilities, IntervalUnit,
    MisfirePolicy, NewAutomation, ProjectId, RepositoryId, Weekday, WhenBusy, Workspace,
    WorktreeRepository,
};
use ot_client::{AllowedCommandGrant, AutomationField, AutomationListItem, AutomationPreview};

use crate::app::Intent;
use crate::automations::{AutomationSetup, relative_time};
use crate::badge::ProjectRefView;
use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::{Clock, OFFLINE_REASON, Tone};
use crate::composer::{DEFAULT_DRIVER, access_text_for};
use crate::detail::ProjectChoiceView;
use crate::effect::Effect;
use crate::projects::RepositoryChoiceView;
use crate::session_commands::driver_label;
use crate::toasts::{RetryTarget, Toast};

mod command;
mod items;
mod webhook;

use command::CommandDraft;
pub use command::{
    AutomationActionChoiceView, AutomationActionKind, AutomationCommandInput,
    AutomationCommandView, AutomationInterruptedChoiceView, AutomationOverlapChoiceView,
    AutomationOverlapKind, AutomationTimeoutUnit, AutomationTimeoutUnitChoiceView,
};
pub(crate) use command::{computer_only, if_interrupted_label, overlap_label};
use items::ItemsDraft;
pub use items::{
    AutomationAuthorsChoiceView, AutomationAuthorsKind, AutomationCheckOutView,
    AutomationItemsInput, AutomationItemsView, AutomationNameList, AutomationNamesView,
};
use webhook::WebhookDraft;
pub use webhook::{
    WebhookConditionView, WebhookEditorView, WebhookEvent, WebhookInput, WebhookRevealView,
    WebhookRotateConfirmView, WebhookRotation, WebhookSenderNoticeView, WebhookTestView,
};

const DEFAULT_TIME: &str = "09:00";
const DEFAULT_EVERY: &str = "30";
const DEFAULT_TIMEOUT: &str = "15";
const DEFAULT_KEEP_WORKTREES_TEXT: &str = "5";

/// What the "Worktrees kept" fields do.
const KEEP_DESCRIPTION: &str = "After a run settles, older worktrees of this automation are removed, keeping this many of the newest. Only clean ones with everything pushed or merged are ever removed; one with uncommitted or unpushed work stays until you remove it in Settings.";
/// What the age limit does.
const KEEP_DAYS_DESCRIPTION: &str = "Also remove such worktrees older than this many days, even within the count. Leave empty for no age limit.";
const DEFAULT_CRON: &str = "0 9 * * 1-5";
const CRON_HINT: &str = "Five fields: minute hour day-of-month month day-of-week, such as 0 9 1,15 * *. Never every minute.";

/// A ready-made automation the first-run screen offers ("Start from an example"). Picking one opens
/// the editor for a new automation with its name, prompt and timing filled in; nothing is saved until
/// the user saves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AutomationExample {
    /// Weekdays at 09:00: what changed since yesterday.
    MorningBriefing,
    /// Mondays at 10:00: outdated or vulnerable dependencies.
    DependencyCheck,
    /// Every day at 02:00: run the tests and explain a failure.
    NightlyTests,
}

impl AutomationExample {
    /// The examples in the order the first-run screen lists them.
    pub const ALL: [Self; 3] = [
        Self::MorningBriefing,
        Self::DependencyCheck,
        Self::NightlyTests,
    ];

    /// The automation's name, prefilled in the editor.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::MorningBriefing => "Morning briefing",
            Self::DependencyCheck => "Weekly dependency check",
            Self::NightlyTests => "Nightly test run",
        }
    }

    /// What it does, in a few words, under its name on the first-run screen.
    #[must_use]
    pub const fn summary(self) -> &'static str {
        match self {
            Self::MorningBriefing => "What changed since yesterday, and what needs you today",
            Self::DependencyCheck => "Update outdated or vulnerable dependencies in a pull request",
            Self::NightlyTests => "Run the tests and explain anything that fails",
        }
    }

    /// The prompt, prefilled in the editor.
    #[must_use]
    pub const fn prompt(self) -> &'static str {
        match self {
            Self::MorningBriefing => {
                "Summarize what changed in this repository since yesterday morning: merged pull \
                 requests, new issues and failing checks. Lead with anything that needs me today."
            }
            Self::DependencyCheck => {
                "Check this repository's dependencies for outdated or vulnerable versions. Update \
                 the ones that are safe to update, run the tests, and open a pull request with \
                 what changed and why."
            }
            Self::NightlyTests => {
                "Run the full test suite on the default branch. If anything fails, find the cause \
                 and write up what broke, since which commit, and the likely fix."
            }
        }
    }

    /// The timing, prefilled in the editor.
    #[must_use]
    pub fn spec(self) -> AutomationSpec {
        match self {
            Self::MorningBriefing => AutomationSpec::AtTime {
                time: "09:00".to_owned(),
                weekdays: Weekday::WEEKDAYS.to_vec(),
            },
            Self::DependencyCheck => AutomationSpec::AtTime {
                time: "10:00".to_owned(),
                weekdays: vec![Weekday::Mon],
            },
            Self::NightlyTests => AutomationSpec::AtTime {
                time: "02:00".to_owned(),
                weekdays: Weekday::ALL.to_vec(),
            },
        }
    }
}

/// The device's IANA time zone: the `TZ` variable, else the target of `/etc/localtime`, else
/// `UTC`. Kept simple on purpose (no tz database here): a shell that knows better sends
/// `Intent::SetDeviceTimezone`.
#[must_use]
pub fn device_timezone() -> String {
    let from_env = std::env::var("TZ")
        .ok()
        .map(|tz| tz.trim_start_matches(':').to_owned())
        .filter(|tz| !tz.is_empty() && tz.contains('/'));
    from_env
        .or_else(|| {
            let link = std::fs::read_link("/etc/localtime").ok()?;
            let text = link.to_string_lossy();
            let (_, zone) = text.split_once("zoneinfo/")?;
            Some(zone.to_owned())
        })
        .unwrap_or_else(|| "UTC".to_owned())
}

/// Which timing fields the editor shows: the automation kind's segmented control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationTriggerKind {
    /// A time of day on chosen weekdays.
    AtTime,
    /// Once, at a date and time.
    Once,
    /// Every N minutes, hours or days.
    Interval,
    /// A 5-field cron expression, for patterns the others cannot say.
    Cron,
    /// A delivery to the automation's relay URL (plan 01a2a1b8). An automation keeps this kind or the
    /// clock kinds for its whole life.
    Webhook,
    /// An issue is opened in the repository (plan a499dbeb).
    IssueOpened,
    /// A pull request is opened in the repository.
    PullRequestOpened,
}

impl AutomationTriggerKind {
    /// Whether something outside this computer starts it, not a clock.
    pub(crate) const fn is_outside(self) -> bool {
        matches!(
            self,
            Self::Webhook | Self::IssueOpened | Self::PullRequestOpened
        )
    }
}

/// The automation write of a save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutomationSave {
    Create(NewAutomation),
    /// `enabled` is set only when the switch changed: it is a separate write.
    Update {
        id: AutomationId,
        draft: AutomationDraft,
        enabled: Option<bool>,
    },
    /// A new webhook automation: `automation.createWebhook` (its URL and secret come back once).
    CreateWebhook {
        new: NewAutomation,
        webhook: ot_client::domain::WebhookConfig,
    },
    UpdateWebhook {
        id: AutomationId,
        draft: AutomationDraft,
        webhook: ot_client::domain::WebhookConfig,
        enabled: Option<bool>,
    },
}

/// What can happen to the editor.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    NameChanged(String),
    PromptChanged(String),
    DestinationSelected(Destination),
    /// What a continue-one-thread automation does when its thread is mid-turn.
    WhenBusySelected(WhenBusy),
    /// Compact the thread after a run when the next fire would miss the prompt cache.
    CompactBetweenRunsChanged(bool),
    /// `None`: no project, every repository is offered.
    ProjectSelected(Option<ProjectId>),
    RepositorySelected(RepositoryId),
    /// Add a repository to the new worktree each run makes, or take it out again.
    AdditionalRepositoryToggled(RepositoryId),
    /// An existing checkout, or `None` for a new worktree each run.
    WorkspaceSelected(Option<CheckoutId>),
    BaseBranchChanged(String),
    DriverSelected(String),
    ModelSelected(String),
    EffortSelected(String),
    AccessSelected(ChatAccess),
    KindSelected(AutomationTriggerKind),
    TimeChanged(String),
    WeekdayToggled(Weekday),
    OnceDateChanged(String),
    OnceTimeChanged(String),
    EveryChanged(String),
    UnitSelected(IntervalUnit),
    CronChanged(String),
    TimezoneChanged(String),
    MisfireSelected(MisfirePolicy),
    TimeoutChanged(String),
    NotifyOnSuccessChanged(bool),
    /// The allowed-commands box, one command per line.
    AllowedCommandsChanged(String),
    /// "Worktrees kept", as typed.
    KeepWorktreesChanged(String),
    /// "Remove after days", as typed; empty is no limit.
    KeepDaysChanged(String),
    EnabledChanged(bool),
    SaveTapped,
    PreviewLoaded {
        generation: u64,
        preview: AutomationPreview,
    },
    PreviewFailed {
        generation: u64,
        failure: ClientFailure,
    },
    /// What the typed allowed commands grant on the chosen agent (`automation.allowedCommandForms`,
    /// plan 01a2804e); `generation` is echoed so a stale answer is ignored.
    AllowedCommandFormsLoaded {
        generation: u64,
        forms: Vec<AllowedCommandGrant>,
    },
    /// The read failed: no notes are shown, and the daemon still checks at save.
    AllowedCommandFormsFailed {
        generation: u64,
    },
    Saved {
        item: Box<AutomationListItem>,
    },
    /// A webhook automation was made: the editor stays to show its URL and secret once.
    WebhookCreated {
        item: Box<AutomationListItem>,
        url: String,
        secret: String,
    },
    /// The webhook fields and actions.
    Webhook(Box<WebhookEvent>),
    /// The action, the command's fields and "When already running".
    Command(AutomationCommandInput),
    /// Whose items start it, the labels, the checkout and the tags.
    Items(AutomationItemsInput),
    /// `automation.itemSource` answered, or why it could not; `generation` is echoed so a stale
    /// answer is ignored.
    ItemSourceLoaded {
        generation: u64,
        result: Result<ot_client::ItemSourceInfo, String>,
    },
    SaveFailed {
        failure: ClientFailure,
    },
}

/// One destination choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationDestinationChoiceView {
    pub destination: Destination,
    pub label: String,
    pub description: String,
    pub selected: bool,
}

/// One "When the chat is busy" choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationWhenBusyChoiceView {
    pub when_busy: WhenBusy,
    pub label: String,
    pub description: String,
    pub selected: bool,
}

/// One kind of the segmented control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationTriggerKindChoiceView {
    pub kind: AutomationTriggerKind,
    pub label: String,
    pub selected: bool,
}

/// A weekday chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WeekdayChipView {
    pub weekday: Weekday,
    /// "Mon".
    pub label: String,
    pub selected: bool,
}

/// One unit of an interval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntervalUnitChoiceView {
    pub unit: IntervalUnit,
    pub label: String,
    pub selected: bool,
}

/// What the "Notify when it completes" switch does.
const NOTIFY_ON_SUCCESS_DESCRIPTION: &str = "A failed run, or one stopped by a usage limit that was not resumed, always notifies while notifications are on in Settings. This adds a notification when a run completes.";

/// What the "Allowed commands" box does.
const ALLOWED_COMMANDS_DESCRIPTION: &str = "One command per line, such as `pnpm run social:x-post *`: `*` matches any arguments. Put each command on its own line, not joined with `;`, `&&` or `|`. A run that is not on full access refuses every other shell command, yet still reports success.";

/// Said instead of the box's description when the chosen agent has no such setting.
const ALLOWED_COMMANDS_UNSUPPORTED: &str = "This agent cannot allow shell commands per run.";

/// One misfire policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MisfireChoiceView {
    pub policy: MisfirePolicy,
    pub label: String,
    pub description: String,
    pub selected: bool,
}

/// A repository the new worktree each run makes can cover besides the first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationAdditionalRepositoryView {
    pub id: String,
    pub name: String,
    pub selected: bool,
    /// Every checkout is gone: kept only because the automation has it selected.
    pub missing: bool,
}

/// One place a run can work: a new worktree each run, or an existing checkout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationWorkspaceChoiceView {
    /// The checkout's id to send with `Intent::SetAutomationWorkspace`; `None` for a new worktree.
    pub checkout_id: Option<String>,
    pub label: String,
    /// "primary · main · /Users/me/apex", or what a new worktree is.
    pub detail: String,
    pub selected: bool,
    pub can_select: bool,
    pub disabled_reason: Option<String>,
}

/// One access mode, capped by D4.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationAccessChoiceView {
    pub access: ChatAccess,
    pub label: String,
    pub description: String,
    pub selected: bool,
    pub can_select: bool,
    pub disabled_reason: Option<String>,
}

/// One next fire time.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewFireView {
    /// The instant, in Unix milliseconds: format it in `AutomationEditorView::timezone`.
    pub at_ms: i64,
    /// "in 3 h".
    pub relative_label: String,
}

/// What an allowed command grants on the chosen agent, when that is not the command itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowedCommandNoteView {
    /// The command as typed, in code type: `npm run build *`.
    pub command: String,
    /// "On Antigravity this allows every `npm run` command", or why the agent cannot take it.
    pub note: String,
    /// The agent cannot take it: the save is refused until it is removed.
    pub refused: bool,
}

const MISSING_CHECKOUT_ERROR: &str =
    "This automation's checkout no longer exists. Choose New worktree or another checkout.";

/// The editor, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationEditorView {
    /// `None` while creating.
    pub automation_id: Option<String>,
    pub is_new: bool,
    pub name: String,
    pub name_error: Option<String>,
    /// Send a prompt or Run a command. Only the prompt on a paired device, with `action_note`.
    pub action_choices: Vec<AutomationActionChoiceView>,
    pub action_note: Option<String>,
    /// Set while it runs a command: the prompt, destination and agent fields are then hidden, and
    /// keep their values.
    pub command: Option<AutomationCommandView>,
    /// Why nothing here can be changed: a command automation on a paired device.
    pub read_only_reason: Option<String>,
    pub prompt: String,
    /// Goes up when the model itself replaces the prompt, so that its box shows the new one.
    pub prompt_revision: u32,
    pub prompt_error: Option<String>,

    pub destination_choices: Vec<AutomationDestinationChoiceView>,
    pub destination_error: Option<String>,
    /// Queue or Steer; empty unless the automation continues one thread.
    pub when_busy_choices: Vec<AutomationWhenBusyChoiceView>,
    /// The "Compact between runs" switch; `None` unless the automation continues one thread.
    pub compact_between_runs: Option<bool>,

    /// By name; "No project" is `no_project_selected`.
    pub projects: Vec<ProjectChoiceView>,
    pub no_project_selected: bool,
    /// The selected project's active repositories; with no project, every active repository.
    pub repositories: Vec<RepositoryChoiceView>,
    pub selected_repository_id: Option<String>,
    /// Empty unless each run makes a new worktree: the other repositories it can cover, by name,
    /// the first repository left out.
    pub additional_repositories: Vec<AutomationAdditionalRepositoryView>,
    /// New worktree first, then the repository's checkouts. Empty until a repository is chosen.
    pub workspaces: Vec<AutomationWorkspaceChoiceView>,
    pub workspace_error: Option<String>,
    /// A new worktree is chosen: show the base branch field.
    pub show_base_branch: bool,
    pub base_branch: String,
    /// "origin/main (latest)": what an empty base branch means.
    pub base_branch_placeholder: String,
    pub base_branch_error: Option<String>,

    pub drivers: Vec<ChoiceView>,
    pub driver_error: Option<String>,
    pub models: Vec<ChoiceView>,
    pub model_error: Option<String>,
    pub efforts: Vec<ChoiceView>,
    pub effort_error: Option<String>,
    pub access_modes: Vec<AutomationAccessChoiceView>,
    pub access_error: Option<String>,
    /// One line under the access picker (the supervised warning, D4).
    pub access_warning: Option<String>,

    pub kinds: Vec<AutomationTriggerKindChoiceView>,
    pub kind: AutomationTriggerKind,
    /// The webhook fields, while the kind is "On webhook".
    pub webhook: Option<WebhookEditorView>,
    /// The fields about new issues or pull requests, while those start it.
    pub items: Option<AutomationItemsView>,
    /// At a time: `HH:MM`, 24-hour.
    pub time: String,
    pub weekdays: Vec<WeekdayChipView>,
    /// Once: `YYYY-MM-DD` and `HH:MM`.
    pub once_date: String,
    pub once_time: String,
    /// Interval: the number as typed, and the unit.
    pub every: String,
    pub unit_choices: Vec<IntervalUnitChoiceView>,
    /// Cron: the expression as typed.
    pub cron: String,
    /// Under the cron field: what the five fields are.
    pub cron_hint: String,
    pub spec_error: Option<String>,
    /// An IANA name such as `Europe/London`.
    pub timezone: String,
    pub timezone_error: Option<String>,
    /// The next fire times from `automation.preview`; empty while unknown.
    pub preview: Vec<PreviewFireView>,
    pub preview_description: Option<String>,
    pub preview_loading: bool,

    /// Empty when new issues or pull requests start it: none is missed, only found later.
    pub misfire_choices: Vec<MisfireChoiceView>,
    /// "When already running".
    pub overlap_choices: Vec<AutomationOverlapChoiceView>,
    /// How many at once, as typed; `None` unless "Run several at once" is picked.
    pub overlap_limit: Option<String>,
    pub overlap_error: Option<String>,
    /// As typed: minutes, or for a command its selected `timeout_units` one.
    pub timeout: String,
    pub timeout_error: Option<String>,
    /// Notify when a run of this automation completes. Failures notify whatever this says.
    pub notify_on_success: bool,
    /// What the switch does, in a line.
    pub notify_on_success_description: String,
    /// The tags every run gets.
    pub tags: AutomationNamesView,
    /// "Worktrees kept": how many of the automation's per-run worktrees survive cleanup, as typed.
    pub keep_worktrees: String,
    pub keep_worktrees_error: Option<String>,
    /// "Remove after days", as typed; empty means no age limit.
    pub keep_days: String,
    pub keep_days_error: Option<String>,
    /// Whether the two apply: only an automation that makes a new worktree per run has any.
    pub keep_applies: bool,
    pub keep_description: String,
    pub keep_days_description: String,
    /// The shell commands the run may use without asking, one per line, as typed.
    pub allowed_commands: String,
    /// Whether the chosen agent can take them: when false the field is hidden (or disabled).
    pub allowed_commands_supported: bool,
    /// What the field does, or why it is unavailable.
    pub allowed_commands_description: String,
    pub allowed_commands_error: Option<String>,
    /// One note per typed command the chosen agent widens or refuses, in the order typed (plan
    /// 01a2804e, Q10); a command it takes as it is has none.
    pub allowed_command_notes: Vec<AllowedCommandNoteView>,
    pub enabled: bool,
    /// Why the Enabled switch cannot be used: an agent made this automation and it waits for the
    /// user's approval, which is the Approve button on its detail.
    pub enabled_locked_reason: Option<String>,
    /// "Runs on this Mac": read-only.
    pub runs_on: String,

    /// The drivers' capabilities and checkouts have loaded.
    pub ready: bool,
    pub can_save: bool,
    pub save_disabled_reason: Option<String>,
    pub saving: bool,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

pub use crate::composer::ChoiceView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkspaceDraft {
    Unset,
    NewWorktree,
    Checkout(CheckoutId),
}

#[derive(Debug)]
pub struct AutomationEditorScreen {
    /// `None` while creating.
    automation_id: Option<AutomationId>,
    /// The automation as last saved, when editing.
    original: Option<AutomationListItem>,
    name: String,
    prompt: String,
    /// The prompt it starts with while a clock or a webhook starts it: an example's, or none.
    clock_prompt: String,
    prompt_revision: u32,
    driver: String,
    model: Option<String>,
    effort: Option<String>,
    access: ChatAccess,
    destination: Destination,
    when_busy: WhenBusy,
    compact_between_runs: bool,
    webhook: WebhookDraft,
    items: ItemsDraft,
    command: CommandDraft,
    /// "When already running", once picked or loaded; until then the trigger's default.
    overlap: Option<AutomationOverlapKind>,
    overlap_limit: String,
    /// This app is a paired device, which cannot change a command.
    remote: bool,
    project: Option<ProjectId>,
    repository: Option<RepositoryId>,
    /// More repositories of a new worktree, in the order picked, each with its own base.
    additional: Vec<WorktreeRepository>,
    workspace: WorkspaceDraft,
    base_branch: String,
    kind: AutomationTriggerKind,
    time: String,
    weekdays: Vec<Weekday>,
    once_date: String,
    once_time: String,
    every: String,
    unit: IntervalUnit,
    cron: String,
    timezone: String,
    misfire: MisfirePolicy,
    timeout: String,
    timeout_unit: AutomationTimeoutUnit,
    notify_on_success: bool,
    allowed_commands: String,
    keep_worktrees: String,
    keep_days: String,
    enabled: bool,
    setup: Option<AutomationSetup>,
    /// The agents switched off, and where.
    agents_off: AgentsOff,
    catalog: Catalog,
    preview: Option<AutomationPreview>,
    preview_generation: u64,
    preview_loading: bool,
    /// The driver and commands the newest `automation.allowedCommandForms` asked about, and its
    /// generation; `forms` is its answer, once in.
    forms_asked: Option<(String, Vec<String>)>,
    forms_generation: u64,
    forms: Vec<AllowedCommandGrant>,
    field_errors: HashMap<AutomationField, String>,
    saving: bool,
    online: bool,
    /// Tells this editor from another opened later, for a toast's Retry.
    token: u64,
    error: Option<String>,
    clock: Clock,
}

/// "2026-12-02" for the day after `now_ms` (UTC): the date a new once-automation starts on.
fn tomorrow(now_ms: i64) -> String {
    let days = now_ms.div_euclid(86_400_000) + 1;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// `HH:MM`, 24-hour.
fn valid_clock(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 5
        && b[2] == b':'
        && b[..2].iter().chain(&b[3..]).all(u8::is_ascii_digit)
        && text[..2].parse::<u32>().is_ok_and(|h| h < 24)
        && text[3..].parse::<u32>().is_ok_and(|m| m < 60)
}

/// `YYYY-MM-DD`.
/// `text` as a sentence: its first letter upper case.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn valid_date(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4]
            .iter()
            .chain(&b[5..7])
            .chain(&b[8..])
            .all(u8::is_ascii_digit)
        && text[5..7]
            .parse::<u32>()
            .is_ok_and(|m| (1..=12).contains(&m))
        && text[8..]
            .parse::<u32>()
            .is_ok_and(|d| (1..=31).contains(&d))
}

const fn weekday_label(day: Weekday) -> &'static str {
    match day {
        Weekday::Mon => "Mon",
        Weekday::Tue => "Tue",
        Weekday::Wed => "Wed",
        Weekday::Thu => "Thu",
        Weekday::Fri => "Fri",
        Weekday::Sat => "Sat",
        Weekday::Sun => "Sun",
    }
}

const fn unit_label(unit: IntervalUnit) -> &'static str {
    match unit {
        IntervalUnit::Minutes => "Minutes",
        IntervalUnit::Hours => "Hours",
        IntervalUnit::Days => "Days",
    }
}

const SUPERVISED_WARNING: &str = "Nobody is watching an automation run, so every tool it asks for is refused: \
     a supervised run will mostly read.";
const FULL_ACCESS_REASON: &str =
    "Full access is only for a new worktree: nobody is watching, so it never runs on a checkout";
const ITEM_AUTO_REASON: &str = "Auto is only for a new worktree when new issues or pull requests start it: their text comes from outside this computer";
const NO_WORKTREE_REASON: &str = "An automation that continues one chat needs an existing checkout: a new worktree each run \
     would lose the session";

impl AutomationEditorScreen {
    /// An editor for a new automation in `timezone`.
    #[must_use]
    pub fn create(clock: Clock, timezone: String) -> Self {
        let tomorrow = tomorrow(clock.now_ms());
        let prompt = command::ActionSide::new(AutomationActionKind::Prompt);
        Self {
            automation_id: None,
            original: None,
            name: String::new(),
            prompt: String::new(),
            clock_prompt: String::new(),
            prompt_revision: 0,
            driver: DEFAULT_DRIVER.to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::AutoAcceptEdits,
            destination: Destination::NewChat,
            when_busy: WhenBusy::Queue,
            compact_between_runs: true,
            webhook: WebhookDraft::default(),
            items: ItemsDraft::default(),
            command: CommandDraft::default(),
            overlap: None,
            overlap_limit: prompt.limit,
            remote: false,
            project: None,
            repository: None,
            additional: Vec::new(),
            workspace: prompt.workspace,
            base_branch: String::new(),
            kind: AutomationTriggerKind::AtTime,
            time: DEFAULT_TIME.to_owned(),
            weekdays: Weekday::WEEKDAYS.to_vec(),
            once_date: tomorrow,
            once_time: DEFAULT_TIME.to_owned(),
            every: DEFAULT_EVERY.to_owned(),
            unit: IntervalUnit::Minutes,
            cron: DEFAULT_CRON.to_owned(),
            timezone,
            misfire: MisfirePolicy::RunOnce,
            timeout: prompt.timeout,
            timeout_unit: prompt.unit,
            notify_on_success: false,
            allowed_commands: String::new(),
            keep_worktrees: DEFAULT_KEEP_WORKTREES_TEXT.to_owned(),
            keep_days: String::new(),
            enabled: true,
            setup: None,
            agents_off: AgentsOff::default(),
            catalog: Catalog::default(),
            preview: None,
            preview_generation: 0,
            preview_loading: false,
            forms_asked: None,
            forms_generation: 0,
            forms: Vec::new(),
            field_errors: HashMap::new(),
            saving: false,
            online: false,
            token: crate::toasts::next_screen_token(),
            error: None,
            clock,
        }
    }

    /// An editor for a new automation prefilled from `example`: its name, prompt and timing. The
    /// rest (where it runs, the agent, the options) is a new automation's default. Nothing is saved
    /// until the user saves.
    #[must_use]
    pub fn from_example(clock: Clock, timezone: String, example: AutomationExample) -> Self {
        let mut screen = Self::create(clock, timezone);
        example.name().clone_into(&mut screen.name);
        example.prompt().clone_into(&mut screen.prompt);
        example.prompt().clone_into(&mut screen.clock_prompt);
        screen.set_spec(&example.spec());
        screen
    }

    pub(crate) const fn token(&self) -> u64 {
        self.token
    }

    /// An editor for `known`, or (`None`: it is not loaded yet) for the automation `id` once it
    /// loads. Until then it cannot save.
    #[must_use]
    pub fn edit(
        id: AutomationId,
        known: Option<&AutomationListItem>,
        clock: Clock,
        timezone: String,
    ) -> Self {
        let mut screen = Self::create(clock, timezone);
        screen.automation_id = Some(id);
        if let Some(item) = known {
            screen.load(item);
        }
        screen
    }

    fn load(&mut self, item: &AutomationListItem) {
        let draft = &item.automation.draft;
        self.name.clone_from(&draft.name);
        self.load_command(draft);
        // A command made as one has no agent of its own: the prompt's fields keep their defaults.
        if draft.command().is_none() || !draft.driver.is_empty() {
            self.prompt.clone_from(&draft.prompt);
            self.driver.clone_from(&draft.driver);
            self.model.clone_from(&draft.model);
            self.effort.clone_from(&draft.effort);
            self.access = draft.access;
            self.destination = draft.destination;
            self.when_busy = draft.when_busy;
            self.compact_between_runs = draft.compact_between_runs;
            self.allowed_commands = draft.allowed_commands.join("\n");
        }
        self.repository = Some(draft.workspace.repository_id());
        self.project = self
            .catalog
            .projects_of(draft.workspace.repository_id())
            .first()
            .map(|p| p.id);
        match &draft.workspace {
            Workspace::NewWorktree {
                base_branch,
                additional_repositories,
                ..
            } => {
                self.workspace = WorkspaceDraft::NewWorktree;
                self.base_branch = base_branch.clone().unwrap_or_default();
                self.additional.clone_from(additional_repositories);
            }
            Workspace::Checkout { checkout_id, .. } => {
                self.workspace = WorkspaceDraft::Checkout(*checkout_id);
                self.base_branch.clear();
                self.additional.clear();
            }
        }
        self.set_spec(&draft.spec);
        self.items.load(draft);
        self.timezone.clone_from(&draft.timezone);
        self.misfire = draft.misfire;
        self.notify_on_success = draft.notify_on_success;
        self.keep_worktrees = draft.keep_worktrees.to_string();
        self.keep_days = draft.keep_days.map_or_else(String::new, |d| d.to_string());
        self.enabled = item.automation.enabled;
        self.original = Some(item.clone());
        self.normalize();
    }

    /// The When fields for `spec`.
    fn set_spec(&mut self, spec: &AutomationSpec) {
        match spec {
            AutomationSpec::AtTime { time, weekdays } => {
                self.kind = AutomationTriggerKind::AtTime;
                self.time.clone_from(time);
                self.weekdays.clone_from(weekdays);
            }
            AutomationSpec::Once { at } => {
                self.kind = AutomationTriggerKind::Once;
                let (date, time) = at.split_once('T').unwrap_or((at.as_str(), DEFAULT_TIME));
                self.once_date = date.to_owned();
                self.once_time = time.to_owned();
            }
            AutomationSpec::Interval { every, unit } => {
                self.kind = AutomationTriggerKind::Interval;
                self.every = every.to_string();
                self.unit = *unit;
            }
            AutomationSpec::Cron { expression } => {
                self.kind = AutomationTriggerKind::Cron;
                self.cron.clone_from(expression);
            }
            AutomationSpec::Webhook => self.kind = AutomationTriggerKind::Webhook,
            // Their settings are loaded with the tags.
            AutomationSpec::IssueOpened { .. } => self.kind = AutomationTriggerKind::IssueOpened,
            AutomationSpec::PullRequestOpened { .. } => {
                self.kind = AutomationTriggerKind::PullRequestOpened;
            }
        }
    }

    #[must_use]
    pub const fn automation_id(&self) -> Option<AutomationId> {
        self.automation_id
    }

    /// Whether the automation being edited still has to load.
    pub(crate) const fn needs_automation(&self) -> bool {
        self.automation_id.is_some() && self.original.is_none()
    }

    /// The automation arrived (or changed) while editing it: fill in an editor that opened before
    /// it was known.
    pub(crate) fn automation_loaded(&mut self, item: &AutomationListItem) -> Vec<Effect> {
        if self.original.is_none() && self.automation_id == Some(item.automation.id) {
            self.load(item);
            let mut effects = self.preview_effects();
            effects.extend(self.forms_effects());
            effects.extend(self.webhook_load_effects());
            effects.extend(self.source_effects());
            return effects;
        }
        Vec::new()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.saving = false;
            self.preview_loading = false;
        }
    }

    /// What the driver offers and the registered checkouts arrived: ask what the allowed
    /// commands grant on the chosen agent, now that it is known.
    pub(crate) fn set_setup(&mut self, setup: &AutomationSetup) -> Vec<Effect> {
        self.setup = Some(setup.clone());
        self.normalize();
        let mut effects = self.forms_effects();
        effects.extend(self.source_effects());
        effects
    }

    pub(crate) fn set_agents_off(&mut self, off: &AgentsOff) {
        self.agents_off = off.clone();
    }

    /// Why a run cannot use `driver`: it is switched off in a repository the automation works in.
    fn driver_off(&self, driver: &str) -> Option<String> {
        let mut repositories: Vec<RepositoryId> = self.repository.into_iter().collect();
        if self.workspace == WorkspaceDraft::NewWorktree {
            repositories.extend(self.additional.iter().map(|more| more.repository_id));
        }
        let capabilities = self.setup.iter().flat_map(|s| &s.capabilities);
        let name = capabilities
            .filter(|c| c.id == driver)
            .map(|c| c.name.as_str())
            .next();
        let off = self.agents_off.of(&repositories, driver)?;
        Some(off.refusal(name.unwrap_or_else(|| driver_label(driver))))
    }

    pub(crate) fn set_catalog(&mut self, catalog: &Catalog) {
        self.catalog = catalog.clone();
        if self.original.is_some()
            && self.project.is_none()
            && let Some(repository) = self.repository
        {
            self.project = self.catalog.projects_of(repository).first().map(|p| p.id);
        }
        self.normalize();
    }

    /// Show `message` as the banner (the automation being edited could not be loaded).
    pub(crate) fn set_error(&mut self, message: String) {
        self.error = Some(message);
    }

    /// Ask for what the editor shows from the daemon: the first preview, and what the allowed
    /// commands grant.
    pub(crate) fn refresh(&mut self) -> Vec<Effect> {
        let mut effects = self.preview_effects();
        self.forms_asked = None;
        effects.extend(self.forms_effects());
        effects.extend(self.webhook_load_effects());
        effects.extend(self.reload_source());
        effects
    }

    /// The title of the screen.
    #[must_use]
    pub fn title(&self) -> String {
        if self.automation_id.is_some() {
            "Edit automation".to_owned()
        } else {
            "New automation".to_owned()
        }
    }

    // ----- the driver's offer, and what depends on what -----

    fn caps(&self) -> Option<&DriverCapabilities> {
        let setup = self.setup.as_ref()?;
        setup
            .capabilities
            .iter()
            .find(|c| c.id == self.driver)
            .or_else(|| setup.capabilities.first())
    }

    /// Every checkout of `repository` is gone from disk. Unknown checkouts (not loaded, or none
    /// registered) are not a reason to hide it.
    fn is_missing(&self, repository: RepositoryId) -> bool {
        let Some(setup) = &self.setup else {
            return false;
        };
        let mut mine = setup
            .checkouts
            .iter()
            .filter(|c| c.repository_id == repository)
            .peekable();
        mine.peek().is_some() && mine.all(|c| c.missing_since.is_some())
    }

    /// Offered repositories: not archived, and not missing unless the automation has it selected
    /// (as the repository or an additional one), so it can be seen and changed.
    fn repositories(&self) -> Vec<&ot_client::domain::Repository> {
        let active = |r: &&ot_client::domain::Repository| {
            r.archived_at.is_none()
                && (!self.is_missing(r.id)
                    || self.repository == Some(r.id)
                    || self.additional.iter().any(|a| a.repository_id == r.id))
        };
        match self.project {
            Some(id) => self
                .catalog
                .project_repositories(id)
                .into_iter()
                .filter(active)
                .collect(),
            None => self.catalog.repositories().iter().filter(active).collect(),
        }
    }

    /// The checkout this automation is pinned to when it is no longer among the repository's
    /// checkouts (its folder was removed). Only the saved pin counts: a choice made here is
    /// always one that exists.
    fn missing_checkout(&self) -> Option<CheckoutId> {
        let WorkspaceDraft::Checkout(id) = self.workspace else {
            return None;
        };
        let pinned = self.original.as_ref().is_some_and(|item| {
            matches!(&item.automation.draft.workspace,
                Workspace::Checkout { checkout_id, repository_id }
                    if *checkout_id == id && Some(*repository_id) == self.repository)
        });
        (pinned && self.setup.is_some() && !self.checkouts().iter().any(|c| c.id == id))
            .then_some(id)
    }

    fn checkouts(&self) -> Vec<&ot_client::domain::Checkout> {
        let (Some(repository), Some(setup)) = (self.repository, &self.setup) else {
            return Vec::new();
        };
        let mut checkouts: Vec<_> = setup
            .checkouts
            .iter()
            .filter(|c| c.repository_id == repository)
            .collect();
        checkouts.sort_by(|a, b| {
            (crate::common::checkout_kind_rank(a.kind), &a.path)
                .cmp(&(crate::common::checkout_kind_rank(b.kind), &b.path))
        });
        checkouts
    }

    /// Whether each run may make a new worktree: not when it continues one thread.
    fn worktree_allowed(&self) -> bool {
        self.is_command() || self.destination == Destination::NewChat
    }

    /// Make every choice one that is allowed, filling in defaults. Idempotent.
    fn normalize(&mut self) {
        // The repository follows the project filter.
        let offered: Vec<RepositoryId> = self.repositories().iter().map(|r| r.id).collect();
        // Until the catalog has loaded nothing is offered, and nothing is dropped.
        let catalog_loaded = !self.catalog.repositories().is_empty();
        if catalog_loaded && !self.repository.is_some_and(|r| offered.contains(&r)) {
            self.repository = (offered.len() == 1).then(|| offered[0]);
        }
        // The additional repositories are never the first one, and are offered ones.
        let primary = self.repository;
        let loaded_catalog = catalog_loaded;
        self.additional.retain(|a| {
            Some(a.repository_id) != primary
                && (!loaded_catalog || offered.contains(&a.repository_id))
        });
        // The workspace follows the repository and the destination.
        let checkouts: Vec<CheckoutId> = self.checkouts().iter().map(|c| c.id).collect();
        let loaded = self.setup.is_some();
        if self.repository.is_none() {
            self.workspace = WorkspaceDraft::Unset;
        } else if let WorkspaceDraft::Checkout(id) = self.workspace
            && loaded
            && !checkouts.contains(&id)
            && self.missing_checkout().is_none()
        {
            self.workspace = WorkspaceDraft::Unset;
        }
        if !self.worktree_allowed() && self.workspace == WorkspaceDraft::NewWorktree {
            self.workspace = WorkspaceDraft::Unset;
        }
        if self.repository.is_some() && self.workspace == WorkspaceDraft::Unset {
            let first = checkouts.first().copied();
            self.workspace = match (self.is_command(), self.destination, first) {
                // A command works in an existing checkout unless there is none (C2).
                (true, _, Some(first)) | (false, Destination::Chat, Some(first)) => {
                    WorkspaceDraft::Checkout(first)
                }
                (true, _, None) if loaded => WorkspaceDraft::NewWorktree,
                (true, _, None) | (false, Destination::Chat, None) => WorkspaceDraft::Unset,
                (false, Destination::NewChat, _) => WorkspaceDraft::NewWorktree,
            };
        }
        self.normalize_command();
        // The driver's offer.
        if let Some(caps) = self.caps().cloned() {
            self.driver = caps.id.clone();
            if !self
                .model
                .as_ref()
                .is_some_and(|m| caps.models.iter().any(|o| &o.id == m))
            {
                self.model = caps.default_model().map(|o| o.id.clone());
            }
            if !self
                .effort
                .as_ref()
                .is_some_and(|e| caps.efforts.contains(e))
            {
                self.effort = caps.preselected_effort();
            }
            if !caps.access_modes.contains(&self.access) {
                self.access = caps
                    .access_for(self.access)
                    .unwrap_or_else(|| caps.least_access());
            }
        }
        // D4: full access only with a new worktree per run. The workspace on show is a command's
        // while one is picked, which says nothing about the prompt's access.
        if !self.is_command() && self.access_block(self.access).is_some() {
            let capped = ChatAccess::AutoAcceptEdits;
            self.access = if self.caps().is_none_or(|c| c.access_modes.contains(&capped)) {
                capped
            } else {
                ChatAccess::Supervised
            };
        }
    }

    /// Why a prompt's run cannot have `access` where it works.
    fn access_block(&self, access: ChatAccess) -> Option<&'static str> {
        if self.workspace == WorkspaceDraft::NewWorktree {
            return None;
        }
        match access {
            ChatAccess::FullAccess => Some(FULL_ACCESS_REASON),
            ChatAccess::Auto if self.watches_items() => Some(ITEM_AUTO_REASON),
            _ => None,
        }
    }

    // ----- the timing -----

    fn spec(&self) -> Result<AutomationSpec, String> {
        match self.kind {
            AutomationTriggerKind::AtTime => {
                if !valid_clock(self.time.trim()) {
                    return Err("Use a time like 09:00.".to_owned());
                }
                if self.weekdays.is_empty() {
                    return Err("Pick at least one day.".to_owned());
                }
                Ok(AutomationSpec::AtTime {
                    time: self.time.trim().to_owned(),
                    weekdays: self.weekdays.clone(),
                })
            }
            AutomationTriggerKind::Once => {
                if !valid_date(self.once_date.trim()) || !valid_clock(self.once_time.trim()) {
                    return Err("Pick a date and a time like 14:00.".to_owned());
                }
                Ok(AutomationSpec::Once {
                    at: format!("{}T{}", self.once_date.trim(), self.once_time.trim()),
                })
            }
            AutomationTriggerKind::Interval => match self.every.trim().parse::<u32>() {
                Ok(every) if every >= 1 => Ok(AutomationSpec::Interval {
                    every,
                    unit: self.unit,
                }),
                _ => Err("Enter a whole number, 1 or more.".to_owned()),
            },
            AutomationTriggerKind::Cron => match CronFields::parse(self.cron.trim()) {
                Ok(_) => Ok(AutomationSpec::Cron {
                    expression: self.cron.split_whitespace().collect::<Vec<_>>().join(" "),
                }),
                Err(err) => Err(err.to_string()),
            },
            AutomationTriggerKind::Webhook => Ok(AutomationSpec::Webhook),
            AutomationTriggerKind::IssueOpened | AutomationTriggerKind::PullRequestOpened => {
                self.item_spec()
            }
        }
    }

    /// A new `automation.preview` for the timing as it stands, or none (and the old answer
    /// dropped) when it is not a whole timing yet.
    fn preview_effects(&mut self) -> Vec<Effect> {
        self.preview_generation += 1;
        self.preview = None;
        self.preview_loading = false;
        self.field_errors
            .retain(|field, _| !matches!(field, AutomationField::Spec | AutomationField::Timezone));
        let timezone = self.timezone.trim().to_owned();
        match self.spec() {
            Ok(spec) if spec.outside_trigger().is_some() => Vec::new(),
            Ok(spec) if self.online && !timezone.is_empty() => {
                self.preview_loading = true;
                vec![Effect::PreviewAutomation {
                    spec,
                    timezone,
                    generation: self.preview_generation,
                }]
            }
            _ => Vec::new(),
        }
    }

    /// A new `automation.allowedCommandForms` when the chosen agent or the typed commands changed
    /// since the last one (plan 01a2804e). None while offline, while the agent cannot take
    /// commands at all, or with none typed; the old answer is dropped then.
    fn forms_effects(&mut self) -> Vec<Effect> {
        let commands = self.allowed_commands_list();
        let driver = self.caps().map(|caps| caps.id.clone());
        let asked = match driver {
            Some(driver) if self.online && !commands.is_empty() => Some((driver, commands)),
            _ => None,
        };
        if asked == self.forms_asked {
            return Vec::new();
        }
        self.forms_generation += 1;
        self.forms.clear();
        self.forms_asked.clone_from(&asked);
        match asked {
            Some((driver, commands)) => vec![Effect::AllowedCommandForms {
                driver,
                commands,
                generation: self.forms_generation,
            }],
            None => Vec::new(),
        }
    }

    /// The answer for each typed command, when the newest read is in.
    fn form_of(&self, command: &str) -> Option<&AllowedCommandGrant> {
        self.forms.iter().find(|form| form.command == command)
    }

    /// The notes beside the allowed commands: one per command the agent widens or refuses.
    fn allowed_command_notes(&self) -> Vec<AllowedCommandNoteView> {
        let agent = self.caps().map_or("This agent", |caps| caps.name.as_str());
        self.allowed_commands_list()
            .iter()
            .filter_map(|command| {
                let form = self.form_of(command)?;
                if let Some(reason) = &form.refused {
                    return Some(AllowedCommandNoteView {
                        command: command.clone(),
                        note: sentence(reason),
                        refused: true,
                    });
                }
                let effective = form.effective.as_deref()?;
                Some(AllowedCommandNoteView {
                    command: command.clone(),
                    note: crate::conversation::widened_note(agent, effective),
                    refused: false,
                })
            })
            .collect()
    }

    fn clear(&mut self, fields: &[AutomationField]) {
        for field in fields {
            self.field_errors.remove(field);
        }
        self.error = None;
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        let mut preview = false;
        let mut webhook_load = false;
        match event {
            Event::NameChanged(name) => {
                self.name = name;
                self.clear(&[AutomationField::Name]);
            }
            Event::PromptChanged(prompt) => {
                self.prompt = prompt;
                self.clear(&[AutomationField::Prompt]);
            }
            Event::DestinationSelected(destination) => {
                self.destination = destination;
                self.clear(&[AutomationField::Destination, AutomationField::Workspace]);
            }
            Event::WhenBusySelected(when_busy) => {
                self.when_busy = when_busy;
                self.clear(&[AutomationField::Destination]);
            }
            Event::CompactBetweenRunsChanged(on) => self.compact_between_runs = on,
            Event::ProjectSelected(project) => {
                self.project = project;
                self.clear(&[AutomationField::Workspace]);
            }
            Event::RepositorySelected(repository) => {
                if self.repositories().iter().any(|r| r.id == repository) {
                    if self.repository != Some(repository) {
                        self.workspace = WorkspaceDraft::Unset;
                    }
                    self.repository = Some(repository);
                }
                self.clear(&[AutomationField::Workspace, AutomationField::BaseBranch]);
            }
            Event::AdditionalRepositoryToggled(repository) => {
                if let Some(at) = self
                    .additional
                    .iter()
                    .position(|a| a.repository_id == repository)
                {
                    self.additional.remove(at);
                } else if self.repository != Some(repository)
                    && self.repositories().iter().any(|r| r.id == repository)
                {
                    self.additional.push(WorktreeRepository {
                        repository_id: repository,
                        base: None,
                    });
                }
                self.clear(&[AutomationField::Workspace]);
            }
            Event::WorkspaceSelected(checkout) => {
                match checkout {
                    Some(id) if self.checkouts().iter().any(|c| c.id == id) => {
                        self.workspace = WorkspaceDraft::Checkout(id);
                    }
                    None if self.worktree_allowed() && self.repository.is_some() => {
                        self.workspace = WorkspaceDraft::NewWorktree;
                    }
                    _ => {}
                }
                self.clear(&[AutomationField::Workspace, AutomationField::BaseBranch]);
            }
            Event::BaseBranchChanged(branch) => {
                self.base_branch = branch;
                self.clear(&[AutomationField::BaseBranch]);
            }
            Event::DriverSelected(driver) => {
                if self
                    .setup
                    .as_ref()
                    .is_some_and(|s| s.capabilities.iter().any(|c| c.id == driver))
                    && self.driver_off(&driver).is_none()
                {
                    self.driver = driver;
                    self.model = None;
                    self.effort = None;
                }
                self.clear(&[
                    AutomationField::Driver,
                    AutomationField::Model,
                    AutomationField::Effort,
                    AutomationField::Access,
                ]);
            }
            Event::ModelSelected(model) => {
                self.model = Some(model);
                self.clear(&[AutomationField::Model]);
            }
            Event::EffortSelected(effort) => {
                self.effort = Some(effort);
                self.clear(&[AutomationField::Effort]);
            }
            Event::AccessSelected(access) => {
                if self.access_block(access).is_none() {
                    self.access = access;
                }
                self.clear(&[AutomationField::Access]);
            }
            Event::KindSelected(kind) => {
                // A saved automation keeps its family: a webhook one never gets a clock.
                if self.original.is_some()
                    && (kind == AutomationTriggerKind::Webhook) != self.is_webhook()
                {
                    return Vec::new();
                }
                // Only on the computer it runs on (plan a499dbeb, A11).
                if self.remote && kind.item_trigger().is_some() {
                    return Vec::new();
                }
                self.select_kind(kind);
                webhook_load = kind == AutomationTriggerKind::Webhook;
                preview = true;
            }
            Event::TimeChanged(time) => {
                self.time = time;
                preview = true;
            }
            Event::WeekdayToggled(day) => {
                if self.weekdays.contains(&day) {
                    self.weekdays.retain(|d| *d != day);
                } else {
                    self.weekdays.push(day);
                    self.weekdays.sort_unstable();
                }
                preview = true;
            }
            Event::OnceDateChanged(date) => {
                self.once_date = date;
                preview = true;
            }
            Event::OnceTimeChanged(time) => {
                self.once_time = time;
                preview = true;
            }
            Event::EveryChanged(every) => {
                self.every = every;
                preview = true;
            }
            Event::UnitSelected(unit) => {
                self.unit = unit;
                preview = true;
            }
            Event::CronChanged(cron) => {
                self.cron = cron;
                preview = true;
            }
            Event::TimezoneChanged(timezone) => {
                self.timezone = timezone;
                preview = true;
            }
            Event::MisfireSelected(policy) => self.misfire = policy,
            Event::TimeoutChanged(timeout) => {
                self.timeout = timeout;
                self.clear(&[AutomationField::Timeout]);
            }
            Event::NotifyOnSuccessChanged(notify) => self.notify_on_success = notify,
            Event::KeepWorktreesChanged(text) => {
                self.keep_worktrees = text;
                self.clear(&[AutomationField::KeepWorktrees]);
            }
            Event::KeepDaysChanged(text) => {
                self.keep_days = text;
                self.clear(&[AutomationField::KeepDays]);
            }
            Event::AllowedCommandsChanged(text) => {
                self.allowed_commands = text;
                self.clear(&[AutomationField::AllowedCommands]);
            }
            Event::EnabledChanged(enabled) => {
                if !self.approval_pending() {
                    self.enabled = enabled;
                }
            }
            Event::SaveTapped => return self.save(),
            Event::PreviewLoaded {
                generation,
                preview,
            } => {
                if generation == self.preview_generation {
                    self.preview_loading = false;
                    self.preview = Some(preview);
                }
                return Vec::new();
            }
            Event::PreviewFailed {
                generation,
                failure,
            } => {
                if generation == self.preview_generation {
                    self.preview_loading = false;
                    self.preview = None;
                    match failure.field {
                        Some(error) => {
                            self.field_errors.insert(error.field, error.message);
                        }
                        None => self.error = failure.display(),
                    }
                }
                return Vec::new();
            }
            Event::AllowedCommandFormsLoaded { generation, forms } => {
                if generation == self.forms_generation {
                    self.forms = forms;
                }
                return Vec::new();
            }
            Event::AllowedCommandFormsFailed { generation } => {
                if generation == self.forms_generation {
                    self.forms.clear();
                }
                return Vec::new();
            }
            Event::Saved { item } => {
                self.saving = false;
                self.error = None;
                self.field_errors.clear();
                self.automation_id = Some(item.automation.id);
                self.load(&item);
                return Vec::new();
            }
            Event::Webhook(event) => return self.webhook_update(*event),
            Event::Command(input) => self.command_input(input),
            Event::Items(input) => return self.items_input(input),
            Event::ItemSourceLoaded { generation, result } => {
                self.source_loaded(generation, result);
                return Vec::new();
            }
            Event::WebhookCreated { item, url, secret } => {
                return self.webhook_created(&item, url, secret);
            }
            Event::SaveFailed { failure } => {
                self.saving = false;
                return match failure.field {
                    Some(error) => {
                        self.field_errors.insert(error.field, error.message);
                        Vec::new()
                    }
                    None => Toast::action_failed_retry(
                        "Could not save the automation",
                        &failure,
                        Intent::SaveAutomation,
                        RetryTarget::AutomationEditor(self.token),
                    ),
                };
            }
        }
        self.normalize();
        let mut effects = self.forms_effects();
        effects.extend(self.source_effects());
        if webhook_load {
            effects.extend(self.webhook_load_effects());
        }
        if preview {
            self.field_errors.retain(|field, _| {
                !matches!(field, AutomationField::Spec | AutomationField::Timezone)
            });
            effects.extend(self.preview_effects());
        }
        effects
    }

    // ----- saving -----

    fn workspace_value(&self) -> Option<Workspace> {
        let repository_id = self.repository?;
        match self.workspace {
            WorkspaceDraft::Unset => None,
            WorkspaceDraft::NewWorktree => Some(Workspace::NewWorktree {
                repository_id,
                base_branch: Some(self.base_branch.trim().to_owned()).filter(|b| !b.is_empty()),
                additional_repositories: self
                    .additional
                    .iter()
                    .filter(|a| a.repository_id != repository_id)
                    .cloned()
                    .collect(),
            }),
            WorkspaceDraft::Checkout(checkout_id) => Some(Workspace::Checkout {
                repository_id,
                checkout_id,
            }),
        }
    }

    /// The draft a save would send, or why there is none.
    fn build(&self) -> Result<AutomationDraft, String> {
        if self.name.trim().is_empty() {
            return Err("Give the automation a name".to_owned());
        }
        let saved = self.original.as_ref().map(|item| &item.automation.draft);
        let action = self.action_value()?;
        if self.repository.is_none() {
            return Err("Choose a repository".to_owned());
        }
        if self.missing_checkout().is_some() {
            return Err(MISSING_CHECKOUT_ERROR.to_owned());
        }
        let Some(workspace) = self.workspace_value() else {
            return Err("Choose where it runs".to_owned());
        };
        let spec = self
            .spec()
            .map_err(|message| message.trim_end_matches('.').to_owned())?;
        if self.timezone.trim().is_empty() {
            return Err("Choose a time zone".to_owned());
        }
        let tags = self.items.tag_names()?;
        let timeout_minutes = self.timeout_value()?;
        let overlap = self.overlap_value()?;
        let Ok(keep_worktrees) = self.keep_worktrees.trim().parse::<u32>() else {
            return Err("Enter how many worktrees to keep, 1 to 50".to_owned());
        };
        let keep_days = match self.keep_days.trim() {
            "" => None,
            text => match text.parse::<u32>() {
                Ok(days) => Some(days),
                Err(_) => return Err("Enter the age limit in days, or leave it empty".to_owned()),
            },
        };
        if !self.is_command()
            && let Some(refused) = self
                .allowed_commands_list()
                .iter()
                .find(|command| self.form_of(command).is_some_and(|f| f.refused.is_some()))
        {
            return Err(format!("Remove {refused} from the allowed commands"));
        }
        let mut draft = AutomationDraft {
            name: self.name.trim().to_owned(),
            action,
            prompt: self.prompt.trim().to_owned(),
            driver: self.driver.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            access: self.access,
            destination: self.destination,
            // Only a thread that continues has a busy state to answer.
            when_busy: if self.destination == Destination::Chat {
                self.when_busy
            } else {
                WhenBusy::Queue
            },
            compact_between_runs: self.compact_between_runs,
            workspace,
            timezone: self.timezone.trim().to_owned(),
            misfire: self.misfire,
            overlap,
            spec,
            if_interrupted: self.command.if_interrupted,
            agent_access: self.command.agent_access,
            timeout_minutes,
            notify_on_success: self.notify_on_success,
            allowed_commands: self.allowed_commands_list(),
            keep_worktrees,
            keep_days,
            tags,
        };
        if self.is_command() {
            // A prompt's fields mean nothing to a command: they stay as saved, or empty.
            draft.prompt = saved.map(|d| d.prompt.clone()).unwrap_or_default();
            draft.driver = saved.map(|d| d.driver.clone()).unwrap_or_default();
            draft.model = saved.and_then(|d| d.model.clone());
            draft.effort = saved.and_then(|d| d.effort.clone());
            draft.access = saved.map(|d| d.access).unwrap_or_default();
            draft.destination = saved.map(|d| d.destination).unwrap_or_default();
            draft.when_busy = saved.map(|d| d.when_busy).unwrap_or_default();
            draft.compact_between_runs = saved.is_none_or(|d| d.compact_between_runs);
            draft.allowed_commands = saved
                .map(|d| d.allowed_commands.clone())
                .unwrap_or_default();
        }
        Ok(draft)
    }

    /// Whether the chosen agent can take allowed commands.
    fn allowed_commands_supported(&self) -> bool {
        self.caps().is_some_and(|caps| caps.allowed_commands)
    }

    /// The commands typed, one per line, trimmed, blanks and repeats dropped. Empty when the
    /// chosen agent cannot take them (the daemon would refuse a list for it).
    fn allowed_commands_list(&self) -> Vec<String> {
        if !self.allowed_commands_supported() {
            return Vec::new();
        }
        let mut commands: Vec<String> = Vec::new();
        for line in self.allowed_commands.lines() {
            let line = line.trim();
            if !line.is_empty() && !commands.iter().any(|c| c == line) {
                commands.push(line.to_owned());
            }
        }
        commands
    }

    /// An agent made the automation being edited and the user has not approved it yet.
    fn approval_pending(&self) -> bool {
        self.original
            .as_ref()
            .is_some_and(|item| item.automation.approval_state == ApprovalState::Pending)
    }

    /// The write a save would make, or why there is none.
    fn plan(&self) -> Result<AutomationSave, String> {
        if !self.online {
            return Err(OFFLINE_REASON.to_owned());
        }
        if let Some(reason) = self.read_only_reason() {
            return Err(reason.to_owned());
        }
        if self.saving {
            return Err("Saving…".to_owned());
        }
        if self.setup.is_none() {
            return Err("Loading the options…".to_owned());
        }
        if self.needs_automation() {
            return Err("The automation has not loaded".to_owned());
        }
        let draft = self.build()?;
        if self.is_webhook() {
            return self.plan_webhook(draft);
        }
        match (&self.automation_id, &self.original) {
            (Some(id), Some(original)) => {
                // An automation waiting for approval is switched on by approving it, never here.
                let pending = original.automation.approval_state == ApprovalState::Pending;
                let enabled = (!pending && original.automation.enabled != self.enabled)
                    .then_some(self.enabled);
                if draft == original.automation.draft && enabled.is_none() {
                    return Err("No changes to save".to_owned());
                }
                Ok(AutomationSave::Update {
                    id: *id,
                    draft,
                    enabled,
                })
            }
            _ => Ok(AutomationSave::Create(NewAutomation {
                id: None,
                draft,
                enabled: self.enabled,
                imported_cron: None,
                idempotency_key: None,
            })),
        }
    }

    /// The write of a webhook automation: its filters and caps go with the draft.
    fn plan_webhook(&self, draft: AutomationDraft) -> Result<AutomationSave, String> {
        let webhook = self.webhook.config()?;
        match (&self.automation_id, &self.original) {
            (Some(id), Some(original)) => {
                if self.webhook.needs_info() {
                    return Err("Loading the webhook settings…".to_owned());
                }
                let pending = original.automation.approval_state == ApprovalState::Pending;
                let enabled = (!pending && original.automation.enabled != self.enabled)
                    .then_some(self.enabled);
                if draft == original.automation.draft
                    && enabled.is_none()
                    && !self.webhook.changed()
                {
                    return Err("No changes to save".to_owned());
                }
                Ok(AutomationSave::UpdateWebhook {
                    id: *id,
                    draft,
                    webhook,
                    enabled,
                })
            }
            _ => Ok(AutomationSave::CreateWebhook {
                new: NewAutomation {
                    id: None,
                    draft,
                    enabled: self.enabled,
                    imported_cron: None,
                    idempotency_key: None,
                },
                webhook,
            }),
        }
    }

    fn save(&mut self) -> Vec<Effect> {
        match self.plan() {
            Ok(save) => {
                self.saving = true;
                self.error = None;
                self.field_errors.clear();
                vec![Effect::SaveAutomation { save }]
            }
            Err(_) => Vec::new(),
        }
    }

    // ----- the view -----

    fn error_of(&self, field: AutomationField) -> Option<String> {
        self.field_errors.get(&field).cloned()
    }

    fn additional_choices(&self) -> Vec<AutomationAdditionalRepositoryView> {
        let mut out: Vec<AutomationAdditionalRepositoryView> = self
            .repositories()
            .into_iter()
            .filter(|r| Some(r.id) != self.repository)
            .map(|r| AutomationAdditionalRepositoryView {
                id: r.id.to_string(),
                name: r.name.clone(),
                selected: self.additional.iter().any(|a| a.repository_id == r.id),
                missing: self.is_missing(r.id),
            })
            .collect();
        out.sort_by_key(|r| r.name.to_lowercase());
        out
    }

    fn workspace_choices(&self) -> Vec<AutomationWorkspaceChoiceView> {
        if self
            .repository
            .and_then(|id| self.catalog.repository(id))
            .is_none()
        {
            return Vec::new();
        }
        let worktree_ok = self.worktree_allowed();
        let mut choices = vec![AutomationWorkspaceChoiceView {
            checkout_id: None,
            label: "New worktree".to_owned(),
            detail: "A fresh checkout on its own branch for every run".to_owned(),
            selected: self.workspace == WorkspaceDraft::NewWorktree,
            can_select: worktree_ok,
            disabled_reason: (!worktree_ok).then(|| NO_WORKTREE_REASON.to_owned()),
        }];
        if self.missing_checkout().is_some() {
            choices.push(AutomationWorkspaceChoiceView {
                checkout_id: None,
                label: "Missing checkout".to_owned(),
                detail: "The folder this automation is pinned to was removed".to_owned(),
                selected: true,
                can_select: false,
                disabled_reason: Some(MISSING_CHECKOUT_ERROR.to_owned()),
            });
        }
        for checkout in self.checkouts() {
            let kind = match checkout.kind {
                CheckoutKind::Primary => "primary",
                CheckoutKind::Worktree => "worktree",
                CheckoutKind::Clone => "clone",
            };
            let mut detail = kind.to_owned();
            if let Some(branch) = &checkout.branch {
                detail.push_str(" · ");
                detail.push_str(branch);
            }
            detail.push_str(" · ");
            detail.push_str(&checkout.path);
            choices.push(AutomationWorkspaceChoiceView {
                checkout_id: Some(checkout.id.to_string()),
                label: checkout.display_name.clone(),
                detail,
                selected: self.workspace == WorkspaceDraft::Checkout(checkout.id),
                can_select: true,
                disabled_reason: None,
            });
        }
        choices
    }

    fn base_branch_placeholder(&self) -> String {
        let default = self
            .repository
            .and_then(|id| self.catalog.repository(id))
            .and_then(|r| r.default_branch.as_deref());
        format!(
            "origin/{} (latest)",
            default.unwrap_or("the default branch")
        )
    }

    /// The editor as a UI draws it.
    #[must_use]
    pub fn view(&self) -> AutomationEditorView {
        let caps = self.caps();
        let plan = self.plan();
        let now = self.clock.now_ms();
        let is_new_worktree = self.workspace == WorkspaceDraft::NewWorktree;
        let choice = |id: &str, label: &str, selected: bool| ChoiceView {
            id: id.to_owned(),
            label: label.to_owned(),
            selected,
        };
        let access_modes: Vec<AutomationAccessChoiceView> = ChatAccess::ALL
            .into_iter()
            .filter(|a| caps.is_none_or(|c| c.access_modes.contains(a)))
            .map(|access| {
                let (label, description) =
                    access_text_for(access, caps.map_or("", |c| c.id.as_str()));
                let block = self.access_block(access);
                AutomationAccessChoiceView {
                    access,
                    label: label.to_owned(),
                    description: description.to_owned(),
                    selected: self.access == access,
                    can_select: block.is_none(),
                    disabled_reason: block.map(str::to_owned),
                }
            })
            .collect();
        let selected_repository = self.repository.map(|id| id.to_string());
        let (save_disabled_reason, can_save) = match &plan {
            Ok(_) => (None, true),
            Err(reason) => (Some(reason.clone()), false),
        };
        AutomationEditorView {
            automation_id: self.automation_id.map(|id| id.to_string()),
            is_new: self.automation_id.is_none(),
            name: self.name.clone(),
            name_error: self.error_of(AutomationField::Name),
            action_choices: self.action_choices(),
            action_note: self.action_note(),
            command: self.command_view(),
            read_only_reason: self.read_only_reason().map(str::to_owned),
            prompt: self.prompt.clone(),
            prompt_revision: self.prompt_revision,
            prompt_error: self.error_of(AutomationField::Prompt),
            destination_choices: [
                (
                    Destination::NewChat,
                    "New thread each run",
                    "Every run starts a fresh conversation",
                ),
                (
                    Destination::Chat,
                    "Continue one thread",
                    "Every run is a new turn in the automation's own thread",
                ),
            ]
            .into_iter()
            .map(
                |(destination, label, description)| AutomationDestinationChoiceView {
                    destination,
                    label: label.to_owned(),
                    description: description.to_owned(),
                    selected: self.destination == destination,
                },
            )
            .collect(),
            destination_error: self.error_of(AutomationField::Destination),
            compact_between_runs: (self.destination == Destination::Chat)
                .then_some(self.compact_between_runs),
            when_busy_choices: if self.destination == Destination::Chat {
                [
                    (
                        WhenBusy::Queue,
                        "Queue",
                        "Wait for the running turn to finish, then run",
                    ),
                    (
                        WhenBusy::Steer,
                        "Steer",
                        "Send the prompt into the running turn when the agent can take it",
                    ),
                ]
                .into_iter()
                .map(
                    |(when_busy, label, description)| AutomationWhenBusyChoiceView {
                        when_busy,
                        label: label.to_owned(),
                        description: description.to_owned(),
                        selected: self.when_busy == when_busy,
                    },
                )
                .collect()
            } else {
                Vec::new()
            },
            projects: self
                .catalog
                .projects_and(self.project)
                .iter()
                .map(|p| ProjectChoiceView {
                    project: ProjectRefView::of(&p.project),
                    pinned: p.project.pinned_at.is_some(),
                    selected: self.project == Some(p.project.id),
                })
                .collect(),
            no_project_selected: self.project.is_none(),
            repositories: self
                .repositories()
                .into_iter()
                .map(|r| RepositoryChoiceView {
                    missing: self.is_missing(r.id),
                    ..RepositoryChoiceView::of(r)
                })
                .collect(),
            selected_repository_id: selected_repository,
            additional_repositories: if is_new_worktree {
                self.additional_choices()
            } else {
                Vec::new()
            },
            workspaces: self.workspace_choices(),
            workspace_error: self.error_of(AutomationField::Workspace).or_else(|| {
                self.missing_checkout()
                    .map(|_| MISSING_CHECKOUT_ERROR.to_owned())
            }),
            show_base_branch: is_new_worktree,
            base_branch: self.base_branch.clone(),
            base_branch_placeholder: self.base_branch_placeholder(),
            base_branch_error: self.error_of(AutomationField::BaseBranch),
            drivers: self
                .setup
                .iter()
                .flat_map(|s| &s.capabilities)
                .filter(|c| c.id == self.driver || self.driver_off(&c.id).is_none())
                .map(|c| choice(&c.id, &c.name, c.id == self.driver))
                .collect(),
            driver_error: self
                .error_of(AutomationField::Driver)
                .or_else(|| self.driver_off(&self.driver)),
            models: caps
                .iter()
                .flat_map(|c| &c.models)
                .filter(|m| m.offered(self.model.as_deref()))
                .map(|m| choice(&m.id, &m.name, self.model.as_deref() == Some(m.id.as_str())))
                .collect(),
            model_error: self.error_of(AutomationField::Model),
            efforts: caps
                .iter()
                .flat_map(|c| &c.efforts)
                .map(|e| choice(e, e, self.effort.as_deref() == Some(e.as_str())))
                .collect(),
            effort_error: self.error_of(AutomationField::Effort),
            access_modes,
            access_error: self.error_of(AutomationField::Access),
            access_warning: (self.access == ChatAccess::Supervised)
                .then(|| SUPERVISED_WARNING.to_owned()),
            kinds: [
                (AutomationTriggerKind::AtTime, "At a time"),
                (AutomationTriggerKind::Interval, "Every"),
                (AutomationTriggerKind::Once, "Once"),
                (AutomationTriggerKind::Cron, "Cron"),
                (AutomationTriggerKind::Webhook, "On webhook"),
                (
                    AutomationTriggerKind::IssueOpened,
                    "When an issue is opened",
                ),
                (
                    AutomationTriggerKind::PullRequestOpened,
                    "When a pull request is opened",
                ),
            ]
            .into_iter()
            .filter(|(kind, _)| {
                !self.remote || *kind == self.kind || kind.item_trigger().is_none()
            })
            // A saved automation keeps its family: clock kinds or webhook, never a change between.
            .filter(|(kind, _)| {
                self.original.is_none() || (*kind == AutomationTriggerKind::Webhook) == self.is_webhook()
            })
            .map(|(kind, label)| AutomationTriggerKindChoiceView {
                kind,
                label: label.to_owned(),
                selected: self.kind == kind,
            })
            .collect(),
            webhook: self.webhook_view(),
            items: self.items_view(),
            kind: self.kind,
            time: self.time.clone(),
            weekdays: [
                Weekday::Mon,
                Weekday::Tue,
                Weekday::Wed,
                Weekday::Thu,
                Weekday::Fri,
                Weekday::Sat,
                Weekday::Sun,
            ]
            .into_iter()
            .map(|weekday| WeekdayChipView {
                weekday,
                label: weekday_label(weekday).to_owned(),
                selected: self.weekdays.contains(&weekday),
            })
            .collect(),
            once_date: self.once_date.clone(),
            once_time: self.once_time.clone(),
            every: self.every.clone(),
            unit_choices: [
                IntervalUnit::Minutes,
                IntervalUnit::Hours,
                IntervalUnit::Days,
            ]
            .into_iter()
            .map(|unit| IntervalUnitChoiceView {
                unit,
                label: unit_label(unit).to_owned(),
                selected: self.unit == unit,
            })
            .collect(),
            cron: self.cron.clone(),
            cron_hint: CRON_HINT.to_owned(),
            spec_error: self
                .error_of(AutomationField::Spec)
                // What is wrong with the fields about items is said beside them.
                .or_else(|| self.spec().err().filter(|_| !self.watches_items())),
            timezone: self.timezone.clone(),
            timezone_error: self.error_of(AutomationField::Timezone),
            preview: self
                .preview
                .iter()
                .flat_map(|p| &p.next_fires)
                .map(|at| PreviewFireView {
                    at_ms: at.0,
                    relative_label: relative_time(now, at.0),
                })
                .collect(),
            preview_description: self.preview.as_ref().map(|p| p.description.clone()),
            preview_loading: self.preview_loading,
            misfire_choices: [
                (
                    MisfirePolicy::RunOnce,
                    "Run once",
                    "If a run was missed by up to an hour, run it once late",
                ),
                (
                    MisfirePolicy::Skip,
                    "Skip",
                    "Never run late: record the miss and wait for the next one",
                ),
            ]
            .into_iter()
            .filter(|_| !self.watches_items())
            .map(|(policy, label, description)| MisfireChoiceView {
                policy,
                label: label.to_owned(),
                description: description.to_owned(),
                selected: self.misfire == policy,
            })
            .collect(),
            overlap_choices: self.overlap_choices(),
            overlap_limit: self.overlap_limit_view(),
            overlap_error: self.error_of(AutomationField::Overlap),
            timeout: self.timeout.clone(),
            timeout_error: self.error_of(AutomationField::Timeout),
            notify_on_success: self.notify_on_success,
            notify_on_success_description: NOTIFY_ON_SUCCESS_DESCRIPTION.to_owned(),
            tags: self.tags_view(),
            keep_worktrees: self.keep_worktrees.clone(),
            keep_worktrees_error: self.error_of(AutomationField::KeepWorktrees),
            keep_days: self.keep_days.clone(),
            keep_days_error: self.error_of(AutomationField::KeepDays),
            keep_applies: self.workspace == WorkspaceDraft::NewWorktree,
            keep_description: KEEP_DESCRIPTION.to_owned(),
            keep_days_description: KEEP_DAYS_DESCRIPTION.to_owned(),
            allowed_commands: self.allowed_commands.clone(),
            allowed_commands_supported: self.allowed_commands_supported(),
            allowed_commands_description: if self.allowed_commands_supported() {
                ALLOWED_COMMANDS_DESCRIPTION.to_owned()
            } else {
                ALLOWED_COMMANDS_UNSUPPORTED.to_owned()
            },
            allowed_commands_error: self.error_of(AutomationField::AllowedCommands),
            allowed_command_notes: self.allowed_command_notes(),
            enabled: self.enabled,
            enabled_locked_reason: self
                .approval_pending()
                .then(|| "Approve this automation from its page to switch it on".to_owned()),
            runs_on: "Runs on this Mac".to_owned(),
            ready: self.setup.is_some(),
            can_save,
            save_disabled_reason,
            saving: self.saving,
            stale: !self.online,
            banner_tone: if self.error.is_some() {
                Tone::Danger
            } else {
                Tone::Neutral
            },
            banner: self.error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::FieldError;
    use ot_client::domain::{
        Checkout, ModelOption, Project, Repository, UnixMillis, project_color_for,
    };
    use ot_client::{AutomationPreview, ProjectSummary};

    use ot_client::domain::Overlap;

    use super::*;
    use crate::automations::tests::{NOW, item};
    use crate::catalog::Event as CatalogEvent;
    use crate::client::FailureKind;

    fn repository(name: &str) -> Repository {
        Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        }
    }

    fn checkout(repository: &Repository, path: &str, kind: CheckoutKind) -> Checkout {
        Checkout {
            id: CheckoutId::new_v7(),
            repository_id: repository.id,
            kind,
            path: path.to_owned(),
            branch: Some("main".to_owned()),
            display_name: path.rsplit('/').next().unwrap_or(path).to_owned(),
            foreign_skill_injection_enabled: false,
            busy: false,
            missing_since: None,
            managed: false,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
        }
    }

    fn capabilities() -> DriverCapabilities {
        DriverCapabilities {
            id: "claude".to_owned(),
            name: "Claude Code".to_owned(),
            models: vec![
                ModelOption {
                    id: "sonnet".to_owned(),
                    name: "Sonnet".to_owned(),
                    is_default: false,
                    context_window: None,
                    removed: false,
                },
                ModelOption {
                    id: "opus".to_owned(),
                    name: "Opus".to_owned(),
                    is_default: true,
                    context_window: None,
                    removed: false,
                },
            ],
            efforts: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
            default_effort: "medium".to_owned(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: 4,
            target_required: true,
            fork: true,
            permission_prompts: false,
            steer: false,
            native_compact: true,
            allowed_commands: true,
            hide_skills: false,
            no_tools: false,
            mcp: false,
            images: false,
            native_subagents: false,
        }
    }

    pub(super) struct Rig {
        pub(super) apex: Repository,
        pub(super) primary: Checkout,
        pub(super) screen: AutomationEditorScreen,
    }

    pub(super) fn rig() -> Rig {
        let apex = repository("apex");
        let primary = checkout(&apex, "/dev/apex", CheckoutKind::Primary);
        let project = ProjectSummary {
            project: Project {
                id: ProjectId::new_v7(),
                name: "Apex".to_owned(),
                description: None,
                abbreviation: None,
                color: project_color_for("Apex"),
                avatar_version: None,
                title_style: None,
                commit_instructions: None,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(1),
                pinned_at: None,
                archived_at: None,
            },
            repository_ids: vec![apex.id],
            plan_count: 0,
            activity: ot_client::PlanActivity::default(),
        };
        let mut catalog = Catalog::default();
        catalog.update(CatalogEvent::Loaded {
            projects: vec![project],
            repositories: vec![apex.clone()],
        });
        let mut screen =
            AutomationEditorScreen::create(Clock::fixed(NOW), "Europe/London".to_owned());
        screen.set_online(true);
        screen.set_catalog(&catalog);
        screen.set_setup(&AutomationSetup {
            capabilities: vec![capabilities()],
            checkouts: vec![primary.clone()],
        });
        Rig {
            apex,
            primary,
            screen,
        }
    }

    fn preview(times: &[i64]) -> AutomationPreview {
        AutomationPreview {
            next_fires: times.iter().map(|t| UnixMillis(*t)).collect(),
            description: "Weekdays at 09:00 (Europe/London)".to_owned(),
        }
    }

    #[test]
    fn an_agent_that_is_off_where_the_automation_works_is_left_out() {
        use ot_client::domain::{AgentOff, RepositoryAgentsOff, SettingSource};
        let mut rig = rig();
        let mut codex = capabilities();
        codex.id = "codex".to_owned();
        codex.name = "Codex".to_owned();
        rig.screen.set_setup(&AutomationSetup {
            capabilities: vec![capabilities(), codex],
            checkouts: vec![rig.primary.clone()],
        });
        let off = |driver: &str| AgentsOff {
            global: Vec::new(),
            repositories: vec![RepositoryAgentsOff {
                repository_id: rig.apex.id,
                off: vec![AgentOff {
                    driver: driver.to_owned(),
                    source: SettingSource::Project,
                    scope_name: Some("Apex".to_owned()),
                }],
            }],
        };
        let ids = |screen: &AutomationEditorScreen| -> Vec<String> {
            let drivers = screen.view().drivers;
            drivers.into_iter().map(|driver| driver.id).collect()
        };
        assert_eq!(ids(&rig.screen), ["claude", "codex"]);
        rig.screen.set_agents_off(&off("codex"));
        assert_eq!(ids(&rig.screen), ["claude"]);
        rig.screen.update(Event::DriverSelected("codex".to_owned()));
        assert_eq!(rig.screen.view().driver_error, None);
        // The automation's own stays, saying why its runs would be skipped.
        rig.screen.set_agents_off(&off("claude"));
        assert_eq!(ids(&rig.screen), ["claude", "codex"]);
        let why = rig.screen.view().driver_error.unwrap_or_default();
        assert!(why.starts_with("Claude Code is turned off for the project Apex"));
    }

    #[test]
    fn a_new_automation_starts_from_the_capabilities_defaults_and_the_only_repository() {
        let rig = rig();
        let v = rig.screen.view();
        assert!(v.is_new && v.ready);
        assert_eq!(v.selected_repository_id, Some(rig.apex.id.to_string()));
        let selected =
            |choices: &[ChoiceView]| choices.iter().find(|c| c.selected).map(|c| c.id.clone());
        assert_eq!(selected(&v.models).as_deref(), Some("opus"));
        assert_eq!(selected(&v.efforts).as_deref(), Some("medium"));
        assert!(v.show_base_branch, "a new worktree each run is the default");
        assert_eq!(v.base_branch_placeholder, "origin/main (latest)");
        assert_eq!(v.timezone, "Europe/London");
        assert_eq!(v.runs_on, "Runs on this Mac");
        assert_eq!(v.kind, AutomationTriggerKind::AtTime);
        assert_eq!(v.time, "09:00");
        assert_eq!(
            v.weekdays.iter().filter(|d| d.selected).count(),
            5,
            "weekdays by default"
        );
        // The first workspace choice is the new worktree, then the checkout.
        assert_eq!(v.workspaces.len(), 2);
        assert!(v.workspaces[0].selected && v.workspaces[0].checkout_id.is_none());
        assert_eq!(
            v.workspaces[1].checkout_id,
            Some(rig.primary.id.to_string())
        );
        // Needs a name and a prompt before it can save.
        assert!(!v.can_save);
        assert_eq!(
            v.save_disabled_reason.as_deref(),
            Some("Give the automation a name")
        );
    }

    #[test]
    fn continuing_one_chat_disables_the_new_worktree_and_moves_to_a_checkout() {
        let mut rig = rig();
        rig.screen
            .update(Event::DestinationSelected(Destination::Chat));
        let v = rig.screen.view();
        let [worktree, checkout] = v.workspaces.as_slice() else {
            panic!("two choices");
        };
        assert!(!worktree.can_select && !worktree.selected);
        assert!(worktree.disabled_reason.is_some());
        assert!(checkout.selected, "falls to the first checkout");
        assert!(!v.show_base_branch);
        // Choosing the new worktree is refused.
        rig.screen.update(Event::WorkspaceSelected(None));
        assert!(rig.screen.view().workspaces[1].selected);
        // Back to a new chat each run: nothing forces the worktree, the checkout stays.
        rig.screen
            .update(Event::DestinationSelected(Destination::NewChat));
        assert!(rig.screen.view().workspaces[1].selected);
        rig.screen.update(Event::WorkspaceSelected(None));
        assert!(rig.screen.view().workspaces[0].selected);
    }

    #[test]
    fn a_pinned_checkout_that_is_gone_is_shown_as_missing_and_blocks_saving() {
        let rig = rig();
        let gone = checkout(&rig.apex, "/dev/apex-gone", CheckoutKind::Worktree);
        let mut existing = item("Weekly sweep", NOW - 3_600_000, true);
        existing.automation.draft.workspace = Workspace::Checkout {
            repository_id: rig.apex.id,
            checkout_id: gone.id,
        };
        let id = existing.automation.id;
        let mut screen =
            AutomationEditorScreen::edit(id, None, Clock::fixed(NOW), "UTC".to_owned());
        screen.set_online(true);
        let mut catalog = Catalog::default();
        catalog.update(CatalogEvent::Loaded {
            projects: Vec::new(),
            repositories: vec![rig.apex.clone()],
        });
        screen.set_catalog(&catalog);
        screen.set_setup(&AutomationSetup {
            capabilities: vec![capabilities()],
            checkouts: vec![rig.primary.clone()],
        });
        screen.automation_loaded(&existing);
        let v = screen.view();
        let selected: Vec<_> = v.workspaces.iter().filter(|w| w.selected).collect();
        let [missing] = selected.as_slice() else {
            panic!("exactly the missing choice is selected");
        };
        assert_eq!(missing.label, "Missing checkout");
        assert!(!missing.can_select);
        assert!(v.workspace_error.is_some());
        assert!(!v.can_save);
        assert_eq!(
            v.save_disabled_reason.as_deref(),
            v.workspace_error.as_deref()
        );
        // Picking another checkout clears it, and the choice goes.
        screen.update(Event::WorkspaceSelected(Some(rig.primary.id)));
        let v = screen.view();
        assert!(v.workspace_error.is_none());
        assert!(v.workspaces.iter().all(|w| w.label != "Missing checkout"));
        assert!(v.can_save);
    }

    #[test]
    fn editing_a_command_automation_keeps_its_command_and_settings() {
        let mut rig = rig();
        let mut existing = item("Build", NOW - 3_600_000, true);
        let draft = &mut existing.automation.draft;
        draft.action = ot_client::domain::AutomationAction::Command {
            command: "make".to_owned(),
        };
        draft.prompt = String::new();
        draft.driver = String::new();
        draft.model = None;
        draft.effort = None;
        draft.overlap = Overlap::Queue;
        draft.if_interrupted = ot_client::domain::IfInterrupted::Resume;
        draft.agent_access = ChatAccess::AutoAcceptEdits;
        draft.timeout_minutes = 600;
        draft.workspace = Workspace::Checkout {
            repository_id: rig.apex.id,
            checkout_id: rig.primary.id,
        };
        rig.screen.automation_id = Some(existing.automation.id);
        rig.screen.automation_loaded(&existing);
        assert_eq!(
            rig.screen.view().save_disabled_reason.as_deref(),
            Some("No changes to save")
        );
        rig.screen
            .update(Event::NameChanged("Nightly build".to_owned()));
        let mut want = existing.automation.draft.clone();
        want.name = "Nightly build".to_owned();
        assert_eq!(rig.screen.build(), Ok(want));
    }

    fn command(input: AutomationCommandInput) -> Event {
        Event::Command(input)
    }

    fn pick(action: AutomationActionKind) -> Event {
        command(AutomationCommandInput::ActionSelected(action))
    }

    /// The label of the workspace, overlap and timeout on show.
    fn shown(v: &AutomationEditorView) -> (Option<String>, AutomationOverlapKind, String) {
        let workspace = v.workspaces.iter().find(|w| w.selected);
        let overlap = v.overlap_choices.iter().find(|c| c.selected);
        (
            workspace.and_then(|w| w.checkout_id.clone()),
            overlap.expect("one is selected").overlap,
            v.timeout.clone(),
        )
    }

    #[test]
    fn switching_to_a_command_and_back_keeps_what_was_typed_in_both() {
        let mut rig = rig();
        for event in [
            Event::NameChanged("Triage".to_owned()),
            Event::PromptChanged("Read the new issues".to_owned()),
            Event::AccessSelected(ChatAccess::FullAccess),
            Event::ModelSelected("sonnet".to_owned()),
            Event::AllowedCommandsChanged("git log *".to_owned()),
            Event::TimeoutChanged("45".to_owned()),
            command(AutomationCommandInput::OverlapSelected(
                AutomationOverlapKind::Parallel,
            )),
            command(AutomationCommandInput::OverlapLimitChanged("3".to_owned())),
        ] {
            rig.screen.update(event);
        }
        let prompt = rig.screen.build().expect("a whole prompt automation");
        assert_eq!(prompt.overlap, Overlap::Parallel { limit: 3 });
        assert!(rig.screen.view().command.is_none());

        // A command starts on the existing checkout, with an hour, skipping what overlaps.
        rig.screen.update(pick(AutomationActionKind::Command));
        let v = rig.screen.view();
        let checkout = Some(rig.primary.id.to_string());
        assert_eq!(
            shown(&v),
            (
                checkout.clone(),
                AutomationOverlapKind::Skip,
                "1".to_owned()
            )
        );
        assert_eq!(
            v.save_disabled_reason.as_deref(),
            Some("Write the command it runs")
        );
        for event in [
            command(AutomationCommandInput::CommandChanged(
                " make triage && ot step x -- ./go ".to_owned(),
            )),
            Event::TimeoutChanged("6".to_owned()),
            command(AutomationCommandInput::OverlapSelected(
                AutomationOverlapKind::Queue,
            )),
            command(AutomationCommandInput::IfInterruptedSelected(
                ot_client::domain::IfInterrupted::Resume,
            )),
            command(AutomationCommandInput::AgentAccessSelected(
                ChatAccess::AutoAcceptEdits,
            )),
        ] {
            rig.screen.update(event);
        }
        let draft = rig.screen.build().expect("a whole command automation");
        assert_eq!(draft.command(), Some("make triage && ot step x -- ./go"));
        assert_eq!(draft.timeout_minutes, 360);
        assert_eq!(draft.overlap, Overlap::Queue);
        assert_eq!(draft.agent_access, ChatAccess::AutoAcceptEdits);
        assert_eq!(
            draft.if_interrupted,
            ot_client::domain::IfInterrupted::Resume
        );
        // It carries nothing of the prompt that is hidden.
        assert_eq!((draft.prompt.as_str(), draft.driver.as_str()), ("", ""));
        assert_eq!(draft.access, ChatAccess::Supervised);
        assert!(draft.allowed_commands.is_empty());

        // Back: every prompt field is as it was left, the shared-looking ones too.
        rig.screen.update(pick(AutomationActionKind::Prompt));
        assert_eq!(
            rig.screen.build().map(|draft| AutomationDraft {
                // Only a command has these two; a prompt automation ignores them.
                if_interrupted: prompt.if_interrupted,
                agent_access: prompt.agent_access,
                ..draft
            }),
            Ok(prompt)
        );
        rig.screen.update(pick(AutomationActionKind::Command));
        assert_eq!(rig.screen.build(), Ok(draft));
        assert_eq!(
            shown(&rig.screen.view()),
            (checkout, AutomationOverlapKind::Queue, "6".to_owned())
        );
    }

    #[test]
    fn several_at_once_needs_a_new_worktree_and_says_why() {
        let mut rig = rig();
        rig.screen.update(pick(AutomationActionKind::Command));
        let parallel = |v: &AutomationEditorView| {
            v.overlap_choices
                .iter()
                .find(|c| c.overlap == AutomationOverlapKind::Parallel)
                .cloned()
                .expect("offered")
        };
        let choose = || {
            command(AutomationCommandInput::OverlapSelected(
                AutomationOverlapKind::Parallel,
            ))
        };
        let choice = parallel(&rig.screen.view());
        assert!(!choice.can_select && !choice.selected);
        assert!(
            choice
                .disabled_reason
                .is_some_and(|reason| reason.contains("needs a new worktree"))
        );
        rig.screen.update(choose());
        assert!(
            !parallel(&rig.screen.view()).selected,
            "a disabled choice is ignored"
        );

        rig.screen.update(Event::WorkspaceSelected(None));
        rig.screen.update(choose());
        let v = rig.screen.view();
        assert!(parallel(&v).selected && parallel(&v).can_select);
        assert_eq!(v.overlap_limit.as_deref(), Some("2"));
        rig.screen
            .update(command(AutomationCommandInput::OverlapLimitChanged(
                "11".to_owned(),
            )));
        assert_eq!(
            rig.screen.overlap_value(),
            Err("Enter how many may run at once, 1 to 10".to_owned())
        );
        // Going back to the checkout waits in line instead: no run is lost.
        rig.screen
            .update(Event::WorkspaceSelected(Some(rig.primary.id)));
        let v = rig.screen.view();
        assert!(!parallel(&v).selected && v.overlap_limit.is_none());
        assert_eq!(rig.screen.overlap_value(), Ok(Overlap::Queue));

        // A prompt that continues one thread names that reason instead.
        rig.screen.update(pick(AutomationActionKind::Prompt));
        rig.screen
            .update(Event::DestinationSelected(Destination::Chat));
        assert!(
            parallel(&rig.screen.view())
                .disabled_reason
                .is_some_and(|reason| reason.contains("one turn at a time"))
        );
        // Which does not stop a command from making a worktree per run.
        rig.screen.update(pick(AutomationActionKind::Command));
        rig.screen.update(Event::WorkspaceSelected(None));
        assert!(rig.screen.view().workspaces[0].selected);
    }

    #[test]
    fn a_command_is_one_line_with_a_timeout_in_minutes_or_hours_up_to_a_day() {
        let mut rig = rig();
        rig.screen.update(Event::NameChanged("Build".to_owned()));
        rig.screen.update(pick(AutomationActionKind::Command));
        rig.screen
            .update(command(AutomationCommandInput::CommandChanged(
                "make\nrm -rf out".to_owned(),
            )));
        let v = rig.screen.view();
        assert!(v.command.is_some_and(|c| c.command_error.is_some()));
        assert!(!v.can_save);
        // A line break at the end is only how it was pasted.
        rig.screen
            .update(command(AutomationCommandInput::CommandChanged(
                "make\n".to_owned(),
            )));
        assert!(rig.screen.view().can_save);

        let unit = |unit| command(AutomationCommandInput::TimeoutUnitSelected(unit));
        rig.screen.update(Event::TimeoutChanged("2".to_owned()));
        rig.screen.update(unit(AutomationTimeoutUnit::Minutes));
        assert_eq!(rig.screen.view().timeout, "120");
        rig.screen.update(unit(AutomationTimeoutUnit::Hours));
        assert_eq!(rig.screen.view().timeout, "2");
        assert_eq!(rig.screen.timeout_value(), Ok(120));
        for wrong in ["25", "0", "", "1.5"] {
            rig.screen.update(Event::TimeoutChanged(wrong.to_owned()));
            assert_eq!(
                rig.screen.timeout_value(),
                Err("Enter a timeout of up to 24 hours".to_owned()),
                "{wrong}"
            );
        }
    }

    #[test]
    fn a_webhook_command_queues_and_caps_what_its_agents_may_do() {
        let mut rig = rig();
        rig.screen.update(pick(AutomationActionKind::Command));
        let full = || {
            command(AutomationCommandInput::AgentAccessSelected(
                ChatAccess::FullAccess,
            ))
        };
        let agents = |v: &AutomationEditorView| {
            v.command
                .as_ref()
                .and_then(|c| c.agent_access_choices.iter().find(|a| a.selected))
                .map(|a| a.access)
        };
        assert_eq!(agents(&rig.screen.view()), Some(ChatAccess::Supervised));
        rig.screen.update(full());
        assert_eq!(agents(&rig.screen.view()), Some(ChatAccess::FullAccess));
        // A sender outside this computer: full access needs a new worktree (C10).
        rig.screen
            .update(Event::KindSelected(AutomationTriggerKind::Webhook));
        let v = rig.screen.view();
        assert_eq!(agents(&v), Some(ChatAccess::AutoAcceptEdits));
        assert_eq!(
            shown(&v).1,
            AutomationOverlapKind::Queue,
            "the webhook default"
        );
        assert!(
            v.command
                .is_some_and(|c| c.event_example.contains(".payload."))
        );
        rig.screen.update(Event::WorkspaceSelected(None));
        rig.screen.update(full());
        assert_eq!(agents(&rig.screen.view()), Some(ChatAccess::FullAccess));
        // The default follows the trigger until one is picked.
        rig.screen
            .update(Event::KindSelected(AutomationTriggerKind::AtTime));
        assert_eq!(shown(&rig.screen.view()).1, AutomationOverlapKind::Skip);
    }

    #[test]
    fn a_paired_device_cannot_make_or_change_a_command_automation() {
        let mut rig = rig();
        rig.screen.set_remote(true);
        rig.screen.user_update(pick(AutomationActionKind::Command));
        let v = rig.screen.view();
        assert!(v.command.is_none());
        assert_eq!(v.action_choices.len(), 1);
        assert!(v.action_note.is_some_and(|note| note.contains("computer")));

        let mut existing = item("Build", NOW - 3_600_000, true);
        existing.automation.draft.action = ot_client::domain::AutomationAction::Command {
            command: "make".to_owned(),
        };
        rig.screen.automation_id = Some(existing.automation.id);
        rig.screen.automation_loaded(&existing);
        rig.screen
            .user_update(Event::NameChanged("Something else".to_owned()));
        let v = rig.screen.view();
        assert_eq!(v.name, "Build");
        assert!(!v.can_save);
        assert!(
            v.read_only_reason
                .is_some_and(|reason| reason.contains("on the computer it runs on"))
        );
        // A prompt automation is still edited there.
        rig.screen.set_remote(false);
        assert_eq!(rig.screen.view().read_only_reason, None);
    }

    #[test]
    fn full_access_is_only_for_a_new_worktree_and_leaving_it_caps_the_access() {
        let mut rig = rig();
        rig.screen
            .update(Event::AccessSelected(ChatAccess::FullAccess));
        let v = rig.screen.view();
        let full = v
            .access_modes
            .iter()
            .find(|a| a.access == ChatAccess::FullAccess)
            .expect("full access offered");
        assert!(full.selected && full.can_select, "a new worktree allows it");
        // Moving to a checkout drops it to auto-accept edits and disables it.
        rig.screen
            .update(Event::WorkspaceSelected(Some(rig.primary.id)));
        let v = rig.screen.view();
        let selected: Vec<_> = v.access_modes.iter().filter(|a| a.selected).collect();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].access, ChatAccess::AutoAcceptEdits);
        let full = v
            .access_modes
            .iter()
            .find(|a| a.access == ChatAccess::FullAccess)
            .expect("full access listed");
        assert!(!full.can_select && full.disabled_reason.is_some());
        rig.screen
            .update(Event::AccessSelected(ChatAccess::FullAccess));
        assert_eq!(
            rig.screen
                .view()
                .access_modes
                .iter()
                .find(|a| a.selected)
                .map(|a| a.access),
            Some(ChatAccess::AutoAcceptEdits),
            "a capped choice is ignored"
        );
        // Supervised carries the one-line warning.
        assert_eq!(rig.screen.view().access_warning, None);
        rig.screen
            .update(Event::AccessSelected(ChatAccess::Supervised));
        assert!(rig.screen.view().access_warning.is_some());
    }

    #[test]
    fn a_timing_change_asks_for_a_preview_and_a_stale_answer_is_ignored() {
        let mut rig = rig();
        let effects = rig.screen.update(Event::TimeChanged("10:30".to_owned()));
        let [
            Effect::PreviewAutomation {
                spec,
                timezone,
                generation: first,
            },
        ] = effects.as_slice()
        else {
            panic!("a preview is asked for: {effects:?}");
        };
        assert_eq!(timezone, "Europe/London");
        assert_eq!(
            *spec,
            AutomationSpec::AtTime {
                time: "10:30".to_owned(),
                weekdays: Weekday::WEEKDAYS.to_vec()
            }
        );
        let first = *first;
        let effects = rig.screen.update(Event::UnitSelected(IntervalUnit::Hours));
        let [
            Effect::PreviewAutomation {
                generation: second, ..
            },
        ] = effects.as_slice()
        else {
            panic!("asked again");
        };
        assert!(*second > first);
        // The answer for the first request arrives late: ignored.
        rig.screen.update(Event::PreviewLoaded {
            generation: first,
            preview: preview(&[NOW + 3_600_000]),
        });
        assert!(rig.screen.view().preview.is_empty());
        rig.screen.update(Event::PreviewLoaded {
            generation: *second,
            preview: preview(&[NOW + 3_600_000, NOW + 2 * 3_600_000]),
        });
        let v = rig.screen.view();
        assert_eq!(
            v.preview
                .iter()
                .map(|p| p.relative_label.as_str())
                .collect::<Vec<_>>(),
            ["in 1 h", "in 2 h"]
        );
        assert_eq!(
            v.preview_description.as_deref(),
            Some("Weekdays at 09:00 (Europe/London)")
        );
    }

    #[test]
    fn an_unfinished_timing_asks_for_no_preview_and_says_what_is_missing() {
        let mut rig = rig();
        assert_eq!(rig.screen.update(Event::TimeChanged("9".to_owned())), []);
        assert_eq!(
            rig.screen.view().spec_error.as_deref(),
            Some("Use a time like 09:00.")
        );
        rig.screen.update(Event::TimeChanged("09:15".to_owned()));
        for day in Weekday::WEEKDAYS {
            rig.screen.update(Event::WeekdayToggled(day));
        }
        assert_eq!(
            rig.screen.view().spec_error.as_deref(),
            Some("Pick at least one day.")
        );
        rig.screen
            .update(Event::KindSelected(AutomationTriggerKind::Interval));
        rig.screen.update(Event::EveryChanged("abc".to_owned()));
        assert!(rig.screen.view().spec_error.is_some());
        let effects = rig.screen.update(Event::EveryChanged("45".to_owned()));
        assert!(matches!(
            effects.as_slice(),
            [Effect::PreviewAutomation {
                spec: AutomationSpec::Interval {
                    every: 45,
                    unit: IntervalUnit::Minutes
                },
                ..
            }]
        ));
    }

    #[test]
    fn cron_is_a_kind_that_previews_a_valid_expression() {
        let mut rig = rig();
        // The When control offers every kind, in the editor's order.
        let labels: Vec<String> = rig
            .screen
            .view()
            .kinds
            .iter()
            .map(|k| k.label.clone())
            .collect();
        assert_eq!(
            labels,
            [
                "At a time",
                "Every",
                "Once",
                "Cron",
                "On webhook",
                "When an issue is opened",
                "When a pull request is opened"
            ]
        );
        let effects = rig
            .screen
            .update(Event::KindSelected(AutomationTriggerKind::Cron));
        let view = rig.screen.view();
        assert_eq!(view.kind, AutomationTriggerKind::Cron);
        let selected: Vec<AutomationTriggerKind> = view
            .kinds
            .iter()
            .filter(|k| k.selected)
            .map(|k| k.kind)
            .collect();
        assert_eq!(selected, [AutomationTriggerKind::Cron]);
        assert!(matches!(
            effects.as_slice(),
            [Effect::PreviewAutomation {
                spec: AutomationSpec::Cron { expression },
                ..
            }] if expression == "0 9 * * 1-5"
        ));
        // Invalid input is explained and sends no preview; v1's every-minute rule included.
        let effects = rig
            .screen
            .update(Event::CronChanged("* * * * *".to_owned()));
        assert!(effects.is_empty());
        assert_eq!(
            rig.screen.view().spec_error.as_deref(),
            Some("a schedule cannot fire every minute: pick the minutes, such as */5 or 0,30")
        );
        assert!(rig.screen.view().spec_error.is_some());
        // Tidied whitespace is what is previewed and saved.
        let effects = rig
            .screen
            .update(Event::CronChanged("  0   9 1,15 * * ".to_owned()));
        assert!(matches!(
            effects.as_slice(),
            [Effect::PreviewAutomation {
                spec: AutomationSpec::Cron { expression },
                ..
            }] if expression == "0 9 1,15 * *"
        ));
        assert_eq!(rig.screen.view().spec_error, None);
        // Back to a simple kind.
        rig.screen
            .update(Event::KindSelected(AutomationTriggerKind::AtTime));
        assert_eq!(rig.screen.view().kind, AutomationTriggerKind::AtTime);
    }

    #[test]
    fn a_complete_draft_saves_a_create_and_a_daemon_field_error_shows_beside_its_field() {
        let mut rig = rig();
        rig.screen
            .update(Event::NameChanged("Daily digest".to_owned()));
        rig.screen
            .update(Event::PromptChanged("Summarize yesterday".to_owned()));
        rig.screen
            .update(Event::BaseBranchChanged("release".to_owned()));
        assert!(rig.screen.view().can_save);
        let effects = rig.screen.update(Event::SaveTapped);
        let [
            Effect::SaveAutomation {
                save: AutomationSave::Create(new),
            },
        ] = effects.as_slice()
        else {
            panic!("a create: {effects:?}");
        };
        assert!(new.enabled);
        assert_eq!(new.draft.name, "Daily digest");
        assert_eq!(new.draft.model.as_deref(), Some("opus"));
        assert_eq!(new.draft.effort.as_deref(), Some("medium"));
        assert_eq!(new.draft.access, ChatAccess::AutoAcceptEdits);
        assert_eq!(new.draft.timeout_minutes, 15);
        assert_eq!(
            new.draft.workspace,
            Workspace::NewWorktree {
                repository_id: rig.apex.id,
                base_branch: Some("release".to_owned()),
                additional_repositories: Vec::new(),
            }
        );
        assert!(rig.screen.view().saving);

        // The daemon refuses the base branch: shown beside it, not as a banner.
        rig.screen.update(Event::SaveFailed {
            failure: ClientFailure::field(FieldError::new(
                AutomationField::BaseBranch,
                "no branch named release",
            )),
        });
        let v = rig.screen.view();
        assert_eq!(
            v.base_branch_error.as_deref(),
            Some("no branch named release")
        );
        assert_eq!(v.banner, None);
        assert!(!v.saving);
        // Editing the field clears its error.
        rig.screen.update(Event::BaseBranchChanged(String::new()));
        assert_eq!(rig.screen.view().base_branch_error, None);
        // Any other failure is an error toast with Copy and a Retry that saves again.
        rig.screen.update(Event::SaveTapped);
        let effects = rig.screen.update(Event::SaveFailed {
            failure: ClientFailure::new(FailureKind::Other, "the daemon is busy"),
        });
        assert_eq!(rig.screen.view().banner, None);
        assert_eq!(
            effects,
            [Effect::Toast(
                Toast::error("Could not save the automation", "the daemon is busy").with_retry(
                    "Retry",
                    Intent::SaveAutomation,
                    RetryTarget::AutomationEditor(rig.screen.token())
                )
            )]
        );
    }

    #[test]
    fn a_widened_or_refused_allowed_command_is_noted_and_a_refused_one_blocks_the_save() {
        let mut rig = rig();
        rig.screen.update(Event::NameChanged("Poster".to_owned()));
        rig.screen.update(Event::PromptChanged("Post".to_owned()));
        let effects = rig.screen.update(Event::AllowedCommandsChanged(
            "npm run build *\ngit status\nbash *".to_owned(),
        ));
        let [
            Effect::AllowedCommandForms {
                driver,
                commands,
                generation,
            },
        ] = effects.as_slice()
        else {
            panic!("one read of the forms: {effects:?}");
        };
        assert_eq!(driver, "claude");
        assert_eq!(commands, &["npm run build *", "git status", "bash *"]);
        // The same list asks nothing again; a stale answer is ignored.
        assert!(
            rig.screen
                .update(Event::AllowedCommandsChanged(
                    "npm run build *\ngit status\nbash *\n".to_owned()
                ))
                .is_empty()
        );
        let grant =
            |command: &str, effective: Option<&str>, refused: Option<&str>| AllowedCommandGrant {
                command: command.to_owned(),
                effective: effective.map(str::to_owned),
                refused: refused.map(str::to_owned),
            };
        let forms = vec![
            grant("npm run build *", Some("npm run *"), None),
            grant("git status", None, None),
            grant("bash *", None, Some("this agent cannot express it")),
        ];
        rig.screen.update(Event::AllowedCommandFormsLoaded {
            generation: generation - 1,
            forms: forms.clone(),
        });
        assert!(rig.screen.view().allowed_command_notes.is_empty());
        rig.screen.update(Event::AllowedCommandFormsLoaded {
            generation: *generation,
            forms,
        });
        let v = rig.screen.view();
        assert_eq!(
            v.allowed_command_notes,
            [
                AllowedCommandNoteView {
                    command: "npm run build *".to_owned(),
                    note: "On Claude Code this allows every `npm run` command".to_owned(),
                    refused: false,
                },
                AllowedCommandNoteView {
                    command: "bash *".to_owned(),
                    note: "This agent cannot express it".to_owned(),
                    refused: true,
                },
            ]
        );
        assert!(!v.can_save);
        assert_eq!(
            v.save_disabled_reason.as_deref(),
            Some("Remove bash * from the allowed commands")
        );

        // Removing it asks again and drops the old notes until the answer is in.
        let effects = rig.screen.update(Event::AllowedCommandsChanged(
            "npm run build *\ngit status".to_owned(),
        ));
        assert!(matches!(
            effects.as_slice(),
            [Effect::AllowedCommandForms { .. }]
        ));
        let v = rig.screen.view();
        assert!(v.allowed_command_notes.is_empty());
        assert!(v.can_save, "{:?}", v.save_disabled_reason);
        // Clearing the box asks nothing.
        assert!(
            rig.screen
                .update(Event::AllowedCommandsChanged(String::new()))
                .is_empty()
        );
    }

    #[test]
    fn allowed_commands_are_typed_per_line_and_only_offered_to_a_driver_that_takes_them() {
        let mut rig = rig();
        rig.screen.update(Event::NameChanged("Poster".to_owned()));
        rig.screen.update(Event::PromptChanged("Post".to_owned()));
        rig.screen
            .update(Event::BaseBranchChanged("release".to_owned()));
        let v = rig.screen.view();
        assert!(v.allowed_commands_supported);
        assert_eq!(v.allowed_commands, "");

        rig.screen.update(Event::AllowedCommandsChanged(
            "  pnpm run social:x-post *\n\n git status \npnpm run social:x-post *\n".to_owned(),
        ));
        let effects = rig.screen.update(Event::SaveTapped);
        let [
            Effect::SaveAutomation {
                save: AutomationSave::Create(new),
            },
        ] = effects.as_slice()
        else {
            panic!("a create: {effects:?}");
        };
        // Trimmed, blanks and repeats dropped.
        assert_eq!(
            new.draft.allowed_commands,
            ["pnpm run social:x-post *", "git status"]
        );

        // The daemon's refusal shows beside the field and typing clears it.
        rig.screen.update(Event::SaveFailed {
            failure: ClientFailure::field(FieldError::new(
                AutomationField::AllowedCommands,
                "allowed command \"x)\": its parentheses are unbalanced",
            )),
        });
        assert!(rig.screen.view().allowed_commands_error.is_some());
        rig.screen
            .update(Event::AllowedCommandsChanged("git status".to_owned()));
        assert_eq!(rig.screen.view().allowed_commands_error, None);

        // A driver without the capability: the field is unavailable and nothing is sent.
        let other = DriverCapabilities {
            id: "codex".to_owned(),
            name: "Codex".to_owned(),
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: false,
            ..capabilities()
        };
        rig.screen.set_setup(&AutomationSetup {
            capabilities: vec![capabilities(), other],
            checkouts: vec![rig.primary.clone()],
        });
        rig.screen.update(Event::DriverSelected("codex".to_owned()));
        let v = rig.screen.view();
        assert!(!v.allowed_commands_supported);
        assert_eq!(v.allowed_commands_description, ALLOWED_COMMANDS_UNSUPPORTED);
        let effects = rig.screen.update(Event::SaveTapped);
        let [
            Effect::SaveAutomation {
                save: AutomationSave::Create(new),
            },
        ] = effects.as_slice()
        else {
            panic!("a create: {effects:?}");
        };
        assert!(new.draft.allowed_commands.is_empty());
    }

    #[test]
    fn the_worktree_limits_default_to_five_and_no_age_and_save_as_typed() {
        let mut rig = rig();
        rig.screen.update(Event::NameChanged("Poster".to_owned()));
        rig.screen.update(Event::PromptChanged("Post".to_owned()));
        rig.screen
            .update(Event::BaseBranchChanged("release".to_owned()));
        let v = rig.screen.view();
        assert_eq!((v.keep_worktrees.as_str(), v.keep_days.as_str()), ("5", ""));
        assert!(v.keep_applies);

        rig.screen
            .update(Event::KeepWorktreesChanged("12".to_owned()));
        rig.screen.update(Event::KeepDaysChanged(" 30 ".to_owned()));
        let effects = rig.screen.update(Event::SaveTapped);
        let [
            Effect::SaveAutomation {
                save: AutomationSave::Create(new),
            },
        ] = effects.as_slice()
        else {
            panic!("a create: {effects:?}");
        };
        assert_eq!(new.draft.keep_worktrees, 12);
        assert_eq!(new.draft.keep_days, Some(30));

        // The daemon's refusal lands beside the field; typing clears it.
        rig.screen.update(Event::SaveFailed {
            failure: ClientFailure::field(FieldError::new(
                AutomationField::KeepWorktrees,
                "keep between 1 and 50 worktrees, not 0",
            )),
        });
        assert!(rig.screen.view().keep_worktrees_error.is_some());
        rig.screen
            .update(Event::KeepWorktreesChanged("3".to_owned()));
        assert_eq!(rig.screen.view().keep_worktrees_error, None);

        // Text that is not a number is explained and sends nothing.
        rig.screen.update(Event::KeepDaysChanged("soon".to_owned()));
        assert!(rig.screen.update(Event::SaveTapped).is_empty());
        // An emptied age limit is no limit.
        rig.screen.update(Event::KeepDaysChanged(String::new()));
        let effects = rig.screen.update(Event::SaveTapped);
        assert!(matches!(
            effects.as_slice(),
            [Effect::SaveAutomation { save: AutomationSave::Create(new) }]
                if new.draft.keep_days.is_none() && new.draft.keep_worktrees == 3
        ));
    }

    #[test]
    fn a_spec_error_from_the_preview_shows_beside_the_timing() {
        let mut rig = rig();
        rig.screen
            .update(Event::KindSelected(AutomationTriggerKind::Interval));
        let effects = rig.screen.update(Event::EveryChanged("2".to_owned()));
        let [Effect::PreviewAutomation { generation, .. }] = effects.as_slice() else {
            panic!("preview");
        };
        rig.screen.update(Event::PreviewFailed {
            generation: *generation,
            failure: ClientFailure::field(FieldError::new(
                AutomationField::Spec,
                "an interval is at least 5 minutes",
            )),
        });
        assert_eq!(
            rig.screen.view().spec_error.as_deref(),
            Some("an interval is at least 5 minutes")
        );
    }

    #[test]
    fn editing_saves_only_changes_and_the_enabled_switch_is_its_own_write() {
        let mut rig = rig();
        let mut existing = item("Weekly sweep", NOW - 3_600_000, true);
        existing.automation.draft.workspace = Workspace::Checkout {
            repository_id: rig.apex.id,
            checkout_id: rig.primary.id,
        };
        existing.automation.draft.access = ChatAccess::AutoAcceptEdits;
        let id = existing.automation.id;
        let mut editor =
            AutomationEditorScreen::edit(id, None, Clock::fixed(NOW), "UTC".to_owned());
        editor.set_online(true);
        assert!(editor.needs_automation());
        assert_eq!(
            editor.view().save_disabled_reason.as_deref(),
            Some("Loading the options…")
        );
        let catalog = {
            let mut c = Catalog::default();
            c.update(CatalogEvent::Loaded {
                projects: Vec::new(),
                repositories: vec![rig.apex.clone()],
            });
            c
        };
        editor.set_catalog(&catalog);
        editor.set_setup(&AutomationSetup {
            capabilities: vec![capabilities()],
            checkouts: vec![rig.primary.clone()],
        });
        assert_eq!(
            editor.view().save_disabled_reason.as_deref(),
            Some("The automation has not loaded")
        );
        let effects = editor.automation_loaded(&existing);
        assert!(matches!(
            effects.as_slice(),
            [Effect::PreviewAutomation { .. }]
        ));
        let v = editor.view();
        assert!(!v.is_new);
        assert_eq!(v.name, "Weekly sweep");
        assert_eq!(v.timezone, "Europe/London", "the automation's own zone");
        assert_eq!(
            v.save_disabled_reason.as_deref(),
            Some("No changes to save")
        );
        assert_eq!(editor.title(), "Edit automation");

        editor.update(Event::EnabledChanged(false));
        let effects = editor.update(Event::SaveTapped);
        let [
            Effect::SaveAutomation {
                save:
                    AutomationSave::Update {
                        id: saved,
                        draft,
                        enabled,
                    },
            },
        ] = effects.as_slice()
        else {
            panic!("an update: {effects:?}");
        };
        assert_eq!(*saved, id);
        assert_eq!(*draft, existing.automation.draft);
        assert_eq!(*enabled, Some(false));
        let _ = &mut rig;
    }

    #[test]
    fn it_cannot_save_offline_and_dates_default_to_tomorrow() {
        let mut rig = rig();
        rig.screen.set_online(false);
        let v = rig.screen.view();
        assert!(v.stale && !v.can_save);
        assert_eq!(v.save_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(rig.screen.update(Event::SaveTapped), []);
        // 1_800_000_000_000 ms is 2027-01-15 08:00 UTC.
        assert_eq!(rig.screen.view().once_date, "2027-01-16");
        assert!(valid_date("2027-01-16") && !valid_date("27-01-16"));
        assert!(valid_clock("23:59") && !valid_clock("24:00") && !valid_clock("9:00"));
    }

    /// apex (primary), site, and gone (every checkout missing), in one project.
    fn multi_rig() -> (AutomationEditorScreen, Repository, Repository, Repository) {
        let apex = repository("apex");
        let site = repository("site");
        let gone = repository("gone");
        let mut gone_checkout = checkout(&gone, "/dev/gone", CheckoutKind::Primary);
        gone_checkout.missing_since = Some(UnixMillis(5));
        let checkouts = vec![
            checkout(&apex, "/dev/apex", CheckoutKind::Primary),
            checkout(&site, "/dev/site", CheckoutKind::Primary),
            gone_checkout,
        ];
        let mut catalog = Catalog::default();
        catalog.update(CatalogEvent::Loaded {
            projects: Vec::new(),
            repositories: vec![apex.clone(), site.clone(), gone.clone()],
        });
        let mut screen =
            AutomationEditorScreen::create(Clock::fixed(NOW), "Europe/London".to_owned());
        screen.set_online(true);
        screen.set_catalog(&catalog);
        screen.set_setup(&AutomationSetup {
            capabilities: vec![capabilities()],
            checkouts,
        });
        screen.update(Event::NameChanged("Digest".to_owned()));
        screen.update(Event::PromptChanged("Summarize".to_owned()));
        screen.update(Event::RepositorySelected(apex.id));
        (screen, apex, site, gone)
    }

    #[test]
    fn a_repository_whose_checkouts_are_all_missing_is_hidden() {
        let (screen, apex, site, gone) = multi_rig();
        let v = screen.view();
        let offered: Vec<&str> = v.repositories.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(offered, ["apex", "site"], "{offered:?}");
        assert!(v.repositories.iter().all(|r| !r.missing));
        let extra: Vec<&str> = v
            .additional_repositories
            .iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(extra, [site.id.to_string()], "the first one is left out");
        let _ = (apex, gone);
    }

    #[test]
    fn a_missing_repository_stays_visible_marked_when_the_automation_selects_it() {
        let (mut screen, apex, _site, gone) = multi_rig();
        // As the repository: an edited automation on a repository that has since gone missing.
        screen.update(Event::AdditionalRepositoryToggled(gone.id));
        assert!(
            screen
                .view()
                .additional_repositories
                .iter()
                .all(|r| r.id != gone.id.to_string()),
            "it cannot be newly added"
        );
        screen.repository = Some(gone.id);
        screen.normalize();
        let v = screen.view();
        let row = v.repositories.iter().find(|r| r.id == gone.id.to_string());
        assert!(row.is_some_and(|r| r.missing));

        // As an additional repository.
        screen.repository = Some(apex.id);
        screen.additional = vec![WorktreeRepository {
            repository_id: gone.id,
            base: None,
        }];
        screen.normalize();
        let v = screen.view();
        let extra = v
            .additional_repositories
            .iter()
            .find(|r| r.id == gone.id.to_string());
        assert!(extra.is_some_and(|r| r.selected && r.missing), "{extra:?}");
    }

    #[test]
    fn additional_repositories_toggle_save_and_never_include_the_first() {
        let (mut screen, apex, site, _gone) = multi_rig();
        screen.update(Event::AdditionalRepositoryToggled(site.id));
        assert!(screen.view().additional_repositories[0].selected);
        let effects = screen.update(Event::SaveTapped);
        let [
            Effect::SaveAutomation {
                save: AutomationSave::Create(new),
            },
        ] = effects.as_slice()
        else {
            panic!("a create: {effects:?}");
        };
        let Workspace::NewWorktree {
            repository_id,
            additional_repositories,
            ..
        } = &new.draft.workspace
        else {
            panic!("a new worktree");
        };
        assert_eq!(*repository_id, apex.id);
        assert_eq!(
            additional_repositories,
            &[WorktreeRepository {
                repository_id: site.id,
                base: None
            }]
        );

        // Making it the first repository drops it from the extras.
        screen.update(Event::SaveFailed {
            failure: ClientFailure::new(FailureKind::Other, "x"),
        });
        screen.update(Event::RepositorySelected(site.id));
        let v = screen.view();
        assert!(v.additional_repositories.iter().all(|r| !r.selected));
        assert!(
            v.additional_repositories
                .iter()
                .any(|r| r.id == apex.id.to_string())
        );

        // Toggling again removes; a checkout workspace offers none.
        screen.update(Event::AdditionalRepositoryToggled(apex.id));
        screen.update(Event::AdditionalRepositoryToggled(apex.id));
        let checkout_id = screen.checkouts().first().map(|c| c.id);
        screen.update(Event::DestinationSelected(Destination::Chat));
        screen.update(Event::WorkspaceSelected(checkout_id));
        assert!(screen.view().additional_repositories.is_empty());
    }

    #[test]
    fn editing_loads_the_additional_repositories_of_the_automation() {
        let (mut screen, apex, site, _gone) = multi_rig();
        let mut it = item("Digest", 1, true);
        it.automation.draft.workspace = Workspace::NewWorktree {
            repository_id: apex.id,
            base_branch: None,
            additional_repositories: vec![WorktreeRepository {
                repository_id: site.id,
                base: Some("dev".to_owned()),
            }],
        };
        screen.load(&it);
        assert!(
            screen
                .view()
                .additional_repositories
                .iter()
                .any(|r| r.selected)
        );
        assert_eq!(
            screen.build().map(|d| d.workspace),
            Ok(it.automation.draft.workspace.clone())
        );
    }
}
