//! What a fire does while its automation is already running (plan 735b50a9, C9): skip, wait its turn,
//! or run beside the others up to a limit. The commands are real processes that wait for a file.

use std::path::Path;
use std::time::Duration;

use ot_api::AutomationRunStarted;
use ot_api::domain::{
    Automation, AutomationDraft, AutomationId, AutomationRun, AutomationRunStatus as Status,
    AutomationRunTrigger, CheckoutKind, NewAutomation, NewCheckout, UnixMillis,
};
use ot_service::Clock as _;
use serde_json::{Value, json};

use crate::scheduler::{Rig, every_five_minutes, git, once_spec};

const MINUTE: i64 = 60_000;

/// Says which delivery it is for, then waits until it may end.
const LINE: &str = r#"n=$(sed -n 's/^ *"n": \([0-9]*\).*/\1/p' "$OT_EVENT_FILE"); echo "$n" >> order.txt; until [ -e "go$n" ] || [ -e go ]; do sleep 0.02; done"#;

fn draft(rig: &Rig, name: &str, line: &str, overlap: Value) -> Value {
    json!({
        "name": name,
        "action": {"kind": "command", "command": line},
        "workspace": {
            "kind": "checkout", "repositoryId": rig.repository, "checkoutId": rig.checkout,
        },
        "spec": every_five_minutes(),
        "timezone": "UTC",
        "overlap": overlap,
    })
}

/// A webhook automation as the app saves one, without a relay.
async fn webhook(rig: &Rig, mut draft: Value) -> anyhow::Result<Automation> {
    draft["spec"] = json!({"kind": "webhook"});
    let draft: AutomationDraft = serde_json::from_value(draft)?;
    let new = NewAutomation {
        id: None,
        draft,
        enabled: true,
        imported_cron: None,
        idempotency_key: None,
    };
    let store = rig.service.store();
    Ok(store.create_automation(new, rig.clock.now()).await?)
}

/// `ot automation fire` with `{"n": n}`.
async fn deliver(rig: &Rig, id: AutomationId, n: usize) -> anyhow::Result<AutomationRunStarted> {
    let payload = json!({"n": n}).to_string();
    rig.call(
        "automation.fireWebhook",
        json!({"id": id, "payload": payload}),
    )
    .await
}

async fn run_now(rig: &Rig, id: AutomationId) -> anyhow::Result<AutomationRunStarted> {
    rig.call("automation.runNow", json!({"id": id})).await
}

async fn run(rig: &Rig, run: &AutomationRun) -> anyhow::Result<AutomationRun> {
    let run = rig.service.store().get_automation_run(run.id).await?;
    run.ok_or_else(|| anyhow::anyhow!("run gone"))
}

/// Tick where the clock stands; the runs it started.
async fn tick(rig: &Rig) -> anyhow::Result<Vec<AutomationRun>> {
    Ok(rig.tick_at(rig.clock.now()).await?.fired)
}

fn touch(folder: &Path, name: &str) -> std::io::Result<()> {
    std::fs::write(folder.join(name), "")
}

#[tokio::test]
async fn five_deliveries_run_in_order_across_a_restart() -> anyhow::Result<()> {
    let mut rig = Rig::start("success").await?;
    let work = rig.base().join("work");
    let automation = webhook(&rig, draft(&rig, "Hook", LINE, json!({"kind": "queue"}))).await?;
    let mut runs = Vec::new();
    for n in 1..=5 {
        let started = deliver(&rig, automation.id, n).await?;
        assert_eq!(started.queued, n > 1, "delivery {n}");
        assert_eq!(started.run.status, Status::Queued);
        assert_eq!(started.run.queued_reason.is_some(), n > 1);
        runs.push(started.run);
    }
    rig.wait_for(&runs[0], Status::Running).await?;
    assert!(tick(&rig).await?.is_empty(), "the first is still going");

    // The first ends and otd goes away before the second is started.
    touch(&work, "go1")?;
    rig.wait_for(&runs[0], Status::Completed).await?;
    rig.restart().await?;
    for n in 2..=5 {
        let started = tick(&rig).await?;
        assert_eq!(started.len(), 1, "one at a time");
        assert_eq!(started[0].id, runs[n - 1].id, "oldest first");
        assert_eq!(started[0].trigger, AutomationRunTrigger::Webhook);
        assert_eq!(started[0].queued_reason, None);
        rig.wait_for(&runs[n - 1], Status::Running).await?;
        assert!(tick(&rig).await?.is_empty());
        touch(&work, &format!("go{n}"))?;
        rig.wait_for(&runs[n - 1], Status::Completed).await?;
    }
    assert!(tick(&rig).await?.is_empty());
    let order = std::fs::read_to_string(work.join("order.txt"))?;
    assert_eq!(order, "1\n2\n3\n4\n5\n");
    Ok(())
}

