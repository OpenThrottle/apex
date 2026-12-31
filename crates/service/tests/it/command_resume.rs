//! Command runs that run again (plan 735b50a9, C7 and C14): after a restart, resumed or started
//! over by hand, and an update that waits for them. A crash that leaves processes behind is in
//! `ot`'s tests, which kill a real `otd`.

use std::time::Duration;

use ot_api::domain::{AutomationRun, AutomationRunStatus as Status, UnixMillis};
use ot_api::version::InstallMethod;
use ot_api::{AutomationRunStarted, UpdateState, UpdateStatus};
use ot_service::Clock as _;
use serde_json::{Value, json};

use crate::scheduler::{Rig, every_five_minutes};
use crate::updates::{feed, updates_config};

const MINUTE: i64 = 60_000;
/// Says it started, then waits until it may end.
const WAITS: &str = "echo started | tee -a starts; until [ -e go ]; do sleep 0.02; done";

fn command(rig: &Rig, line: &str) -> Value {
    json!({
        "name": "Build",
        "action": {"kind": "command", "command": line},
        "workspace": {
            "kind": "checkout", "repositoryId": rig.repository, "checkoutId": rig.checkout,
        },
        "spec": every_five_minutes(),
        "timezone": "UTC",
    })
}

async fn run_now(rig: &Rig, draft: Value) -> anyhow::Result<AutomationRun> {
    let id = rig.create(draft).await?.automation.id;
    let started: AutomationRunStarted = rig.call("automation.runNow", json!({"id": id})).await?;
    Ok(started.run)
}

async fn again(rig: &Rig, method: &str, run: &AutomationRun) -> anyhow::Result<AutomationRun> {
    rig.call(&format!("automation.{method}"), json!({"runId": run.id}))
        .await
}

async fn refused(rig: &Rig, method: &str, run: &AutomationRun) -> String {
    match again(rig, method, run).await {
        Ok(run) => panic!("{method} was not refused: {run:?}"),
        Err(err) => err.to_string(),
    }
}

