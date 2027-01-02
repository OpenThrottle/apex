//! `ot step` (OT plan 735b50a9): the real `ot` in scripts a real `otd` runs as an automation's
//! command, and by hand with no `otd` at all.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context as _, ensure};
use ot_client::domain::{AutomationRun, CheckoutKind, NewAutomation, NewCheckout, NewRepository};
use ot_client::{Client, OtApiClient};
use serde_json::json;

use crate::bins;
use crate::loop_cmd::{Daemon, PATIENCE};

/// `ot step` outside a run, with no `otd` to be found.
fn by_hand(args: &[&str]) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_ot"));
    command
        .arg("step")
        .args(args)
        .env_remove("OT_COMMAND_RUN_ID")
        .env("OTD_SOCKET", "/nonexistent/otd.sock");
    command
}

#[test]
fn by_hand_a_step_is_just_its_command() -> anyhow::Result<()> {
    assert_eq!(by_hand(&["x", "--", "false"]).status()?.code(), Some(1));
    let mut child = by_hand(&["x", "--", "sh", "-c", "cat; echo err >&2; exit 7"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child.stdin.take().context("no stdin")?.write_all(b"in")?;
    let out = child.wait_with_output()?;
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(
        (out.stdout, out.stderr),
        (b"in".to_vec(), b"err\n".to_vec())
    );
    let missing = by_hand(&["x", "--", "no-such-program-here"]).output()?;
    assert_eq!(missing.status.code(), Some(127));
    // The name and the command are both needed.
    assert_eq!(by_hand(&["x"]).output()?.status.code(), Some(2));
    assert_eq!(
        by_hand(&[" ", "--", "true"]).output()?.status.code(),
        Some(2)
    );
    Ok(())
}

#[test]
fn in_a_run_a_step_that_cannot_ask_otd_does_not_run() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let out = by_hand(&["x", "--", "touch", "ran"])
        .env("OT_COMMAND_RUN_ID", "0196a3d4-0000-7000-8000-000000000000")
        .current_dir(dir.path())
        .output()?;
    assert_eq!(out.status.code(), Some(125), "{out:?}");
    assert!(!dir.path().join("ran").exists());
    Ok(())
}

/// A daemon and the folder its commands run in.
pub(crate) struct Rig {
    dir: tempfile::TempDir,
    pub(crate) work: PathBuf,
    pub(crate) client: Client,
    pub(crate) otd: Daemon,
    args: &'static [&'static str],
}

impl Rig {
    pub(crate) async fn start() -> anyhow::Result<Self> {
        Self::start_in(tempfile::tempdir()?, &[]).await
    }

    /// One a phone can pair with.
    pub(crate) async fn start_for_phones() -> anyhow::Result<Self> {
        Self::start_in(tempfile::tempdir()?, &["--tcp", "127.0.0.1:0"]).await
    }

