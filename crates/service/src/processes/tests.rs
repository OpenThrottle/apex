//! What is listed with a real agent run, terminal and child, and who may stop them.

use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::Context as _;
use jsonrpsee::core::params::ObjectParams;
use ot_api::domain::{
    CheckoutKind, DeviceId, DevicePreset, NewCheckout, NewProjectAction, NewRepository, TurnStatus,
};
use ot_api::{ChatSent, ChildProcess, OtApiServer as _, ProcessList, ProcessOwner, TerminalStatus};
use serde_json::{Value, json};

use crate::{Caller, Config, Drivers, ScriptedDriver, Service, stop_worker};

const ARGUMENT: &str = "marker-argument-5d2a";

fn params(value: Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

async fn list(methods: &jsonrpsee::Methods) -> anyhow::Result<Vec<ChildProcess>> {
    let list: ProcessList = methods
        .call("diagnostics.processes", params(json!({}))?)
        .await?;
    Ok(list.processes)
}

async fn stop(methods: &jsonrpsee::Methods, pid: u32, started_at_ms: u64) -> anyhow::Result<()> {
    let _: Value = methods
        .call(
            "diagnostics.stopProcess",
            params(json!({"pid": pid, "startedAtMs": started_at_ms}))?,
        )
        .await?;
    Ok(())
}

#[tokio::test]
async fn agents_terminals_and_plain_children_are_listed_and_stopped() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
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
            name: "repo".to_owned(),
            remote_url: None,
            default_branch: None,
        })
        .await?;
    let checkout = service
        .store()
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: dir.path().display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let action = service
        .actions_create(NewProjectAction {
            repository_id: repository.id,
            name: "Dev server".to_owned(),
            command: format!("sleep 60; echo {ARGUMENT}"),
            shortcut: None,
            run_on_settle: false,
            stop_on_settle: false,
            preview_url: None,
            open_preview: false,
        })
        .await?;

    let (shutdown, shutting) = tokio::sync::watch::channel(false);
    let worker = service.spawn_worker(shutting).await?;
    let local = service.methods_for(Caller::Local)?;

    let terminal = service.actions_run(action.id, checkout.id, None).await?;
    let settings = json!({});
    let sent: ChatSent = local
        .call(
            "chat.send",
            params(json!({"prompt": "scripted-ask", "driver": "scripted", "settings": settings}))?,
        )
        .await?;
    for _ in 0..500 {
        let turn = service.store().get_chat_turn(sent.turn.id).await?;
        if turn.is_some_and(|turn| turn.status == TurnStatus::Running)
            && ot_agents::process::live_runs().len() == 1
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // A child with nothing under it, which stopping it would leave behind.
    let followed = dir.path().join(ARGUMENT);
    std::fs::write(&followed, "")?;
    let mut plain = Command::new("/usr/bin/tail")
        .arg("-f")
        .arg(&followed)
        .stdout(Stdio::null())
        .spawn()?;

    let listed = list(&local).await?;
    let of = |owner: ProcessOwner| {
        listed
            .iter()
            .find(|p| p.owner == owner)
            .with_context(|| format!("no {owner:?} in {listed:#?}"))
    };
    let agent = of(ProcessOwner::Agent)?;
    assert!(agent.title.is_some(), "{agent:?}");
    let acting = of(ProcessOwner::Action)?;
    assert_eq!(acting.title.as_deref(), Some("Dev server"));
    let other = listed
        .iter()
        .find(|p| p.pid == plain.id())
        .context("the plain child is not listed")?;
    assert_eq!((other.owner, &other.title), (ProcessOwner::Other, &None));
    for process in [agent, acting, other] {
        assert!(process.memory_bytes > 0, "{process:?}");
        assert!(process.cpu_percent >= 0.0, "{process:?}");
    }
    assert!(!format!("{listed:?}").contains(ARGUMENT), "{listed:#?}");

    // A start time that is not this process's, and processes that are not under this one.
    assert!(
        stop(&local, other.pid, other.started_at_ms + 1000)
            .await
            .is_err()
    );
    let parent = std::os::unix::process::parent_id();
    for pid in [1, parent, std::process::id()] {
        let started = ot_host::process_started_at(pid).map_or(0, |at| at.0);
        assert!(
            stop(&local, pid, u64::try_from(started)?).await.is_err(),
            "{pid}"
        );
    }
    assert!(plain.try_wait()?.is_none(), "a refused stop sent a signal");

    // Only a local client stops one: not a paired device, whatever its scopes, and not an agent.
    let device = service.methods_for_device(DeviceId::new_v7(), DevicePreset::Full.scopes());
    assert!(!list(&device).await?.is_empty());
    let agent_methods = service.methods_for(Caller::LEGACY_AGENT)?;
    let refused = stop(&device, other.pid, other.started_at_ms).await;
    assert!(refused.is_err_and(|e| e.to_string().contains("local client")));
    assert!(
        stop(&agent_methods, other.pid, other.started_at_ms)
            .await
            .is_err()
    );
    assert!(list(&agent_methods).await.is_err());
    assert!(plain.try_wait()?.is_none(), "a refused stop sent a signal");

    stop(&local, other.pid, other.started_at_ms).await?;
    assert!(!plain.wait()?.success());

    stop(&local, acting.pid, acting.started_at_ms).await?;
    let mut exited = false;
    for _ in 0..500 {
        let terminals = service.terminals_list().await?;
        exited = terminals
            .iter()
            .any(|t| t.id == terminal.id && matches!(t.status, TerminalStatus::Exited { .. }));
        if exited {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(exited, "the terminal did not exit");

    stop(&local, agent.pid, agent.started_at_ms).await?;
    let mut status = None;
    for _ in 0..500 {
        status = service
            .store()
            .get_chat_turn(sent.turn.id)
            .await?
            .map(|turn| turn.status);
        if status == Some(TurnStatus::Cancelled) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(status, Some(TurnStatus::Cancelled));

    shutdown.send_replace(true);
    stop_worker(worker).await?;
    service.stop_terminals().await;
    Ok(())
}
