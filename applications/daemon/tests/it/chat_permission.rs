//! A supervised chat turn that stops on a tool-permission prompt, through a real `otd` and the typed
//! client: the request arrives on `chat.subscribe`, `chat.permission.respond` answers it, and the
//! turn goes on. The agent is a stand-in `claude` that plays a recording from
//! `fixtures/replays/claude` and, at the recorded `control_request`, waits for the line the daemon
//! writes to its stdin and fails loudly unless it is the recorded answer.

use crate::common;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::Duration;

use crate::common::{Daemon, Timing};
use ot_agents::replay::Recording;
use ot_client::domain::{
    ChatAccess, ChatId, CheckoutId, CheckoutKind, NewCheckout, NewRepository, PermissionChoice,
    TurnStatus,
};
use ot_client::{ChatStreamEvent, ChatTurnEvents, Client, OtApiClient, Subscription, TurnSettings};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// The prompt both recordings were made with; the stand-in checks the daemon sends it.
const PROMPT: &str =
    "Run the shell command `echo hello > out.txt` with the Bash tool, then reply DONE.";

async fn checkout(client: &Client, path: &Path) -> anyhow::Result<CheckoutId> {
    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    Ok(client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: path.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?
        .id)
}

fn supervised(target: CheckoutId) -> Option<TurnSettings> {
    Some(TurnSettings {
        command_run_id: None,
        subject: None,
        model: Some("sonnet".to_owned()),
        effort: Some("low".to_owned()),
        access: Some(ChatAccess::Supervised),
        targets: Some(vec![target]),
        worktree: None,
        plan_id: None,
        browser: None,
        browser_profile_id: None,
        devices: None,
        goal: None,
    })
}

/// Start `otd` with a stand-in `claude` that plays the recording `scenario`: it logs its argv, reads
/// the user message, prints the recorded stdout up to and including the `control_request`, waits
/// for the answer, and prints the rest. A line that is not the recorded one is written to
/// `mismatch.log` and the stand-in exits with an error. The prompt of a turn that can be steered
/// carries a fresh `uuid`, which is left out of the comparison.
async fn start_replaying(dir: &Path, scenario: &str) -> anyhow::Result<Daemon> {
    let recording = Recording::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/replays/claude")
            .join(format!("{scenario}.ndjson")),
    )?;
    let ask = recording
        .stdout
        .iter()
        .position(|line| line.contains("\"type\":\"control_request\""))
        .ok_or_else(|| anyhow::anyhow!("{scenario} has no control_request"))?;
    anyhow::ensure!(
        recording.stdin.len() == 2,
        "{scenario}: want two stdin lines"
    );
    let lines = |lines: &[String]| lines.iter().map(|l| format!("{l}\n")).collect::<String>();
    std::fs::write(dir.join("before.out"), lines(&recording.stdout[..=ask]))?;
    std::fs::write(dir.join("after.out"), lines(&recording.stdout[ask + 1..]))?;
    std::fs::write(dir.join("stdin-1"), lines(&recording.stdin[..1]))?;
    std::fs::write(dir.join("stdin-2"), lines(&recording.stdin[1..]))?;

    let fake = dir.join("fake-claude");
    let d = dir.display();
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\n{probe}printf '%s\\n' \"$*\" >> '{d}/argv.log'\n\
             expect() {{\n  IFS= read -r line || {{ echo \"stdin closed before $1\" >> '{d}/mismatch.log'; exit 3; }}\n  \
             printf '%s\\n' \"$line\" | sed 's/,\"uuid\":\"[^\"]*\"}}$/}}/' | cmp -s - '{d}/'\"$1\" || {{ printf 'for %s got: %s\\n' \"$1\" \"$line\" >> '{d}/mismatch.log'; exit 3; }}\n}}\n\
             expect stdin-1\nIFS= read -r commands\ncase \"$commands\" in *initialize*) ;; *) exit 3;; esac\ncat '{d}/before.out'\nexpect stdin-2\ncat '{d}/after.out'\n",
            probe = common::FAKE_CLI_PROBE,
        ),
    )?;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))?;
    Daemon::start_with_env(dir, FAST, &[], &[("OT_CLAUDE_BIN", fake.as_path())]).await
}

