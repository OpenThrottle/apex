//! Command runs (plan 735b50a9): an automation's shell line run by `otd` in the login shell, without
//! an agent. The lines are real processes; the clock is the scheduler tests' manual one.

use std::path::Path;
use std::time::Duration;

use ot_api::AutomationRunStarted;
use ot_api::domain::{
    AutomationRun, AutomationRunStatus, CheckoutKind, UnixMillis, WorktreeCommandKind,
};
use ot_git::loop_config::list_hash;
use ot_service::Clock as _;
use serde_json::{Value, json};

use crate::scheduler::{Rig, every_five_minutes, git};

const MINUTE: i64 = 60_000;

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

/// Run now, as the app does.
async fn run_now(rig: &Rig, draft: Value) -> anyhow::Result<AutomationRun> {
    let item = rig.create(draft).await?;
    let started: AutomationRunStarted = rig
        .call("automation.runNow", json!({"id": item.automation.id}))
        .await?;
    assert!(started.chat.is_none() && started.turn.is_none() && !started.queued);
    Ok(started.run)
}

fn log_of(run: &AutomationRun) -> anyhow::Result<String> {
    let path = run
        .command
        .as_ref()
        .and_then(|command| command.log_path.clone())
        .ok_or_else(|| anyhow::anyhow!("no log"))?;
    #[cfg(unix)]
    assert_eq!(
        ot_platform::files::mode(&std::fs::metadata(&path)?),
        Some(0o600),
        "only the user reads it"
    );
    Ok(std::fs::read_to_string(path)?)
}

fn alive(pid: &str) -> anyhow::Result<bool> {
    Ok(ot_platform::process::is_running(pid.parse()?))
}

/// What the line wrote to `name` once it is there.
async fn written(folder: &Path, name: &str) -> anyhow::Result<String> {
    for _ in 0..3000 {
        if let Ok(text) = std::fs::read_to_string(folder.join(name))
            && text.ends_with('\n')
        {
            return Ok(text.trim().to_owned());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    anyhow::bail!("{name} was never written")
}

async fn assert_gone(pid: &str) -> anyhow::Result<()> {
    // Dead at once; its parent may take a moment to reap it.
    for _ in 0..100 {
        if !alive(pid)? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    anyhow::bail!("process {pid} is still there")
}

#[tokio::test]
async fn a_scheduled_pipe_and_a_python_script_run_in_the_folder_and_settle_with_their_codes()
-> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let work = rig.base().join("work");
    std::fs::write(
        work.join("job.py"),
        "import os, sys\nprint('python in', os.getcwd())\nprint('oops', file=sys.stderr)\nsys.exit(3)\n",
    )?;
    let piped = rig
        .create(command(&rig, "printf 'b\\na\\n' | sort | tee sorted.txt"))
        .await?;
    let mut python = command(&rig, "python3 job.py");
    python["name"] = json!("Script");
    let fire = piped.automation.next_fire_at.expect("a fire time");
    let report = rig.tick_at(fire).await?;
    let done = rig
        .wait_for(&report.fired[0], AutomationRunStatus::Completed)
        .await?;
    assert_eq!(done.outcome, None);
    assert_eq!(done.command.as_ref().and_then(|c| c.exit_code), Some(0));
    assert_eq!(log_of(&done)?, "a\nb\n");
    assert_eq!(std::fs::read_to_string(work.join("sorted.txt"))?, "a\nb\n");

    let run = run_now(&rig, python).await?;
    let failed = rig.wait_for(&run, AutomationRunStatus::Failed).await?;
    assert_eq!(failed.outcome.as_deref(), Some("exited with code 3"));
    assert_eq!(failed.command.as_ref().and_then(|c| c.exit_code), Some(3));
    let log = log_of(&failed)?;
    assert!(
        log.contains(&format!("python in {}", work.display())),
        "{log}"
    );
    assert!(log.contains("oops"), "stderr too: {log}");

    // Neither made a chat, so neither made a turn.
    for run in [done, failed] {
        assert_eq!((run.chat_id, run.turn_id), (None, None));
    }
    let base = rig.base().join("otd.db");
    let pool = ot_store::open_pool(&base).await?;
    let (chats, turns): (i64, i64) =
        sqlx::query_as("SELECT (SELECT count(*) FROM chats), (SELECT count(*) FROM chat_turns)")
            .fetch_one(&pool)
            .await?;
    assert_eq!((chats, turns), (0, 0));
    Ok(())
}

#[tokio::test]
async fn a_command_knows_its_run_and_no_chat() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let run = run_now(&rig, command(&rig, "env")).await?;
    let done = rig.wait_for(&run, AutomationRunStatus::Completed).await?;
    let log = log_of(&done)?;
    let has = |name: &str| log.lines().any(|line| line.starts_with(name));
    assert!(
        log.lines()
            .any(|line| line == format!("OT_COMMAND_RUN_ID={}", run.id)),
        "{log}"
    );
    for name in ["OT_CHAT_ID=", "OT_RUN_ID=", "OT_COMMAND_PATH="] {
        assert!(!has(name), "{name}");
    }
    // What the test runner set is not an allowlisted name, as none of otd's own is.
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some() && !has("CARGO_MANIFEST_DIR="));
    Ok(())
}