/// Wait until the command has said `n` times that it started.
async fn starts(rig: &Rig, n: usize) -> anyhow::Result<()> {
    for _ in 0..3000 {
        let said = std::fs::read_to_string(rig.base().join("work/starts")).unwrap_or_default();
        if said.lines().count() >= n {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    anyhow::bail!("it never started {n} times")
}

async fn tick(rig: &Rig) -> anyhow::Result<()> {
    rig.tick_at(rig.clock.now()).await?;
    Ok(())
}

/// As `ot ask` leaves the run.
async fn ask(rig: &Rig, run: &AutomationRun) -> anyhow::Result<()> {
    let pool = ot_store::open_pool(&rig.base().join("otd.db")).await?;
    sqlx::query("UPDATE automation_runs SET status = 'WAITING', waiting_since = ?2 WHERE id = ?1")
        .bind(run.id.to_string())
        .bind(rig.clock.now().0)
        .execute(&pool)
        .await?;
    Ok(())
}

fn resumes(run: &AutomationRun) -> Option<u32> {
    run.command.as_ref().map(|command| command.resume_count)
}

#[tokio::test]
async fn an_interrupted_run_is_resumed_with_its_steps_or_started_over_without() -> anyhow::Result<()>
{
    let mut rig = Rig::start("success").await?;
    let mut draft = command(&rig, &format!("{WAITS}; cat \"$OT_EVENT_FILE\"; exit 4"));
    draft["timeoutMinutes"] = json!(1);
    let run = run_now(&rig, draft).await?;
    starts(&rig, 1).await?;
    let store = rig.service.store().clone();
    let now = rig.clock.now();
    store
        .save_command_step(run.id, "one", "make", b"made", false, now)
        .await?;
    let open = refused(&rig, "resumeRun", &run).await;
    assert!(open.contains("RUNNING"), "{open}");

    rig.restart().await?;
    tick(&rig).await?;
    let ended = rig.wait_for(&run, Status::Interrupted).await?;
    let outcome = ended.outcome.unwrap_or_default();
    assert_eq!(outcome, "interrupted: otd stopped while it ran");

    // Its minute starts again, long after the first one was over.
    rig.clock.set(UnixMillis(now.0 + 10 * MINUTE));
    again(&rig, "resumeRun", &run).await?;
    starts(&rig, 2).await?;
    let report = rig.service.scheduler_tick(rig.clock.now()).await?;
    assert!(report.timed_out.is_empty());
    std::fs::write(rig.base().join("work/go"), "")?;
    let failed = rig.wait_for(&run, Status::Failed).await?;
    assert_eq!(failed.outcome.as_deref(), Some("exited with code 4"));
    assert_eq!(failed.checkout_path, run.checkout_path);
    let log_path = failed.command.clone().and_then(|c| c.log_path);
    let log = std::fs::read_to_string(log_path.expect("a log"))?;
    assert_eq!(log.matches("started\n").count(), 2, "{log}");
    let store = rig.service.store();
    assert!(store.get_command_step(run.id, "one").await?.is_some());

    let over = again(&rig, "startRunOver", &run).await?;
    assert_ne!(over.id, run.id);
    let over = rig.wait_for(&over, Status::Failed).await?;
    assert_eq!(
        (over.trigger, over.scheduled_for, over.checkout_path),
        (run.trigger, run.scheduled_for, run.checkout_path)
    );
    assert!(store.get_command_step(over.id, "one").await?.is_none());
    let event = |run: &AutomationRun| -> anyhow::Result<Value> {
        let file = rig.base().join(format!("command-events/{}.json", run.id));
        Ok(serde_json::from_slice(&std::fs::read(file)?)?)
    };
    let mut same = event(&failed)?;
    same["runId"] = json!(over.id);
    let new = rig.service.store().get_automation_run(over.id).await?;
    assert_eq!(event(&new.expect("the run"))?, same);
    Ok(())
}

#[tokio::test]
async fn running_again_is_refused_with_a_reason() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let done = run_now(&rig, command(&rig, "true")).await?;
    let done = rig.wait_for(&done, Status::Completed).await?;
    let mut fails = command(&rig, "false");
    fails["name"] = json!("Fails");
    let run = run_now(&rig, fails).await?;
    let run = rig.wait_for(&run, Status::Failed).await?;
    for method in ["resumeRun", "startRunOver"] {
        let why = refused(&rig, method, &done).await;
        assert!(why.contains("COMPLETED"), "{why}");
    }

    let pool = ot_store::open_pool(&rig.base().join("otd.db")).await?;
    sqlx::query("UPDATE automation_runs SET changed_step = 'deploy' WHERE id = ?1")
        .bind(run.id.to_string())
        .execute(&pool)
        .await?;
    let why = refused(&rig, "resumeRun", &run).await;
    assert!(
        why.contains("deploy") && why.contains("started over"),
        "{why}"
    );
    let over = again(&rig, "startRunOver", &run).await?;
    let over = rig.wait_for(&over, Status::Failed).await?;

    std::fs::rename(rig.base().join("work"), rig.base().join("moved"))?;
    for method in ["resumeRun", "startRunOver"] {
        let why = refused(&rig, method, &over).await;
        assert!(why.contains("no longer exists"), "{why}");
    }
    Ok(())
}

#[tokio::test]
async fn a_restart_while_only_waiting_on_a_question_uses_up_no_resume() -> anyhow::Result<()> {
    let mut rig = Rig::start("success").await?;
    let mut draft = command(&rig, WAITS);
    draft["ifInterrupted"] = json!("resume");
    let run = run_now(&rig, draft).await?;
    let mut started = 1;
    // Four times, where only three would be allowed.
    for _ in 0..4 {
        starts(&rig, started).await?;
        ask(&rig, &run).await?;
        rig.restart().await?;
        tick(&rig).await?;
        started += 1;
    }
    starts(&rig, started).await?;
    assert_eq!(
        resumes(&rig.wait_for(&run, Status::Running).await?),
        Some(0)
    );

    // With a step running beside the question it counts.
    let now = rig.clock.now();
    let store = rig.service.store().clone();
    store.open_command_step(run.id, "beside", now).await?;
    ask(&rig, &run).await?;
    rig.restart().await?;
    tick(&rig).await?;
    starts(&rig, started + 1).await?;
    assert_eq!(
        resumes(&rig.wait_for(&run, Status::Running).await?),
        Some(1)
    );
    std::fs::write(rig.base().join("work/go"), "")?;
    rig.wait_for(&run, Status::Completed).await?;
    Ok(())
}

#[tokio::test]
async fn a_resumed_run_waits_for_the_run_in_its_folder() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let line = format!("[ -e fine ] || exit 1; {WAITS}");
    let id = rig.create(command(&rig, &line)).await?.automation.id;
    let run = async || -> anyhow::Result<AutomationRun> {
        let started: AutomationRunStarted =
            rig.call("automation.runNow", json!({"id": id})).await?;
        Ok(started.run)
    };
    let failed = rig.wait_for(&run().await?, Status::Failed).await?;
    std::fs::write(rig.base().join("work/fine"), "")?;
    let going = run().await?;
    starts(&rig, 1).await?;
    let waits = again(&rig, "resumeRun", &failed).await?;
    assert_eq!(waits.status, Status::Queued);
    assert!(
        waits
            .queued_reason
            .is_some_and(|why| why.contains("waiting"))
    );
    std::fs::write(rig.base().join("work/go"), "")?;
    rig.wait_for(&going, Status::Completed).await?;
    tick(&rig).await?;
    rig.wait_for(&failed, Status::Completed).await?;
    Ok(())
}

