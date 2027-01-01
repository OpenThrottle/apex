//! `ot thread list|read|start|send|wait|changes|rewind` (plan 01a23a7f; the last two OT plan
//! a2a61f62): drive OpenThrottle chats from a shell.
//!
//! Thin clients over `chat.*`; the wait is `ot-client`'s, shared with `ot-mcp`'s `wait_for_chat`.
//! The exit code tells a script how a wait ended (see [`EXIT_CODES`]).

use std::io::Read as _;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Args as ClapArgs, Subcommand, ValueEnum};
use ot_client::domain::{
    ChatAccess, ChatAttention, ChatId, ChatListItem, ChatListView, ChatTurnId, CheckoutId,
    TurnStatus,
};
use ot_client::{
    CHAT_TURNS_MAX, ChatSent, ChatWait, Client, InputKind, OtApiClient, TurnSettings, reply_text,
    wait_for_chat,
};
use serde_json::{Value, json};

use crate::daemon::{Where, connect};
use crate::step::current_run;
use crate::thread_changes::{self, ChangesArgs, RewindArgs};

/// What a chat link starts with (`ot_app_core::chat_ref::CHAT_LINK_PREFIX`).
const CHAT_LINK_PREFIX: &str = "openthrottle://chat/";

/// How often a wait looks at the chat.
const POLL_EVERY: Duration = Duration::from_secs(1);

/// Printed by `ot thread --help`.
pub(crate) const EXIT_CODES: &str = "\
EXIT CODES
  0  done: the turn waited on completed (or nothing was waited on)
  1  the turn failed, was cancelled or was interrupted, or the command itself failed
  2  usage: the arguments were wrong
  3  awaiting input: a running turn waits on a tool approval or an answer to a question;
     answer it in the OpenThrottle app, then wait again
  4  timed out: the turn is still running

Only a wait (`wait`, or `start`/`send` with --wait) exits 1, 3 or 4 for a turn.";

/// The exit code of a turn that failed, was cancelled or was interrupted.
const EXIT_FAILED: u8 = 1;
/// The exit code of a turn that waits on the user.
const EXIT_AWAITING_INPUT: u8 = 3;
/// The exit code of a wait that ran out of time.
const EXIT_TIMED_OUT: u8 = 4;

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// List chats: pinned first, then the most recently active.
    List(ListArgs),
    /// Show a chat and its latest turns: each prompt, status and the agent's reply.
    Read(ReadArgs),
    /// Start a new chat with a prompt, working in the checkout that holds the current folder (or
    /// --path), and print its id.
    Start(StartArgs),
    /// Send a message to a chat. It runs now when the chat is idle, else queues behind the
    /// running turn.
    Send(SendArgs),
    /// Wait until a chat's turn settles, needs the user, or --timeout passes; the exit code says
    /// which.
    Wait(WaitArgs),
    /// Show what a chat changed in each of its repositories: branch, ahead and behind, files with
    /// their added and removed lines, and hunks while they stay short (OT plan a2a61f62).
    Changes(ChangesArgs),
    /// Put every repository of a chat back to the state before a turn. Prints a preview first;
    /// `--dry-run` stops there. It never pushes (OT plan a2a61f62).
    Rewind(RewindArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ListArgs {
    #[command(flatten)]
    at: Where,
    /// List only archived chats.
    #[arg(long, conflicts_with_all = ["settled", "snoozed"])]
    archived: bool,
    /// List only settled chats.
    #[arg(long, conflicts_with = "snoozed")]
    settled: bool,
    /// List only snoozed chats, soonest wake first.
    #[arg(long)]
    snoozed: bool,
    /// How many to list, 1 to 200.
    #[arg(long, default_value_t = 50)]
    limit: u32,
    /// The chats as one JSON object.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ReadArgs {
    #[command(flatten)]
    at: Where,
    /// The chat's id or its openthrottle://chat/<id> link.
    chat: String,
    /// How many of the latest turns to show.
    #[arg(long, default_value_t = 5)]
    turns: u32,
    /// The chat and its turns as one JSON object.
    #[arg(long)]
    json: bool,
}

/// The access modes, as `ChatAccess` names them.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum Mode {
    Supervised,
    AutoAcceptEdits,
    Auto,
    FullAccess,
}

impl From<Mode> for ChatAccess {
    fn from(access: Mode) -> Self {
        match access {
            Mode::Supervised => Self::Supervised,
            Mode::AutoAcceptEdits => Self::AutoAcceptEdits,
            Mode::Auto => Self::Auto,
            Mode::FullAccess => Self::FullAccess,
        }
    }
}