#[tokio::test]
async fn a_command_recorded_but_never_started_starts_after_the_restart() -> anyhow::Result<()> {
    let mut rig = Rig::start("success").await?;
    let item = rig
        .create(draft(
            &rig,
            "Cut off",
            "echo ran >> ran.txt",
            json!({"kind": "skip"}),
        ))
        .await?;
    rig.service.stop_commands().await;
    let left = run_now(&rig, item.automation.id).await?.run;
    assert!(
        tick(&rig).await?.is_empty(),
        "nothing starts while it stops"
    );
    assert_eq!(run(&rig, &left).await?.status, Status::Queued);

    rig.restart().await?;
    let started = tick(&rig).await?;
    assert_eq!(started.iter().map(|r| r.id).collect::<Vec<_>>(), [left.id]);
    rig.wait_for(&left, Status::Completed).await?;
    let ran = std::fs::read_to_string(rig.base().join("work/ran.txt"))?;
    assert_eq!(ran, "ran\n", "once");
    Ok(())
}

#[tokio::test]
async fn a_limit_of_two_never_has_more_than_two_going() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let (base, primary) = (rig.base(), rig.base().join("work"));
    let origin = base.join("origin.git");
    std::fs::create_dir_all(&origin)?;
    git(&origin, &["init", "-q", "--bare", "-b", "main"])?;
    git(&primary, &["init", "-q", "-b", "main"])?;
    git(&primary, &["commit", "-q", "--allow-empty", "-m", "first"])?;
    git(
        &primary,
        &["remote", "add", "origin", &origin.display().to_string()],
    )?;
    git(&primary, &["push", "-q", "origin", "main"])?;
    git(&primary, &["fetch", "-q", "origin"])?;

    let line = format!(
        r#"until [ -e '{}' ]; do sleep 0.02; done; {{ cygpath -m "$PWD" 2>/dev/null || pwd; }}"#,
        base.join("go").display()
    );
    let mut draft = draft(&rig, "Wide", &line, json!({"kind": "parallel", "limit": 2}));
    draft["workspace"] = json!({
        "kind": "newWorktree", "repositoryId": rig.repository, "baseBranch": null,
    });
    let id = rig.create(draft).await?.automation.id;
    // Asked for all at once, so the two that start are made side by side.
    let fired = tokio::join!(
        run_now(&rig, id),
        run_now(&rig, id),
        run_now(&rig, id),
        run_now(&rig, id),
        run_now(&rig, id)
    );
    let fired = [fired.0?, fired.1?, fired.2?, fired.3?, fired.4?];
    let (waiting, going): (Vec<_>, Vec<_>) = fired.iter().partition(|started| started.queued);
    assert_eq!((going.len(), waiting.len()), (2, 3));
    let store = rig.service.store();
    let mut folders = Vec::new();
    for started in going {
        rig.wait_for(&started.run, Status::Running).await?;
        loop {
            if let Some(path) = run(&rig, &started.run).await?.checkout_path {
                folders.push(path);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    assert_ne!(folders[0], folders[1], "a worktree each");
    assert!(tick(&rig).await?.is_empty());

    touch(&base, "go")?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        tick(&rig).await?;
        let load = store.automation_load(id).await?;
        assert!(load.going <= 2, "{load:?}");
        if load.going + load.waiting == 0 {
            break;
        }
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "{load:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let runs = rig.runs(id).await?;
    assert_eq!(runs.len(), 5);
    for run in runs {
        assert_eq!(run.status, Status::Completed, "{run:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_queueing_automation_waits_for_a_checkout_another_one_uses() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let work = rig.base().join("work");
    let hold = "until [ -e go ]; do sleep 0.02; done";
    let first = rig
        .create(draft(&rig, "First", hold, json!({"kind": "skip"})))
        .await?;
    let going = run_now(&rig, first.automation.id).await?.run;
    rig.wait_for(&going, Status::Running).await?;

    // It fires once and so turns itself off, which must not lose the run.
    let mut once = draft(&rig, "Once", "true", json!({"kind": "queue"}));
    once["spec"] = once_spec(UnixMillis(rig.clock.now().0 + 2 * MINUTE));
    let once = rig.create(once).await?.automation;
    let due = once.next_fire_at.expect("a fire time");
    let report = rig.tick_at(due).await?;
    assert!(report.fired.is_empty() && report.skipped.is_empty());
    let waiting = &report.queued[0];
    let reason = waiting.queued_reason.as_deref().unwrap_or_default();
    assert!(reason.contains("checkout work"), "{reason}");
    assert!(!rig.automation(once.id).await?.enabled);

    // While it only waits it takes the checkout from nobody.
    let busy = rig
        .service
        .store()
        .open_runs_on_checkout(rig.checkout, None)
        .await?;
    assert_eq!(busy.iter().map(|r| r.id).collect::<Vec<_>>(), [going.id]);

    touch(&work, "go")?;
    rig.wait_for(&going, Status::Completed).await?;
    let started = tick(&rig).await?;
    assert_eq!(started[0].id, waiting.id);
    assert_eq!(started[0].scheduled_for, due);
    rig.wait_for(waiting, Status::Completed).await?;
    Ok(())
}

#[tokio::test]
async fn a_waiting_run_can_be_cancelled_and_goes_when_its_automation_is_turned_off()
-> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let work = rig.base().join("work");
    let automation = webhook(&rig, draft(&rig, "Hook", LINE, json!({"kind": "queue"}))).await?;
    let id = automation.id;
    let mut runs = Vec::new();
    for n in 1..=4 {
        runs.push(deliver(&rig, id, n).await?.run);
    }
    rig.wait_for(&runs[0], Status::Running).await?;
    // While the one before them waits for a person, those in line do not keep the Mac awake.
    tick(&rig).await?;
    assert_eq!(rig.power.holds(), 1);
    let pool = ot_store::open_pool(&rig.base().join("otd.db")).await?;
    sqlx::query(
        "UPDATE automation_runs SET status = 'WAITING', waiting_since = started_at WHERE id = ?1",
    )
    .bind(runs[0].id.to_string())
    .execute(&pool)
    .await?;
    assert!(tick(&rig).await?.is_empty(), "a question holds its place");
    assert_eq!(rig.power.holds(), 0);

    let cancelled: AutomationRun = rig
        .call("automation.cancelRun", json!({"runId": runs[1].id}))
        .await?;
    assert_eq!(cancelled.status, Status::Cancelled);
    assert!(cancelled.finished_at.is_some() && cancelled.started_at.is_none());
    assert_eq!(run(&rig, &runs[0]).await?.status, Status::Waiting);

    touch(&work, "go1")?;
    rig.wait_for(&runs[0], Status::Completed).await?;
    assert_eq!(
        tick(&rig).await?[0].id,
        runs[2].id,
        "past the cancelled one"
    );
    rig.wait_for(&runs[2], Status::Running).await?;

    rig.call::<Value>("automation.setEnabled", json!({"id": id, "enabled": false}))
        .await?;
    let last = run(&rig, &runs[3]).await?;
    assert_eq!(last.status, Status::Cancelled);
    assert_eq!(
        last.outcome.as_deref(),
        Some("the automation was turned off")
    );
    assert_eq!(run(&rig, &runs[2]).await?.status, Status::Running);
    touch(&work, "go3")?;
    rig.wait_for(&runs[2], Status::Completed).await?;
    assert!(tick(&rig).await?.is_empty());
    let order = std::fs::read_to_string(work.join("order.txt"))?;
    assert_eq!(order, "1\n3\n");
    Ok(())
}

#[tokio::test]
async fn a_full_queue_skips_the_next_fire_and_says_why() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let hold = "until [ -e go ]; do sleep 0.02; done";
    let item = rig
        .create(draft(&rig, "Slow", hold, json!({"kind": "queue"})))
        .await?;
    let id = item.automation.id;
    let going = run_now(&rig, id).await?.run;
    for _ in 0..100 {
        assert!(run_now(&rig, id).await?.queued);
    }
    let why = "100 runs were already waiting";
    let refused = run_now(&rig, id).await.expect_err("a full queue");
    assert!(refused.to_string().contains(why), "{refused}");
    let due = item.automation.next_fire_at.expect("a fire time");
    let report = rig.tick_at(due).await?;
    assert!(report.fired.is_empty() && report.queued.is_empty());
    assert_eq!(report.skipped[0].status, Status::Skipped);
    let outcome = report.skipped[0].outcome.as_deref().unwrap_or_default();
    assert!(outcome.contains(why), "{outcome}");

    rig.call::<Value>("automation.delete", json!({"id": id}))
        .await?;
    assert_eq!(rig.service.store().waiting_automation_runs().await?, []);
    touch(&rig.base().join("work"), "go")?;
    rig.wait_for(&going, Status::Completed).await?;
    Ok(())
}

#[tokio::test]
async fn waiting_prompts_follow_one_another_without_a_fire_to_wake_the_scheduler()
-> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let mut draft = rig.draft("Prompts", every_five_minutes());
    draft["overlap"] = json!({"kind": "queue"});
    let id = rig.create(draft).await?.automation.id;
    let mut runs = Vec::new();
    for n in 0..3 {
        let started = run_now(&rig, id).await?;
        assert_eq!(started.queued, n > 0);
        assert_eq!(started.chat.is_none(), n > 0, "no chat until it starts");
        runs.push(started.run);
    }
    rig.start_workers().await?;
    let scheduler = rig.service.spawn_scheduler(rig.shutdown.subscribe());
    // Left alone the loop looks again after a minute.
    let all = async {
        for run in &runs {
            rig.wait_for(run, Status::Completed).await?;
        }
        anyhow::Ok(())
    };
    tokio::time::timeout(Duration::from_secs(45), all).await??;
    let mut before = None;
    for at in &runs {
        let run = run(&rig, at).await?;
        assert!(run.chat_id.is_some());
        assert!(run.started_at >= before, "in order");
        before = run.finished_at;
    }
    let _ = rig.shutdown.send(true);
    scheduler.await?;
    Ok(())
}

#[tokio::test]
async fn a_run_that_can_no_longer_start_fails_with_the_reason_and_the_next_goes_on()
-> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let work = rig.base().join("work");
    let store = rig.service.store();
    let gone = store
        .register_checkout(NewCheckout {
            repository_id: rig.repository,
            kind: CheckoutKind::Worktree,
            path: rig.base().join("gone").display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let automation = webhook(&rig, draft(&rig, "Hook", LINE, json!({"kind": "queue"}))).await?;
    let first = deliver(&rig, automation.id, 1).await?.run;
    let second = deliver(&rig, automation.id, 2).await?.run;
    // It uses the automation as it is when it starts: a folder that is not registered any more.
    let mut moved = automation.draft.clone();
    moved.workspace = ot_api::domain::Workspace::Checkout {
        repository_id: rig.repository,
        checkout_id: gone.id,
    };
    store
        .update_automation(automation.id, moved, rig.clock.now())
        .await?;
    let pool = ot_store::open_pool(&rig.base().join("otd.db")).await?;
    sqlx::query("DELETE FROM repository_checkouts WHERE id = ?1")
        .bind(gone.id.to_string())
        .execute(&pool)
        .await?;
    touch(&work, "go")?;
    rig.wait_for(&first, Status::Completed).await?;
    assert!(tick(&rig).await?.is_empty());
    let failed = run(&rig, &second).await?;
    assert_eq!(failed.status, Status::Failed);
    let outcome = failed.outcome.unwrap_or_default();
    assert!(outcome.starts_with("could not start: "), "{outcome}");
    Ok(())
}