async fn update_ready(rig: &Rig) -> anyhow::Result<()> {
    rig.call::<UpdateStatus>("updates.check", json!({})).await?;
    until(rig, |status| {
        matches!(status.state, UpdateState::Ready { .. })
    })
    .await
    .map(drop)
}

async fn until(rig: &Rig, reached: impl Fn(&UpdateStatus) -> bool) -> anyhow::Result<UpdateStatus> {
    for _ in 0..1500 {
        let status: UpdateStatus = rig.call("updates.status", json!({})).await?;
        if reached(&status) {
            return Ok(status);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    anyhow::bail!("the updater never got there")
}

/// Installing fails here at once, as the test is in no app bundle: that it was tried is the point.
fn tried(status: &UpdateStatus) -> bool {
    matches!(&status.state, UpdateState::Failed { reason } if reason.contains("app bundle") || reason.contains("macOS"))
}

#[tokio::test]
async fn an_update_waits_for_a_running_command_and_holds_back_the_next() -> anyhow::Result<()> {
    let mut rig = Rig::start("success").await?;
    let config = updates_config(&rig.base(), &feed().await?, InstallMethod::Dmg)?;
    rig.restart_with(config).await?;
    update_ready(&rig).await?;
    let run = run_now(&rig, command(&rig, WAITS)).await?;
    starts(&rig, 1).await?;

    let status: UpdateStatus = rig.call("updates.apply", json!({})).await?;
    assert_eq!(status.waiting_for, ["Build"]);
    assert!(
        matches!(&status.state, UpdateState::Installing { message, .. } if message.contains("Build")),
        "{status:?}"
    );
    let mut next = command(&rig, "true");
    next["name"] = json!("Next");
    let next = run_now(&rig, next).await?;
    let held = rig.service.store().get_automation_run(next.id).await?;
    let why = held.and_then(|run| run.queued_reason).unwrap_or_default();
    assert!(why.contains("install an update"), "{why}");
    tick(&rig).await?;
    rig.wait_for(&next, Status::Queued).await?;

    std::fs::write(rig.base().join("work/go"), "")?;
    rig.wait_for(&run, Status::Completed).await?;
    assert!(until(&rig, tried).await?.waiting_for.is_empty());
    // It did not install, so what it held back starts.
    tick(&rig).await?;
    rig.wait_for(&next, Status::Completed).await?;
    Ok(())
}

#[tokio::test]
async fn an_update_goes_ahead_of_a_question_and_when_told_to() -> anyhow::Result<()> {
    let mut rig = Rig::start("success").await?;
    let config = updates_config(&rig.base(), &feed().await?, InstallMethod::Dmg)?;
    rig.restart_with(config).await?;
    update_ready(&rig).await?;
    let run = run_now(&rig, command(&rig, WAITS)).await?;
    starts(&rig, 1).await?;
    let status: UpdateStatus = rig.call("updates.apply", json!({})).await?;
    assert_eq!(status.waiting_for, ["Build"]);
    rig.call::<UpdateStatus>("updates.apply", json!({"now": true}))
        .await?;
    until(&rig, tried).await?;

    update_ready(&rig).await?;
    ask(&rig, &run).await?;
    let status: UpdateStatus = rig.call("updates.apply", json!({})).await?;
    assert!(tried(&status), "{status:?}");
    rig.service.stop_commands().await;
    Ok(())
}
