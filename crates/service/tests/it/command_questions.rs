//! A command run's questions (plan 735b50a9, C8 and C12), with this test as the `ot ask` that waits.
//! The real one is in `ot`'s tests.

use std::time::Duration;

use ot_api::domain::{AnsweredBy, AutomationRun, AutomationRunStatus as Status, CommandQuestion};
use ot_api::{AutomationRunStarted, CommandAskState, OpenCommandQuestion};
use ot_service::Clock as _;
use serde_json::{Value, json};

use crate::scheduler::{Rig, every_five_minutes};

const MINUTE: i64 = 60_000;

/// A run that may take a minute, and goes on until `work/go` is there.
async fn waiting_run(rig: &Rig) -> anyhow::Result<AutomationRun> {
    let item = rig
        .create(json!({
            "name": "Build",
            "action": {
                "kind": "command",
                "command": "touch up; until [ -e go ]; do sleep 0.02; done",
            },
            "workspace": {
                "kind": "checkout", "repositoryId": rig.repository, "checkoutId": rig.checkout,
            },
            "spec": every_five_minutes(),
            "timezone": "UTC",
            "timeoutMinutes": 1,
        }))
        .await?;
    let started: AutomationRunStarted = rig
        .call("automation.runNow", json!({"id": item.automation.id}))
        .await?;
    rig.wait_for(&started.run, Status::Running).await
}

async fn ask(rig: &Rig, ask: Value) -> anyhow::Result<CommandAskState> {
    rig.call("commandRuns.ask", json!({"ask": ask})).await
}

fn ship(run: &AutomationRun, timeout_ms: Option<i64>) -> Value {
    json!({
        "runId": run.id, "name": "ship", "title": "Ship it?", "choices": ["yes", "no"],
        "timeoutMs": timeout_ms, "pid": std::process::id(),
    })
}

async fn answer(rig: &Rig, run: &AutomationRun, choice: &str) -> anyhow::Result<CommandQuestion> {
    let params = json!({"runId": run.id, "name": "ship", "choice": choice, "note": " "});
    rig.call("commandRuns.answer", params).await
}

async fn timed_out(rig: &Rig, minutes: i64) -> anyhow::Result<bool> {
    let at = ot_api::domain::UnixMillis(rig.clock.now().0 + minutes * MINUTE);
    Ok(!rig.tick_at(at).await?.timed_out.is_empty())
}

#[tokio::test]
async fn an_open_question_stops_the_timeout_and_its_first_answer_wins() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let run = waiting_run(&rig).await?;
    let asked = ask(&rig, ship(&run, None));
    let answered = async {
        rig.wait_for(&run, Status::Waiting).await?;
        // Far longer than the run may take.
        assert!(!timed_out(&rig, 600).await?);
        rig.wait_for(&run, Status::Waiting).await?;
        let open: Vec<OpenCommandQuestion> =
            rig.call("commandRuns.openQuestions", json!({})).await?;
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].automation_name, "Build");
        assert_eq!(open[0].question.question.name, "ship");
        let wrong = answer(&rig, &run, "maybe").await.expect_err("no choice");
        assert!(wrong.to_string().contains("yes, no"), "{wrong}");
        answer(&rig, &run, "yes").await
    };
    let (state, answered) = tokio::join!(asked, answered);
    let first = answered?.answer.expect("an answer");
    assert_eq!(
        (
            first.choice.as_str(),
            first.note.as_ref(),
            first.answered_by
        ),
        ("yes", None, AnsweredBy::App)
    );
    assert_eq!(
        state?,
        CommandAskState::Answered {
            answer: first.clone()
        }
    );
    let second = answer(&rig, &run, "no").await.expect_err("answered");
    assert!(
        second.to_string().contains("already answered: \\\"yes\\\"")
            || second.to_string().contains("already answered: \"yes\""),
        "{second}"
    );
    // Asked again, it is there at once.
    assert_eq!(
        ask(&rig, ship(&run, None)).await?,
        CommandAskState::Answered { answer: first }
    );

    // Its minute goes on where it stopped.
    rig.wait_for(&run, Status::Running).await?;
    assert!(!timed_out(&rig, 0).await?);
    assert!(timed_out(&rig, 2).await?);
    let ended = rig.wait_for(&run, Status::Failed).await?;
    assert_eq!(ended.outcome.as_deref(), Some("timed out after 1 minute"));
    assert_eq!(ask(&rig, ship(&run, None)).await?, CommandAskState::Stopped);
    Ok(())
}

#[tokio::test]
async fn a_question_times_out_at_its_first_deadline_and_the_run_goes_on() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let run = waiting_run(&rig).await?;
    let asked = ask(&rig, ship(&run, Some(5 * MINUTE)));
    let ticked = async {
        rig.wait_for(&run, Status::Waiting).await?;
        assert!(!timed_out(&rig, 4).await?);
        rig.wait_for(&run, Status::Waiting).await?;
        timed_out(&rig, 1).await
    };
    let (state, ticked) = tokio::join!(asked, ticked);
    assert!(!ticked?);
    assert_eq!(state?, CommandAskState::TimedOut);
    rig.wait_for(&run, Status::Running).await?;
    // Asking for longer now does not help.
    assert_eq!(
        ask(&rig, ship(&run, Some(60 * MINUTE))).await?,
        CommandAskState::TimedOut
    );
    let late = answer(&rig, &run, "yes").await.expect_err("too late");
    assert!(late.to_string().contains("timed out"), "{late}");
    rig.service.stop_commands().await;
    Ok(())
}

#[tokio::test]
async fn a_run_waits_no_longer_than_the_process_that_asks() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let run = waiting_run(&rig).await?;
    let mut process = tokio::process::Command::new(ot_platform::shell::sh_here())
        .args(["-c", "exec sleep 300"])
        .spawn()?;
    let mut ship = ship(&run, None);
    ship["pid"] = json!(process.id());
    // Its call ends with its connection.
    let call = ask(&rig, ship);
    let _ = tokio::time::timeout(Duration::from_secs(2), call).await;
    rig.wait_for(&run, Status::Waiting).await?;
    process.kill().await?;
    assert!(!timed_out(&rig, 0).await?);
    rig.wait_for(&run, Status::Running).await?;
    rig.service.stop_commands().await;
    Ok(())
}
