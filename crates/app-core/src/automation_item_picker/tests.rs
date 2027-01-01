use ot_client::domain::{IssueTrackerKind, IssueUser};

use super::*;
use crate::automations::tests::item;
use crate::client::FailureKind;

fn picker(spec: serde_json::Value) -> (ItemPicker, Vec<Effect>) {
    let mut automation = item("Triage", 1, true);
    automation.automation.draft.spec = serde_json::from_value(spec).expect("a spec");
    ItemPicker::open(&automation, "apex".to_owned()).expect("it asks")
}

fn pulls() -> serde_json::Value {
    serde_json::json!({"kind": "pullRequestOpened", "authors": {"kind": "anyone"}})
}

fn issues() -> serde_json::Value {
    serde_json::json!({"kind": "issueOpened", "authors": {"kind": "anyone"}})
}

fn pull(number: u64, title: &str, state: &str) -> RepositoryPullRequest {
    serde_json::from_value(serde_json::json!({
        "number": number, "title": title, "state": state, "author": "octo",
        "branch": "fix", "url": format!("https://github.com/o/apex/pull/{number}"),
    }))
    .expect("a pull request")
}

fn asked(effects: &[Effect]) -> AutomationItemsQuery {
    match effects {
        [Effect::LoadAutomationItems { query, .. }] => query.clone(),
        other => panic!("one search: {other:?}"),
    }
}

#[test]
fn it_lists_the_open_ones_first_and_takes_a_number_it_does_not_list() {
    let (mut picker, effects) = picker(pulls());
    let first = asked(&effects);
    assert!(picker.view(true).loading);
    let found = AutomationItemsFound::PullRequests(vec![
        pull(7, "Done", "merged"),
        pull(9, "Fix the login", "open"),
    ]);
    picker.found(picker.automation_id(), &first, Ok(found));

    let view = picker.view(true);
    let rows: Vec<_> = view.rows.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(rows, ["#9 Fix the login", "#7 Done"]);
    assert_eq!(view.rows[1].detail.as_deref(), Some("Merged \u{b7} octo"));
    assert!(!view.loading && view.disabled_reason.is_none());

    for typed in ["#3", "3", "https://github.com/o/apex/pull/3"] {
        assert!(picker.set_query(typed).is_empty(), "no search for {typed}");
        assert_eq!(picker.view(true).rows[0].key, "3", "{typed}");
    }
    picker.set_query("7");
    let rows = picker.view(true).rows;
    assert_eq!((rows.len(), rows[0].title.as_str()), (2, "#7 Done"));
    assert!(picker.view(false).disabled_reason.is_some());
}

#[test]
fn a_search_adds_what_the_first_page_did_not_hold() {
    let (mut picker, effects) = picker(issues());
    let first = asked(&effects);
    let search = asked(&picker.set_query("login"));
    assert_eq!(search.issue_filter().query, "login");
    let issue = |key: &str, title: &str| ot_client::domain::IssueSummary {
        tracker: IssueTrackerKind::Linear,
        key: key.to_owned(),
        title: title.to_owned(),
        opened_by: Some(IssueUser::named("bob")),
        ..serde_json::from_value(serde_json::json!({
            "tracker": "linear", "key": "x", "title": "x", "url": "x",
            "state": { "name": "Open", "category": "open" }
        }))
        .expect("an issue")
    };
    let list = |issues| {
        Ok(AutomationItemsFound::Issues(IssueList {
            tracker: IssueTrackerKind::Linear,
            issues,
        }))
    };
    let id = picker.automation_id();
    picker.found(id, &first, list(vec![issue("ENG-1", "One")]));
    assert!(picker.view(true).loading, "the search is still out");
    picker.found(id, &search, list(vec![issue("ENG-9", "The login")]));
    let view = picker.view(true);
    let keys: Vec<_> = view.rows.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(keys, ["ENG-1", "ENG-9"]);
    assert!(!view.loading);

    // An answer to what is no longer asked, or for another automation, is dropped.
    picker.set_query("other");
    picker.found(id, &search, list(vec![issue("ENG-5", "Late")]));
    picker.found(
        AutomationId::new_v7(),
        &first,
        list(vec![issue("ENG-6", "Not ours")]),
    );
    assert_eq!(picker.view(true).rows.len(), 2);
}

#[test]
fn a_service_that_cannot_be_asked_still_takes_a_key() {
    let (mut picker, effects) = picker(issues());
    let failure = ClientFailure::new(FailureKind::Invalid, "sign in to gh".to_owned());
    picker.found(picker.automation_id(), &asked(&effects), Err(failure));
    let view = picker.view(true);
    assert_eq!(view.error.as_deref(), Some("sign in to gh"));
    assert!(!view.loading && view.rows.is_empty());
    picker.set_query("eng-4");
    assert_eq!(picker.view(true).rows[0].key, "ENG-4");
}
