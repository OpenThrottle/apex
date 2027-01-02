//! `send_feedback` (plan 01a2d21b) against a real `otd`: listed by `feedback.agents`, and a report
//! that is pending when the call returns.

use std::collections::BTreeSet;

use anyhow::Context as _;
use ot_client::domain::{AgentFeedbackState, SettingKey, SettingsScope};
use ot_client::{OtApiClient, connect_unix};
use serde_json::json;

use crate::session::{Daemon, Session, connect};

/// The tool's description as a new session lists it, if it does.
async fn listed(daemon: &Daemon, dir: &std::path::Path) -> anyhow::Result<Option<String>> {
    let running = connect(&daemon.socket, dir).await?;
    let tool = running
        .peer()
        .list_all_tools()
        .await?
        .into_iter()
        .find(|tool| tool.name == "send_feedback");
    running.cancel().await?;
    Ok(tool.map(|tool| tool.description.unwrap_or_default().into_owned()))
}

#[tokio::test]
async fn the_tool_follows_the_setting_and_returns_with_the_report_pending() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let daemon = Daemon::start(dir.path()).await?;
    let user = connect_unix(&daemon.socket).await?;

    let when_asked = listed(&daemon, dir.path()).await?.context("not listed")?;
    assert!(when_asked.contains("public"), "{when_asked}");
    assert!(
        when_asked.contains("only when the user asks"),
        "{when_asked}"
    );

    let set = |mode: &str| {
        user.settings_set(
            SettingsScope::Global,
            SettingKey::FeedbackAgents,
            json!(mode),
        )
    };
    set("onProblems").await?;
    let on_problems = listed(&daemon, dir.path()).await?.context("not listed")?;
    assert!(
        !on_problems.contains("only when the user asks"),
        "{on_problems}"
    );
    set("off").await?;
    assert_eq!(listed(&daemon, dir.path()).await?, None);
    set("whenAsked").await?;

    let running = connect(&daemon.socket, dir.path()).await?;
    let mut s = Session {
        peer: running.peer().clone(),
        called: BTreeSet::new(),
    };
    // Nobody answers, and the call returns all the same.
    let sent = s
        .ok(
            "send_feedback",
            json!({
                "kind": "confusing", "subject": "get_plan", "userAsked": true,
                "expected": "the tasks too", "actual": "only the plan",
            }),
        )
        .await?;
    assert_eq!(sent["feedback"]["state"]["kind"], "pending", "{sent}");
    let kept = user.agent_feedback_list().await?;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].subject, "get_plan");
    assert!(matches!(kept[0].state, AgentFeedbackState::Pending));
    running.cancel().await?;
    Ok(())
}