    /// With `transcript` as the only Claude Code session on the machine.
    pub(crate) async fn start_with_transcript(transcript: &str) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let project = dir.path().join("claude-config/projects/p");
        std::fs::create_dir_all(&project)?;
        std::fs::write(project.join("s.jsonl"), transcript)?;
        Self::start_in(dir, &[]).await
    }

    /// With `agent`, a shell script, in place of the `claude` CLI.
    pub(crate) async fn start_with_agent(agent: &str) -> anyhow::Result<Self> {
        Self::start_with_agent_and(agent, &[]).await
    }

    /// [`Rig::start_with_agent`] with extra `otd` arguments.
    pub(crate) async fn start_with_agent_and(
        agent: &str,
        args: &'static [&'static str],
    ) -> anyhow::Result<Self> {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("fake-claude");
        // The first line answers the daemon's look at the account.
        let probe = "case \"$1\" in --version) echo '0.0.0 (fake)'; exit 0;; auth) exit 1;; esac";
        std::fs::write(&path, format!("#!/bin/sh\n{probe}\n{agent}"))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        Self::start_in(dir, args).await
    }

    async fn start_in(
        dir: tempfile::TempDir,
        args: &'static [&'static str],
    ) -> anyhow::Result<Self> {
        let work = dir.path().canonicalize()?.join("work");
        std::fs::create_dir_all(&work)?;
        let otd = Daemon::start_with(dir.path(), 1, args).await?;
        let client = otd.client().await?;
        Ok(Self {
            dir,
            work,
            client,
            otd,
            args,
        })
    }

    pub(crate) fn socket(&self) -> PathBuf {
        self.otd.socket.clone()
    }

    /// Start `otd` again after it was killed.
    pub(crate) async fn start_again(&mut self) -> anyhow::Result<()> {
        self.otd = Daemon::start_with(self.dir.path(), 1, self.args).await?;
        self.client = self.otd.client().await?;
        Ok(())
    }

    /// Run `script`, in which `$OT` is the `ot` under test.
    pub(crate) async fn run(&self, script: &str) -> anyhow::Result<AutomationRun> {
        self.run_if_interrupted(script, "fail").await
    }

    pub(crate) async fn run_if_interrupted(
        &self,
        script: &str,
        if_interrupted: &str,
    ) -> anyhow::Result<AutomationRun> {
        let name = format!("s{}", std::fs::read_dir(&self.work)?.count());
        let file = self.work.join(format!("{name}.sh"));
        let ot = bins::ot()?;
        std::fs::write(&file, format!("OT='{}'\n{script}", ot.display()))?;
        let every_day = json!({"kind": "interval", "every": 23, "unit": "hours"});
        let mut automation = self
            .automation(&name, &format!("sh {name}.sh"), &every_day)
            .await?;
        automation.draft.if_interrupted = if_interrupted.parse()?;
        let item = self.client.automation_create(automation).await?;
        Ok(self
            .client
            .automation_run_now(item.automation.id, None)
            .await?
            .run)
    }

    /// An automation that runs `command` in the work folder, not saved yet.
    pub(crate) async fn automation(
        &self,
        name: &str,
        command: &str,
        spec: &serde_json::Value,
    ) -> anyhow::Result<NewAutomation> {
        let (repository, checkout) = match self.client.checkout_list(None).await?.first() {
            Some(first) => (first.repository_id, first.id),
            None => {
                let repository = self
                    .client
                    .repository_register(NewRepository {
                        id: None,
                        name: "work".to_owned(),
                        remote_url: None,
                        default_branch: Some("main".to_owned()),
                    })
                    .await?;
                let made = self
                    .client
                    .checkout_register(NewCheckout {
                        repository_id: repository.id,
                        kind: CheckoutKind::Primary,
                        path: self.work.display().to_string(),
                        branch: Some("main".to_owned()),
                        display_name: None,
                        foreign_skill_injection_enabled: false,
                        managed: false,
                    })
                    .await?;
                (repository.id, made.id)
            }
        };
        Ok(serde_json::from_value(json!({
            "name": name,
            "action": {"kind": "command", "command": command},
            "workspace": {
                "kind": "checkout", "repositoryId": repository, "checkoutId": checkout,
            },
            "spec": spec,
            "timezone": "UTC",
        }))?)
    }

    pub(crate) async fn now(&self, run: &AutomationRun) -> anyhow::Result<AutomationRun> {
        let page = self
            .client
            .automation_runs(Some(run.automation_id), None, None, None, None)
            .await?;
        page.items
            .into_iter()
            .find(|item| item.id == run.id)
            .context("the run is gone")
    }

    /// The run once it has ended, and its log.
    pub(crate) async fn ended(
        &self,
        run: &AutomationRun,
    ) -> anyhow::Result<(AutomationRun, String)> {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let now = self.now(run).await?;
            if !now.status.is_open() {
                let log = now.command.as_ref().and_then(|c| c.log_path.clone());
                let log = std::fs::read(log.context("no log")?)?;
                return Ok((now, String::from_utf8_lossy(&log).into_owned()));
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "still {:?}",
                now.status
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub(crate) async fn completed(&self, script: &str) -> anyhow::Result<String> {
        let run = self.run(script).await?;
        let (run, log) = self.ended(&run).await?;
        ensure!(
            run.status.as_str() == "COMPLETED",
            "{:?}: {log}",
            run.outcome
        );
        Ok(log)
    }

    pub(crate) async fn file(&self, name: &str) -> anyhow::Result<String> {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            if let Ok(text) = std::fs::read_to_string(self.work.join(name))
                && text.ends_with('\n')
            {
                return Ok(text.trim().to_owned());
            }
            ensure!(tokio::time::Instant::now() < deadline, "no {name}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

pub(crate) fn gone(pid: &str) -> anyhow::Result<bool> {
    let out = std::process::Command::new("kill")
        .args(["-0", pid])
        .output()?;
    Ok(!out.status.success())
}

pub(crate) fn read(folder: &Path, name: &str) -> anyhow::Result<Vec<u8>> {
    std::fs::read(folder.join(name)).with_context(|| name.to_owned())
}

#[tokio::test]
async fn a_finished_step_is_not_run_again_and_prints_the_same_bytes() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let log = rig
        .completed(
            r#"
build() { "$OT" step build -- sh -c 'echo ran >> count; printf "a\377\000b\n\n"'; }
build > first && build > second
big() { "$OT" step big -- sh -c 'echo ran >> bigs; head -c 1500000 /dev/zero'; }
big > big1; echo "first big $?"; big > big2; echo "second big $?"
"#,
        )
        .await?;
    assert_eq!(read(&rig.work, "first")?, b"a\xff\x00b\n\n");
    assert_eq!(read(&rig.work, "second")?, b"a\xff\x00b\n\n");
    assert_eq!(read(&rig.work, "count")?, b"ran\n");
    // One over the limit still succeeds, and says on a rerun that its copy is cut.
    assert!(
        log.contains("first big 0") && log.contains("second big 0"),
        "{log}"
    );
    assert_eq!(read(&rig.work, "big1")?.len(), 1_500_000);
    assert_eq!(read(&rig.work, "big2")?.len(), 1024 * 1024);
    assert_eq!(read(&rig.work, "bigs")?, b"ran\n");
    assert_eq!(log.matches("is cut").count(), 1, "{log}");
    Ok(())
}

#[tokio::test]
async fn a_failed_step_gives_its_code_to_the_script_and_runs_again() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let log = rig
        .completed(
            r#"
try() { "$OT" step flaky -- sh -c 'echo try >> tries; [ "$(wc -l < tries)" -ge 3 ] || exit 7'; }
try; echo "one $?"; try; echo "two $?"; try; echo "three $?"; try; echo "four $?"
"$OT" step missing -- no-such-program-here; echo "missing $?"
"$OT" step killed -- sh -c 'kill -9 $$'; echo "killed $?"
"#,
        )
        .await?;
    for line in [
        "one 7",
        "two 7",
        "three 0",
        "four 0",
        "missing 127",
        "killed 137",
    ] {
        assert!(log.lines().any(|l| l == line), "{line}: {log}");
    }
    assert_eq!(read(&rig.work, "tries")?, b"try\ntry\ntry\n");
    Ok(())
}

#[tokio::test]
async fn a_finished_step_with_another_command_fails_the_run_and_names_it() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let run = rig
        .run("\"$OT\" step deploy -- echo a b\n\"$OT\" step deploy -- echo 'a b'; echo on > went-on\n")
        .await?;
    let (run, log) = rig.ended(&run).await?;
    assert_eq!(run.status.as_str(), "FAILED", "{log}");
    assert!(
        run.outcome
            .as_deref()
            .is_some_and(|o| o.contains("\"deploy\"") && o.contains("start it over")),
        "{:?}",
        run.outcome
    );
    let changed = run.command.and_then(|command| command.changed_step);
    assert_eq!(changed.as_deref(), Some("deploy"));
    assert!(
        !rig.work.join("went-on").exists(),
        "the script went on: {log}"
    );
    Ok(())
}

#[tokio::test]
async fn steps_run_side_by_side_but_never_two_of_one_name() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    // Each of the first two waits for the other, so one at a time would never end.
    let log = rig
        .completed(
            r#"
"$OT" step left -- sh -c 'touch l; until [ -e r ]; do sleep 0.05; done; echo left' > left.out &
"$OT" step right -- sh -c 'touch r; until [ -e l ]; do sleep 0.05; done; echo right' > right.out &
wait
"$OT" step same -- sh -c 'touch held; until [ -e go ]; do sleep 0.05; done' &
until [ -e held ]; do sleep 0.05; done
"$OT" step same -- echo twice; echo "same $?"
touch go; wait
"$OT" step crashed -- sh -c 'touch up; exec sleep 300' & crashed=$!
until [ -e up ]; do sleep 0.05; done
kill -9 $crashed; wait $crashed
"$OT" step crashed -- echo again; echo "crashed $?"
"#,
        )
        .await?;
    assert_eq!(read(&rig.work, "left.out")?, b"left\n");
    assert_eq!(read(&rig.work, "right.out")?, b"right\n");
    assert!(log.contains("still running in this run"), "{log}");
    assert!(log.lines().any(|line| line == "same 125"), "{log}");
    assert!(!log.contains("twice"), "{log}");
    assert!(log.lines().any(|line| line == "crashed 0"), "{log}");
    Ok(())
}

