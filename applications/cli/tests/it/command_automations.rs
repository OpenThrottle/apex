//! What an automation that runs a command promises, end to end (OT plan 735b50a9, "Done when"): the
//! real `ot` and scripts under a real `otd`, and the examples of `docs/command-automations.md` as
//! they are written there. An agent proposing one is in `ot-mcp`'s `automations` tests.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, ensure};
use ot_client::domain::{
    AnsweredBy, AutomationId, AutomationRun, AutomationRunTrigger, ITEM_FIELDS, NewAutomation,
    NewIssue, PULL_REQUEST_FIELDS, TurnStatus, UnixMillis, WebhookConfig,
};
use ot_client::{CommandLogEvent, OtApiClient as _};
use serde_json::{Value, json};

use crate::ask::asking;
use crate::automation_runs::said;
use crate::bins;
use crate::loop_cmd::PATIENCE;
use crate::state::git;
use crate::step::{Rig, gone, read};

const DOC: &str = include_str!("../../../../docs/command-automations.md");
const SKILL: &str = include_str!("../../../../skills/ot-command-automation/SKILL.md");

/// The code block after `<!-- example: name -->`.
fn example<'a>(text: &'a str, name: &str) -> anyhow::Result<&'a str> {
    let (_, after) = text
        .split_once(&format!("<!-- example: {name} -->"))
        .with_context(|| format!("no example {name}"))?;
    let (_, block) = after.split_once("```").context("no block")?;
    let (_, code) = block.split_once('\n').context("no code")?;
    Ok(code.split_once("```").context("no end")?.0)
}

/// `line` with the `ot` under test found first by its plain name.
fn with_ot(line: &str) -> anyhow::Result<String> {
    let ot = bins::ot()?;
    let folder = ot.parent().context("no folder")?;
    Ok(format!("PATH='{}':\"$PATH\" {line}", folder.display()))
}

fn every_day() -> Value {
    json!({"kind": "interval", "every": 23, "unit": "hours"})
}

async fn create(rig: &Rig, automation: NewAutomation) -> anyhow::Result<AutomationId> {
    Ok(rig
        .client
        .automation_create(automation)
        .await?
        .automation
        .id)
}

