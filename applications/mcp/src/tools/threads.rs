//! Driving an existing chat from outside (plan 01a23a7f): send_chat_message and wait_for_chat.

use std::sync::Arc;
use std::time::Duration;

use ot_client::domain::{ChatId, ChatTurnId};
use ot_client::{ChatWait, Client, InputKind, OtApiClient, TurnSettings, WaitError, wait_for_chat};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use super::chats::{CHAT_LINK_PREFIX, chat_on};
use super::machine;
use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, opt_id, to_json, tool};

/// How long a wait lasts when the caller names no limit, and at most.
const WAIT_DEFAULT_SECONDS: u32 = 600;
const WAIT_MAX_SECONDS: u32 = 7200;
/// How often a wait looks at the chat.
const POLL_EVERY: Duration = Duration::from_secs(2);

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<Send, _, _>(
            "send_chat_message",
            "Send a message to an existing OpenThrottle chat, by id or link \
             (openthrottle://chat/<uuid>), as if the user typed it. It runs now when the chat is \
             idle and is queued behind the running turn otherwise (`queued` says which). \
             `model` and `effort` default to the chat's last settings; its access and \
             checkouts stay as the user set them. Returns the turn id. With `wait: true` it then waits as wait_for_chat does (up to \
             `timeoutSeconds`, default 600) and returns how the turn ended. To start a new chat \
             use delegate_chat (or delegate_task for an OT task).",
            send_chat_message,
        ),
        tool::<Wait, _, _>(
            "wait_for_chat",
            "Wait on an OpenThrottle chat until its turn settles, it needs the user, or \
             `timeoutSeconds` passes (default 600, at most 7200; 0 checks once). Waits on \
             `turnId`, or on the chat's newest turn. `state` says which: \"settled\" (with the \
             turn's status — COMPLETED, FAILED, CANCELLED or INTERRUPTED — outcome and reply \
             text), \"awaitingInput\" (a running turn waits on a tool approval or a question, \
             shown with its tool and input or its questions; the user answers it in the app), \
             or \"timedOut\". Safe to call again: an unanswered request is reported again.",
            wait_for_chat_tool,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Send {
    /// The chat's UUID or its openthrottle://chat/<uuid> link (`?machine=<name>` for a chat on a
    /// linked machine).
    chat: String,
    /// A linked machine's name: the chat is on that machine's daemon (a child `delegate_chat`
    /// started there). Its access stays within this chat's.
    #[serde(default)]
    machine: Option<String>,
    /// The message.
    prompt: String,
    /// The driver's model id; defaults to the chat's last.
    #[serde(default)]
    model: Option<String>,
    /// The driver's effort; defaults to the chat's last.
    #[serde(default)]
    effort: Option<String>,
    /// Wait for the turn to settle or need the user, and return how it ended.
    #[serde(default)]
    wait: bool,
    /// How long to wait, in seconds (default 600, at most 7200).
    #[serde(default)]
    timeout_seconds: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Wait {
    /// The chat's UUID or its openthrottle://chat/<uuid> link (`?machine=<name>` for a chat on a
    /// linked machine).
    chat: String,
    /// A linked machine's name: the chat is on that machine's daemon.
    #[serde(default)]
    machine: Option<String>,
    /// The turn to wait on (send_chat_message returns it); defaults to the chat's newest.
    #[serde(default)]
    turn_id: Option<String>,
    /// How long to wait, in seconds (default 600, at most 7200; 0 checks once).
    #[serde(default)]
    timeout_seconds: Option<u32>,
}

/// The daemon holding `chat`: a linked machine's when one is named, with the chat's access held
/// to the calling chat's.
async fn reach(
    shared: &Shared,
    arg: Option<&str>,
    link: Option<&str>,
    chat: ChatId,
) -> Result<(Arc<Client>, Option<String>), ToolError> {
    let name = machine::named(arg, link)?;
    let (client, on) = machine::client_for(shared, name).await?;
    if let Some(on) = &on {
        let local = shared.client().await?;
        machine::within_caller(&local, &client, on, chat).await?;
    }
    Ok((client, on))
}

/// How long a wait lasts.
fn timeout(seconds: Option<u32>) -> Duration {
    Duration::from_secs(u64::from(
        seconds
            .unwrap_or(WAIT_DEFAULT_SECONDS)
            .min(WAIT_MAX_SECONDS),
    ))
}

async fn send_chat_message(shared: Arc<Shared>, args: Send) -> ToolResult {
    let (chat, link) = chat_on(&args.chat)?;
    if args.prompt.trim().is_empty() {
        return Err(ToolError::new("`prompt` is empty"));
    }
    let (client, on) = reach(&shared, args.machine.as_deref(), link, chat).await?;
    let sent = client
        .chat_send(
            Some(chat),
            args.prompt.clone(),
            None,
            Some(TurnSettings {
                command_run_id: None,
                subject: None,
                model: args.model.clone(),
                effort: args.effort.clone(),
                access: None,
                targets: None,
                worktree: None,
                plan_id: None,
                browser: None,
                browser_profile_id: None,
                devices: None,
                goal: None,
            }),
            None,
        )
        .await?;
    let mut text = format!(
        "Sent to {} ({CHAT_LINK_PREFIX}{}{}): turn {}, {}.\n",
        sent.chat.title,
        sent.chat.id,
        on.as_deref()
            .map(|name| format!("?machine={name}"))
            .unwrap_or_default(),
        sent.turn.id,
        if sent.queued {
            "queued behind the running turn"
        } else {
            "running now"
        },
    );
    let mut data = json!({
        "chatId": sent.chat.id,
        "turnId": sent.turn.id,
        "queued": sent.queued,
        "machine": on,
    });
    if !args.wait {
        text.push_str(
            "Call wait_for_chat with the turn id (and the same `machine`) to wait for its reply.",
        );
        return Ok(Outcome::new(text, data));
    }
    let (more, waited) = waited(
        wait_for_chat(
            &client,
            chat,
            Some(sent.turn.id),
            timeout(args.timeout_seconds),
            POLL_EVERY,
        )
        .await,
    )?;
    text.push_str(&more);
    if let (Value::Object(map), Value::Object(extra)) = (&mut data, waited) {
        map.extend(extra);
    }
    Ok(Outcome::new(text, data))
}

async fn wait_for_chat_tool(shared: Arc<Shared>, args: Wait) -> ToolResult {
    let (chat, link) = chat_on(&args.chat)?;
    let turn: Option<ChatTurnId> = opt_id("turnId", args.turn_id.as_deref())?;
    let (client, _) = reach(&shared, args.machine.as_deref(), link, chat).await?;
    let (text, data) = waited(
        wait_for_chat(
            &client,
            chat,
            turn,
            timeout(args.timeout_seconds),
            POLL_EVERY,
        )
        .await,
    )?;
    Ok(Outcome::new(text, data))
}

/// A wait's result as the tools show it: text, and `state` with its details.
fn waited(result: Result<ChatWait, WaitError>) -> Result<(String, Value), ToolError> {
    let wait = result.map_err(|err| match err {
        WaitError::Call(call) => ToolError::from(call),
        other => ToolError::new(other.to_string()),
    })?;
    Ok(match wait {
        ChatWait::Settled { turn, reply } => {
            let status = to_json(&turn.status)?;
            let text = format!(
                "Turn {} settled: {}{}\n\nReply:\n{}\n",
                turn.id,
                status.as_str().unwrap_or_default(),
                turn.outcome
                    .as_deref()
                    .map(|outcome| format!(" ({outcome})"))
                    .unwrap_or_default(),
                if reply.is_empty() {
                    "(no reply text)"
                } else {
                    &reply
                },
            );
            (
                text,
                json!({
                    "state": "settled",
                    "turnId": turn.id,
                    "status": status,
                    "outcome": turn.outcome,
                    "reply": reply,
                }),
            )
        }
        ChatWait::AwaitingInput { turn, input } => {
            let what = match input.kind {
                InputKind::Approval => "a tool approval",
                InputKind::Question => "an answer to a question",
                InputKind::Secret => "a secret it asked for",
            };
            let request = to_json(&input.event)?;
            let text = format!(
                "Turn {} is waiting on {what} (request {}); the user answers it in the \
                 OpenThrottle app.\n{}\n",
                turn.id,
                input.request_id,
                serde_json::to_string_pretty(&request).unwrap_or_default(),
            );
            (
                text,
                json!({
                    "state": "awaitingInput",
                    "turnId": turn.id,
                    "input": input.kind,
                    "requestId": input.request_id,
                    "request": request,
                }),
            )
        }
        ChatWait::TimedOut { turn } => {
            let status = to_json(&turn.status)?;
            (
                format!(
                    "Turn {} is still {} after the wait; call wait_for_chat again.\n",
                    turn.id,
                    status.as_str().unwrap_or_default(),
                ),
                json!({ "state": "timedOut", "turnId": turn.id, "status": status }),
            )
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_is_clamped_and_zero_checks_once() {
        assert_eq!(timeout(None), Duration::from_secs(600));
        assert_eq!(timeout(Some(0)), Duration::ZERO);
        assert_eq!(timeout(Some(99_999)), Duration::from_secs(7200));
    }

    #[test]
    fn a_timeout_reports_the_turn_as_it_was() -> Result<(), ToolError> {
        let turn = serde_json::from_value(json!({
            "id": ChatTurnId::new_v7(),
            "chatId": ChatId::new_v7(),
            "seq": 1,
            "prompt": "go",
            "access": "supervised",
            "targets": [],
            "status": "RUNNING",
            "createdAt": 0,
        }))
        .map_err(|err| ToolError::new(err.to_string()))?;
        let (text, data) = waited(Ok(ChatWait::TimedOut { turn }))?;
        assert_eq!(data["state"], "timedOut");
        assert_eq!(data["status"], "RUNNING");
        assert!(text.contains("still RUNNING"));
        Ok(())
    }
}