#[tokio::test]
async fn a_signal_reaches_the_steps_command() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let run = rig
        .run("\"$OT\" step wait -- sh -c 'echo $$ > pid; exec sleep 300'\n")
        .await?;
    let pid = rig.file("pid").await?;
    assert!(!gone(&pid)?);
    rig.client.automation_cancel_run(run.id).await?;
    let (run, _) = rig.ended(&run).await?;
    assert_eq!(run.status.as_str(), "CANCELLED");
    for _ in 0..100 {
        if gone(&pid)? {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(gone(&pid)?);

    // One sent to `ot step` alone, too.
    let log = rig
        .completed(
            r#"
"$OT" step trap -- sh -c 'trap "exit 9" TERM; touch ready; while :; do sleep 0.05; done' & step=$!
until [ -e ready ]; do sleep 0.05; done
kill -TERM $step; wait $step; echo "trapped $?"
"#,
        )
        .await?;
    assert!(log.lines().any(|line| line == "trapped 9"), "{log}");
    Ok(())
}

#[tokio::test]
async fn a_step_ends_when_its_reader_or_its_command_does() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let log = rig
        .completed(
            r#"
"$OT" step endless -- yes | head -n 1
"$OT" step server -- sh -c 'sleep 300 & echo up'; echo "server $?"
"$OT" step server -- sh -c 'sleep 300 & echo up'
"#,
        )
        .await?;
    assert_eq!(log, "y\nup\nserver 0\nup\n");
    Ok(())
}

