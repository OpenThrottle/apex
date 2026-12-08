//! delegate_task (plan 01a2344c): hand a task to a child chat on any driver, model, worktree or
//! linked machine, and optionally wait for its reply.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ot_client::OtApiClient;
use ot_client::domain::{ChatAccess, ChatId, ChatTurnId, TurnStatus};
use ot_client::{ChatSent, Client, DelegateTarget, TurnSettings};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use super::machine::{self, RemoteChild};
use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, id, to_json, tool};

/// The variable a chat turn's agent gets with its chat's id (`ot_chat::CHAT_ID_ENV`; this binary
/// does not depend on ot-chat). It names the parent when the call does not.
const CHAT_ID_ENV: &str = "OT_CHAT_ID";

/// How long a waiting call waits when the caller names no limit, and at most.
const WAIT_DEFAULT_MINUTES: u32 = 30;
const WAIT_MAX_MINUTES: u32 = 120;
/// How often a waiting call looks at the child's turn.
const POLL_EVERY: Duration = Duration::from_secs(2);

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![tool::<Delegate, _, _>(
        "delegate_task",
        "Delegate a task to a child OpenThrottle chat: a new agent on any driver (claude, codex, \
         antigravity, cursor, opencode, copilot), model and effort, working in this chat's \
         checkout (`target: \"same\"`, the default), a fresh git worktree of its repository \
         (`\"worktree\"`, optional `base` and `branch`) or a linked machine (`\"machine\"` with \
         `machine`). The child is an ordinary chat the user can open and type into; its access \
         never exceeds this chat's, its approvals also reach the user here, and stopping this \
         chat stops it. Returns the child's chat id; with `wait: true` it waits (up to \
         `timeoutMinutes`, default 30, at most 120) and also returns the child's final reply. \
         The parent is this chat (from OT_CHAT_ID) unless `parentChatId` names one.",
        delegate_task,
    )]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
enum TargetKind {
    #[default]
    Same,
    Worktree,
    Machine,
}

/// The access modes, as `ChatAccess` names them (that type has no schema).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
enum Mode {
    Supervised,
    AutoAcceptEdits,
    FullAccess,
}

