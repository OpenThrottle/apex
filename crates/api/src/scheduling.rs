//! Wire types of the `scheduling.*` methods (plan 9be2c046).

use ot_domain::{
    Chat, ChatTurn, CommandQuestion, DeliveryOutcome, Schedule, ScheduleId, ScheduleRun,
    ScheduleRunStatus, UnixMillis, WebhookConfig,
};
use serde::{Deserialize, Serialize};

/// How many runs `scheduling.runs` returns when the caller names no limit.
pub const SCHEDULE_RUNS_DEFAULT: u32 = 50;
/// The most runs one `scheduling.runs` call returns.
pub const SCHEDULE_RUNS_MAX: u32 = 200;

/// How many recent run statuses a [`ScheduleListItem`] carries.
pub const SCHEDULE_RECENT_RUNS: u32 = 7;

/// How many [`ScheduleListItem::overtaken_runs`] there are at most.
pub const SCHEDULE_OVERTAKEN_RUNS: u32 = 20;

/// The page size `scheduling.runs` uses for a requested `limit`.
#[must_use]
pub fn schedule_runs_limit(limit: Option<u32>) -> u32 {
    limit.map_or(SCHEDULE_RUNS_DEFAULT, |limit| {
        limit.clamp(1, SCHEDULE_RUNS_MAX)
    })
}

/// A schedule as a list or editor shows it: the schedule, its timing in words and its newest run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleListItem {
    pub schedule: Schedule,
    /// The schedule in words, in its time zone ("Weekdays at 09:00 (Europe/Berlin)").
    pub description: String,
    /// The newest run, if it has ever fired or been skipped.
    pub last_run: Option<ScheduleRun>,
    /// The statuses of the newest runs, at most [`SCHEDULE_RECENT_RUNS`], oldest first so the
    /// newest is last: the list row's history strip.
    #[serde(default)]
    pub recent_runs: Vec<ScheduleRunStatus>,
    /// The runs that ended after `last_run` was made, so that a client following the list learns
    /// how they ended too: at most [`SCHEDULE_OVERTAKEN_RUNS`], latest first. Mostly none.
    #[serde(default)]
    pub overtaken_runs: Vec<ScheduleRun>,
    /// The questions its runs wait on that can be answered now. Always empty for an agent.
    #[serde(default)]
    pub questions: Vec<CommandQuestion>,
}

/// What `scheduling.preview` returns before a schedule is saved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchedulePreview {
    /// The next fires from now, at most five, soonest first (fewer for a `once` spec).
    pub next_fires: Vec<UnixMillis>,
    pub description: String,
}

/// What one allowed command grants on an agent (`scheduling.allowedCommandForms`, plan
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

/// What `scheduling.runNow` wrote: the run and the chat turn it wraps. A command run has neither
/// chat nor turn, nor has a prompt's while it waits its turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRunStarted {
    pub run: ScheduleRun,
    #[serde(default)]
    pub chat: Option<Chat>,
    #[serde(default)]
    pub turn: Option<ChatTurn>,
    /// It does not start now: the turn waits behind a running turn of the same chat, or, with no
    /// chat and turn yet, the run waits its turn (`run.queuedReason` says for what).
    pub queued: bool,
}

/// One change on the schedules list stream: the schedule as it is now, so a client replaces its
/// row. A deleted schedule arrives with `deletedAt` set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleListChanged {
    /// The change's position in the durable event log.
    pub event_id: i64,
    pub item: ScheduleListItem,
}

/// How many deliveries `scheduling.deliveries` returns when the caller names no limit.
pub const WEBHOOK_DELIVERIES_DEFAULT: u32 = 50;

/// What `scheduling.createWebhook` made: the schedule and the one time its URL and secret are
/// shown (plan 01a2a1b8, W8). `otd` keeps both in the secret store and never returns the secret
/// again: losing it means rotating it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookCreated {
    pub item: ScheduleListItem,
    /// The URL a sender posts to, on the relay.
    pub url: String,
    /// The HMAC secret to paste into the sender.
    pub secret: String,
}

/// A webhook schedule's endpoint as it can be read any time: never the secret, and the URL
/// without its token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookInfo {
    pub schedule_id: ScheduleId,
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

/// What `scheduling.testDelivery` made of a sample request, without firing anything.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookTestResult {
    /// `accepted` when the schedule's filters let the sample through, `filtered` or
    /// `invalidJson` when not. The signature, duplicate and rate rules are not applied.
    pub outcome: DeliveryOutcome,
    /// Why, when it is not accepted.
    #[serde(default)]
    pub reason: Option<String>,
    /// The prompt a run would get, rendered with a throwaway nonce. None when the sample is not
    /// JSON, and when `runs_command`.
    pub prompt: Option<String>,
    /// The schedule runs a command, which gets the delivery as a file and no prompt.
    #[serde(default)]
    pub runs_command: bool,
}

/// The deliveries of a schedule changed: read `scheduling.deliveries` again. A ping rather than
/// the rows, so a burst never loses one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookDeliveriesChanged {
    /// The change's position in the durable event log.
    pub event_id: i64,
    pub schedule_id: ScheduleId,
}
