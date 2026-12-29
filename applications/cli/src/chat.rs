//! `ot chat create|send|show|cancel` (follow-up of plan 01a23011): typed chat commands for live
//! checks and scripts, where they once took a hand-written JSON-RPC client.
//!
//! Thin clients over `chat.create`, `chat.send`, `chat.subscribe`, `chat.get`, `chat.turns` and
//! `chat.cancel`, connected as `ot thread` is. `send` streams the assistant's text as it arrives;
//! its exit code tells a script how the turn ended (see [`EXIT_CODES`]). `ot thread` keeps the
//! rest (list, read, start, wait, changes, rewind).

use std::io::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context as _;
use clap::{Args as ClapArgs, Subcommand};
use ot_client::domain::{
    ChatEvent, ChatId, ChatListItem, ChatTurn, ChatTurnId, CheckoutKind, RepositoryId, TurnStatus,
};
use ot_client::{
    CHAT_TURNS_MAX, ChatStreamEvent, ChatTurnEvents, Client, OtApiClient, Subscription,
    TurnSettings,
};
use serde_json::{Value, json};

use crate::daemon::{Where, connect};
use crate::repo::rpc_error;
use crate::step::current_run;
use crate::thread::{chat_id, print_json, prompt};

/// Printed by `ot chat --help`.
pub(crate) const EXIT_CODES: &str = "\
EXIT CODES
  0  done: the turn sent completed (or nothing was waited on)
  1  the turn failed, was cancelled or was interrupted, or the command itself failed
  2  usage: the arguments were wrong
  3  awaiting input: the turn waits on a tool approval or an answer to a question; answer it in
     the OpenThrottle app, then `ot thread wait <chat>`
  4  timed out: the turn is still running

Only `send` without --no-wait exits 1, 3 or 4 for a turn.";

/// The exit code of a turn that failed, was cancelled or was interrupted.
const EXIT_FAILED: u8 = 1;
/// The exit code of a turn that waits on the user.
const EXIT_AWAITING_INPUT: u8 = 3;
/// The exit code of a send that ran out of time.
const EXIT_TIMED_OUT: u8 = 4;

/// How many times a send follows a stream that ended on its own before giving up: each resumes
/// from the last event it saw.
const RESUBSCRIBE_LIMIT: u32 = 5;

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Create an empty chat and print its id. It works in the repository's primary checkout, the
    /// registered checkout that holds --cwd, or else the one that holds the current folder.
    Create(CreateArgs),
    /// Send a message to a chat and stream the assistant's text to stdout until the turn ends;
    /// the exit code says how it ended. It runs now when the chat is idle, else after the
    /// running turn.
    Send(SendArgs),
    /// A chat and all its turns as a transcript: each prompt, the agent's text and tool calls,
    /// and how the turn ended.
    Show(ShowArgs),
    /// Stop the chat's turn in flight (and every chat it delegated that is running).
    Cancel(CancelArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct CreateArgs {
    #[command(flatten)]
    at: Where,
    /// The agent driver (claude, codex, antigravity, cursor, opencode, copilot, pi, goose, cline,
    /// hermes). Default: claude.
    #[arg(long)]
    driver: Option<String>,
    /// The driver's model id. Default: the driver's.
    #[arg(long)]
    model: Option<String>,
    /// Work in this repository's primary checkout (its id, as `ot repo list --json` shows it).
    #[arg(long, value_name = "ID", conflicts_with = "cwd")]
    repository: Option<RepositoryId>,
    /// Work in the registered checkout that holds this folder. Default: the current folder.
    #[arg(long, value_name = "DIR")]
    cwd: Option<PathBuf>,
    /// The chat's title. Default: named by its first message.
    #[arg(long)]
    title: Option<String>,
    /// The chat as the daemon returns it, as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct SendArgs {
    #[command(flatten)]
    at: Where,
    /// The chat's id or its openthrottle://chat/<id> link.
    chat: String,
    /// The message; `-` or none reads it from stdin.
    text: Option<String>,
    /// Return once the turn is added: print its id, and `queued` when it waits behind another.
    #[arg(long)]
    no_wait: bool,
    /// How long to stream, in seconds. Default: until the turn ends.
    #[arg(long, value_name = "SECS", conflicts_with = "no_wait")]
    timeout: Option<u64>,
    /// Print the raw `chat.subscribe` messages, one JSON object per line, in place of the text;
    /// with --no-wait, the sent turn as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ShowArgs {
    #[command(flatten)]
    at: Where,
    /// The chat's id or its openthrottle://chat/<id> link.
    chat: String,
    /// `{"chat", "turns"}` as the daemon returns them, each turn with its events, as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct CancelArgs {
    #[command(flatten)]
    at: Where,
    /// The chat's id or its openthrottle://chat/<id> link.
    chat: String,
    /// The cancelled turn as the daemon returns it (null when none was in flight), as JSON.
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
            Action::Create(args) => create(args).await,
            Action::Send(args) => send(args).await,
            Action::Show(args) => show(&args).await,
            Action::Cancel(args) => cancel(&args).await,
        }
    })
}

