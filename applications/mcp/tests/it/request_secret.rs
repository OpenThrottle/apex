//! `request_secret` end to end (plan 01a2c5bb): a real `otd` runs a turn of a stand-in `claude`, whose
//! environment the real `ot-mcp` is started with, and a client answers. The value is then looked for
//! in everything that was written, logged at trace level or returned.

use std::collections::BTreeSet;
use std::io::Write;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use ot_client::domain::{ChatTurnId, CheckoutKind, NewCheckout, NewRepository};
use ot_client::{OtApiClient, SecretAnswer, TurnSettings, connect_unix};
use rmcp::ServiceExt;
use rmcp::transport::TokioChildProcess;
use serde_json::json;

use crate::session::{Daemon, Session, command};

const VALUE: &str = "hunter2-hunter2-hunter2";

/// A stand-in `claude` that writes its OpenThrottle variables to `env` and works until `done` exists.
const AGENT: &str = "#!/bin/sh
case \"$1\" in --version) echo '0.0.0 (fake)'; exit 0;; auth) exit 1;; esac
env | grep '^OT_' > \"$OT_TEST_DIR/env.part\"
mv \"$OT_TEST_DIR/env.part\" \"$OT_TEST_DIR/env\"
while [ ! -e \"$OT_TEST_DIR/done\" ]; do sleep 0.1; done
";

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut log = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        log.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn has_value(bytes: &[u8]) -> bool {
    bytes.windows(VALUE.len()).any(|w| w == VALUE.as_bytes())
}

/// Every file under `dir` with the value in it.
fn holding_the_value(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let (mut found, mut folders) = (Vec::new(), vec![dir.canonicalize()?]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.is_file() && has_value(&std::fs::read(&path)?) {
                found.push(path);
            }
        }
    }
    Ok(found)
}

async fn until_there(path: &Path) -> anyhow::Result<()> {
    let started = Instant::now();
    while !path.exists() {
        ensure!(started.elapsed() < Duration::from_secs(60), "no {path:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

#[tokio::test]
async fn the_agent_gets_a_file_and_the_value_is_logged_and_kept_nowhere_else() -> anyhow::Result<()>
{
    // What this process's own client logs, as the app's would.
    let client_log = Log::default();
    let writer = client_log.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .try_init()
        .map_err(|err| anyhow::anyhow!("{err}"))?;

    let dir = tempfile::tempdir()?;
    let agent = dir.path().join("fake-claude");
    std::fs::write(&agent, AGENT)?;
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755))?;
    let otd_log = std::fs::File::create(dir.path().join("otd.trace"))?;
    // The agent's environment is built from a list, so the folder is written into the script.
    let script = AGENT.replace("$OT_TEST_DIR", &dir.path().to_string_lossy());
    std::fs::write(&agent, script)?;
    let daemon = Daemon::start_with(dir.path(), |otd| {
        otd.env("OT_CLAUDE_BIN", &agent)
            .env("RUST_LOG", "trace")
            .stderr(otd_log)
            .arg("--mcp-bin")
            .arg(env!("CARGO_BIN_EXE_ot-mcp"));
    })
    .await?;
    let user = connect_unix(&daemon.socket).await?;
    let work = dir.path().join("work");
    std::fs::create_dir(&work)?;
    let repository = user
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = user
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: work.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let settings = TurnSettings {
        targets: Some(vec![checkout.id]),
        ..TurnSettings::default()
    };
    let sent = user
        .chat_send(None, "go".to_owned(), None, Some(settings), None)
        .await?;
    let chat = sent.chat.id;
    until_there(&dir.path().join("env")).await?;
    let env = std::fs::read_to_string(dir.path().join("env"))?;
    let env: Vec<(&str, &str)> = env.lines().filter_map(|l| l.split_once('=')).collect();
    let var = |name: &str| env.iter().find(|(key, _)| *key == name).map(|(_, v)| *v);
    ensure!(var("OT_TURN_GRANT").is_some(), "no grant in {env:?}");
    let turn: ChatTurnId = var("OT_CHAT_TURN_ID").context("no turn")?.parse()?;

    let mcp_log = std::fs::File::create(dir.path().join("mcp.trace"))?;
    let mut mcp = command(&daemon.socket, dir.path());
    mcp.envs(env.iter().copied()).env("RUST_LOG", "trace");
    let (transport, _) = TokioChildProcess::builder(mcp).stderr(mcp_log).spawn()?;
    let running = ().serve(transport).await?;
    let mut s = Session {
        peer: running.peer().clone(),
        called: BTreeSet::new(),
    };

    let ask = json!({"name": "API_KEY", "reason": "to call the API"});
    let (asked, answered) = tokio::join!(s.ok("request_secret", ask), async {
        let started = Instant::now();
        let id = loop {
            let turns = user.chat_turns(chat, None, None).await?.turns;
            let open = turns.last().and_then(ot_client::pending_input);
            if let Some(open) = open {
                break open.request_id;
            }
            ensure!(started.elapsed() < Duration::from_secs(60), "not asked");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let value = VALUE.to_owned();
        user.chat_secrets_answer(chat, turn, id.clone(), SecretAnswer::Save { value })
            .await?;
        anyhow::Ok(id)
    });
    let (asked, id) = (asked?, answered?);
    assert_eq!(asked["status"], "file", "{asked}");
    let path = PathBuf::from(asked["path"].as_str().context("no path")?);
    assert_eq!(std::fs::read_to_string(&path)?, VALUE);
    // Asked about again, it is still the answer.
    let again = json!({"name": "API_KEY", "reason": "to call the API", "requestId": id});
    let again = s.ok("request_secret", again).await?;
    assert_eq!(again, asked);

    let turns = user.chat_turns(chat, None, None).await?;
    let said = format!("{asked}{}", serde_json::to_string(&turns)?);
    assert!(!has_value(said.as_bytes()), "{said}");
    assert_eq!(holding_the_value(dir.path())?, [path]);
    let logged = {
        let log = client_log.0.lock().unwrap_or_else(PoisonError::into_inner);
        log.clone()
    };
    assert!(
        String::from_utf8_lossy(&logged).contains("chat.secrets.answer"),
        "the client logs its requests at trace level"
    );
    assert!(!has_value(&logged));

    std::fs::write(dir.path().join("done"), "")?;
    running.cancel().await?;
    Ok(())
}

/// A loop run's `ot-mcp` has no grant.
#[tokio::test]
async fn a_loop_run_is_refused_with_the_secrets_name() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let daemon = Daemon::start(dir.path()).await?;
    let mcp = command(&daemon.socket, dir.path());
    let running = ().serve(TokioChildProcess::new(mcp)?).await?;
    let mut s = Session {
        peer: running.peer().clone(),
        called: BTreeSet::new(),
    };
    let started = Instant::now();
    let why = s
        .err(
            "request_secret",
            json!({"name": "API_KEY", "reason": "to call the API"}),
        )
        .await?;
    assert!(why.contains("API_KEY") && why.contains("report"), "{why}");
    assert!(started.elapsed() < Duration::from_secs(10), "at once");
    running.cancel().await?;
    Ok(())
}