#[tokio::test]
async fn every_trigger_writes_an_event_file_that_goes_a_week_later_once_its_run_ended()
-> anyhow::Result<()> {
    const DAY: i64 = 24 * 60 * MINUTE;
    let rig = Rig::start("success").await?;
    let events = rig.base().join("command-events");
    let file = |run: &AutomationRun| events.join(format!("{}.json", run.id));

    let line = "cat \"$OT_EVENT_FILE\"";
    let mut draft = command(&rig, line);
    draft["timeoutMinutes"] = json!(1440);
    let item = rig.create(draft).await?;
    let due = item.automation.next_fire_at.expect("a fire time");
    let report = rig.tick_at(UnixMillis(due.0 + 1_000)).await?;
    let done = rig
        .wait_for(&report.fired[0], AutomationRunStatus::Completed)
        .await?;
    let event: Value = serde_json::from_str(&log_of(&done)?)?;
    assert_eq!(
        event,
        json!({
            "trigger": "schedule",
            "automationId": item.automation.id,
            "automationName": "Build",
            // Their former names, which a script written before the rename reads.
            "scheduleId": item.automation.id,
            "scheduleName": "Build",
            "runId": done.id,
            "dueAt": due.to_iso(),
        })
    );
    #[cfg(unix)]
    {
        let mode = |path: &Path| -> anyhow::Result<Option<u32>> {
            Ok(ot_platform::files::mode(&std::fs::metadata(path)?))
        };
        assert_eq!(
            (mode(&file(&done))?, mode(&events)?),
            (Some(0o600), Some(0o700))
        );
    }

    // One that is still running when its week is over.
    let mut waits = command(&rig, "until [ -e go ]; do sleep 0.05; done");
    waits["name"] = json!("Waits");
    let running = run_now(&rig, waits).await?;
    let store = rig.service.store();
    for automation in store.list_automations().await? {
        store
            .set_automation_enabled(automation.id, false, rig.clock.now())
            .await?;
    }
    // Waiting on a question, which no timeout counts.
    rig.wait_for(&running, AutomationRunStatus::Running).await?;
    let pool = ot_store::open_pool(&rig.base().join("otd.db")).await?;
    sqlx::query(
        "UPDATE automation_runs SET status = 'WAITING', waiting_since = started_at WHERE id = ?1",
    )
    .bind(running.id.to_string())
    .execute(&pool)
    .await?;
    rig.tick_at(UnixMillis(done.created_at.0 + 7 * DAY - MINUTE))
        .await?;
    assert!(file(&done).exists(), "not yet a week");
    let week_over = running.created_at.0.max(done.created_at.0) + 7 * DAY + 60 * MINUTE;
    rig.tick_at(UnixMillis(week_over)).await?;
    assert!(!file(&done).exists());
    assert!(file(&running).exists(), "its run has not ended");

    std::fs::write(rig.base().join("work/go"), "")?;
    rig.wait_for(&running, AutomationRunStatus::Completed)
        .await?;
    rig.tick_at(UnixMillis(week_over + 60 * MINUTE)).await?;
    assert!(!file(&running).exists());
    Ok(())
}