async fn next_event(sub: &mut Subscription<ChatStreamEvent>) -> anyhow::Result<ChatStreamEvent> {
    Ok(tokio::time::timeout(common::PATIENCE, sub.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??)
}

/// The next stored event of `kind` on the stream, skipping everything else.
async fn next_of_kind(
    sub: &mut Subscription<ChatStreamEvent>,
    kind: &str,
) -> anyhow::Result<ot_client::domain::ChatEvent> {
    for _ in 0..500 {
        if let ChatStreamEvent::Event { event } = next_event(sub).await?
            && event.kind == kind
        {
            return Ok(event);
        }
    }
    anyhow::bail!("no {kind} event arrived")
}

async fn settled_last_turn(
    client: &Client,
    chat: ChatId,
    secs: u64,
) -> anyhow::Result<ChatTurnEvents> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let mut turns = client.chat_turns(chat, None, None).await?.turns;
        if let Some(last) = turns.pop()
            && last.turn.status.is_settled()
        {
            return Ok(last);
        }
        if tokio::time::Instant::now() > deadline {
            anyhow::bail!("the turn did not settle in time");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn kinds(turn: &ChatTurnEvents) -> Vec<&str> {
    turn.events.iter().map(|e| e.kind.as_str()).collect()
}

fn position(turn: &ChatTurnEvents, kind: &str) -> anyhow::Result<usize> {
    kinds(turn)
        .iter()
        .position(|k| *k == kind)
        .ok_or_else(|| anyhow::anyhow!("no {kind} in {:?}", kinds(turn)))
}

/// Send the recorded prompt to a new supervised chat, answer its one permission prompt with
/// `choice`, and return the settled turn.
async fn run(
    scenario: &str,
    choice: PermissionChoice,
    message: Option<&str>,
) -> anyhow::Result<(tempfile::TempDir, ChatTurnEvents)> {
    let dir = tempfile::tempdir()?;
    let work = dir.path().join("work");
    std::fs::create_dir(&work)?;
    let otd = start_replaying(dir.path(), scenario).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, &work).await?;

    let sent = client
        .chat_send(None, PROMPT.to_owned(), None, supervised(target), None)
        .await?;
    let chat = sent.chat.id;
    let mut sub = client.chat_subscribe(chat, Some(0)).await?;

    let asked = next_of_kind(&mut sub, "permissionRequested").await?;
    assert_eq!(asked.payload["tool"], "Bash");
    assert_eq!(asked.payload["input"]["command"], "echo hello > out.txt");
    let request_id = asked.payload["requestId"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no requestId"))?
        .to_owned();
    let turn_id = asked
        .turn_id
        .ok_or_else(|| anyhow::anyhow!("the request names no turn"))?;
    // The turn waits on the user: it is still running.
    assert_eq!(
        client
            .chat_turns(chat, None, None)
            .await?
            .turns
            .last()
            .map(|t| t.turn.status),
        Some(TurnStatus::Running)
    );

    client
        .chat_permission_respond(
            chat,
            turn_id,
            request_id.clone(),
            choice,
            message.map(str::to_owned),
            None,
        )
        .await?;
    let resolved = next_of_kind(&mut sub, "permissionResolved").await?;
    assert_eq!(resolved.payload["requestId"], request_id.as_str());
    assert_eq!(resolved.payload["by"], "user");
    assert_eq!(
        resolved.payload["decision"]["behavior"],
        match choice {
            PermissionChoice::Allow
            | PermissionChoice::AlwaysAllow
            | PermissionChoice::AllowOnAutomation
            | PermissionChoice::AlwaysAllowInRepository => "allow",
            PermissionChoice::Deny => "deny",
        }
    );

    let turn = settled_last_turn(&client, chat, 20).await?;
    assert_eq!(
        turn.turn.status,
        TurnStatus::Completed,
        "{:?}; stand-in complaints: {:?}",
        turn.turn.outcome,
        std::fs::read_to_string(dir.path().join("mismatch.log")).ok()
    );
    assert!(!dir.path().join("mismatch.log").exists());

    // The turn ran with the prompting flags the recordings were made with.
    let argv = std::fs::read_to_string(dir.path().join("argv.log"))?;
    let run_argv = argv
        .lines()
        .find(|l| l.contains("--permission-prompt-tool"))
        .ok_or_else(|| anyhow::anyhow!("no prompting run in {argv}"))?;
    for flag in [
        "--permission-mode manual",
        "--input-format stream-json",
        "--permission-prompts host",
        "--permission-prompt-tool stdio",
    ] {
        assert!(run_argv.contains(flag), "{flag} missing from {run_argv}");
    }

    // Stored in order: the request, its answer, the tool's result, then the closing text.
    let (asked, resolved, result) = (
        position(&turn, "permissionRequested")?,
        position(&turn, "permissionResolved")?,
        position(&turn, "toolResult")?,
    );
    assert!(asked < resolved && resolved < result, "{:?}", kinds(&turn));
    Ok((dir, turn))
}

fn tool_result(turn: &ChatTurnEvents) -> anyhow::Result<&serde_json::Value> {
    Ok(&turn.events[position(turn, "toolResult")?].payload)
}

fn text_of(turn: &ChatTurnEvents) -> String {
    turn.events
        .iter()
        .filter(|e| e.kind == "text")
        .filter_map(|e| e.payload.get("text").and_then(|t| t.as_str()))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn an_allowed_permission_prompt_runs_the_tool_and_completes_the_turn() -> anyhow::Result<()> {
    let (_dir, turn) = run("permission-prompt-allow", PermissionChoice::Allow, None).await?;
    let result = tool_result(&turn)?;
    assert_eq!(result["isError"], false, "{result}");
    assert!(text_of(&turn).contains("DONE"), "{}", text_of(&turn));
    Ok(())
}

#[tokio::test]
async fn a_denied_permission_prompt_fails_the_tool_and_still_completes_the_turn()
-> anyhow::Result<()> {
    let (_dir, turn) = run(
        "permission-prompt-deny",
        PermissionChoice::Deny,
        Some("The user denied this tool call."),
    )
    .await?;
    let result = tool_result(&turn)?;
    assert_eq!(result["isError"], true, "{result}");
    assert!(
        result["output"]
            .to_string()
            .contains("The user denied this tool call."),
        "{result}"
    );
    Ok(())
}

/// The real-agent permission check: the installed `claude` (`sonnet`, low effort) is asked to
/// write a file with Bash in a supervised chat, the test answers every prompt with allow through
/// `chat.permission.respond`, and the file must exist when the turn completes. Costs real usage, so
/// never part of the gate:
/// `cargo nextest run -p otd --run-ignored only --no-capture -E 'test(/^chat_permission::/)'`.
#[tokio::test]
#[ignore = "runs the real claude CLI (costs usage); run it by hand"]
async fn a_real_claude_asks_before_a_bash_write_and_runs_it_once_allowed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = dir.path().join("work");
    std::fs::create_dir(&work)?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, &work).await?;

    let sent = client
        .chat_send(None, PROMPT.to_owned(), None, supervised(target), None)
        .await?;
    let chat = sent.chat.id;
    let mut sub = client.chat_subscribe(chat, Some(0)).await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    let mut answered = Vec::new();
    let turn = loop {
        if let Ok(Some(item)) = tokio::time::timeout(Duration::from_millis(250), sub.next()).await
            && let ChatStreamEvent::Event { event } = item?
            && event.kind == "permissionRequested"
        {
            let request_id = event.payload["requestId"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let turn_id = event.turn_id.ok_or_else(|| anyhow::anyhow!("no turn"))?;
            eprintln!(
                "permission asked: {} {}",
                event.payload["tool"], event.payload["input"]
            );
            client
                .chat_permission_respond(
                    chat,
                    turn_id,
                    request_id.clone(),
                    PermissionChoice::Allow,
                    None,
                    None,
                )
                .await?;
            answered.push(request_id);
        }
        let mut turns = client.chat_turns(chat, None, None).await?.turns;
        if let Some(last) = turns.pop()
            && last.turn.status.is_settled()
        {
            break last;
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the turn did not settle in time"
        );
    };
    assert_eq!(
        turn.turn.status,
        TurnStatus::Completed,
        "{:?}",
        turn.turn.outcome
    );
    assert!(!answered.is_empty(), "claude never asked for permission");
    assert_eq!(
        std::fs::read_to_string(work.join("out.txt"))?.trim(),
        "hello"
    );
    Ok(())
}
