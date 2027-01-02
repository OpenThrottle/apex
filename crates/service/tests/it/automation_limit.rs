//! One limit for the runs of all automations together (plan 01a2cfe3, B1 to B3), with real
//! processes that wait for a file, each automation in a folder of its own.

use std::time::Duration;

use ot_api::domain::{
    Automation, AutomationId, AutomationRun, AutomationRunId, AutomationRunStatus as Status,
    AutomationRunTrigger, ChatAccess, CheckoutKind, LoopOverrides, NewChat, NewChatTurn,
    NewCheckout, NewPlan, UnixMillis,
};
use ot_api::{AutomationRunStarted, CommandAskState};
use ot_service::Clock as _;
use ot_store::{LimitResolution, NewLoop, WaitingFire};
use serde_json::{Value, json};

use crate::scheduler::{Rig, every_five_minutes};

const ONLY_ONE: &str =
    "waiting for the automation run before it: only one goes at once on this Mac";

/// A command automation in a new folder `name`, which runs until `name/go` is there.
async fn command(rig: &Rig, name: &str, overlap: &str) -> anyhow::Result<Automation> {
    let folder = rig.base().join(name);
    std::fs::create_dir_all(&folder)?;
    let checkout = rig
        .service
        .store()
        .register_checkout(NewCheckout {
            repository_id: rig.repository,
            kind: CheckoutKind::Worktree,
            path: folder.display().to_string(),
            branch: None,
            display_name: Some(name.to_owned()),
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let draft = json!({
        "name": name,
        "action": {"kind": "command", "command": "until [ -e go ]; do sleep 0.02; done"},
        "workspace": {
            "kind": "checkout", "repositoryId": rig.repository, "checkoutId": checkout.id,
        },
        "spec": every_five_minutes(),
        "timezone": "UTC",
        "overlap": {"kind": overlap},
    });
    Ok(rig.create(draft).await?.automation)
}

/// Let the runs of `command(name)` end.
fn finish(rig: &Rig, name: &str) -> std::io::Result<()> {
    std::fs::write(rig.base().join(name).join("go"), "")
}

async fn limit(rig: &Rig, most: u32) -> anyhow::Result<()> {
    let params = json!({
        "scope": {"kind": "global"}, "key": "automations.maxConcurrent", "value": most,
    });
    rig.call::<Value>("settings.set", params).await?;
    Ok(())
}

async fn run_now(rig: &Rig, id: AutomationId) -> anyhow::Result<AutomationRunStarted> {
    rig.call("automation.runNow", json!({"id": id})).await
}

/// The ids of the runs a tick starts where the clock stands.
async fn tick(rig: &Rig) -> anyhow::Result<Vec<AutomationRunId>> {
    let report = rig.tick_at(rig.clock.now()).await?;
    Ok(report.fired.iter().map(|run| run.id).collect())
}

async fn reason(rig: &Rig, run: &AutomationRun) -> anyhow::Result<Option<String>> {
    let run = rig.service.store().get_automation_run(run.id).await?;
    Ok(run.and_then(|run| run.queued_reason))
}

/// Fire what is due at `automation`'s next time.
async fn fire(rig: &Rig, automation: &Automation) -> anyhow::Result<ot_service::TickReport> {
    let due = rig.automation(automation.id).await?.next_fire_at;
    rig.tick_at(due.expect("a fire time")).await
}

#[tokio::test]
async fn two_due_at_once_run_one_after_the_other_across_a_restart() -> anyhow::Result<()> {
    let mut rig = Rig::start("success").await?;
    limit(&rig, 1).await?;
    let first = command(&rig, "first", "skip").await?;
    let second = command(&rig, "second", "skip").await?;
    let report = fire(&rig, &second).await?;
    assert_eq!((report.fired.len(), report.queued.len()), (1, 1));
    let (going, waiting) = (&report.fired[0], &report.queued[0]);
    assert_eq!(going.automation_id, first.id);
    assert_eq!(waiting.automation_id, second.id);
    assert_eq!(waiting.queued_reason.as_deref(), Some(ONLY_ONE));
    rig.wait_for(going, Status::Running).await?;
    assert!(tick(&rig).await?.is_empty());

    // At most one waits: both next fires are skipped, each for its own run.
    let next = fire(&rig, &second).await?;
    assert!(next.fired.is_empty() && next.queued.is_empty());
    let mut why: Vec<_> = next
        .skipped
        .iter()
        .filter_map(|run| run.outcome.as_deref())
        .collect();
    why.sort_unstable();
    assert_eq!(
        why,
        [
            "the previous run was still running",
            "the previous run was still waiting its turn"
        ]
    );

    // The restart cuts the first one off, and so frees its place.
    rig.restart().await?;
    assert_eq!(tick(&rig).await?, [waiting.id]);
    let started = rig.wait_for(waiting, Status::Running).await?;
    assert_eq!(started.scheduled_for, waiting.scheduled_for);
    assert_eq!(started.queued_reason, None);
    finish(&rig, "second")?;
    rig.wait_for(waiting, Status::Completed).await?;
    Ok(())
}

#[tokio::test]
async fn a_command_that_asks_gives_up_its_place_and_goes_on_at_once() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    limit(&rig, 1).await?;
    let asks = command(&rig, "asks", "skip").await?;
    let next = command(&rig, "next", "skip").await?;
    let report = fire(&rig, &next).await?;
    let (asking, waiting) = (&report.fired[0], &report.queued[0]);
    assert_eq!(asking.automation_id, asks.id);
    rig.wait_for(asking, Status::Running).await?;

    let question = json!({"ask": {
        "runId": asking.id, "name": "ship", "title": "Ship it?", "choices": ["yes", "no"],
        "timeoutMs": null, "pid": std::process::id(),
    }});
    let asked = rig.call::<CommandAskState>("commandRuns.ask", question);
    let answered = async {
        rig.wait_for(asking, Status::Waiting).await?;
        assert_eq!(tick(&rig).await?, [waiting.id]);
        rig.wait_for(waiting, Status::Running).await?;
        let answer = json!({"runId": asking.id, "name": "ship", "choice": "yes"});
        rig.call::<Value>("commandRuns.answer", answer).await
    };
    let (asked, answered) = tokio::join!(asked, answered);
    asked?;
    answered?;
    // Over the limit by one.
    rig.wait_for(asking, Status::Running).await?;
    rig.wait_for(waiting, Status::Running).await?;
    finish(&rig, "asks")?;
    finish(&rig, "next")?;
    rig.wait_for(asking, Status::Completed).await?;
    rig.wait_for(waiting, Status::Completed).await?;
    Ok(())
}

#[tokio::test]
async fn a_prompt_that_waits_for_a_permission_wakes_the_scheduler_for_the_next()
-> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    limit(&rig, 1).await?;
    let prompt = rig
        .create(rig.draft("Prompt", every_five_minutes()))
        .await?
        .automation;
    let next = command(&rig, "next", "queue").await?;
    // No worker runs here: the test plays the agent.
    let started = run_now(&rig, prompt.id).await?;
    let turn = started.turn.expect("a turn").id;
    let store = rig.service.store();
    store.start_chat_turn(turn).await?;
    let report = fire(&rig, &next).await?;
    let waiting = report
        .queued
        .iter()
        .find(|run| run.automation_id == next.id)
        .expect("a waiting run");

    let scheduler = rig.service.spawn_scheduler(rig.shutdown.subscribe());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(reason(&rig, waiting).await?.as_deref(), Some(ONLY_ONE));
    store
        .record_permission_request(turn, "r1", "Bash", &json!({"command": "ls"}), None, None)
        .await?;
    // Left alone the loop looks again after a minute.
    tokio::time::timeout(
        Duration::from_secs(40),
        rig.wait_for(waiting, Status::Running),
    )
    .await??;
    assert_eq!(
        rig.wait_for(&started.run, Status::Running).await?.id,
        started.run.id
    );
    let _ = rig.shutdown.send(true);
    scheduler.await?;
    finish(&rig, "next")?;
    rig.wait_for(waiting, Status::Completed).await?;
    Ok(())
}

