//! What otd's trace holds after real work (OT plan 01a2d21b): an RPC call over the socket, a chat
//! turn's job, a turn with a scripted agent, its git commands, and a turn the user stopped.

use std::path::Path;
use std::time::Duration;

use anyhow::Context as _;
use jsonrpsee::core::client::ClientT as _;
use jsonrpsee::core::params::BatchRequestBuilder;
use ot_api::domain::{Chat, CheckoutKind, NewCheckout, NewRepository, TurnStatus};
use ot_api::{ChatSent, OtApiServer as _};
use ot_service::{Config, Drivers, Listeners, ScriptedDriver, Service, serve};
use ot_trace::{Outcome, SpanRecord, TraceFile, read_spans};
use serde_json::{Value, json};
use tracing_subscriber::layer::SubscriberExt as _;

use crate::chat_prompt_length::params;

const PROMPT: &str = "marker-prompt-7f3a";
const FOLDER: &str = "marker-folder-9c1e";
const REPOSITORY: &str = "marker-repository-4b8d";

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let done = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .output()?;
    anyhow::ensure!(done.status.success(), "git {args:?} failed");
    Ok(())
}

/// The spans of `logs` once `found` holds for them: a span is written when it closes, which is a
/// moment after what it measured is seen to be done.
async fn spans_when(
    logs: &Path,
    found: impl Fn(&[SpanRecord]) -> bool,
) -> anyhow::Result<Vec<SpanRecord>> {
    for _ in 0..500 {
        let spans: Vec<SpanRecord> = read_spans(logs).collect();
        if found(&spans) {
            return Ok(spans);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    anyhow::bail!(
        "the spans never came: {:#?}",
        read_spans(logs).collect::<Vec<_>>()
    )
}

fn turns_of<'a>(spans: &'a [SpanRecord], chat: &Chat) -> Vec<&'a SpanRecord> {
    let id = chat.id.to_string();
    spans
        .iter()
        .filter(|span| span.name == "turn" && span.attributes.get("thread_id") == Some(&id))
        .collect()
}

/// Whether `ancestor` is above `span`.
fn is_under(spans: &[SpanRecord], span: &SpanRecord, ancestor: &SpanRecord) -> bool {
    let mut parent = span.parent_id.as_ref();
    while let Some(id) = parent {
        if *id == ancestor.span_id {
            return true;
        }
        parent = spans
            .iter()
            .find(|span| span.span_id == *id)
            .and_then(|span| span.parent_id.as_ref());
    }
    false
}