#[derive(Debug, ClapArgs)]
struct WaitOptions {
    /// Wait for the turn to settle or need the user; the exit code says which.
    #[arg(long)]
    wait: bool,
    /// How long --wait waits, in seconds.
    #[arg(long, value_name = "SECS", default_value_t = 600, requires = "wait")]
    timeout: u64,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct StartArgs {
    #[command(flatten)]
    at: Where,
    /// The first message, which also names the chat; `-` reads it from stdin.
    prompt: String,
    /// The agent driver (claude, codex, antigravity, cursor, opencode, copilot, pi, goose, cline, hermes). Default: claude.
    #[arg(long)]
    driver: Option<String>,
    /// The driver's model id. Default: the driver's.
    #[arg(long)]
    model: Option<String>,
    /// The driver's effort. Default: the driver's.
    #[arg(long)]
    effort: Option<String>,
    /// What the agent may do without asking. Default: supervised. In a script an automation runs, no
    /// more than the automation allows.
    #[arg(long, value_enum)]
    access: Option<Mode>,
    /// Give the thread's agent the browser: the dedicated profile's signed-in pages (`ot browser
    /// open` to sign in). Off by default.
    #[arg(long)]
    browser: bool,
    /// Let the thread's agent use simulators, emulators and phones, if Settings › Devices › Agents can
    /// use devices is on. Off by default.
    #[arg(long)]
    devices: bool,
    /// The folder to work in: the registered checkout that holds it. Default: the current folder.
    #[arg(long, value_name = "DIR", conflicts_with = "checkout")]
    path: Option<PathBuf>,
    /// Work in these checkouts (ids, as `ot repo list --json` shows them) instead of --path.
    #[arg(long, value_name = "ID")]
    checkout: Vec<CheckoutId>,
    #[command(flatten)]
    wait: WaitOptions,
    /// The result as one JSON object.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct SendArgs {
    #[command(flatten)]
    at: Where,
    /// The chat's id or its openthrottle://chat/<id> link.
    chat: String,
    /// The message; `-` reads it from stdin.
    prompt: String,
    /// The driver's model id. Default: the chat's last.
    #[arg(long)]
    model: Option<String>,
    /// The driver's effort. Default: the chat's last.
    #[arg(long)]
    effort: Option<String>,
    /// What the agent may do without asking. Default: the chat's last.
    #[arg(long, value_enum)]
    access: Option<Mode>,
    #[command(flatten)]
    wait: WaitOptions,
    /// The result as one JSON object.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct WaitArgs {
    #[command(flatten)]
    at: Where,
    /// The chat's id or its openthrottle://chat/<id> link.
    chat: String,
    /// The turn to wait on (`start` and `send` print it). Default: the chat's newest.
    #[arg(long, value_name = "ID")]
    turn: Option<ChatTurnId>,
    /// How long to wait, in seconds; 0 looks once.
    #[arg(long, value_name = "SECS", default_value_t = 600)]
    timeout: u64,
    /// The result as one JSON object.
    #[arg(long)]
    json: bool,
}

/// Run the action; the process's exit code.
pub(crate) fn run(action: Action) -> anyhow::Result<u8> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        match action {
            Action::List(args) => list(&args).await,
            Action::Read(args) => read(&args).await,
            Action::Start(args) => start(args).await,
            Action::Send(args) => send(args).await,
            Action::Wait(args) => wait(&args).await,
            Action::Changes(args) => thread_changes::changes(&args).await,
            Action::Rewind(args) => thread_changes::rewind(&args).await,
        }
    })
}

/// The id in a chat link, or the argument as it is.
pub(crate) fn chat_id(arg: &str) -> anyhow::Result<ChatId> {
    let arg = arg.trim();
    let bare = arg
        .get(..CHAT_LINK_PREFIX.len())
        .filter(|prefix| prefix.eq_ignore_ascii_case(CHAT_LINK_PREFIX))
        .map_or(arg, |_| arg[CHAT_LINK_PREFIX.len()..].trim_end_matches('/'));
    bare.parse()
        .with_context(|| format!("{arg:?} is not a chat id or openthrottle://chat/ link"))
}

/// The prompt as given, or stdin for `-`.
pub(crate) fn prompt(arg: String) -> anyhow::Result<String> {
    let text = if arg == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .context("reading the prompt from stdin")?;
        text
    } else {
        arg
    };
    if text.trim().is_empty() {
        bail!("the prompt is empty");
    }
    Ok(text)
}

/// A wire enum as its JSON string (`COMPLETED`, `needsApproval`, ...).
fn wire<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub(crate) fn print_json(value: &Value) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn chat_summary(item: &ChatListItem) -> Value {
    let chat = &item.chat;
    json!({
        "id": chat.id,
        "title": chat.title,
        "link": format!("{CHAT_LINK_PREFIX}{}", chat.id),
        "pinned": chat.pinned,
        "snoozed": chat.snoozed_at.is_some(),
        "snoozedUntil": chat.snoozed_until,
        "settled": chat.settled_at.is_some(),
        "archived": chat.archived_at.is_some(),
        "running": item.running,
        "attention": item.attention,
        "updatedAt": chat.updated_at,
        "driver": chat.driver,
        "model": chat.model,
    })
}

