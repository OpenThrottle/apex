//! get_events (plan 01a23a7f): poll what outside agents wait on, from otd's durable log.

use std::sync::Arc;

use ot_client::domain::PlanId;
use ot_client::{FeedEvent, FeedItem, FeedKind, OtApiClient};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use super::chats::chat_on;
use super::machine;
use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolResult, opt_id, to_json, tool};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![tool::<Events, _, _>(
        "get_events",
        "Poll OpenThrottle for what you may be waiting on, oldest first: a chat turn settled \
         (turnSettled), a running turn needs an approval or an answer (inputRequested), a \
         chat's agent opened a pull request (prOpened), a plan run settled (runSettled), a \
         settled run made trust calls for the user to review (needsReview). Call \
         it once without `since` to get a cursor (`next`), then pass the last `next` as \
         `since` each time: nothing is repeated or skipped. `kinds`, `chat` (id or link) and \
         `planId` narrow it (a plan's chats count as the plan's). `machine` reads a linked \
         machine's events instead (its cursor is its own). `limit` defaults to 100 (1 \
         to 500); `more` says a full page left more to read. Servers that support resource \
         subscriptions can instead subscribe to openthrottle://events and call this when it \
         changes.",
        get_events,
    )]
}

/// The kinds, as `FeedKind` names them (that type has no schema).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
enum Kind {
    TurnSettled,
    InputRequested,
    PrOpened,
    RunSettled,
    NeedsReview,
}

impl From<Kind> for FeedKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::TurnSettled => Self::TurnSettled,
            Kind::InputRequested => Self::InputRequested,
            Kind::PrOpened => Self::PrOpened,
            Kind::RunSettled => Self::RunSettled,
            Kind::NeedsReview => Self::NeedsReview,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Events {
    /// The previous call's `next`. Leave it out to get a cursor for "from now on".
    #[serde(default)]
    since: Option<i64>,
    /// Only these kinds (default every kind).
    #[serde(default)]
    kinds: Option<Vec<Kind>>,
    /// Only this chat's events: its UUID or openthrottle://chat/<uuid> link.
    #[serde(default)]
    chat: Option<String>,
    /// A linked machine's name: read that machine's events instead (its own cursor; `chat` is a
    /// chat there).
    #[serde(default)]
    machine: Option<String>,
    /// Only this plan's events, and its chats'.
    #[serde(default)]
    plan_id: Option<String>,
    /// Page size, 1 to 500 (default 100).
    #[serde(default)]
    limit: Option<u32>,
}

async fn get_events(shared: Arc<Shared>, args: Events) -> ToolResult {
    let (chat, link) = match args.chat.as_deref().map(chat_on).transpose()? {
        Some((chat, link)) => (Some(chat), link),
        None => (None, None),
    };
    let name = machine::named(args.machine.as_deref(), link)?;
    let plan: Option<PlanId> = opt_id("planId", args.plan_id.as_deref())?;
    let kinds = args
        .kinds
        .map(|kinds| kinds.into_iter().map(FeedKind::from).collect());
    let (client, on) = machine::client_for(&shared, name).await?;
    let page = client
        .events_list(args.since, kinds, chat, plan, args.limit)
        .await?;
    let mut text = if args.since.is_none() {
        format!(
            "Cursor: {}. Pass it as `since` to read what happens from now on.",
            page.next
        )
    } else if page.events.is_empty() {
        format!("No new events. Next cursor: {}.", page.next)
    } else {
        format!(
            "{} event(s):\n{}\nNext cursor: {}.",
            page.events.len(),
            page.events.iter().map(line).collect::<Vec<_>>().join("\n"),
            page.next,
        )
    };
    if page.more {
        text.push_str(" More are waiting: call again with it.");
    }
    Ok(Outcome::new(
        text,
        json!({
            "events": to_json(&page.events)?,
            "next": page.next,
            "more": page.more,
            "machine": on,
        }),
    ))
}

/// One event as a line of the text summary.
pub(crate) fn line(event: &FeedEvent) -> String {
    let what = match &event.item {
        FeedItem::TurnSettled {
            chat_id,
            turn_id,
            status,
            outcome,
        } => format!(
            "turnSettled chat {chat_id} turn {turn_id}: {status}{}",
            outcome
                .as_deref()
                .map(|outcome| format!(" ({outcome})"))
                .unwrap_or_default()
        ),
        FeedItem::InputRequested {
            chat_id,
            turn_id,
            request_id,
            input,
        } => format!(
            "inputRequested chat {chat_id} turn {turn_id}: {} (request {request_id})",
            match input {
                ot_client::InputKind::Approval => "approval",
                ot_client::InputKind::Question => "question",
                ot_client::InputKind::Secret => "secret",
            }
        ),
        FeedItem::PrOpened { chat_id, url } => format!("prOpened chat {chat_id}: {url}"),
        FeedItem::RunSettled {
            plan_id,
            run_id,
            status,
            pr_number,
        } => format!(
            "runSettled plan {plan_id} run {run_id}: {}{}",
            status.as_str(),
            pr_number
                .map(|number| format!(" (PR #{number})"))
                .unwrap_or_default()
        ),
        FeedItem::NeedsReview {
            plan_id,
            run_id,
            plan_title,
            items,
        } => format!(
            "needsReview plan {plan_id} run {run_id} ({plan_title}): {}",
            items.join("; ")
        ),
    };
    format!("- [{}] {what}", event.event_id)
}
