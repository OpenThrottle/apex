//! The chats a command run's script starts (plan 735b50a9, C10 and C11), with this test as the `ot`
//! that asks for them. The real one is in `ot`'s tests.

use ot_api::domain::{
    AutomationRun, AutomationRunStatus as Status, ChatAccess, ChatId, ChatListItem, TurnStatus,
};
use ot_api::{AutomationRunStarted, ChatSent, ChatTurnsPage, Page};
use ot_service::Clock as _;
use serde_json::{Value, json};

use crate::scheduler::{Rig, every_five_minutes};

/// A run that goes on until it is stopped, of an automation that lets agents accept edits. The
/// agent's turns never end by themselves.
async fn running(rig: &Rig) -> anyhow::Result<AutomationRun> {
    let item = rig
        .create(json!({
            "name": "Build",
            "action": {"kind": "command", "command": "exec sleep 300"},
            "workspace": {
                "kind": "checkout", "repositoryId": rig.repository, "checkoutId": rig.checkout,
            },
            "spec": every_five_minutes(),
            "timezone": "UTC",
            "timeoutMinutes": 1,
            "agentAccess": "autoAcceptEdits",
        }))
        .await?;
    let started: AutomationRunStarted = rig
        .call("automation.runNow", json!({"id": item.automation.id}))
        .await?;
    rig.wait_for(&started.run, Status::Running).await
}

async fn send(
    rig: &Rig,
    chat: Option<ChatId>,
    run: Option<&AutomationRun>,
    access: Option<&str>,
) -> anyhow::Result<ChatSent> {
    let settings: Value = json!({
        "commandRunId": run.map(|run| run.id),
        "access": access,
        "targets": [rig.checkout],
    });
    rig.call(
        "chat.send",
        json!({"chatId": chat, "prompt": "Fix it", "settings": settings}),
    )
    .await
}

async fn list(rig: &Rig) -> anyhow::Result<Vec<ChatId>> {
    let page: Page<ChatListItem> = rig.call("chat.list", json!({})).await?;
    Ok(page.items.iter().map(|item| item.chat.id).collect())
}

async fn turn_becomes(rig: &Rig, sent: &ChatSent, status: TurnStatus) -> anyhow::Result<()> {
    let look = async {
        loop {
            let page: ChatTurnsPage = rig
                .call("chat.turns", json!({"chatId": sent.chat.id}))
                .await?;
            if page.turns.iter().any(|t| t.turn.status == status) {
                return anyhow::Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(60), look).await?
}

#[tokio::test]
async fn a_script_starts_threads_under_its_run_with_no_more_than_its_automation_allows()
-> anyhow::Result<()> {
    let rig = Rig::start("hang").await?;
    let run = running(&rig).await?;

    let refused = send(&rig, None, Some(&run), Some("fullAccess"))
        .await
        .expect_err("above the ceiling")
        .to_string();
    assert!(
        refused.contains("Build") && refused.contains("autoAcceptEdits"),
        "{refused}"
    );
    assert_eq!(list(&rig).await?, []);

    let sent = send(&rig, None, Some(&run), Some("autoAcceptEdits")).await?;
    assert_eq!(sent.turn.access, ChatAccess::AutoAcceptEdits);
    assert_eq!(sent.chat.command_run_id, Some(run.id));
    let created: ot_api::domain::Chat = rig
        .call(
            "chat.create",
            json!({"commandRunId": run.id, "targets": [rig.checkout]}),
        )
        .await?;
    let refused = rig
        .call::<ot_api::domain::Chat>(
            "chat.create",
            json!({"commandRunId": run.id, "targets": [rig.checkout], "access": "fullAccess"}),
        )
        .await
        .expect_err("above the ceiling")
        .to_string();
    assert!(refused.contains("autoAcceptEdits"), "{refused}");
    let on_run: Vec<ChatListItem> = rig
        .call("commandRuns.chats", json!({"runId": run.id}))
        .await?;
    let ids: Vec<_> = on_run.iter().map(|item| item.chat.id).collect();
    assert_eq!(ids, [sent.chat.id, created.id]);
    assert_eq!(list(&rig).await?, []);

    // A thread of the user's own stays theirs, though the script's turn in it is held too.
    let own = send(&rig, None, None, Some("fullAccess")).await?;
    let more = send(&rig, Some(own.chat.id), Some(&run), None).await?;
    assert_eq!(more.turn.access, ChatAccess::AutoAcceptEdits);
    assert_eq!(more.chat.command_run_id, None);
    assert_eq!(list(&rig).await?, [own.chat.id]);
    Ok(())
}

#[tokio::test]
async fn cancelling_or_timing_out_a_run_stops_the_threads_it_started() -> anyhow::Result<()> {
    let rig = Rig::start("hang").await?;
    rig.start_workers().await?;
    for cancel in [true, false] {
        let run = running(&rig).await?;
        let sent = send(&rig, None, Some(&run), None).await?;
        turn_becomes(&rig, &sent, TurnStatus::Running).await?;
        if cancel {
            let _: AutomationRun = rig
                .call("automation.cancelRun", json!({"runId": run.id}))
                .await?;
        } else {
            let late = ot_api::domain::UnixMillis(rig.clock.now().0 + 2 * 60_000);
            assert_eq!(rig.tick_at(late).await?.timed_out, [run.id]);
        }
        turn_becomes(&rig, &sent, TurnStatus::Cancelled).await?;
        let after = send(&rig, None, Some(&run), None)
            .await
            .expect_err("the run is over")
            .to_string();
        assert!(
            after.contains("is not running") || after.contains("being stopped"),
            "{after}"
        );
    }
    Ok(())
}