/// What a listed chat needs, as a tag, if anything.
fn attention_tag(attention: ChatAttention) -> &'static str {
    match attention {
        ChatAttention::Idle => "",
        ChatAttention::Working => " [running]",
        ChatAttention::NeedsApproval => " [needs approval]",
        ChatAttention::NeedsInput => " [needs input]",
    }
}

async fn list(args: &ListArgs) -> anyhow::Result<u8> {
    let client = connect(&args.at.socket()?).await?;
    let view = if args.archived {
        ChatListView::Archived
    } else if args.settled {
        ChatListView::Settled
    } else if args.snoozed {
        ChatListView::Snoozed
    } else {
        ChatListView::Active
    };
    let page = client
        .chat_list(
            None,
            Some(args.limit),
            Some(view),
            None,
            None,
            None,
            None,
            None,
        )
        .await?;
    if args.json {
        print_json(&json!({
            "chats": page.items.iter().map(chat_summary).collect::<Vec<_>>(),
            "more": page.next.is_some(),
        }))?;
        return Ok(0);
    }
    if page.items.is_empty() {
        println!("No chats.");
    }
    for item in &page.items {
        println!(
            "{}  {}{}{}",
            item.chat.id,
            item.chat.title,
            if item.chat.pinned { " [pinned]" } else { "" },
            attention_tag(item.attention),
        );
    }
    if page.next.is_some() {
        println!("(more: raise --limit)");
    }
    Ok(0)
}

async fn read(args: &ReadArgs) -> anyhow::Result<u8> {
    let chat = chat_id(&args.chat)?;
    let client = connect(&args.at.socket()?).await?;
    let item = client
        .chat_get(chat)
        .await?
        .with_context(|| format!("chat not found: {chat}"))?;
    let page = client
        .chat_turns(chat, None, Some(args.turns.clamp(1, CHAT_TURNS_MAX)))
        .await?;
    let turns: Vec<Value> = page
        .turns
        .iter()
        .map(|turn| {
            json!({
                "id": turn.turn.id,
                "prompt": turn.turn.prompt,
                "status": turn.turn.status,
                "outcome": turn.turn.outcome,
                "reply": reply_text(turn),
            })
        })
        .collect();
    if args.json {
        print_json(&json!({
            "chat": chat_summary(&item),
            "turns": turns,
            "hasEarlierTurns": page.earlier.is_some(),
        }))?;
        return Ok(0);
    }
    println!(
        "{} ({CHAT_LINK_PREFIX}{}){}",
        item.chat.title,
        item.chat.id,
        attention_tag(item.attention)
    );
    if page.earlier.is_some() {
        println!("(earlier turns omitted)");
    }
    for turn in &turns {
        println!(
            "\n## {} [{}]\n\n> {}\n\n{}",
            turn["id"].as_str().unwrap_or_default(),
            turn["status"].as_str().unwrap_or_default(),
            turn["prompt"]
                .as_str()
                .unwrap_or_default()
                .replace('\n', "\n> "),
            match turn["reply"].as_str() {
                Some(reply) if !reply.is_empty() => reply,
                _ => "(no reply text)",
            }
        );
    }
    Ok(0)
}

async fn start(args: StartArgs) -> anyhow::Result<u8> {
    let text = prompt(args.prompt)?;
    let client = connect(&args.at.socket()?).await?;
    let targets = if args.checkout.is_empty() {
        let dir = match &args.path {
            Some(path) => path.clone(),
            None => std::env::current_dir().context("reading the current directory")?,
        };
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        let resolved = client
            .checkout_resolve(dir.to_string_lossy().into_owned())
            .await?
            .with_context(|| {
                format!(
                    "no registered checkout holds {}: register it with `ot repo add`, or pass \
                     --checkout",
                    dir.display()
                )
            })?;
        vec![resolved.checkout.id]
    } else {
        args.checkout
    };
    let sent = client
        .chat_send(
            None,
            text,
            args.driver,
            Some(TurnSettings {
                model: args.model,
                effort: args.effort,
                access: args.access.map(ChatAccess::from),
                command_run_id: current_run()?,
                targets: Some(targets),
                browser: args.browser.then_some(true),
                browser_profile_id: None,
                devices: args.devices.then_some(true),
                ..TurnSettings::default()
            }),
            None,
        )
        .await?;
    finish_send(&client, &sent, &args.wait, args.json).await
}