#[tokio::test]
async fn a_run_whose_otd_was_killed_resumes_without_its_finished_step_or_a_second_copy()
-> anyhow::Result<()> {
    let mut rig = Rig::start().await?;
    // The first copy ignores the polite signal, as do its children.
    let run = rig
        .run_if_interrupted(
            r#"
[ -e pid ] && kill -0 "$(cat pid)" 2>/dev/null && echo two at once >> overlap
[ -e step.pid ] && kill -0 "$(cat step.pid)" 2>/dev/null && echo two at once >> overlap
[ -e pid ] || trap '' TERM
echo $$ > pid
"$OT" step one -- sh -c 'echo one | tee -a ones'
"$OT" step two -- sh -c 'echo two >> twos; [ -e step.pid ] && exit 0; echo $$ > step.pid; exec sleep 300'
"$OT" step three -- sh -c 'echo three >> threes'
"#,
            "resume",
        )
        .await?;
    let step = rig.file("step.pid").await?;
    rig.otd.kill().await?;
    assert!(!gone(&step)?, "the crash leaves it running");
    rig.start_again().await?;
    let (run, log) = rig.ended(&run).await?;
    assert_eq!(run.status.as_str(), "COMPLETED", "{:?}: {log}", run.outcome);
    assert_eq!(run.command.map(|c| c.resume_count), Some(1));
    assert_eq!(read(&rig.work, "ones")?, b"one\n");
    assert_eq!(read(&rig.work, "twos")?, b"two\ntwo\n");
    assert_eq!(read(&rig.work, "threes")?, b"three\n");
    assert!(!rig.work.join("overlap").exists());
    assert!(gone(&step)?);
    // Its first output is still there, and the saved step printed it again.
    assert_eq!(
        log.lines().filter(|line| *line == "one").count(),
        2,
        "{log}"
    );
    Ok(())
}