impl From<Mode> for ChatAccess {
    fn from(access: Mode) -> Self {
        match access {
            Mode::Supervised => Self::Supervised,
            Mode::AutoAcceptEdits => Self::AutoAcceptEdits,
            Mode::FullAccess => Self::FullAccess,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Delegate {
    /// What the child should do: its first prompt, which also names it.
    prompt: String,
    /// The agent driver; defaults to the parent's.
    #[serde(default)]
    driver: Option<String>,
    /// The driver's model id; defaults to the parent's on the same driver, else the driver's.
    #[serde(default)]
    model: Option<String>,
    /// The driver's effort; defaults as `model` does.
    #[serde(default)]
    effort: Option<String>,
    /// supervised, autoAcceptEdits or fullAccess; defaults to the parent's and is capped at it.
    #[serde(default)]
    access: Option<Mode>,
    /// same (default), worktree or machine.
    #[serde(default)]
    target: TargetKind,
    /// worktree only: the branch or ref to start from (default origin/<default branch>).
    #[serde(default)]
    base: Option<String>,
    /// worktree only: the new branch (default chat/<first 8 of the child's id>).
    #[serde(default)]
    branch: Option<String>,
    /// machine only: the linked machine's name or id.
    #[serde(default)]
    machine: Option<String>,
    /// Wait for the child's first turn to finish and return its reply.
    #[serde(default)]
    wait: bool,
    /// How long to wait, in minutes (default 30, at most 120).
    #[serde(default)]
    timeout_minutes: Option<u32>,
    /// The parent chat; defaults to the chat this agent runs in.
    #[serde(default)]
    parent_chat_id: Option<String>,
}

/// The target the daemon gets from the tool's flat arguments.
fn target(args: &Delegate) -> Result<DelegateTarget, ToolError> {
    let stray = |field: &str, kind: &str| {
        ToolError::new(format!("`{field}` only applies to target \"{kind}\""))
    };
    match args.target {
        TargetKind::Same => {
            if args.base.is_some() || args.branch.is_some() {
                return Err(stray("base`/`branch", "worktree"));
            }
            if args.machine.is_some() {
                return Err(stray("machine", "machine"));
            }
            Ok(DelegateTarget::SameCheckout)
        }
        TargetKind::Worktree => {
            if args.machine.is_some() {
                return Err(stray("machine", "machine"));
            }
            Ok(DelegateTarget::NewWorktree {
                base: args.base.clone(),
                branch: args.branch.clone(),
            })
        }
        TargetKind::Machine => {
            if args.base.is_some() || args.branch.is_some() {
                return Err(stray("base`/`branch", "worktree"));
            }
            let machine = args
                .machine
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .ok_or_else(|| ToolError::new("target \"machine\" needs `machine`"))?;
            Ok(DelegateTarget::Machine {
                machine: machine.to_owned(),
            })
        }
    }
}

/// The parent: the argument, else this agent's chat from the environment.
fn parent(arg: Option<&str>, env: Option<String>) -> Result<ChatId, ToolError> {
    match (arg, env) {
        (Some(arg), _) => id("parentChatId", arg),
        (None, Some(env)) if !env.trim().is_empty() => id(CHAT_ID_ENV, env.trim()),
        _ => Err(ToolError::new(
            "no parent chat: this agent is not running in an OpenThrottle chat, so pass \
             `parentChatId`",
        )),
    }
}

/// How long a waiting call waits.
fn wait_for(minutes: Option<u32>) -> Duration {
    let minutes = minutes
        .unwrap_or(WAIT_DEFAULT_MINUTES)
        .clamp(1, WAIT_MAX_MINUTES);
    Duration::from_secs(u64::from(minutes) * 60)
}

async fn delegate_task(shared: Arc<Shared>, args: Delegate) -> ToolResult {
    let parent_id = parent(
        args.parent_chat_id.as_deref(),
        std::env::var(CHAT_ID_ENV).ok(),
    )?;
    let target = target(&args)?;
    // A linked machine is reached from here; every other target is the local daemon's.
    let (client, sent, machine): (Arc<Client>, ChatSent, Option<String>) = match &target {
        DelegateTarget::Machine { machine } => {
            let dir = machine::machines_dir().ok_or_else(|| {
                ToolError::new("no home folder to find linked machines in; set OT_MACHINES_DIR")
            })?;
            let linked = machine::load(&dir, machine)?;
            let (remote, sent) = machine::delegate(
                &shared,
                &linked,
                parent_id,
                RemoteChild {
                    prompt: &args.prompt,
                    driver: args.driver.as_deref(),
                    model: args.model.as_deref(),
                    effort: args.effort.as_deref(),
                    access: args.access.map(ChatAccess::from),
                },
            )
            .await?;
            (Arc::new(remote), sent, Some(linked.name))
        }
        _ => {
            let client = shared.client().await?;
            let sent = client
                .chat_delegate(
                    parent_id,
                    args.prompt.clone(),
                    args.driver.clone(),
                    Some(TurnSettings {
                        subject: None,
                        model: args.model.clone(),
                        effort: args.effort.clone(),
                        access: args.access.map(ChatAccess::from),
                        targets: None,
                        worktree: None,
                        plan_id: None,
                        browser: None,
                    }),
                    Some(target.clone()),
                )
                .await?;
            (client, sent, None)
        }
    };
    let child = &sent.chat;
    let mut text = format!(
        "Delegated to child chat {} ({}), driver {}{} (openthrottle://chat/{}).\n",
        child.title,
        child.id,
        child.driver,
        child
            .model
            .as_deref()
            .map(|m| format!(" · {m}"))
            .unwrap_or_default(),
        child.id,
    );
    if let Some(machine) = &machine {
        text.push_str(&format!(
            "It runs on {machine}: open it there. Its approvals are asked on {machine}, and stopping \
             this chat does not stop it.\n"
        ));
    }
    if !args.wait {
        text.push_str(if machine.is_some() {
            "It runs in the background; call delegate_task with `wait: true` next time to get its \
             reply here."
        } else {
            "It runs in the background; call get_chat with its id to read its reply."
        });
        return Ok(Outcome::new(
            text,
            json!({
                "chat": to_json(child)?,
                "turnId": sent.turn.id.to_string(),
                "machine": machine,
            }),
        ));
    }

    let deadline = Instant::now() + wait_for(args.timeout_minutes);
    let settled = loop {
        if let Some(done) = settled_turn(&client, child.id, sent.turn.id).await? {
            break Some(done);
        }
        if Instant::now() >= deadline {
            break None;
        }
        tokio::time::sleep(POLL_EVERY).await;
    };
    let Some((status, outcome, reply)) = settled else {
        text.push_str(
            "It is still running after the wait; call get_chat with its id later to read its \
             reply.",
        );
        return Ok(Outcome::new(
            text,
            json!({
                "chat": to_json(child)?,
                "turnId": sent.turn.id.to_string(),
                "machine": machine,
                "status": "RUNNING",
            }),
        ));
    };
    let status_text = serde_json::to_value(status)?
        .as_str()
        .map(str::to_owned)
        .unwrap_or_default();
    text.push_str(&format!("\nStatus: {status_text}\n"));
    if let Some(outcome) = &outcome {
        text.push_str(&format!("Outcome: {outcome}\n"));
    }
    text.push_str(&format!(
        "\nReply:\n{}\n",
        if reply.is_empty() {
            "(no reply text)"
        } else {
            &reply
        }
    ));
    Ok(Outcome::new(
        text,
        json!({
            "chat": to_json(child)?,
            "turnId": sent.turn.id.to_string(),
            "machine": machine,
            "status": status_text,
            "outcome": outcome,
            "reply": reply,
        }),
    ))
}

/// The child's turn once it has settled: its status, outcome and reply text.
async fn settled_turn(
    client: &Client,
    chat: ChatId,
    turn: ChatTurnId,
) -> Result<Option<(TurnStatus, Option<String>, String)>, ToolError> {
    let page = client.chat_turns(chat, None, Some(5)).await?;
    let Some(found) = page.turns.iter().find(|t| t.turn.id == turn) else {
        return Ok(None);
    };
    if !found.turn.status.is_settled() {
        return Ok(None);
    }
    let reply = found
        .events
        .iter()
        .filter(|event| event.kind == "text")
        .filter_map(|event| event.payload.get("text").and_then(|t| t.as_str()))
        .collect::<Vec<_>>()
        .join("\n\n");
    Ok(Some((found.turn.status, found.turn.outcome.clone(), reply)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(value: serde_json::Value) -> Delegate {
        serde_json::from_value(value).unwrap_or_else(|err| panic!("{err}"))
    }

    #[test]
    fn the_flat_arguments_become_one_target() {
        let same = args(json!({ "prompt": "go" }));
        assert_eq!(target(&same).ok(), Some(DelegateTarget::SameCheckout));
        let tree = args(json!({ "prompt": "go", "target": "worktree", "branch": "fix/x" }));
        assert_eq!(
            target(&tree).ok(),
            Some(DelegateTarget::NewWorktree {
                base: None,
                branch: Some("fix/x".to_owned())
            })
        );
        let machine = args(json!({ "prompt": "go", "target": "machine", "machine": "studio" }));
        assert_eq!(
            target(&machine).ok(),
            Some(DelegateTarget::Machine {
                machine: "studio".to_owned()
            })
        );
        assert!(target(&args(json!({ "prompt": "go", "branch": "x" }))).is_err());
        assert!(target(&args(json!({ "prompt": "go", "target": "machine" }))).is_err());
    }

    #[test]
    fn the_parent_is_the_argument_else_this_chat() {
        let a = "01a2344c-9c46-7d8e-8b63-3a266532109f";
        let b = "01a2344c-9c46-7d8e-8b63-3a266532109e";
        assert_eq!(
            parent(Some(a), Some(b.to_owned()))
                .ok()
                .map(|id| id.to_string()),
            Some(a.to_owned())
        );
        assert_eq!(
            parent(None, Some(b.to_owned()))
                .ok()
                .map(|id| id.to_string()),
            Some(b.to_owned())
        );
        assert!(parent(None, None).is_err());
        assert!(parent(None, Some(" ".to_owned())).is_err());
    }

    #[test]
    fn the_wait_is_clamped() {
        assert_eq!(wait_for(None), Duration::from_secs(30 * 60));
        assert_eq!(wait_for(Some(0)), Duration::from_secs(60));
        assert_eq!(wait_for(Some(999)), Duration::from_secs(120 * 60));
    }
}