#[tokio::test]
async fn requests_jobs_turns_and_git_commands_leave_spans_without_content() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let logs = dir.path().join("logs");
    let work = dir.path().join(FOLDER);
    std::fs::create_dir_all(&logs)?;
    std::fs::create_dir_all(&work)?;
    git(&work, &["init", "-q", "-b", "main"])?;
    git(&work, &["commit", "-q", "--allow-empty", "-m", "start"])?;
    let to = logs.clone();
    tracing::subscriber::set_global_default(
        tracing_subscriber::registry().with(ot_trace::layer(move || TraceFile::new(&to))),
    )?;

    let config = Config {
        model_dir: dir.path().join("no-model"),
        run_scheduler: false,
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config)
        .await?
        .with_drivers(Drivers::default().with("scripted", ScriptedDriver::shared("scripted")));
    let repository = service
        .store()
        .register_repository(NewRepository {
            id: None,
            name: REPOSITORY.to_owned(),
            remote_url: None,
            default_branch: None,
        })
        .await?;
    let checkout = service
        .store()
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: work.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;

    // A request over the socket: one that answers, and one for a method that does not exist.
    let socket = dir.path().join("otd.sock");
    let serving = serve(
        service.clone(),
        Listeners {
            unix: Some(socket.clone()),
            ..Listeners::default()
        },
    )
    .await?;
    let client = ot_client::connect_unix(&socket).await?;
    let _: Value = client
        .request("chat.list", jsonrpsee::rpc_params![])
        .await?;
    let unknown: Result<Value, _> = client.request(PROMPT, jsonrpsee::rpc_params![]).await;
    assert!(unknown.is_err());
    // Each call of a batch is a call of its own.
    let mut batch = BatchRequestBuilder::new();
    batch.insert("agents.list", jsonrpsee::rpc_params![])?;
    batch.insert("chat.groups", jsonrpsee::rpc_params![])?;
    client.batch_request::<Value>(batch).await?;

    let (shutdown, stop) = tokio::sync::watch::channel(false);
    let worker = service.spawn_worker(stop).await?;
    let module = service.clone().into_rpc();
    let settings = json!({"targets": [checkout.id]});

    // A turn that runs to its end.
    let done: ChatSent = module
        .call(
            "chat.send",
            params(json!({"prompt": PROMPT, "driver": "scripted", "settings": settings}))?,
        )
        .await?;
    let spans = spans_when(&logs, |spans| {
        !turns_of(spans, &done.chat).is_empty() && spans.iter().any(|span| span.name == "job")
    })
    .await?;
    let turn = turns_of(&spans, &done.chat)[0];
    assert_eq!(turn.outcome, Outcome::Ok, "{turn:?}");
    assert_eq!(turn.attributes["driver"], "scripted");
    assert!(turn.attributes.contains_key("first_event_ms"), "{turn:?}");
    let job = spans
        .iter()
        .find(|span| Some(&span.span_id) == turn.parent_id.as_ref())
        .context("the turn has no job above it")?;
    assert_eq!(
        (
            job.name.as_str(),
            job.outcome,
            job.attributes["job.kind"].as_str()
        ),
        ("job", Outcome::Ok, "chat_turn")
    );
    let processes: Vec<_> = spans
        .iter()
        .filter(|span| span.name == "agent_process")
        .collect();
    assert!(
        processes
            .iter()
            .any(|span| is_under(&spans, span, turn) && span.outcome == Outcome::Ok),
        "{processes:?}"
    );
    let commands: Vec<_> = spans
        .iter()
        .filter(|span| span.name == "git" && is_under(&spans, span, turn))
        .collect();
    // The snapshots are taken on tasks of their own, which stay under the turn.
    assert!(
        commands.iter().any(|span| {
            span.outcome == Outcome::Ok && span.attributes["git.subcommand"] == "write-tree"
        }),
        "{commands:?}"
    );
    let calls: Vec<_> = spans.iter().filter(|span| span.name == "rpc").collect();
    assert!(
        calls.iter().any(|span| {
            span.outcome == Outcome::Ok
                && span.attributes.get("rpc.method").map(String::as_str) == Some("chat.list")
                && span.attributes["rpc.caller"] == "local"
        }),
        "{calls:?}"
    );
    for batched in ["agents.list", "chat.groups"] {
        assert!(
            calls
                .iter()
                .any(|span| span.attributes.get("rpc.method").map(String::as_str) == Some(batched)),
            "{calls:?}"
        );
    }
    assert!(
        calls.iter().any(|span| {
            span.outcome == Outcome::Error
                && span.error_code.as_deref() == Some("-32601")
                && !span.attributes.contains_key("rpc.method")
        }),
        "{calls:?}"
    );

    // A turn the user stops while its agent waits.
    let stopped: ChatSent = module
        .call(
            "chat.send",
            params(json!({"prompt": "scripted-ask", "driver": "scripted", "settings": settings}))?,
        )
        .await?;
    for _ in 0..500 {
        let status = service.store().get_chat_turn(stopped.turn.id).await?;
        if status.is_some_and(|turn| turn.status == TurnStatus::Running)
            && ot_agents::process::live_runs().len() == 1
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _: Value = module
        .call("chat.cancel", params(json!({"chatId": stopped.chat.id}))?)
        .await?;
    let spans = spans_when(&logs, |spans| !turns_of(spans, &stopped.chat).is_empty()).await?;
    let turn = turns_of(&spans, &stopped.chat)[0];
    assert_eq!(
        (turn.outcome, &turn.error_code),
        (Outcome::Cancelled, &None),
        "{turn:?}"
    );
    assert!(
        spans.iter().any(|span| {
            span.name == "agent_process"
                && span.outcome == Outcome::Cancelled
                && is_under(&spans, span, turn)
        }),
        "{spans:#?}"
    );

    shutdown.send_replace(true);
    worker.await?;
    serving.handle.stop()?;

    let text: String = std::fs::read_dir(&logs)?
        .flatten()
        .map(|entry| std::fs::read_to_string(entry.path()))
        .collect::<std::io::Result<_>>()?;
    for marker in [PROMPT, FOLDER, REPOSITORY] {
        assert!(!text.contains(marker), "{marker} is in the trace");
    }
    Ok(())
}
