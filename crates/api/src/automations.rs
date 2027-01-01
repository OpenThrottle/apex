//! Wire types of the `automation.*` methods (plan 9be2c046).

use ot_domain::{
    Automation, AutomationId, AutomationRun, AutomationRunStatus, Chat, ChatId, ChatTurn,
    CommandQuestion, DeliveryOutcome, IssueTrackerKind, IssueUser, RepositoryId, RunSubject,
    UnixMillis, WebhookConfig,
};
use serde::{Deserialize, Serialize};

/// How many runs `automation.runs` returns when the caller names no limit.
pub const AUTOMATION_RUNS_DEFAULT: u32 = 50;
/// The most runs one `automation.runs` call returns.
pub const AUTOMATION_RUNS_MAX: u32 = 200;

/// How many recent run statuses a [`AutomationListItem`] carries.
pub const AUTOMATION_RECENT_RUNS: u32 = 7;

/// How many [`AutomationListItem::overtaken_runs`] there are at most.
pub const AUTOMATION_OVERTAKEN_RUNS: u32 = 20;

/// The page size `automation.runs` uses for a requested `limit`.
#[must_use]
pub fn automation_runs_limit(limit: Option<u32>) -> u32 {
    limit.map_or(AUTOMATION_RUNS_DEFAULT, |limit| {
        limit.clamp(1, AUTOMATION_RUNS_MAX)
    })
}

/// What someone calls the subject of a run (plan a499dbeb, A15 and A16), to set it or to find the runs about
/// it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RunSubjectName {
    /// As a person writes it: an issue's key (`42`, `ENG-42`), or an http or https URL. One of an issue or
    /// a pull request of a registered repository is that issue or pull request.
    Text {
        text: String,
    },
    Issue {
        repository_id: RepositoryId,
        key: String,
    },
    PullRequest {
        repository_id: RepositoryId,
        number: u64,
    },
    Thread {
        chat_id: ChatId,
    },
}

/// An automation as a list or editor shows it: the automation, its timing in words and its newest run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationListItem {
    pub automation: Automation,
    /// The automation in words, in its time zone ("Weekdays at 09:00 (Europe/Berlin)").
    pub description: String,
    /// The newest run, if it has ever fired or been skipped.
    pub last_run: Option<AutomationRun>,
    /// The statuses of the newest runs, at most [`AUTOMATION_RECENT_RUNS`], oldest first so the
    /// newest is last: the list row's history strip.
    #[serde(default)]
    pub recent_runs: Vec<AutomationRunStatus>,
    /// The runs that ended after `last_run` was made, so that a client following the list learns
    /// how they ended too: at most [`AUTOMATION_OVERTAKEN_RUNS`], latest first. Mostly none.
    #[serde(default)]
    pub overtaken_runs: Vec<AutomationRun>,
    /// The questions its runs wait on that can be answered now. Always empty for an agent.
    #[serde(default)]
    pub questions: Vec<CommandQuestion>,
    /// How its watch for new issues or pull requests goes; none for an automation something else
    /// starts, and for one that is off.
    #[serde(default)]
    pub watch: Option<ItemWatchStatus>,
}

/// How the checks for new issues or pull requests go (plan a499dbeb, A14), and what waits for a run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemWatchStatus {
    /// When the repository was last asked; none until it has been since the automation was turned on.
    /// A change of this alone is not published: there is one a minute.
    pub checked_at: Option<UnixMillis>,
    /// When it last answered.
    pub succeeded_at: Option<UnixMillis>,
    /// Why the last check failed, and what to do about it.
    pub error: Option<String>,
    /// It failed because that computer had no network, which needs nobody.
    #[serde(default)]
    pub offline: bool,
    /// The matched issues or pull requests that have no run yet.
    pub waiting: u32,
    /// The limit they wait for; none when they start with the next pass.
    pub held_by: Option<ItemLimit>,
}

/// A limit that leaves no room for another run on an issue or a pull request (A6, A7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ItemLimit {
    /// The automation made `runs` of them in the last hour.
    PerHour { runs: u32 },
    /// `runs` of its runs wait their turn.
    Waiting { runs: u32 },
}

/// What `automation.preview` returns before an automation is saved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationPreview {
    /// The next fires from now, at most five, soonest first (fewer for a `once` spec).
    pub next_fires: Vec<UnixMillis>,
    pub description: String,
}