#[tokio::test]
async fn run_now_ignores_the_limit_and_raising_it_starts_the_next_at_once() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    limit(&rig, 2).await?;
    let mut all = Vec::new();
    for name in ["a", "b", "c", "d"] {
        all.push(command(&rig, name, "queue").await?);
    }
    let report = fire(&rig, &all[3]).await?;
    assert_eq!((report.fired.len(), report.queued.len()), (2, 2));
    let (c, d) = (&report.queued[0], &report.queued[1]);
    assert_eq!(
        c.queued_reason.as_deref(),
        Some("waiting for one of 2 automation runs to end, the most at once on this Mac")
    );
    let by_hand = command(&rig, "hand", "queue").await?;
    let now = run_now(&rig, by_hand.id).await?;
    assert!(!now.queued);
    rig.wait_for(&now.run, Status::Running).await?;
    // It still waits behind its own automation's runs, and then for nothing else.
    let after = run_now(&rig, by_hand.id).await?;
    assert!(after.queued);
    finish(&rig, "hand")?;
    rig.wait_for(&now.run, Status::Completed).await?;
    assert_eq!(tick(&rig).await?, [after.run.id]);
    rig.wait_for(&after.run, Status::Completed).await?;

    limit(&rig, 3).await?;
    rig.wait_for(c, Status::Running).await?;
    assert!(reason(&rig, d).await?.is_some(), "only one place more");
    let clear = json!({"scope": {"kind": "global"}, "key": "automations.maxConcurrent"});
    rig.call::<Value>("settings.clear", clear).await?;
    rig.wait_for(d, Status::Running).await?;
    for name in ["a", "b", "c", "d"] {
        finish(&rig, name)?;
    }
    for run in report.fired.iter().chain(&report.queued) {
        rig.wait_for(run, Status::Completed).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_run_held_back_by_its_own_automation_lets_others_by_and_a_new_fire_passes_nobody()
-> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let busy = command(&rig, "busy", "queue").await?;
    let going = run_now(&rig, busy.id).await?.run;
    limit(&rig, 2).await?;
    // Waits for its own automation's run, and is the oldest in line.
    let own = fire(&rig, &busy).await?.queued.remove(0);
    let place = command(&rig, "place", "queue").await?;
    let second = command(&rig, "second", "queue").await?;
    let report = fire(&rig, &second).await?;
    assert_eq!(report.fired.len(), 1);
    assert_eq!(report.fired[0].automation_id, place.id);
    let waiting = report
        .queued
        .iter()
        .find(|run| run.automation_id == second.id)
        .expect("a waiting run");
    assert_eq!(
        reason(&rig, &own).await?.as_deref(),
        Some("waiting for the previous run to end")
    );

    // A place comes free, and before the next tick something else fires, outside the scheduler.
    finish(&rig, "place")?;
    rig.wait_for(&report.fired[0], Status::Completed).await?;
    let late = command(&rig, "late", "queue").await?;
    let store = rig.service.store();
    let pool = ot_store::open_pool(&rig.base().join("otd.db")).await?;
    sqlx::query("UPDATE automations SET next_fire_at = ?2 WHERE id = ?1")
        .bind(late.id.to_string())
        .bind(rig.clock.now().0)
        .execute(&pool)
        .await?;
    let report = rig.tick_at(rig.clock.now()).await?;
    assert_eq!(report.fired[0].id, waiting.id, "it was there first");
    assert_eq!(report.fired.len(), 1);
    assert_eq!(report.queued[0].automation_id, late.id);
    assert_eq!(store.automation_load(late.id).await?.waiting, 1);
    for name in ["busy", "second", "late"] {
        finish(&rig, name)?;
    }
    rig.wait_for(&going, Status::Completed).await?;
    Ok(())
}

