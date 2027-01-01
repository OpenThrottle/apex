//! `ot run subject` and `ot run tag` (OT plan a499dbeb): the real `ot` in a script a real `otd` runs.

use ot_client::OtApiClient as _;
use ot_client::domain::{NewRepository, RunSubject};

use crate::ask::{err, ot};
use crate::automation_runs::said;
use crate::step::Rig;

const ISSUE: &str = "https://github.com/acme/app/issues/42";

#[tokio::test]
async fn a_script_says_what_its_run_is_about() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let app = NewRepository {
        name: "app".to_owned(),
        remote_url: Some("git@github.com:acme/app.git".to_owned()),
        ..NewRepository::default()
    };
    // Its tracker is not signed in, or not there at all: the URL has to do.
    let app = rig.client.repository_register(app).await?.id;
    let script = format!(
        "set -e\n\"$OT\" run subject https://example.com/first\n\"$OT\" run tag nightly flaky\n\
         \"$OT\" run tag flaky --remove\n\
         ! \"$OT\" run tag 1 2 3 4 5 6 7 8 9 10\n\
         ! \"$OT\" run subject 'javascript:alert(1)'\n\
         ! \"$OT\" run subject file:///etc/passwd\n\
         ! OT_CHAT_ID=x \"$OT\" run tag agent\n\
         ! OT_CHAT_ID=x \"$OT\" run subject https://example.com/agent\n\
         \"$OT\" run subject {ISSUE}\n\
         [ -e again ] || {{ touch again; exit 3; }}\n\"$OT\" run tag resumed\n"
    );
    let run = rig.run(&script).await?;
    let (ended, log) = rig.ended(&run).await?;
    let about = |run: &ot_client::domain::AutomationRun| {
        matches!(&run.subject, Some(RunSubject::Issue { repository_id, key, .. })
            if *repository_id == app && key == "42")
    };
    assert!(about(&ended), "{ended:?}\n{log}");
    assert_eq!(ended.tags, ["nightly"], "{log}");
    for why in [
        "at most 10 tags, not 11",
        "a URL must be http or https",
        "OT_CHAT_ID is set",
    ] {
        assert!(log.contains(why), "{why}: {log}");
    }
    let id = run.id.to_string();
    said(&rig, &["automation", "resume", &id]).await?;
    let (ended, log) = rig.ended(&run).await?;
    assert_eq!(ended.status.as_str(), "COMPLETED", "{log}");
    assert!(about(&ended));
    assert_eq!(ended.tags, ["nightly", "resumed"]);

    for filter in [
        ["--subject", ISSUE, "--tag", "nightly"],
        ["--subject", "42", "--tag", "resumed"],
    ] {
        let listed = said(&rig, &[&["automation", "runs"][..], &filter].concat()).await?;
        assert!(
            listed.contains(&id) && listed.contains("about issue 42") && listed.contains("nightly"),
            "{listed}"
        );
    }
    let none = said(&rig, &["automation", "runs", "--subject", "43"]).await?;
    assert_eq!(none, "No runs.\n");

    // It has ended, and a script's leftovers change nothing.
    let late = ot(&rig, &["run", "tag", "late"], &[("OT_COMMAND_RUN_ID", &id)]).await?;
    assert_eq!(late.status.code(), Some(1));
    assert!(err(&late).contains("not running"), "{}", err(&late));
    assert_eq!(rig.now(&run).await?.tags, ["nightly", "resumed"]);
    Ok(())
}

#[test]
fn outside_a_run_nothing_is_changed() -> anyhow::Result<()> {
    for args in [["run", "subject", "ENG-42"], ["run", "tag", "x"]] {
        let by_hand = |chat: &str| {
            std::process::Command::new(env!("CARGO_BIN_EXE_ot"))
                .args(args)
                .env_remove("OT_COMMAND_RUN_ID")
                .env_remove("OT_RUN_ID")
                .env("OT_CHAT_ID", chat)
                .env("OTD_SOCKET", "/nonexistent/otd.sock")
                .output()
        };
        let out = by_hand("")?;
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert!(out.stdout.is_empty());
        assert!(err(&out).contains("not an automation's command run"));
        let agent = by_hand("x")?;
        assert_eq!(agent.status.code(), Some(1));
        assert!(err(&agent).contains("OT_CHAT_ID"));
    }
    Ok(())
}