/// What one allowed command grants on an agent (`automation.allowedCommandForms`, plan
/// 01a2804e): the entry itself, a wider form the agent's own allow-list can only say, or a refusal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllowedCommandGrant {
    /// The entry as asked, in OT's format (`npm run build *`).
    pub command: String,
    /// What the agent actually allows when it cannot say the entry itself (`npm run *`); none
    /// when it allows exactly the entry, or refuses it.
    #[serde(default)]
    pub effective: Option<String>,
    /// Why the agent cannot take the entry at all; a save naming it is refused.
    #[serde(default)]
    pub refused: Option<String>,
}

/// What `automation.runNow` wrote: the run and the chat turn it wraps. A command run has neither
/// chat nor turn, nor has a prompt's while it waits its turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRunStarted {
    pub run: AutomationRun,
    #[serde(default)]
    pub chat: Option<Chat>,
    #[serde(default)]
    pub turn: Option<ChatTurn>,
    /// It does not start now: the turn waits behind a running turn of the same chat, or, with no
    /// chat and turn yet, the run waits its turn (`run.queuedReason` says for what).
    pub queued: bool,
}

/// One change on the automations list stream: the automation as it is now, so a client replaces its
/// row. A deleted automation arrives with `deletedAt` set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationListChanged {
    /// The change's position in the durable event log.
    pub event_id: i64,
    pub item: AutomationListItem,
}

/// How many deliveries `automation.deliveries` returns when the caller names no limit.
pub const WEBHOOK_DELIVERIES_DEFAULT: u32 = 50;

/// What `automation.createWebhook` made: the automation and the one time its URL and secret are
/// shown (plan 01a2a1b8, W8). `otd` keeps both in the secret store and never returns the secret
/// again: losing it means rotating it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookCreated {
    pub item: AutomationListItem,
    /// The URL a sender posts to, on the relay.
    pub url: String,
    /// The HMAC secret to paste into the sender.
    pub secret: String,
}

/// A webhook automation's endpoint as it can be read any time: never the secret, and the URL
/// without its token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookInfo {
    pub automation_id: AutomationId,
    pub config: WebhookConfig,
    /// The relay the URL is on, as `otd` is set to use it now.
    pub relay_url: String,
    /// When the token or secret last changed.
    pub rotated_at: UnixMillis,
    /// The sender's URL needs replacing (the account was re-registered) and has not been
    /// dismissed.
    pub needs_sender_update: bool,
}

/// What a rotation reveals: the new URL after a token rotation, the new secret after a secret
/// rotation. The old value stops working at once; the other one is `None`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookRotated {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub secret: Option<String>,
}

/// What `automation.testDelivery` made of a sample request, without firing anything.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookTestResult {
    /// `accepted` when the automation's filters let the sample through, `filtered` or
    /// `invalidJson` when not. The signature, duplicate and rate rules are not applied.
    pub outcome: DeliveryOutcome,
    /// Why, when it is not accepted.
    #[serde(default)]
    pub reason: Option<String>,
    /// The prompt a run would get, rendered with a throwaway nonce. None when the sample is not
    /// JSON, and when `runs_command`.
    pub prompt: Option<String>,
    /// The automation runs a command, which gets the delivery as a file and no prompt.
    #[serde(default)]
    pub runs_command: bool,
}

/// What `automation.testItem` made of an issue or a pull request, without starting anything.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemTestResult {
    /// The item, as a run on it would name it.
    pub item: RunSubject,
    /// The prompt a run would get, rendered with a throwaway nonce. None when `runs_command`.
    #[serde(default)]
    pub prompt: Option<String>,
    /// The automation runs a command, which gets the item as a file and no prompt.
    #[serde(default)]
    pub runs_command: bool,
}

/// What the editor of an automation that new issues or pull requests start needs to know of the
/// repository's service (`automation.itemSource`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemSourceInfo {
    /// Where the items are: GitHub, Linear.
    pub service: IssueTrackerKind,
    /// The account signed in to it, which "only me" means.
    #[serde(default)]
    pub account: Option<IssueUser>,
    /// Why the account could not be read, and what to do about it.
    #[serde(default)]
    pub account_problem: Option<String>,
    /// Whether an author may be named by login. Where logins are not unique (Linear, Jira) only the
    /// account's id names one.
    pub authors_by_login: bool,
    /// The names of the repository's labels; none when the service has no list to pick from, or it
    /// could not be read.
    #[serde(default)]
    pub labels: Option<Vec<String>>,
    /// Why the labels could not be read, and what to do about it.
    #[serde(default)]
    pub labels_problem: Option<String>,
}

/// The deliveries of an automation changed: read `automation.deliveries` again. A ping rather than
/// the rows, so a burst never loses one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookDeliveriesChanged {
    /// The change's position in the durable event log.
    pub event_id: i64,
    pub automation_id: AutomationId,
}