async fn create(args: CreateArgs) -> anyhow::Result<u8> {
    let client = connect(&args.at.socket()?).await?;
    let target = match args.repository {
        Some(repository) => primary_checkout(&client, repository).await?,
        None => {
            let dir = match &args.cwd {
                Some(path) => path.clone(),
                None => std::env::current_dir().context("reading the current directory")?,
            };
            let dir = std::path::absolute(&dir).unwrap_or(dir);
            client
                .checkout_resolve(dir.to_string_lossy().into_owned())
                .await
                .map_err(rpc_error)?
                .with_context(|| {
                    format!(
                        "no registered checkout holds {}: register it with `ot repo add`, or \
                         pass --repository",
                        dir.display()
                    )
                })?
                .checkout
                .id
        }
    };
    let chat = client
        .chat_create(
            args.title,
            args.driver,
            args.model,
            None,
            None,
            Some(vec![target]),
            current_run()?,
        )
        .await
        .map_err(rpc_error)?;
    if args.json {
        print_json(&serde_json::to_value(&chat)?)?;
    } else {
        println!("{}", chat.id);
    }
    Ok(0)
}

/// A repository's primary checkout, else its first.
async fn primary_checkout(
    client: &Client,
    repository: RepositoryId,
) -> anyhow::Result<ot_client::domain::CheckoutId> {
    let checkouts = client
        .checkout_list(Some(repository))
        .await
        .map_err(rpc_error)?;
    checkouts
        .iter()
        .find(|c| c.kind == CheckoutKind::Primary)
        .or_else(|| checkouts.first())
        .map(|c| c.id)
        .with_context(|| {
            format!(
                "repository {repository} has no registered checkout (`ot repo list` shows them)"
            )
        })
}

async fn send(args: SendArgs) -> anyhow::Result<u8> {
    let chat = chat_id(&args.chat)?;
    let settings = current_run()?.map(|run| TurnSettings {
        command_run_id: Some(run),
        ..TurnSettings::default()
    });
    let text = prompt(args.text.unwrap_or_else(|| "-".to_owned()))?;
    let client = connect(&args.at.socket()?).await?;
    if args.no_wait {
        let sent = client
            .chat_send(Some(chat), text, None, settings, None)
            .await
            .map_err(rpc_error)?;
        if args.json {
            print_json(&serde_json::to_value(&sent)?)?;
        } else {
            println!("{}", sent.turn.id);
            if sent.queued {
                println!("queued behind the running turn");
            }
        }
        return Ok(0);
    }
    // Subscribe before sending, so the stream holds the turn from its first event.
    let stream = client.chat_subscribe(chat, None).await.map_err(rpc_error)?;
    let sent = client
        .chat_send(Some(chat), text, None, settings, None)
        .await
        .map_err(rpc_error)?;
    let deadline = args
        .timeout
        .map(|secs| tokio::time::Instant::now() + Duration::from_secs(secs));
    let ended = stream_turn(&client, chat, sent.turn.id, stream, deadline, args.json).await?;
    Ok(finish(&ended, args.json))
}

/// How a streamed turn ended.
#[derive(Debug)]
enum Ended {
    Settled(Box<ChatTurn>),
    AwaitingInput { turn: ChatTurnId, what: String },
    TimedOut(ChatTurnId),
}

/// Print how the turn ended (stderr, so stdout holds only the reply) and give its exit code.
fn finish(ended: &Ended, json: bool) -> u8 {
    match ended {
        Ended::Settled(turn) if turn.status == TurnStatus::Completed => 0,
        Ended::Settled(turn) => {
            if !json {
                eprintln!(
                    "{}{}",
                    turn.status.as_str(),
                    turn.outcome
                        .as_deref()
                        .map(|outcome| format!(": {outcome}"))
                        .unwrap_or_default()
                );
            }
            EXIT_FAILED
        }
        Ended::AwaitingInput { turn, what } => {
            if !json {
                eprintln!(
                    "AWAITING INPUT: turn {turn} waits on {what}; answer it in the OpenThrottle app"
                );
            }
            EXIT_AWAITING_INPUT
        }
        Ended::TimedOut(turn) => {
            if !json {
                eprintln!("TIMED OUT: turn {turn} is still running");
            }
            EXIT_TIMED_OUT
        }
    }
}