#[tokio::test]
async fn a_chat_and_a_plan_loop_take_no_place() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    limit(&rig, 1).await?;
    let store = rig.service.store();
    let chat = store
        .create_chat(NewChat {
            id: None,
            title: "Mine".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?;
    let turn = store
        .append_turn(NewChatTurn {
            chat_id: chat.id,
            prompt: "go".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    store.start_chat_turn(turn.id).await?;
    let plan = store
        .create_plan(NewPlan {
            title: "A plan".to_owned(),
            author: "t".to_owned(),
            category: "feature".to_owned(),
            ..NewPlan::default()
        })
        .await?
        .id;
    let looped = store
        .create_loop(NewLoop {
            plan_id: plan,
            parent_loop_id: None,
            overrides: LoopOverrides::default(),
            access_cap: None,
        })
        .await?;
    store.start_loop(looped.id).await?;
    let run = store
        .register_run(plan, "stub".to_owned(), None, None)
        .await?;
    store.begin_loop_attempt(looped.id, run.id).await?;
    assert!(store.loops_working().await?);
    let only = command(&rig, "only", "skip").await?;
    let report = fire(&rig, &only).await?;
    assert_eq!(report.fired.len(), 1, "{report:?}");
    finish(&rig, "only")?;
    rig.wait_for(&report.fired[0], Status::Completed).await?;
    Ok(())
}

/// A prompt automation whose run just stopped on a usage limit, with the workers running. It reset
/// two minutes ago, so the run may go on at once; the next run of the agent succeeds.
async fn limited(rig: &Rig) -> anyhow::Result<(Automation, AutomationRun)> {
    let reset = UnixMillis::now().0 / 1000 - 120;
    let stream = [
        json!({"type": "rate_limit_event", "session_id": "s", "rate_limit_info":
            {"status": "rejected", "resetsAt": reset, "rateLimitType": "five_hour"}}),
        json!({"type": "result", "subtype": "success", "is_error": true, "session_id": "s",
            "result": "limit reached", "api_error_status": 429, "total_cost_usd": 0}),
    ]
    .map(|line| format!("{line}\n"))
    .concat();
    std::fs::write(rig.base().join("stream"), stream)?;
    let prompt = rig
        .create(rig.draft("Limited", every_five_minutes()))
        .await?
        .automation;
    rig.start_workers().await?;
    let run = run_now(rig, prompt.id).await?.run;
    let run = rig.wait_for(&run, Status::UsageLimited).await?;
    std::fs::write(rig.base().join("mode"), "success")?;
    Ok((prompt, run))
}

/// Wait until the run says it waits for the limit of one.
async fn held(rig: &Rig, run: &AutomationRun) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
    while reason(rig, run).await?.as_deref() != Some(ONLY_ONE) {
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "it was never held");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

#[tokio::test]
async fn a_start_between_two_ticks_does_not_take_the_place_of_one_that_waits() -> anyhow::Result<()>
{
    let rig = Rig::start("stream").await?;
    let (_, stopped) = limited(&rig).await?;
    let hold = command(&rig, "hold", "skip").await?;
    let holding = run_now(&rig, hold.id).await?.run;
    limit(&rig, 1).await?;
    let first = command(&rig, "first", "skip").await?;
    // Not through a tick, which would also resume the limited run.
    let store = rig.service.store();
    let now = rig.clock.now();
    let waiting = store
        .queue_automation_run(
            first.id,
            WaitingFire {
                run_id: AutomationRunId::new_v7(),
                trigger: AutomationRunTrigger::Schedule,
                scheduled_for: now,
                prompt: None,
                delivery: None,
                item: None,
                reason: ONLY_ONE,
                as_agent: false,
            },
            now,
        )
        .await?;
    finish(&rig, "hold")?;
    rig.wait_for(&holding, Status::Completed).await?;

    // Nothing runs now, but the place is the waiting run's.
    let Some(LimitResolution::Resumed(resume)) = store.resolve_limited_run(stopped.id, now).await?
    else {
        anyhow::bail!("the run was not resumed");
    };
    held(&rig, &resume).await?;
    assert_eq!(tick(&rig).await?, [waiting.id]);
    finish(&rig, "first")?;
    rig.wait_for(&waiting, Status::Completed).await?;
    assert_eq!(tick(&rig).await?, [resume.id]);
    rig.wait_for(&resume, Status::Completed).await?;
    Ok(())
}

#[tokio::test]
async fn a_usage_limited_run_waits_its_turn_to_resume_ahead_of_later_fires() -> anyhow::Result<()> {
    let rig = Rig::start("stream").await?;
    let (prompt, _) = limited(&rig).await?;
    let hold = command(&rig, "hold", "skip").await?;
    let holding = run_now(&rig, hold.id).await?.run;
    limit(&rig, 1).await?;
    let report = rig.tick_at(rig.clock.now()).await?;
    let resume = &report.resumed[0];
    assert_eq!(resume.trigger, AutomationRunTrigger::Resume);
    held(&rig, resume).await?;
    // Turning its automation off leaves it alone, as it does one that waits for the reset.
    let params = json!({"id": prompt.id, "enabled": false});
    rig.call::<Value>("automation.setEnabled", params).await?;
    assert!(tick(&rig).await?.is_empty());
    let later = command(&rig, "later", "queue").await?;
    let later = fire(&rig, &later).await?.queued;
    let later = later.last().expect("a waiting run");

    finish(&rig, "hold")?;
    rig.wait_for(&holding, Status::Completed).await?;
    assert_eq!(tick(&rig).await?, [resume.id]);
    rig.wait_for(resume, Status::Completed).await?;
    assert!(reason(&rig, later).await?.is_some());

    // One that is held can be cancelled, and its turn with it.
    assert_eq!(tick(&rig).await?.len(), 1);
    std::fs::write(rig.base().join("mode"), "stream")?;
    let limited = run_now(&rig, prompt.id).await?.run;
    rig.wait_for(&limited, Status::UsageLimited).await?;
    let params = json!({"id": prompt.id, "enabled": true});
    rig.call::<Value>("automation.setEnabled", params).await?;
    let report = rig.tick_at(rig.clock.now()).await?;
    let resume = &report.resumed[0];
    held(&rig, resume).await?;
    rig.call::<Value>("automation.cancelRun", json!({"runId": resume.id}))
        .await?;
    rig.wait_for(resume, Status::Cancelled).await?;
    let store = rig.service.store();
    let chat = resume.chat_id.expect("its chat");
    assert!(!store.chat_is_running(chat).await?);
    assert!(
        !store
            .waiting_automation_runs()
            .await?
            .iter()
            .any(|run| run.id == resume.id)
    );
    Ok(())
}
