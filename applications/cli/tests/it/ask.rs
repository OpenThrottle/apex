//! `ot ask` and what answers it (OT plan 735b50a9): the real `ot` in scripts a real `otd` runs as an
//! automation's command.

use std::process::{Output, Stdio};
use std::time::Duration;

use anyhow::ensure;
use ot_client::OtApiClient as _;
use ot_client::domain::AutomationRun;

use crate::bins;
use crate::loop_cmd::PATIENCE;
use crate::step::{Rig, read};

/// `ot …` against the rig's daemon, as a person's shell runs it.
pub(crate) async fn ot(rig: &Rig, args: &[&str], env: &[(&str, &str)]) -> anyhow::Result<Output> {
    Ok(tokio::process::Command::new(bins::ot()?)
        .args(args)
        .env_remove("OT_CHAT_ID")
        .env_remove("OT_RUN_ID")
        .env_remove("OTD_DB")
        .env("OTD_SOCKET", rig.socket())
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .output()
        .await?)
}

pub(crate) fn err(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Wait until the run waits on a question.
pub(crate) async fn asking(rig: &Rig, run: &AutomationRun) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let now = rig.now(run).await?;
        if now.status.as_str() == "WAITING" {
            return Ok(());
        }
        ensure!(
            now.status.is_open() && tokio::time::Instant::now() < deadline,
            "{now:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_person_answers_with_ot_and_an_agent_cannot() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let run = rig
        .run(
            r#"
answer=$("$OT" ask ship "Ship it?" --choices yes,no --timeout 2d); echo "got $? $answer"
"$OT" ask ship "Ship it?" --choices yes,no --json > again.json; echo "again $?"
"#,
        )
        .await?;
    asking(&rig, &run).await?;
    let listed = ot(&rig, &["automation", "questions"], &[]).await?;
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    assert!(
        listed.contains("ship  Ship it?") && listed.contains("yes, no"),
        "{listed}"
    );

    let yes = [
        "automation",
        "answer",
        "ship",
        "yes",
        "--note",
        "after lunch",
    ];
    for name in ["OT_CHAT_ID", "OT_RUN_ID"] {
        let refused = ot(&rig, &yes, &[(name, "x")]).await?;
        assert_eq!(refused.status.code(), Some(1));
        assert!(err(&refused).contains(name), "{}", err(&refused));
    }
    let agent = ot_client::connect_unix_as_agent(&rig.socket(), None).await?;
    let refused = agent
        .command_runs_answer(run.id, "ship".to_owned(), "yes".to_owned(), None, None)
        .await;
    assert!(refused.is_err(), "{refused:?}");
    asking(&rig, &run).await?;

    let answered = ot(&rig, &yes, &[]).await?;
    assert!(answered.status.success(), "{}", err(&answered));
    let (run, log) = rig.ended(&run).await?;
    assert_eq!(run.status.as_str(), "COMPLETED", "{log}");
    assert!(log.contains("got 0 yes\n"), "{log}");
    assert!(log.contains("note: after lunch"), "{log}");
    assert!(log.contains("again 0"), "{log}");
    let again: serde_json::Value = serde_json::from_slice(&read(&rig.work, "again.json")?)?;
    assert_eq!(
        (&again["choice"], &again["note"], &again["answeredBy"]),
        (&"yes".into(), &"after lunch".into(), &"cli".into())
    );
    assert!(again["answeredAt"].is_i64());
    let late = ot(&rig, &yes, &[]).await?;
    assert!(err(&late).contains("no open question"), "{}", err(&late));
    Ok(())
}

#[tokio::test]
async fn a_question_survives_an_otd_that_was_killed() -> anyhow::Result<()> {
    let mut rig = Rig::start().await?;
    let run = rig
        .run_if_interrupted(
            r#"
echo start >> starts
answer=$("$OT" ask ship "Ship it?" --choices yes,no --timeout 2d) || { echo "gave up $?" >> bad; exit 1; }
echo "$answer" > answer
"#,
            "resume",
        )
        .await?;
    asking(&rig, &run).await?;
    let before = rig.client.command_runs_open_questions().await?;
    rig.otd.kill().await?;
    rig.start_again().await?;
    assert_eq!(rig.file("starts").await?.lines().next(), Some("start"));
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while read(&rig.work, "starts")? != b"start\nstart\n" {
        ensure!(tokio::time::Instant::now() < deadline, "never resumed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    asking(&rig, &run).await?;
    // The same question, with the deadline it had.
    assert_eq!(rig.client.command_runs_open_questions().await?, before);
    let answered = ot(&rig, &["automation", "answer", "ship", "no"], &[]).await?;
    assert!(answered.status.success(), "{}", err(&answered));
    let (run, log) = rig.ended(&run).await?;
    assert_eq!(run.status.as_str(), "COMPLETED", "{:?}: {log}", run.outcome);
    assert_eq!(run.command.map(|c| c.resume_count), Some(0));
    assert_eq!(read(&rig.work, "answer")?, b"no\n");
    assert!(!rig.work.join("bad").exists(), "the first script went on");
    Ok(())
}

#[tokio::test]
async fn a_timeout_a_cancel_and_changed_choices_each_end_it_their_way() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let log = rig
        .completed(
            r#"
"$OT" ask slow "Anyone?" --choices yes,no --timeout 1s; echo "slow $?"
"$OT" ask slow "Anyone?" --choices yes,no --timeout 1d; echo "slow again $?"
"#,
        )
        .await?;
    assert!(log.contains("slow 124\n"), "{log}");
    assert!(log.contains("slow again 124\n"), "{log}");

    // The polite signal, which Windows has not.
    #[cfg(unix)]
    {
        let run = rig
            .run("trap '' TERM\n(trap - TERM; exec \"$OT\" ask ship Ship --choices a,b); echo $? > code\n")
            .await?;
        asking(&rig, &run).await?;
        rig.client.automation_cancel_run(run.id).await?;
        assert_eq!(rig.file("code").await?, "130");
        let (run, _) = rig.ended(&run).await?;
        assert_eq!(run.status.as_str(), "CANCELLED");
    }

    let run = rig
        .run(
            "\"$OT\" ask x X --choices a,b --timeout 1s\n\"$OT\" ask x X --choices a,c; echo on > went-on\n",
        )
        .await?;
    let (run, log) = rig.ended(&run).await?;
    assert_eq!(run.status.as_str(), "FAILED", "{log}");
    let outcome = run.outcome.unwrap_or_default();
    assert!(
        outcome.contains("question \"x\"") && outcome.contains("start it over"),
        "{outcome}"
    );
    assert!(!rig.work.join("went-on").exists(), "{log}");
    Ok(())
}

#[test]
fn help_names_the_codes_and_without_a_run_or_a_terminal_it_says_so() -> anyhow::Result<()> {
    let help = std::process::Command::new(bins::ot()?)
        .args(["ask", "--help"])
        .output()?;
    let help = String::from_utf8_lossy(&help.stdout).into_owned();
    for code in [
        "\n  0    answered",
        "\n  124  nobody",
        "\n  130  the run was cancelled",
    ] {
        assert!(help.contains(code), "{code}: {help}");
    }
    // A session of its own has no terminal, whatever runs this test.
    #[cfg(unix)]
    let mut alone = {
        let mut perl = std::process::Command::new("perl");
        perl.args(["-MPOSIX", "-e", "POSIX::setsid(); exec @ARGV or die"])
            .arg(bins::ot()?);
        perl
    };
    #[cfg(windows)]
    let mut alone = {
        const DETACHED_PROCESS: u32 = 8;
        let mut ot = std::process::Command::new(bins::ot()?);
        std::os::windows::process::CommandExt::creation_flags(&mut ot, DETACHED_PROCESS);
        ot
    };
    let out = alone
        .args(["ask", "ship", "Ship it?", "--choices", "yes,no"])
        .env_remove("OT_COMMAND_RUN_ID")
        .stdin(Stdio::null())
        .output()?;
    assert_eq!(out.status.code(), Some(125), "{out:?}");
    assert!(err(&out).contains("no terminal to ask in"), "{}", err(&out));
    Ok(())
}
