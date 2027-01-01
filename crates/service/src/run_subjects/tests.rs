use ot_api::domain::{AutomationId, NewAutomation, NewRepository};
use serde_json::json;

use super::*;
use crate::item_watch::tests::Rig;

fn text(text: impl Into<String>) -> RunSubjectName {
    RunSubjectName::Text { text: text.into() }
}

#[test]
fn a_url_names_its_item_wherever_it_is_from() -> anyhow::Result<()> {
    let at = |remote: &str| Place::repository(remote).expect("a remote");
    let project = Place::AzureProject("acme".to_owned(), "my app".to_owned());
    let cases = [
        (
            "https://github.com/Acme/App/issues/42#issuecomment-1",
            Named::Issue(at("git@github.com:acme/app.git"), "42".to_owned()),
        ),
        (
            "https://github.com/acme/issues/issues/42",
            Named::Issue(at("https://github.com/acme/issues"), "42".to_owned()),
        ),
        (
            "https://gitlab.com/g/sub/app/-/issues/42",
            Named::Issue(at("https://gitlab.com/g/sub/app"), "42".to_owned()),
        ),
        (
            "https://gitlab.com/g/sub/app/-/merge_requests/7?x=1",
            Named::PullRequest(at("https://gitlab.com/g/sub/app"), 7),
        ),
        (
            "https://codeberg.org/o/r/pulls/7",
            Named::PullRequest(at("https://codeberg.org/o/r"), 7),
        ),
        (
            "https://dev.azure.com/acme/My%20App/_git/web/pullrequest/7",
            Named::PullRequest(at("https://acme.visualstudio.com/My%20App/_git/web"), 7),
        ),
        (
            "https://dev.azure.com/acme/My%20App/_workitems/edit/42",
            Named::Issue(project.clone(), "42".to_owned()),
        ),
        (
            "https://acme.visualstudio.com/My%20App/_workitems/edit/42",
            Named::Issue(project, "42".to_owned()),
        ),
        (
            "https://linear.app/acme/issue/eng-42/the-crash",
            Named::Issue(Place::Linear, "ENG-42".to_owned()),
        ),
        (
            "https://acme.atlassian.net/browse/KEY-1",
            Named::Issue(
                Place::Jira("acme.atlassian.net".to_owned()),
                "KEY-1".to_owned(),
            ),
        ),
    ];
    for (url, item) in cases {
        assert_eq!(named(&Url::parse(url)?), Some(item), "{url}");
    }
    for page in ["https://example.com/", "https://github.com/acme/app/pulls"] {
        assert_eq!(named(&Url::parse(page)?), None, "{page}");
    }
    Ok(())
}

#[test]
fn only_a_key_or_a_web_address_is_a_subject() {
    for bad in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "JavaScript:x",
        "ftp://a.b/",
    ] {
        let why = written(bad).expect_err(bad);
        assert!(why.message().contains("http or https"), "{why:?}");
    }
    for bad in [
        "",
        "the crash",
        "https://",
        "https://me:secret@example.com/",
    ] {
        assert!(written(bad).is_err(), "{bad}");
    }
}

/// An automation's command run in the rig's repository.
async fn run(rig: &Rig) -> anyhow::Result<AutomationRunId> {
    let mut draft =
        serde_json::to_value(rig.draft(json!({"kind": "interval", "every": 1, "unit": "hours"}))?)?;
    draft["action"] = json!({"kind": "command", "command": "true"});
    draft["prompt"] = json!("");
    draft["driver"] = json!("");
    let new = NewAutomation {
        id: Some(AutomationId::new_v7()),
        draft: serde_json::from_value(draft)?,
        enabled: true,
        imported_cron: None,
        idempotency_key: None,
    };
    let (store, now) = (&rig.service.store, rig.service.now());
    let id = store.create_automation(new, now).await?.id;
    let run = AutomationRunId::new_v7();
    store
        .fire_command(id, run, AutomationRunTrigger::RunNow, now, now)
        .await?;
    Ok(run)
}

#[tokio::test]
async fn an_issues_key_and_its_url_find_the_same_runs() -> anyhow::Result<()> {
    let mut rig = Rig::start().await?;
    let remote = |name: &str| NewRepository {
        name: name.to_owned(),
        remote_url: Some(format!("git@github.com:acme/{name}.git")),
        ..NewRepository::default()
    };
    let store = rig.service.store.clone();
    let other = store.register_repository(remote("other")).await?.id;
    rig.repository = store.register_repository(remote("web")).await?.id;
    let run = run(&rig).await?;
    let service = &rig.service;
    let key = rig.open_issue("bob");

    let by_key = service.subject_of(run, &text(format!("#{key}"))).await?;
    let url = format!("https://github.com/acme/web/issues/{key}");
    let by_url = service.subject_of(run, &text(&url)).await?;
    assert_eq!(by_key, by_url);
    assert!(
        matches!(&by_url, RunSubject::Issue { repository_id, title, .. }
            if *repository_id == rig.repository && title == "It breaks"),
        "{by_url:?}"
    );
    let typed = RunSubjectName::Issue {
        repository_id: rig.repository,
        key: key.clone(),
    };
    for name in [text(&key), text(&url), typed] {
        let found = service.subject_references(&name).await?;
        assert!(found.contains(&by_key.reference()), "{name:?}: {found:?}");
    }
    // Another repository's issue of that number is another issue.
    let elsewhere = format!("https://github.com/acme/other/issues/{key}");
    let found = service.subject_references(&text(&elsewhere)).await?;
    assert!(!found.contains(&by_key.reference()), "{found:?}");
    let there = service.subject_of(run, &text(&elsewhere)).await?;
    assert!(matches!(there, RunSubject::Issue { repository_id, .. } if repository_id == other));

    // One that cannot be read counts by its URL, and by its key only when it is there.
    let gone = "https://github.com/acme/web/issues/9999";
    let unread = service.subject_of(run, &text(gone)).await?;
    assert!(
        matches!(&unread, RunSubject::Issue { key, title, .. } if key == "9999" && title.is_empty())
    );
    assert!(service.subject_of(run, &text("9999")).await.is_err());

    let page = "https://example.com/report?day=1";
    let subject = service.subject_of(run, &text(page)).await?;
    assert_eq!(
        subject,
        RunSubject::Url {
            url: page.to_owned()
        }
    );
    let found = service.subject_references(&text(page)).await?;
    assert_eq!(found, [subject.reference()]);
    let stray = text("https://github.com/who/knows/issues/1");
    let stray = service.subject_of(run, &stray).await?;
    assert!(matches!(stray, RunSubject::Url { .. }));
    Ok(())
}
