//! What a command run left goes 30 days after it ended, or with its automation (plan 735b50a9, C13).

use std::path::PathBuf;

use ot_api::domain::{AutomationRun, AutomationRunStatus as Status, UnixMillis};
use ot_api::{
    AutomationListItem, AutomationRunStarted, CommandAskState, CommandLogPage, CommandRunDetail,
};
use ot_service::Clock as _;
use serde_json::{Value, json};

use crate::scheduler::{Rig, every_five_minutes};

const DAY: i64 = 24 * 60 * 60 * 1000;

/// Run `line` now, on an automation that never fires by itself.
async fn run(rig: &Rig, line: &str) -> anyhow::Result<AutomationRun> {
    let item = rig
        .create(json!({
            "name": "Build",
            "action": {"kind": "command", "command": line},
            "workspace": {
                "kind": "checkout", "repositoryId": rig.repository, "checkoutId": rig.checkout,
            },
            "spec": every_five_minutes(),
            "timezone": "UTC",
            "enabled": false,
        }))
        .await?;
    let started: AutomationRunStarted = rig
        .call("automation.runNow", json!({"id": item.automation.id}))
        .await?;
    Ok(started.run)
}

/// The run's log and the file beside it that says how much of the log was dropped.
fn files(rig: &Rig, run: &AutomationRun) -> [PathBuf; 2] {
    let logs = rig.base().join("command-runs");
    ["log", "start"].map(|kind| logs.join(format!("{}.{kind}", run.id)))
}

async fn detail(rig: &Rig, run: &AutomationRun) -> anyhow::Result<CommandRunDetail> {
    rig.call("commandRuns.get", json!({"runId": run.id})).await
}

/// Give the run a step, and the `.start` file of a log that was cut.
async fn leave_things(rig: &Rig, run: &AutomationRun) -> anyhow::Result<()> {
    let now = rig.clock.now();
    let store = rig.service.store();
    store
        .save_command_step(run.id, "one", "make", b"made", false, now)
        .await?;
    std::fs::write(&files(rig, run)[1], "0")?;
    Ok(())
}

#[tokio::test]
async fn a_finished_run_is_cleaned_after_thirty_days_and_an_open_one_never() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let done = run(&rig, "echo done; exit 3").await?;
    let ended = rig.wait_for(&done, Status::Failed).await?.finished_at;
    let ended = ended.ok_or_else(|| anyhow::anyhow!("no end"))?;
    leave_things(&rig, &done).await?;
    let open = run(&rig, "echo open; until [ -e go ]; do sleep 0.02; done").await?;
    rig.wait_for(&open, Status::Running).await?;
    leave_things(&rig, &open).await?;

    // It waits on a person, so no timeout ends it.
    let ask = json!({"ask": {
        "runId": open.id, "name": "ship", "title": "Ship it?", "choices": ["yes", "no"],
        "timeoutMs": null, "pid": std::process::id(),
    }});
    let asked = rig.call::<CommandAskState>("commandRuns.ask", ask);
    let checked = async {
        rig.wait_for(&open, Status::Waiting).await?;
        rig.tick_at(UnixMillis(ended.0 + 30 * DAY - 1)).await?;
        assert!(files(&rig, &done).iter().all(|file| file.exists()));
        assert_eq!(detail(&rig, &done).await?.steps.len(), 1);

        // The hour between two looks has to pass too.
        rig.tick_at(UnixMillis(ended.0 + 31 * DAY)).await?;
        assert!(!files(&rig, &done).iter().any(|file| file.exists()));
        let left = detail(&rig, &done).await?;
        assert!(left.steps.is_empty());
        assert_eq!(left.run.status, Status::Failed);
        let command = left.run.command.as_ref();
        assert!(command.is_some_and(|c| c.cleaned_at.is_some() && c.log_path.is_none()));
        let log: CommandLogPage = rig
            .call("commandRuns.log", json!({"runId": done.id}))
            .await?;
        assert!(log.data.0.is_empty());

        assert!(files(&rig, &open).iter().all(|file| file.exists()));
        let kept = detail(&rig, &open).await?;
        assert_eq!((kept.steps.len(), kept.questions.len()), (1, 1));
        let answer = json!({"runId": open.id, "name": "ship", "choice": "yes", "note": null});
        rig.call::<Value>("commandRuns.answer", answer).await
    };
    let (asked, checked) = tokio::join!(asked, checked);
    checked?;
    assert!(matches!(asked?, CommandAskState::Answered { .. }));

    // Its finished step would run again, so it can only be started over.
    let args = json!({"runId": done.id});
    let resumed = rig
        .call::<Value>("automation.resumeRun", args.clone())
        .await;
    let said = resumed.expect_err("it was resumed").to_string();
    assert!(said.contains("only be started over"), "{said}");
    // It would wait for the other run, which works in the same folder.
    std::fs::write(rig.base().join("work/go"), "")?;
    rig.wait_for(&open, Status::Completed).await?;
    let again: AutomationRun = rig.call("automation.startRunOver", args).await?;
    rig.wait_for(&again, Status::Failed).await?;
    Ok(())
}

#[tokio::test]
async fn deleting_an_automation_deletes_what_its_runs_left() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let gone = run(&rig, "echo gone").await?;
    let kept = run(&rig, "echo kept").await?;
    for run in [&gone, &kept] {
        rig.wait_for(run, Status::Completed).await?;
        leave_things(&rig, run).await?;
    }
    let id = json!({"id": gone.automation_id});
    let _: AutomationListItem = rig.call("automation.delete", id).await?;
    assert!(!files(&rig, &gone).iter().any(|file| file.exists()));
    let step = rig.service.store().get_command_step(gone.id, "one").await?;
    assert_eq!(step, None);
    assert!(files(&rig, &kept).iter().all(|file| file.exists()));
    assert_eq!(detail(&rig, &kept).await?.steps.len(), 1);
    Ok(())
}
