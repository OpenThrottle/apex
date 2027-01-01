use ot_client::domain::{AutomationRunStatus, IssueTrackerKind, RepositoryId};

use super::*;
use crate::automations::tests::run;

const NOW: i64 = 1_796_126_400_000;

fn about(number: &str) -> RunSubject {
    RunSubject::Issue {
        repository_id: RepositoryId::new_v7(),
        tracker: IssueTrackerKind::GitHub,
        key: number.to_owned(),
        title: "Fix the login".to_owned(),
        url: format!("https://github.com/o/apex/issues/{number}"),
    }
}

fn tagged() -> AutomationRun {
    AutomationRun {
        subject: Some(about("42")),
        tags: vec!["triage".to_owned()],
        ..run(AutomationId::new_v7(), AutomationRunStatus::Completed, None)
    }
}

/// The page asked for: its query, its generation, its limit and whether it is a later one.
fn asked(effects: &[Effect]) -> (AutomationRunsReader, AutomationRunsQuery, u64, u32, bool) {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::LoadRunsWhere {
                reader,
                query,
                after,
                limit,
                generation,
            } => Some((*reader, query.clone(), *generation, *limit, after.is_some())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("a page: {effects:?}"))
}

fn answer(effects: &[Effect], runs: Vec<AutomationRun>, next: bool) -> Event {
    let (reader, query, generation, _, more) = asked(effects);
    let next = next.then(|| Cursor::new(UnixMillis(NOW), AutomationId::new_v7()));
    Event::Loaded {
        reader,
        query,
        generation,
        more,
        outcome: Ok(Page { items: runs, next }),
    }
}

fn view(screen: &AutomationRunsScreen) -> AutomationRunsView {
    screen.view(NOW, &|_| Some("Triage".to_owned()), &|_| None)
}

#[test]
fn a_runs_subject_and_tags_open_the_runs_that_share_them() {
    let row = run_row(&tagged(), NOW, None, &|_| None);
    let subject = row.subject.expect("a subject");
    assert_eq!(subject.label, "#42 Fix the login");
    let Intent::OpenAutomationRuns { filter } = subject.intent else {
        panic!("it opens the runs");
    };
    assert!(filter.tag.is_none());
    let mut screen = AutomationRunsScreen::new(filter, true);
    let (_, query, ..) = asked(&screen.refresh());
    assert!(
        matches!(query.subject, Some(RunSubjectName::Issue { key, .. }) if key == "42"),
        "the issue, not its text"
    );
    let drawn = view(&screen);
    assert_eq!(drawn.subject_label.as_deref(), Some("#42 Fix the login"));
    assert_eq!(drawn.toolbar.secondary[0].label, "Open issue");
    assert_eq!(
        row.tags[0].intent,
        Intent::OpenAutomationRuns {
            filter: AutomationRunsFilter::of_tag("triage")
        }
    );
    let chat = ChatId::new_v7();
    let thread = RunSubject::Thread { chat_id: chat };
    let named = AutomationRunsSubject::of(&thread, &|id| (id == chat).then(|| "Login".to_owned()));
    assert_eq!(named.label(), "Login");
}

#[test]
fn a_change_reads_again_what_was_loaded_and_once_more_when_one_came_meanwhile() {
    let mut screen = AutomationRunsScreen::new(AutomationRunsFilter::default(), true);
    let first = screen.refresh();
    assert!(first.contains(&Effect::LoadAutomationRunTags));
    assert_eq!(
        view(&screen).empty_message.as_deref(),
        Some("Loading runs…")
    );
    screen.update(answer(&first, vec![tagged(); 1], true));
    let drawn = view(&screen);
    assert_eq!(drawn.runs[0].automation_name.as_deref(), Some("Triage"));
    assert!(drawn.can_load_more);

    let more = screen.input(AutomationRunsInput::LoadMore);
    assert!(asked(&more).4);
    let changed = screen.refresh();
    assert!(
        !changed
            .iter()
            .any(|e| matches!(e, Effect::LoadRunsWhere { .. }))
    );
    let later: Vec<_> = (0..70).map(|_| tagged()).collect();
    let again = screen.update(answer(&more, later, false));
    let (.., limit, later) = asked(&again);
    assert_eq!((limit, later), (71, false), "every row that shows");
    screen.update(answer(&again, Vec::new(), false));
    assert_eq!(
        view(&screen).empty_message.as_deref(),
        Some("No automation has run yet.")
    );
}

#[test]
fn a_filter_asks_afresh_and_says_when_what_was_typed_is_no_subject() {
    let mut screen = AutomationRunsScreen::new(AutomationRunsFilter::default(), true);
    let first = screen.refresh();
    let tag = Some("nightly".to_owned());
    let filtered = screen.input(AutomationRunsInput::SetTag { tag: tag.clone() });
    assert_eq!(asked(&filtered).1.tag, tag);
    screen.update(answer(&first, vec![tagged()], false));
    assert!(
        view(&screen).runs.is_empty(),
        "an answer to what was asked before"
    );
    screen.update(answer(&filtered, Vec::new(), false));
    let drawn = view(&screen);
    assert_eq!(drawn.empty_message.as_deref(), Some("No run matches."));
    assert!(drawn.tags[1].selected && drawn.can_clear_filters);

    let typed = screen.input(AutomationRunsInput::SetSubject {
        text: "what?".to_owned(),
    });
    let (reader, query, generation, ..) = asked(&typed);
    screen.update(Event::Loaded {
        reader,
        query,
        generation,
        more: false,
        outcome: Err(ClientFailure::new(
            FailureKind::Invalid,
            "write an issue's key".to_owned(),
        )),
    });
    let drawn = view(&screen);
    assert_eq!(drawn.empty_message.as_deref(), Some("write an issue's key"));
    assert_eq!((drawn.banner, drawn.subject_text.as_str()), (None, "what?"));
    screen.input(AutomationRunsInput::ClearFilters);
    assert!(!view(&screen).can_clear_filters);
}

#[test]
fn a_page_lists_the_runs_about_it_and_nothing_without_one() {
    let subject = RunSubjectName::PullRequest {
        repository_id: RepositoryId::new_v7(),
        number: 7,
    };
    let filter = || AutomationRunsSubject::Text {
        text: "7".to_owned(),
    };
    let mut about = RunsAbout::default();
    about.set_online(true);
    assert!(about.refresh().is_empty(), "no page yet");
    let first = about.show(subject.clone());
    let drawn = |about: &RunsAbout| about.view(&subject, filter(), NOW, &|_| None);
    assert_eq!(drawn(&about), None);
    about.update(answer(&first, Vec::new(), false));
    assert_eq!(drawn(&about), None, "no run, no section");

    let runs: Vec<_> = (0..5).map(|_| tagged()).collect();
    let changed = about.refresh();
    about.update(answer(&changed, runs, true));
    let list = drawn(&about).expect("a section");
    assert_eq!(list.runs.len(), 5);
    assert!(list.runs[0].subject.is_none() && list.all.is_some());

    let other = RunSubjectName::Thread {
        chat_id: ChatId::new_v7(),
    };
    about.show(other.clone());
    assert_eq!(drawn(&about), None);
    assert_eq!(about.view(&other, filter(), NOW, &|_| None), None);
}