#[tokio::test]
async fn a_resumed_script_waits_for_the_thread_it_started_before() -> anyhow::Result<()> {
    // Cut off by the restart once, then done.
    let mut rig = Rig::start_with_agent(
        r#"
echo turn >> turns
[ "$(wc -l < turns)" -gt 1 ] || exec sleep 300
echo '{"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"s","total_cost_usd":0}'
"#,
    )
    .await?;
    let run = rig
        .run_if_interrupted(
            r#"
"$OT" step start -- "$OT" thread start "Fix it" > started
"$OT" thread start --access full-access "Fix it" 2> refused; echo "refused $?"
chat=$(awk '$1 == "chat" {print $2}' started); turn=$(awk '$1 == "turn" {print $2}' started)
echo waiting > waiting
"$OT" thread wait "$chat" --turn "$turn" --timeout 60; echo "waited $?"
"#,
            "resume",
        )
        .await?;
    rig.file("waiting").await?;
    rig.file("turns").await?;
    let refused = String::from_utf8(read(&rig.work, "refused")?)?;
    assert!(refused.contains("supervised"), "{refused}");
    rig.otd.kill().await?;
    rig.start_again().await?;
    let (ended, log) = rig.ended(&run).await?;
    assert_eq!(ended.status.as_str(), "COMPLETED", "{log}");
    assert!(log.contains("waited 0"), "{log}");
    assert!(log.contains("refused 1"), "{log}");
    assert_eq!(read(&rig.work, "turns")?, b"turn\nturn\n");
    assert_eq!(rig.client.command_runs_chats(run.id).await?.len(), 1);
    assert_eq!(rig.client.chat_count().await?, 0);
    Ok(())
}

#[tokio::test]
async fn a_script_that_always_kills_otd_stops_after_three_resumes() -> anyhow::Result<()> {
    let mut rig = Rig::start().await?;
    let say_pid = |rig: &Rig| -> anyhow::Result<()> {
        let pid = rig.otd.pid().context("otd has gone")?;
        std::fs::write(rig.work.join("next"), pid.to_string())?;
        Ok(std::fs::rename(
            rig.work.join("next"),
            rig.work.join("otd.pid"),
        )?)
    };
    say_pid(&rig)?;
    let run = rig
        .run_if_interrupted(
            r#"
echo start >> starts; touch killed
while [ "$(cat otd.pid)" = "$(cat killed)" ]; do sleep 0.02; done
cp otd.pid killed; kill -9 "$(cat otd.pid)"; sleep 300
"#,
            "resume",
        )
        .await?;
    for _ in 0..4 {
        rig.otd.killed().await?;
        rig.start_again().await?;
        say_pid(&rig)?;
    }
    let (run, _) = rig.ended(&run).await?;
    assert_eq!(run.status.as_str(), "INTERRUPTED");
    let outcome = run.outcome.unwrap_or_default();
    assert!(outcome.contains("after 3 automatic resumes"), "{outcome}");
    assert_eq!(read(&rig.work, "starts")?, b"start\n".repeat(4));
    Ok(())
}