async fn send(args: SendArgs) -> anyhow::Result<u8> {
    let chat = chat_id(&args.chat)?;
    let text = prompt(args.prompt)?;
    let client = connect(&args.at.socket()?).await?;
    let sent = client
        .chat_send(
            Some(chat),
            text,
            None,
            Some(TurnSettings {
                model: args.model,
                effort: args.effort,
                access: args.access.map(ChatAccess::from),
                command_run_id: current_run()?,
                ..TurnSettings::default()
            }),
            None,
        )
        .await?;
    finish_send(&client, &sent, &args.wait, args.json).await
}

/// Report a sent turn, and wait on it when asked.
async fn finish_send(
    client: &Client,
    sent: &ChatSent,
    options: &WaitOptions,
    json: bool,
) -> anyhow::Result<u8> {
    let head = json!({
        "chatId": sent.chat.id,
        "link": format!("{CHAT_LINK_PREFIX}{}", sent.chat.id),
        "turnId": sent.turn.id,
        "queued": sent.queued,
    });
    if !options.wait {
        if json {
            print_json(&head)?;
        } else {
            println!("chat {}", sent.chat.id);
            println!("turn {}", sent.turn.id);
            if sent.queued {
                println!("queued behind the running turn");
            }
        }
        return Ok(0);
    }
    if !json {
        println!("chat {}", sent.chat.id);
        println!("turn {}", sent.turn.id);
    }
    let waited = wait_for_chat(
        client,
        sent.chat.id,
        Some(sent.turn.id),
        Duration::from_secs(options.timeout),
        POLL_EVERY,
    )
    .await?;
    report(waited, Some(head), json)
}

async fn wait(args: &WaitArgs) -> anyhow::Result<u8> {
    let chat = chat_id(&args.chat)?;
    let client = connect(&args.at.socket()?).await?;
    let waited = wait_for_chat(
        &client,
        chat,
        args.turn,
        Duration::from_secs(args.timeout),
        POLL_EVERY,
    )
    .await?;
    report(waited, None, args.json)
}

/// The exit code a settled turn's status gives.
const fn settled_code(status: TurnStatus) -> u8 {
    match status {
        TurnStatus::Completed => 0,
        _ => EXIT_FAILED,
    }
}

/// Print how a wait ended (merged into `head` for JSON) and return its exit code.
fn report(waited: ChatWait, head: Option<Value>, json: bool) -> anyhow::Result<u8> {
    let (code, body, text) = match waited {
        ChatWait::Settled { turn, reply } => (
            settled_code(turn.status),
            json!({
                "state": "settled",
                "turnId": turn.id,
                "status": turn.status,
                "outcome": turn.outcome,
                "reply": reply,
            }),
            format!(
                "{}{}\n\n{}",
                wire(&turn.status),
                turn.outcome
                    .as_deref()
                    .map(|outcome| format!(": {outcome}"))
                    .unwrap_or_default(),
                if reply.is_empty() {
                    "(no reply text)"
                } else {
                    &reply
                },
            ),
        ),
        ChatWait::AwaitingInput { turn, input } => {
            let request = serde_json::to_value(&input.event)?;
            (
                EXIT_AWAITING_INPUT,
                json!({
                    "state": "awaitingInput",
                    "turnId": turn.id,
                    "input": input.kind,
                    "requestId": input.request_id,
                    "request": request,
                }),
                format!(
                    "AWAITING INPUT: turn {} waits on {} (request {}); answer it in the \
                     OpenThrottle app\n{}",
                    turn.id,
                    match input.kind {
                        InputKind::Approval => "a tool approval",
                        InputKind::Question => "an answer to a question",
                        InputKind::Secret => "a secret it asked for",
                    },
                    input.request_id,
                    serde_json::to_string_pretty(&request)?,
                ),
            )
        }
        ChatWait::TimedOut { turn } => (
            EXIT_TIMED_OUT,
            json!({ "state": "timedOut", "turnId": turn.id, "status": turn.status }),
            format!(
                "TIMED OUT: turn {} is still {}",
                turn.id,
                wire(&turn.status)
            ),
        ),
    };
    if json {
        let mut out = head.unwrap_or_else(|| json!({}));
        if let (Value::Object(out), Value::Object(body)) = (&mut out, body) {
            out.extend(body);
        }
        print_json(&out)?;
    } else {
        println!("{text}");
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_is_an_id_or_a_link() -> anyhow::Result<()> {
        let id = "01a2344c-9c46-7d8e-8b63-3a266532109f";
        let want = chat_id(id)?;
        assert_eq!(chat_id(&format!("openthrottle://chat/{id}/"))?, want);
        assert!(chat_id("nope").is_err());
        Ok(())
    }

    #[test]
    fn only_a_completed_turn_exits_zero() {
        assert_eq!(settled_code(TurnStatus::Completed), 0);
        for status in [
            TurnStatus::Failed,
            TurnStatus::Cancelled,
            TurnStatus::Interrupted,
        ] {
            assert_eq!(settled_code(status), EXIT_FAILED);
        }
    }
}