/// Follow `turn` on the chat's stream until it settles, waits on the user or the deadline
/// passes, printing its text (or with `json` every message) as it arrives.
async fn stream_turn(
    client: &Client,
    chat: ChatId,
    turn: ChatTurnId,
    mut stream: Subscription<ChatStreamEvent>,
    deadline: Option<tokio::time::Instant>,
    json: bool,
) -> anyhow::Result<Ended> {
    let mut out = TextOut::default();
    let mut last_event = None;
    let mut resubscribed = 0;
    loop {
        let next = match deadline {
            Some(deadline) => match tokio::time::timeout_at(deadline, stream.next()).await {
                Ok(next) => next,
                Err(_) => {
                    out.end_line();
                    return Ok(Ended::TimedOut(turn));
                }
            },
            None => stream.next().await,
        };
        let message = match next {
            Some(message) => message.context("reading the chat's stream")?,
            None => {
                // The stream ended on its own (the client fell behind): resume after the last
                // event seen, which replays what was missed, then the turn's text so far.
                resubscribed += 1;
                anyhow::ensure!(
                    resubscribed <= RESUBSCRIBE_LIMIT,
                    "the chat's stream kept closing"
                );
                stream = client
                    .chat_subscribe(chat, Some(last_event.unwrap_or(0)))
                    .await
                    .map_err(rpc_error)?;
                continue;
            }
        };
        if json {
            println!("{}", serde_json::to_string(&message)?);
        }
        match message {
            ChatStreamEvent::Delta { turn_id, text, .. } if turn_id == turn => {
                if !json {
                    out.delta(&text);
                }
            }
            ChatStreamEvent::Snapshot { turn_id, text, .. } if turn_id == turn => {
                if !json {
                    out.snapshot(&text);
                }
            }
            ChatStreamEvent::Event { event } => {
                last_event = Some(event.id);
                if event.turn_id != Some(turn) {
                    continue;
                }
                if let Some(ended) = turn_ended(&event) {
                    if !json {
                        out.end_line();
                    }
                    return Ok(ended);
                }
                if !json && event.kind == "text" {
                    out.text(event.payload["text"].as_str().unwrap_or_default());
                }
            }
            _ => {}
        }
    }
}

/// Whether a stored event of the turn ends the stream: the turn settled, or it waits on the user.
fn turn_ended(event: &ChatEvent) -> Option<Ended> {
    match event.kind.as_str() {
        "turnUpdated" => serde_json::from_value::<ChatTurn>(event.payload.get("turn")?.clone())
            .ok()
            .filter(|turn| turn.status.is_settled())
            .map(|turn| Ended::Settled(Box::new(turn))),
        "permissionRequested" => Some(Ended::AwaitingInput {
            turn: event.turn_id?,
            what: "a tool approval".to_owned(),
        }),
        "questionAsked" => Some(Ended::AwaitingInput {
            turn: event.turn_id?,
            what: "an answer to a question".to_owned(),
        }),
        _ => None,
    }
}

/// The reply as it streams: deltas as they come, each complete `text` event printing only what
/// its deltas did not, and a blank line between text blocks.
#[derive(Debug, Default)]
struct TextOut {
    /// What the current block's deltas printed.
    block: String,
    /// Whether any text was printed.
    any: bool,
    /// Whether the last character printed was a newline (or nothing was printed).
    at_line_start: bool,
}

impl TextOut {
    fn print(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(text.as_bytes());
        let _ = stdout.flush();
        self.at_line_start = text.ends_with('\n');
    }

    /// Start a block: a blank line after the one before.
    fn open_block(&mut self) {
        if self.block.is_empty() && self.any {
            self.print(if self.at_line_start { "\n" } else { "\n\n" });
        }
        self.any = true;
    }

    fn delta(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.open_block();
        self.print(text);
        self.block.push_str(text);
    }

    /// The running turn's text so far, as a whole: print what this block has not shown yet.
    fn snapshot(&mut self, text: &str) {
        let rest = text
            .strip_prefix(self.block.as_str())
            .unwrap_or_default()
            .to_owned();
        self.delta(&rest);
    }

    /// A complete text block: what its deltas did not print, then the block is closed.
    fn text(&mut self, text: &str) {
        let rest = text
            .strip_prefix(self.block.as_str())
            .unwrap_or_default()
            .to_owned();
        if !rest.is_empty() {
            self.open_block();
            self.print(&rest);
        }
        self.block.clear();
    }