#[tokio::test]
async fn cancelling_a_command_ends_the_child_it_started() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let work = rig.base().join("work");
    let run = run_now(
        &rig,
        command(
            &rig,
            &format!(
                "sleep 300 & {} > child.pid; wait; echo survived",
                ot_platform::shell::print_pid("$!")
            ),
        ),
    )
    .await?;
    let child = written(&work, "child.pid").await?;
    assert!(alive(&child)?);
    // The Mac is held awake meanwhile, as for a prompt's run.
    rig.tick_at(rig.clock.now()).await?;
    assert_eq!(rig.power.holds(), 1);

    rig.call::<AutomationRun>("automation.cancelRun", json!({"runId": run.id}))
        .await?;
    let ended = rig.wait_for(&run, AutomationRunStatus::Cancelled).await?;
    assert_gone(&child).await?;
    assert_eq!(ended.command.as_ref().and_then(|c| c.exit_code), None);
    assert!(!log_of(&ended)?.contains("survived"));
    rig.tick_at(rig.clock.now()).await?;
    assert_eq!(rig.power.holds(), 0);
    Ok(())
}

#[tokio::test]
async fn a_command_past_its_timeout_is_killed_with_a_child_that_ignores_the_polite_signal()
-> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let work = rig.base().join("work");
    let line = format!(
        "sh -c 'trap \"\" TERM; {} > child.pid; while :; do sleep 1; done' & wait; sleep 300",
        ot_platform::shell::print_pid("$$")
    );
    let mut draft = command(&rig, &line);
    draft["timeoutMinutes"] = json!(1);
    let run = run_now(&rig, draft).await?;
    let child = written(&work, "child.pid").await?;
    let running = rig.wait_for(&run, AutomationRunStatus::Running).await?;
    let started = running.started_at.expect("a start");

    let early = rig.tick_at(UnixMillis(started.0 + MINUTE - 1_000)).await?;
    assert!(early.timed_out.is_empty());
    let report = rig.tick_at(UnixMillis(started.0 + MINUTE + 1_000)).await?;
    assert_eq!(report.timed_out, vec![run.id]);
    let settled = rig.wait_for(&run, AutomationRunStatus::Failed).await?;
    assert_eq!(settled.outcome.as_deref(), Some("timed out after 1 minute"));
    assert_gone(&child).await
}

#[tokio::test]
async fn a_shutdown_stops_the_command_and_leaves_its_run_open() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let work = rig.base().join("work");
    let line = format!(
        "sleep 300 & {} > child.pid; wait",
        ot_platform::shell::print_pid("$!")
    );
    let run = run_now(&rig, command(&rig, &line)).await?;
    let child = written(&work, "child.pid").await?;
    rig.service.stop_commands().await;
    assert_gone(&child).await?;
    let left = rig.wait_for(&run, AutomationRunStatus::Running).await?;
    assert_eq!(left.finished_at, None);
    // With no process of this otd's behind it, a cancel still settles it.
    rig.call::<AutomationRun>("automation.cancelRun", json!({"runId": run.id}))
        .await?;
    rig.wait_for(&run, AutomationRunStatus::Cancelled).await?;
    Ok(())
}

