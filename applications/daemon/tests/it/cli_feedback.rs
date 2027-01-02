//! `ot feedback send|list` (plan 01a2d21b): the real `ot` binary against a real `otd` with the fake
//! forge. The approval is the app's call, made here by a client.

use std::process::Output;

use anyhow::Context as _;
use ot_client::OtApiClient;
use ot_client::domain::{AgentFeedbackKind, AgentFeedbackState};
use serde_json::Value;

use crate::common::{self, Daemon, Timing};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

async fn ot(otd: &Daemon, args: &[&str]) -> anyhow::Result<Output> {
    let mut command = tokio::process::Command::new(common::bins::ot()?);
    command
        .args(args)
        .arg("--socket")
        .arg(&otd.socket)
        .env_remove("OTD_SOCKET")
        .env_remove("OTD_DB")
        .stdin(std::process::Stdio::null());
    // The test's own thread or run must not be named as the report's.
    for name in [
        "OT_TURN_GRANT",
        "OT_CHAT_ID",
        "OT_CHAT_TURN_ID",
        "OT_RUN_ID",
    ] {
        command.env_remove(name);
    }
    Ok(command.output().await?)
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[tokio::test]
async fn a_sent_report_is_pending_and_listed_with_its_issue_once_filed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_with(dir.path(), FAST, &["--forge", "fake"]).await?;
    assert!(stdout(&ot(&otd, &["feedback", "list"]).await?).contains("No reports."));

    let sent = ot(
        &otd,
        &[
            "feedback",
            "send",
            "--kind",
            "missing",
            "--subject",
            "ot run",
            "--expected",
            "a flag",
            "--actual",
            "there is none",
            "--workaround",
            "a loop",
        ],
    )
    .await?;
    assert!(sent.status.success(), "{sent:?}");
    assert!(stdout(&sent).contains("approval in the OpenThrottle app"));

    let client = otd.unix().await?;
    let kept = client.agent_feedback_list().await?;
    let report = kept.first().context("nothing kept")?;
    assert_eq!(report.kind, AgentFeedbackKind::Missing);
    assert_eq!(report.workaround, "a loop");
    assert_eq!(report.state, AgentFeedbackState::Pending);
    let listed = stdout(&ot(&otd, &["feedback", "list"]).await?);
    assert!(
        listed.contains("pending") && listed.contains(&report.title),
        "{listed}"
    );

    let filed = client.agent_feedback_approve(report.id).await?;
    let AgentFeedbackState::Filed { url, .. } = filed.state else {
        anyhow::bail!("not filed: {filed:?}");
    };
    let listed = stdout(&ot(&otd, &["feedback", "list"]).await?);
    assert!(
        listed.contains("filed") && listed.contains(&url),
        "{listed}"
    );
    let json: Value =
        serde_json::from_slice(&ot(&otd, &["feedback", "list", "--json"]).await?.stdout)?;
    assert_eq!(json[0]["state"]["url"], url.as_str(), "{json}");
    otd.kill9().await
}