    /// End the reply on a newline.
    fn end_line(&mut self) {
        if self.any && !self.at_line_start {
            self.print("\n");
        }
    }
}

async fn show(args: &ShowArgs) -> anyhow::Result<u8> {
    let chat = chat_id(&args.chat)?;
    let client = connect(&args.at.socket()?).await?;
    let item = client
        .chat_get(chat)
        .await
        .map_err(rpc_error)?
        .with_context(|| format!("chat not found: {chat}"))?;
    let turns = all_turns(&client, chat).await?;
    if args.json {
        print_json(&json!({ "chat": item, "turns": turns }))?;
    } else {
        print!("{}", transcript(&item, &turns));
    }
    Ok(0)
}

/// Every turn of a chat, oldest first, page by page.
async fn all_turns(client: &Client, chat: ChatId) -> anyhow::Result<Vec<ChatTurnEvents>> {
    let mut turns = Vec::new();
    let mut before = None;
    loop {
        let page = client
            .chat_turns(chat, before, Some(CHAT_TURNS_MAX))
            .await
            .map_err(rpc_error)?;
        let mut window = page.turns;
        window.append(&mut turns);
        turns = window;
        match page.earlier {
            Some(earlier) => before = Some(earlier),
            None => return Ok(turns),
        }
    }
}

/// A chat as a readable transcript: a header, then each turn's prompt, text, tool calls and end.
fn transcript(item: &ChatListItem, turns: &[ChatTurnEvents]) -> String {
    let chat = &item.chat;
    let mut text = format!("{}\nchat {}\n", chat.title, chat.id);
    text.push_str(&format!(
        "driver {}{}\n",
        chat.driver,
        chat.model
            .as_deref()
            .map(|model| format!(" ({model})"))
            .unwrap_or_default()
    ));
    if item.running {
        text.push_str("running\n");
    }
    if turns.is_empty() {
        text.push_str("\n(no turns)\n");
    }
    for turn in turns {
        text.push_str(&format!(
            "\n## Turn {} [{}]\n\n> {}\n",
            turn.turn.seq,
            turn.turn.status.as_str(),
            turn.turn.prompt.trim_end().replace('\n', "\n> ")
        ));
        for event in &turn.events {
            if let Some(line) = event_line(event) {
                text.push('\n');
                text.push_str(&line);
                text.push('\n');
            }
        }
        if let Some(outcome) = turn
            .turn
            .outcome
            .as_deref()
            .filter(|o| !o.trim().is_empty())
        {
            text.push_str(&format!("\n({outcome})\n"));
        }
    }
    text
}

/// What a transcript shows for an event: the agent's text and its tool calls.
fn event_line(event: &ChatEvent) -> Option<String> {
    let payload = &event.payload;
    match event.kind.as_str() {
        "text" => payload["text"]
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .map(|t| t.trim_end().to_owned()),
        "toolCall" => Some(format!(
            "[tool] {}{}",
            payload["name"].as_str().unwrap_or("?"),
            tool_summary(&payload["input"])
                .map(|s| format!(": {s}"))
                .unwrap_or_default()
        )),
        _ => None,
    }
}

/// The one input field that says what a tool call does, cut short.
fn tool_summary(input: &Value) -> Option<String> {
    const MAX: usize = 100;
    let value = [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "description",
    ]
    .iter()
    .find_map(|key| input.get(*key)?.as_str())?;
    let line = value.lines().next().unwrap_or_default();
    Some(match line.char_indices().nth(MAX) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_owned(),
    })
}

async fn cancel(args: &CancelArgs) -> anyhow::Result<u8> {
    let chat = chat_id(&args.chat)?;
    let client = connect(&args.at.socket()?).await?;
    let turn = client.chat_cancel(chat).await.map_err(rpc_error)?;
    if args.json {
        print_json(&serde_json::to_value(&turn)?)?;
    } else {
        match turn {
            Some(turn) => println!("cancelled turn {} ({})", turn.id, turn.status.as_str()),
            None => println!("nothing in flight"),
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_event_prints_only_what_its_deltas_did_not() {
        let mut out = TextOut::default();
        out.delta("Hel");
        out.delta("lo");
        assert_eq!(out.block, "Hello");
        out.text("Hello there");
        assert!(out.block.is_empty() && out.any);
        // A second block with no deltas opens with a blank line.
        out.text("Again");
        assert!(!out.at_line_start);
    }

    #[test]
    fn a_tool_call_is_summed_up_by_its_main_input() {
        assert_eq!(
            tool_summary(&json!({ "command": "ls -la\nmore" })).as_deref(),
            Some("ls -la")
        );
        assert_eq!(tool_summary(&json!({ "other": 1 })), None);
    }
}