#[tokio::test]
async fn a_new_worktree_is_made_for_each_run_and_cleaned_up_but_never_while_it_runs()
-> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let base = rig.base();
    let origin = base.join("origin.git");
    std::fs::create_dir_all(&origin)?;
    git(&origin, &["init", "-q", "--bare", "-b", "main"])?;
    let primary = base.join("work");
    git(&primary, &["init", "-q", "-b", "main"])?;
    std::fs::write(primary.join("a.txt"), "a")?;
    let setup = format!(
        r#"{{ cygpath -m "$PWD" 2>/dev/null || pwd; }} >> '{}'"#,
        base.join("setup.log").display()
    );
    std::fs::create_dir_all(primary.join(".openthrottle"))?;
    std::fs::write(
        primary.join(".openthrottle/worktree.json"),
        json!({"setup": {"commands": [setup]}}).to_string(),
    )?;
    let hash = list_hash(std::slice::from_ref(&setup));
    rig.service
        .store()
        .approve_worktree_command(
            rig.repository,
            WorktreeCommandKind::WorktreeSetup,
            &hash,
            &setup,
        )
        .await?;
    git(&primary, &["add", "-A"])?;
    git(&primary, &["commit", "-q", "-m", "first"])?;
    let origin_path = origin.display().to_string();
    git(&primary, &["remote", "add", "origin", &origin_path])?;
    git(&primary, &["push", "-q", "origin", "main"])?;
    git(&primary, &["fetch", "-q", "origin"])?;

    // Only the first run finds no `first` folder to make, and waits while `hold` is there.
    let (hold, first) = (base.join("hold"), base.join("first"));
    let line = format!(
        r#"cat a.txt; {{ cygpath -m "$PWD" 2>/dev/null || pwd; }}; if mkdir '{}' 2>/dev/null; then while [ -e '{}' ]; do sleep 0.1; done; fi"#,
        first.display(),
        hold.display()
    );
    let mut draft = command(&rig, &line);
    draft["workspace"] = json!({
        "kind": "newWorktree", "repositoryId": rig.repository, "baseBranch": null,
    });
    draft["keepWorktrees"] = json!(1);
    let id = rig.create(draft).await?.automation.id;
    let run_now = async || -> anyhow::Result<AutomationRun> {
        rig.clock.set(UnixMillis(rig.clock.now().0 + MINUTE));
        let started: AutomationRunStarted =
            rig.call("automation.runNow", json!({"id": id})).await?;
        Ok(started.run)
    };
    let worktrees = async || -> anyhow::Result<Vec<String>> {
        Ok(rig
            .service
            .store()
            .list_checkouts(Some(rig.repository))
            .await?
            .into_iter()
            .filter(|checkout| checkout.kind == CheckoutKind::Worktree)
            .map(|checkout| checkout.path)
            .collect())
    };

    // The first run holds its worktree while two later ones come and go.
    std::fs::write(&hold, "")?;
    let held = run_now().await?;
    for _ in 0..3000 {
        if first.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let held = rig.wait_for(&held, AutomationRunStatus::Running).await?;
    let folder = held.checkout_path.clone().expect("its worktree");
    for _ in 0..2 {
        let next = run_now().await?;
        rig.wait_for(&next, AutomationRunStatus::Completed).await?;
    }
    rig.tick_at(rig.clock.now()).await?;
    assert!(Path::new(&folder).is_dir(), "in use, so kept");

    std::fs::remove_file(&hold)?;
    let done = rig.wait_for(&held, AutomationRunStatus::Completed).await?;
    assert_eq!(log_of(&done)?, format!("a{folder}\n"));
    rig.tick_at(rig.clock.now()).await?;
    assert!(!Path::new(&folder).exists(), "the oldest goes");
    assert_eq!(worktrees().await?.len(), 1, "one is kept");
    // The approved setup list ran in each before its line.
    let setups = std::fs::read_to_string(base.join("setup.log"))?;
    assert_eq!(setups.lines().count(), 3);
    assert_eq!(setups.lines().next(), Some(folder.as_str()));
    Ok(())
}