/// The run of `automation` that `trigger` started, once there is one.
async fn started_by(
    rig: &Rig,
    automation: AutomationId,
    trigger: AutomationRunTrigger,
) -> anyhow::Result<AutomationRun> {
    // Clocks go by the minute.
    let deadline = tokio::time::Instant::now() + PATIENCE * 2;
    loop {
        let runs = rig
            .client
            .automation_runs(Some(automation), None, None, None, None)
            .await?;
        if let Some(run) = runs.items.into_iter().find(|run| run.trigger == trigger) {
            return Ok(run);
        }
        ensure!(tokio::time::Instant::now() < deadline, "no {trigger} run");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Follow a run's log as the app does until it holds `text`.
async fn logs(rig: &Rig, run: &AutomationRun, text: &str) -> anyhow::Result<()> {
    let mut log = rig
        .client
        .command_runs_subscribe_log(run.id, Some(0))
        .await?;
    let mut seen = Vec::new();
    while !String::from_utf8_lossy(&seen).contains(text) {
        let event = tokio::time::timeout(PATIENCE, log.next()).await?;
        match event.context("the log's stream ended")?? {
            CommandLogEvent::Data { data, .. } => seen.extend_from_slice(&data.0),
            CommandLogEvent::Ended => {
                anyhow::bail!("ended with {}", String::from_utf8_lossy(&seen))
            }
        }
    }
    Ok(())
}

async fn completed(rig: &Rig, run: &AutomationRun) -> anyhow::Result<String> {
    let (run, log) = rig.ended(run).await?;
    ensure!(
        run.status.as_str() == "COMPLETED",
        "{:?}: {log}",
        run.outcome
    );
    Ok(log)
}

/// `ot automation fire` with `payload`; the run it started.
async fn fire(rig: &Rig, automation: AutomationId, payload: &str) -> anyhow::Result<AutomationRun> {
    let file = rig.work.join("payload.json");
    std::fs::write(&file, payload)?;
    let file = file.display().to_string();
    let id = automation.to_string();
    said(rig, &["automation", "fire", &id, "--payload", &file]).await?;
    started_by(rig, automation, AutomationRunTrigger::Webhook).await
}

async fn webhook(rig: &Rig, name: &str, command: &str) -> anyhow::Result<AutomationId> {
    let automation = rig
        .automation(name, command, &json!({"kind": "webhook"}))
        .await?;
    let made = rig
        .client
        .automation_create_webhook(automation, WebhookConfig::default())
        .await?;
    Ok(made.item.automation.id)
}

#[tokio::test]
async fn a_shell_and_a_python_script_run_on_the_clock_and_by_hand() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    std::fs::write(
        rig.work.join("tick.sh"),
        r#"
echo "started $(sed -n 's/.*"trigger": "\(.*\)".*/\1/p' "$OT_EVENT_FILE")"
until [ -e go ]; do sleep 0.02; done
echo ended
"#,
    )?;
    std::fs::write(
        rig.work.join("tick.py"),
        r#"
import json, os, time
with open(os.environ["OT_EVENT_FILE"]) as file:
    print("started", json.load(file)["trigger"], flush=True)
while not os.path.exists("go"):
    time.sleep(0.02)
print("ended")
"#,
    )?;
    // The next whole minute, or the one after when that is about to pass.
    let at = UnixMillis(UnixMillis::now().0 + 63_000).to_iso();
    let once = json!({"kind": "once", "at": at.get(..16).context("no minute")?});
    let mut automations = Vec::new();
    for (name, command) in [("shell", "sh tick.sh"), ("python", "python3 tick.py")] {
        let mut automation = rig.automation(name, command, &once).await?;
        // They share a folder: each waits for the other's run instead of skipping its own.
        automation.draft.overlap = serde_json::from_value(json!({"kind": "queue"}))?;
        automations.push(create(&rig, automation).await?);
    }

    let mut on_the_clock = Vec::new();
    for id in &automations {
        on_the_clock.push(started_by(&rig, *id, AutomationRunTrigger::Schedule).await?);
    }
    // One of them waits for the folder; what it prints is seen while it still runs.
    let (first, second) = if rig.now(&on_the_clock[0]).await?.status.as_str() == "QUEUED" {
        (&on_the_clock[1], &on_the_clock[0])
    } else {
        (&on_the_clock[0], &on_the_clock[1])
    };
    logs(&rig, first, "started schedule\n").await?;
    assert!(rig.now(first).await?.status.is_open());
    std::fs::write(rig.work.join("go"), "")?;
    for run in [first, second] {
        assert_eq!(completed(&rig, run).await?, "started schedule\nended\n");
    }

    for id in automations {
        std::fs::remove_file(rig.work.join("go"))?;
        let run = rig.client.automation_run_now(id, None).await?.run;
        logs(&rig, &run, "started runNow\n").await?;
        assert!(rig.now(&run).await?.status.is_open());
        std::fs::write(rig.work.join("go"), "")?;
        assert_eq!(completed(&rig, &run).await?, "started runNow\nended\n");
    }
    Ok(())
}

#[tokio::test]
async fn a_fired_payload_arrives_as_it_was_sent_and_is_never_executed() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    std::fs::write(
        rig.work.join("read.sh"),
        r#"
jq -j .payload.title "$OT_EVENT_FILE" > title
jq -j .body "$OT_EVENT_FILE" > body
"#,
    )?;
    let id = webhook(&rig, "On issue", "sh read.sh").await?;
    let title = format!(
        "$(touch pwned-1) `touch pwned-2` \"; touch pwned-3; \" '; touch pwned-4; ' | touch \
         pwned-5 & touch pwned-6\ntouch pwned-7\n{{{{payload.title}}}} {}",
        "long ".repeat(20_000)
    );
    let payload = json!({ "title": title }).to_string();
    let run = fire(&rig, id, &payload).await?;
    completed(&rig, &run).await?;
    assert_eq!(read(&rig.work, "title")?, title.as_bytes());
    assert_eq!(read(&rig.work, "body")?, payload.as_bytes());
    for entry in std::fs::read_dir(&rig.work)? {
        let name = entry?.file_name();
        assert!(!name.to_string_lossy().starts_with("pwned"), "{name:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_run_set_to_fail_is_resumed_or_started_over_after_otd_was_killed() -> anyhow::Result<()> {
    let mut rig = Rig::start().await?;
    let run = rig
        .run(
            r#"
"$OT" step one -- sh -c 'echo one >> ones'
"$OT" step two -- sh -c 'echo two >> twos; [ -e step.pid ] && exit 0; echo $$ > step.pid; exec sleep 300'
"$OT" step three -- sh -c 'echo three >> threes'
"#,
        )
        .await?;
    let step = rig.file("step.pid").await?;
    rig.otd.kill().await?;
    rig.start_again().await?;
    let (cut, _) = rig.ended(&run).await?;
    assert_eq!(cut.status.as_str(), "INTERRUPTED");
    assert!(gone(&step)?);
    assert!(!rig.work.join("threes").exists());

    // Started over, a new run does all of it again.
    let id = run.id.to_string();
    said(&rig, &["automation", "start-over", &id]).await?;
    let runs = rig
        .client
        .automation_runs(Some(run.automation_id), None, None, None, None)
        .await?;
    let over = runs.items.first().context("no run")?;
    assert_ne!(over.id, run.id);
    completed(&rig, over).await?;
    assert_eq!(read(&rig.work, "ones")?, b"one\none\n");
    // Resumed, the same run goes on after its finished step.
    said(&rig, &["automation", "resume", &id]).await?;
    completed(&rig, &run).await?;
    assert_eq!(read(&rig.work, "ones")?, b"one\none\n");
    assert_eq!(read(&rig.work, "threes")?, b"three\nthree\n");
    Ok(())
}

#[tokio::test]
async fn questions_are_answered_from_the_app_a_phone_and_ot_after_a_restart() -> anyhow::Result<()>
{
    let mut rig = Rig::start_for_phones().await?;
    let run = rig
        .run_if_interrupted(
            r#"
for name in app phone cli; do
  "$OT" ask $name "From $name?" --choices yes,no --json > $name.json || exit 1
done
"#,
            "resume",
        )
        .await?;
    asking(&rig, &run).await?;
    rig.otd.kill().await?;
    rig.start_again().await?;

    let invite = rig.client.pairing_begin(None).await?;
    let payload = ot_client::PairingPayload::parse(&invite.payload)?;
    let tcp = rig.otd.ready("tcp").context("no port")?.to_owned();
    let paired = ot_client::connect_pairing(&tcp, &payload.fingerprint)
        .await?
        .pairing_complete(payload.secret, "phone".to_owned())
        .await?;
    let phone = ot_client::connect_tcp(&tcp, &payload.fingerprint, &paired.token).await?;

    for (name, by) in [
        ("app", AnsweredBy::App),
        ("phone", AnsweredBy::Phone),
        ("cli", AnsweredBy::Cli),
    ] {
        // The question before may be the one still listed.
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let open = phone.command_runs_open_questions().await?;
            if open.iter().any(|open| open.question.question.name == name) {
                break;
            }
            ensure!(tokio::time::Instant::now() < deadline, "{name} not asked");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if by == AnsweredBy::Cli {
            said(&rig, &["automation", "answer", name, "no"]).await?;
        } else {
            let client = if by == AnsweredBy::Phone {
                &phone
            } else {
                &rig.client
            };
            client
                .command_runs_answer(run.id, name.to_owned(), "no".to_owned(), None, None)
                .await?;
        }
    }
    completed(&rig, &run).await?;
    for (name, by) in [("app", "app"), ("phone", "phone"), ("cli", "cli")] {
        let got: Value = serde_json::from_slice(&read(&rig.work, &format!("{name}.json"))?)?;
        assert_eq!(
            (&got["choice"], &got["answeredBy"]),
            (&"no".into(), &by.into())
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_thread_a_script_started_is_under_its_run_and_stops_with_it() -> anyhow::Result<()> {
    let rig = Rig::start_with_agent("echo $$ > agent.pid; exec sleep 300").await?;
    let run = rig
        .run("\"$OT\" thread start 'Fix it' --wait --timeout 300\n")
        .await?;
    let agent = rig.file("agent.pid").await?;
    let under = rig.client.command_runs_get(run.id).await?.chats;
    assert_eq!(under.len(), 1);
    assert!(under[0].running);
    assert_eq!(rig.client.chat_count().await?, 0);

    said(&rig, &["automation", "cancel", &run.id.to_string()]).await?;
    assert_eq!(rig.ended(&run).await?.0.status.as_str(), "CANCELLED");
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let page = rig.client.chat_turns(under[0].chat.id, None, None).await?;
        if page.turns[0].turn.status == TurnStatus::Cancelled && gone(&agent)? {
            return Ok(());
        }
        ensure!(tokio::time::Instant::now() < deadline, "it still runs");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A stand-in for a script an example calls: it says it ran, and with what.
fn stand_in(work: &Path, name: &str) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let path = work.join(name);
    std::fs::write(&path, format!("#!/bin/sh\necho \"{name} $*\" >> ran\n"))?;
    Ok(std::fs::set_permissions(
        &path,
        std::fs::Permissions::from_mode(0o755),
    )?)
}

#[tokio::test]
async fn the_bash_example_runs_as_the_docs_and_the_skill_have_it() -> anyhow::Result<()> {
    let script = example(DOC, "release.sh")?;
    assert_eq!(example(SKILL, "release.sh")?, script);
    let rig = Rig::start().await?;
    std::fs::write(rig.work.join("release.sh"), script)?;
    stand_in(&rig.work, "build.sh")?;
    stand_in(&rig.work, "publish.sh")?;
    let automation = rig
        .automation("Release", &with_ot("bash release.sh")?, &every_day())
        .await?;
    let id = create(&rig, automation).await?;
    for (answer, steps) in [("no", 1), ("yes", 2)] {
        let _ = std::fs::remove_file(rig.work.join("ran"));
        let run = rig.client.automation_run_now(id, None).await?.run;
        asking(&rig, &run).await?;
        said(&rig, &["automation", "answer", "publish", answer]).await?;
        completed(&rig, &run).await?;
        let ran = String::from_utf8(read(&rig.work, "ran")?)?;
        assert_eq!(ran.lines().count(), steps, "{ran}");
        assert!(ran.starts_with("build.sh 20"), "{ran}");
        assert_eq!(ran.contains("publish.sh 20"), answer == "yes", "{ran}");
    }
    Ok(())
}

#[tokio::test]
async fn the_state_example_runs_as_the_docs_and_the_skill_have_it() -> anyhow::Result<()> {
    let script = example(DOC, "new-commits.sh")?;
    assert_eq!(example(SKILL, "new-commits.sh")?, script);
    let rig = Rig::start().await?;
    std::fs::write(rig.work.join("new-commits.sh"), script)?;
    stand_in(&rig.work, "report.sh")?;
    git(&rig.work, &["init", "-q", "-b", "main"])?;
    let automation = rig
        .automation("Commits", &with_ot("bash new-commits.sh")?, &every_day())
        .await?;
    let id = create(&rig, automation).await?;
    let (mut before, mut reports) = (String::new(), String::new());
    for name in ["first", "second"] {
        git(&rig.work, &["commit", "-q", "--allow-empty", "-m", name])?;
        let run = rig.client.automation_run_now(id, None).await?.run;
        completed(&rig, &run).await?;
        let cursor = ["state", "get", "cursor", "--automation", "commits"];
        let head = said(&rig, &cursor).await?;
        assert_ne!(head, before);
        reports.push_str(&format!("report.sh {before} {head}\n"));
        assert_eq!(read(&rig.work, "ran")?, reports.as_bytes());
        before = head;
    }
    let run = rig.client.automation_run_now(id, None).await?.run;
    let log = completed(&rig, &run).await?;
    assert!(
        log.contains(&format!("Nothing new since {before}")),
        "{log}"
    );
    assert_eq!(read(&rig.work, "ran")?, reports.as_bytes());
    Ok(())
}

/// An agent that answers every message with the same words.
const AGENT: &str = r#"
echo turn >> turns
echo '{"type":"assistant","message":{"id":"m","role":"assistant","content":[{"type":"text","text":"Likely a bug"}]},"session_id":"s"}'
echo '{"type":"result","subtype":"success","is_error":false,"result":"Likely a bug","session_id":"s","total_cost_usd":0}'
"#;

#[tokio::test]
async fn the_webhook_example_runs_as_the_docs_have_it() -> anyhow::Result<()> {
    let rig = Rig::start_with_agent(AGENT).await?;
    std::fs::write(
        rig.work.join("on-webhook.py"),
        example(DOC, "on-webhook.py")?,
    )?;
    let id = webhook(&rig, "Triage", &with_ot("python3 on-webhook.py")?).await?;
    let run = fire(&rig, id, &json!({"issue": {"number": 42}}).to_string()).await?;
    let log = completed(&rig, &run).await?;
    assert!(log.contains("Likely a bug"), "{log}");
    assert_eq!(read(&rig.work, "triage-42.md")?, b"Likely a bug\n");
    assert_eq!(read(&rig.work, "turns")?, b"turn\n");
    assert_eq!(rig.client.command_runs_chats(run.id).await?.len(), 1);
    Ok(())
}

/// By Run now, which writes the same `item`: the fake tracker of a real `otd` dates what is filed
/// there in the past, so its watch never counts it. `ot-service`'s `item_triggers` covers the watch.
#[tokio::test]
async fn the_issue_example_runs_as_the_docs_have_it() -> anyhow::Result<()> {
    let rig = Rig::start_with_agent_and(AGENT, &["--forge", "fake"]).await?;
    std::fs::write(rig.work.join("triage.py"), example(DOC, "triage.py")?)?;
    let automation = rig
        .automation(
            "Triage",
            &with_ot("python3 triage.py")?,
            &json!({"kind": "issueOpened"}),
        )
        .await?;
    let repository = automation.draft.workspace.repository_id();
    let id = create(&rig, automation).await?;
    let issue = NewIssue {
        title: "$(touch pwned) It breaks".to_owned(),
        ..NewIssue::default()
    };
    let key = rig.client.issues_create(repository, issue, None).await?.key;
    let run = rig
        .client
        .automation_run_now(id, Some(key.clone()))
        .await?
        .run;
    let log = completed(&rig, &run).await?;
    assert!(log.contains("Likely a bug"), "{log}");
    let written = read(&rig.work, &format!("triage-{key}.md"))?;
    assert_eq!(written, b"Likely a bug\n");
    assert!(!rig.work.join("pwned").exists());
    assert_eq!(rig.client.command_runs_chats(run.id).await?.len(), 1);

    // As the docs say it is found again.
    let listed = ["automation", "runs", "--subject", &key, "--tag", "triaged"];
    let listed = said(&rig, &listed).await?;
    assert!(listed.contains(&run.id.to_string()), "{listed}");
    Ok(())
}

#[test]
fn the_docs_and_the_skill_name_both_triggers_and_every_item_field() {
    for (name, text) in [("the docs", DOC), ("the skill", SKILL)] {
        let fields = ITEM_FIELDS.iter().chain(&PULL_REQUEST_FIELDS);
        for word in fields.chain(&["issueOpened", "pullRequestOpened", "issue", "pullRequest"]) {
            assert!(text.contains(&format!("`{word}`")), "{name}: {word}");
        }
        for command in ["ot run subject", "ot run tag", "ot state get"] {
            assert!(text.contains(command), "{name}: {command}");
        }
    }
}

/// Scripts written before the rename call `ot schedule` (plan 73054dd5, R4).
#[tokio::test]
async fn ot_schedule_still_fires_and_is_not_in_the_help() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let automation = webhook(&rig, "Former", "echo fired").await?;
    let id = automation.to_string();
    said(&rig, &["schedule", "fire", &id]).await?;
    let run = started_by(&rig, automation, AutomationRunTrigger::Webhook).await?;
    ensure!(completed(&rig, &run).await?.contains("fired"));

    let help = std::process::Command::new(env!("CARGO_BIN_EXE_ot"))
        .arg("--help")
        .output()?;
    let help = String::from_utf8(help.stdout)?;
    ensure!(help.contains("\n  automation "), "{help}");
    ensure!(!help.contains("\n  schedule "), "{help}");
    ensure!(!help.contains("schedule]"), "{help}");
    Ok(())
}
