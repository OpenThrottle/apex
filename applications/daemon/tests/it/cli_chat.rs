//! `ot chat create|send|show|cancel`: the real `ot` binary against a real `otd`, whose agent CLI
//! is a stand-in that replays a recorded Claude turn, checking output and exit codes.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use crate::common::{self, Daemon, Timing};
use anyhow::Context as _;
use ot_client::OtApiClient;
use ot_client::domain::{ChatId, CheckoutKind, NewCheckout, NewRepository, TurnStatus};
use serde_json::Value;

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// The recorded stdout of a Claude replay, as the CLI printed it.
fn recorded_stdout(name: &str) -> anyhow::Result<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/replays/claude")
        .join(format!("{name}.ndjson"));
    let mut out = String::new();
    for line in std::fs::read_to_string(path)?.lines() {
        let frame: Value = serde_json::from_str(line)?;
        if frame["channel"] == "stdout"
            && let Some(data) = frame["data"].as_str()
        {
            out.push_str(data.trim_end());
            out.push('\n');
        }
    }
    Ok(out)
}

/// A stand-in Claude CLI: a prompt holding `linger` runs until killed, one holding `crash` fails,
/// and any other replays the recorded `simple-turn`, whose reply is `pong`.
fn fake_claude(dir: &Path) -> anyhow::Result<PathBuf> {
    let reply = dir.join("simple-turn.out");
    std::fs::write(&reply, recorded_stdout("simple-turn")?)?;
    let path = dir.join("fake-claude");
    std::fs::write(
        &path,
        format!(
            "#!/bin/sh\n{probe}read -r line\ncase \"$line $*\" in *linger*) exec sleep 60;; \
             *crash*) echo 'boom' >&2; exit 1;; esac\ncat '{reply}'\n",
            probe = common::FAKE_CLI_PROBE,
            reply = reply.display(),
        ),
    )?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

/// A folder registered as a repository's primary checkout.
async fn registered(otd: &Daemon, parent: &Path) -> anyhow::Result<(PathBuf, String)> {
    let dir = std::fs::canonicalize(parent)?.join("work");
    std::fs::create_dir_all(&dir)?;
    let client = otd.unix().await?;
    let repo = client
        .repository_register(NewRepository {
            name: "work".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    client
        .checkout_register(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: dir.to_string_lossy().into_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok((dir, repo.id.to_string()))
}

async fn ot(otd: &Daemon, cwd: &Path, args: &[&str]) -> anyhow::Result<Output> {
    Ok(tokio::process::Command::new(common::bins::ot()?)
        .arg("chat")
        .args(args)
        .arg("--socket")
        .arg(&otd.socket)
        .current_dir(cwd)
        .env_remove("OTD_SOCKET")
        .env_remove("OTD_DB")
        .stdin(std::process::Stdio::null())
        .output()
        .await?)
}

fn code(output: &Output) -> Option<i32> {
    output.status.code()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn json(output: &Output) -> anyhow::Result<Value> {
    serde_json::from_slice(&output.stdout).with_context(|| {
        format!(
            "not JSON: {}{}",
            stdout(output),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[tokio::test]
async fn create_send_show_and_cancel_with_their_exit_codes() -> anyhow::Result<()> {
    common::bins::ot()?;
    let dir = tempfile::tempdir()?;
    let agent = fake_claude(dir.path())?;
    let otd = Daemon::start_with_env(dir.path(), FAST, &[], &[("OT_CLAUDE_BIN", &agent)]).await?;
    let (work, repository) = registered(&otd, dir.path()).await?;

    // Create in the checkout holding the current folder, and by repository id.
    let created = ot(&otd, &work, &["create", "--title", "CLI chat"]).await?;
    assert_eq!(code(&created), Some(0), "{created:?}");
    let chat = stdout(&created).trim().to_owned();
    let chat_id: ChatId = chat.parse().context("create prints the chat id")?;
    let by_repo = ot(
        &otd,
        dir.path(),
        &["create", "--repository", &repository, "--json"],
    )
    .await?;
    assert_eq!(code(&by_repo), Some(0), "{by_repo:?}");
    assert_eq!(json(&by_repo)?["driver"], "claude");
    // Outside any registered checkout, create says how to fix it.
    let elsewhere = ot(&otd, dir.path(), &["create"]).await?;
    assert_eq!(code(&elsewhere), Some(1));
    assert!(String::from_utf8_lossy(&elsewhere.stderr).contains("ot repo add"));

    // Send streams the reply and exits 0 once the turn completes.
    let sent = ot(&otd, &work, &["send", &chat, "Reply with exactly: pong"]).await?;
    assert_eq!(code(&sent), Some(0), "{sent:?}");
    assert_eq!(stdout(&sent).trim(), "pong", "{sent:?}");

    // --json prints the raw stream, one message per line, ending on the settled turn.
    let raw = ot(&otd, &work, &["send", &chat, "Once more", "--json"]).await?;
    assert_eq!(code(&raw), Some(0), "{raw:?}");
    let lines: Vec<Value> = stdout(&raw)
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert!(lines.iter().any(|m| m["type"] == "delta"), "{lines:?}");
    let last = lines.last().context("no messages")?;
    assert_eq!(last["event"]["kind"], "turnUpdated");
    assert_eq!(last["event"]["payload"]["turn"]["status"], "COMPLETED");

    // An error turn exits 1 and says how it ended on stderr.
    let failed = ot(&otd, &work, &["send", &chat, "crash now"]).await?;
    assert_eq!(code(&failed), Some(1), "{failed:?}");
    assert!(String::from_utf8_lossy(&failed.stderr).starts_with("FAILED"));

    // Show prints the transcript; --json the chat and every turn with its events.
    let shown = ot(&otd, &work, &["show", &chat]).await?;
    assert_eq!(code(&shown), Some(0), "{shown:?}");
    let text = stdout(&shown);
    assert!(text.starts_with("CLI chat\n"), "{text}");
    assert!(text.contains("## Turn 1 [COMPLETED]\n\n> Reply with exactly: pong\n\npong\n"));
    assert!(text.contains("## Turn 3 [FAILED]"), "{text}");
    let shown = json(&ot(&otd, &work, &["show", &chat, "--json"]).await?)?;
    assert_eq!(shown["chat"]["chat"]["id"], chat.as_str());
    assert_eq!(shown["turns"].as_array().map(Vec::len), Some(3));

    // Cancel a turn in flight: send without waiting, then cancel it.
    let lingering = ot(&otd, &work, &["send", &chat, "linger a while", "--no-wait"]).await?;
    assert_eq!(code(&lingering), Some(0), "{lingering:?}");
    let turn = stdout(&lingering).trim().to_owned();
    let client = otd.unix().await?;
    let deadline = tokio::time::Instant::now() + common::PATIENCE;
    while client
        .chat_turns(chat_id, None, None)
        .await?
        .turns
        .last()
        .is_none_or(|t| t.turn.status != TurnStatus::Running)
    {
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "the turn never ran");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let cancelled = ot(&otd, &work, &["cancel", &chat, "--json"]).await?;
    assert_eq!(code(&cancelled), Some(0), "{cancelled:?}");
    assert_eq!(json(&cancelled)?["id"], turn.as_str());
    while client
        .chat_turns(chat_id, None, None)
        .await?
        .turns
        .last()
        .is_none_or(|t| t.turn.status != TurnStatus::Cancelled)
    {
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "never cancelled");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let idle = ot(&otd, &work, &["cancel", &chat]).await?;
    assert_eq!(code(&idle), Some(0));
    assert_eq!(stdout(&idle).trim(), "nothing in flight");

    // Usage errors are clap's: exit 2; a chat that does not exist is exit 1.
    assert_eq!(code(&ot(&otd, &work, &["show"]).await?), Some(2));
    let missing = ot(
        &otd,
        &work,
        &["show", "00000000-0000-4000-8000-000000000000"],
    )
    .await?;
    assert_eq!(code(&missing), Some(1));
    Ok(())
}

#[tokio::test]
async fn a_send_that_times_out_exits_4() -> anyhow::Result<()> {
    common::bins::ot()?;
    let dir = tempfile::tempdir()?;
    let agent = fake_claude(dir.path())?;
    let otd = Daemon::start_with_env(dir.path(), FAST, &[], &[("OT_CLAUDE_BIN", &agent)]).await?;
    let (work, _) = registered(&otd, dir.path()).await?;
    let chat = stdout(&ot(&otd, &work, &["create"]).await?)
        .trim()
        .to_owned();
    let sent = ot(
        &otd,
        &work,
        &["send", &chat, "linger here", "--timeout", "2"],
    )
    .await?;
    assert_eq!(code(&sent), Some(4), "{sent:?}");
    assert!(String::from_utf8_lossy(&sent.stderr).starts_with("TIMED OUT"));
    otd.unix().await?.chat_cancel(chat.parse()?).await?;
    Ok(())
}
