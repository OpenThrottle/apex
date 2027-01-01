use ot_client::domain::{
    AutomationSpec, ChatAccess, IssueTrackerKind, IssueUser, ItemAuthors, NEW_ISSUE_PROMPT,
    NEW_PULL_REQUEST_PROMPT,
};
use ot_client::{FieldError, ItemSourceInfo};

use super::super::tests::{Rig, rig};
use super::super::{
    AutomationActionKind, AutomationCommandInput, AutomationEditorView, AutomationOverlapKind,
    AutomationSave, Event,
};
use super::*;
use crate::automation_editor::{AutomationExample, AutomationTriggerKind as Kind};
use crate::automations::tests::{NOW, item};
use crate::client::ClientFailure;
use crate::common::Clock;

fn kind(rig: &mut Rig, kind: Kind) -> Vec<Effect> {
    rig.screen.user_update(Event::KindSelected(kind))
}

fn input(rig: &mut Rig, input: AutomationItemsInput) {
    rig.screen.user_update(Event::Items(input));
}

fn typed(rig: &mut Rig, list: AutomationNameList, text: &str) {
    let text = text.to_owned();
    input(rig, AutomationItemsInput::NameTyped { list, text });
}

fn source() -> ItemSourceInfo {
    ItemSourceInfo {
        service: IssueTrackerKind::GitHub,
        account: Some(IssueUser::named("ada")),
        account_problem: None,
        authors_by_login: true,
        labels: Some(vec!["bug".to_owned(), "docs".to_owned()]),
        labels_problem: None,
    }
}

fn answer(rig: &mut Rig, result: Result<ItemSourceInfo, String>) {
    let generation = rig.screen.items.generation;
    rig.screen
        .update(Event::ItemSourceLoaded { generation, result });
}

fn items(rig: &Rig) -> AutomationItemsView {
    rig.screen.view().items.expect("the item fields")
}

/// What a save would write.
fn saved(rig: &Rig) -> AutomationDraft {
    match rig.screen.plan() {
        Ok(AutomationSave::Create(new)) => new.draft,
        Ok(AutomationSave::Update { draft, .. }) => draft,
        other => panic!("{other:?}"),
    }
}

fn prompt(view: &AutomationEditorView) -> (&str, u32) {
    (&view.prompt, view.prompt_revision)
}

#[test]
fn a_trigger_brings_its_prompt_and_only_replaces_one_nobody_edited() {
    let mut rig = rig();
    kind(&mut rig, Kind::IssueOpened);
    assert_eq!(prompt(&rig.screen.view()), (NEW_ISSUE_PROMPT, 1));
    kind(&mut rig, Kind::PullRequestOpened);
    assert_eq!(prompt(&rig.screen.view()), (NEW_PULL_REQUEST_PROMPT, 2));
    kind(&mut rig, Kind::AtTime);
    assert_eq!(prompt(&rig.screen.view()), ("", 3));
    kind(&mut rig, Kind::IssueOpened);
    rig.screen
        .user_update(Event::PromptChanged("Label {{item.key}}".to_owned()));
    for other in [Kind::PullRequestOpened, Kind::AtTime, Kind::IssueOpened] {
        kind(&mut rig, other);
        assert_eq!(prompt(&rig.screen.view()), ("Label {{item.key}}", 4));
    }

    // An example's prompt is nobody's edit either, and comes back.
    let example = AutomationExample::NightlyTests;
    let mut screen =
        AutomationEditorScreen::from_example(Clock::fixed(NOW), "UTC".to_owned(), example);
    screen.update(Event::KindSelected(Kind::IssueOpened));
    assert_eq!(screen.view().prompt, NEW_ISSUE_PROMPT);
    screen.update(Event::KindSelected(Kind::Cron));
    assert_eq!(screen.view().prompt, example.prompt());
}

#[test]
fn a_new_issue_automation_saves_what_was_picked_and_typed() {
    let mut rig = rig();
    rig.screen.update(Event::NameChanged("Triage".to_owned()));
    let effects = kind(&mut rig, Kind::IssueOpened);
    assert_eq!(
        effects,
        [Effect::LoadItemSource {
            repository_id: rig.apex.id,
            trigger: AutomationRunTrigger::Issue,
            generation: 1,
        }]
    );
    assert!(items(&rig).loading);
    answer(&mut rig, Ok(source()));
    let v = rig.screen.view();
    assert!(v.misfire_choices.is_empty() && v.preview.is_empty() && v.spec_error.is_none());
    let overlap = v.overlap_choices.iter().find(|c| c.selected);
    assert_eq!(
        overlap.map(|c| c.overlap),
        Some(AutomationOverlapKind::Queue)
    );
    let shown = items(&rig);
    assert!(!shown.loading && shown.problem.is_none() && shown.check_out.is_none());
    assert_eq!(shown.authors_choices[0].label, "Only me (ada)");
    assert!(shown.labels.note.contains("added later also starts a run"));
    assert!(shown.placeholders.contains(&"{{item.title}}".to_owned()));
    assert!(!shown.placeholders.contains(&"{{item.branch}}".to_owned()));
    assert_eq!(
        saved(&rig).spec,
        AutomationSpec::IssueOpened {
            authors: ItemAuthors::Me,
            labels: Vec::new(),
        }
    );

    // A name still in the box counts; one there already, in any case, is not added twice.
    input(
        &mut rig,
        AutomationItemsInput::AuthorsSelected(AutomationAuthorsKind::MeAnd),
    );
    assert!(items(&rig).authors.is_some_and(|a| a.error.is_some()));
    assert!(rig.screen.plan().is_err(), "nobody is named");
    typed(&mut rig, AutomationNameList::Authors, " grace ");
    input(
        &mut rig,
        AutomationItemsInput::NameEntered {
            list: AutomationNameList::Authors,
        },
    );
    typed(&mut rig, AutomationNameList::Authors, "GRACE");
    input(
        &mut rig,
        AutomationItemsInput::NamePicked {
            list: AutomationNameList::Labels,
            name: "bug".to_owned(),
        },
    );
    assert_eq!(items(&rig).labels.options, Some(vec!["docs".to_owned()]));
    typed(&mut rig, AutomationNameList::Tags, "triage");
    let draft = saved(&rig);
    assert_eq!(
        draft.spec,
        AutomationSpec::IssueOpened {
            authors: ItemAuthors::MeAnd {
                names: vec!["grace".to_owned()]
            },
            labels: vec!["bug".to_owned()],
        }
    );
    assert_eq!(draft.tags, ["triage"]);
}

#[test]
fn a_service_that_cannot_be_read_says_what_to_do_until_it_can() {
    let mut rig = rig();
    kind(&mut rig, Kind::IssueOpened);
    let why = "GitHub is not signed in: run `gh auth login`".to_owned();
    answer(&mut rig, Err(why.clone()));
    assert_eq!(items(&rig).problem, Some(why.clone()));
    let again = Event::Items(AutomationItemsInput::CheckAgainTapped);
    assert_eq!(rig.screen.update(again).len(), 1);
    // An answer to the read before it is ignored.
    rig.screen.update(Event::ItemSourceLoaded {
        generation: 1,
        result: Ok(source()),
    });
    assert!(items(&rig).loading);

    // Not knowing the account only matters while the account does.
    answer(
        &mut rig,
        Ok(ItemSourceInfo {
            account: None,
            account_problem: Some(why.clone()),
            labels: None,
            ..source()
        }),
    );
    assert_eq!(items(&rig).problem, Some(why));
    assert_eq!(items(&rig).labels.options, None, "labels are typed");
    input(
        &mut rig,
        AutomationItemsInput::AuthorsSelected(AutomationAuthorsKind::Anyone),
    );
    let shown = items(&rig);
    assert_eq!(shown.problem, None);
    assert!(
        shown
            .authors_warning
            .is_some_and(|w| w.starts_with("Anyone who can open an issue here can put text"))
    );
}

#[test]
fn a_pull_request_is_checked_out_only_in_a_new_worktree() {
    let mut rig = rig();
    rig.screen.update(Event::NameChanged("Review".to_owned()));
    kind(&mut rig, Kind::PullRequestOpened);
    input(&mut rig, AutomationItemsInput::CheckOutChanged(true));
    input(&mut rig, AutomationItemsInput::FromForksChanged(true));
    rig.screen.update(Event::AccessSelected(ChatAccess::Auto));
    let of = |rig: &Rig| match saved(rig).spec {
        AutomationSpec::PullRequestOpened {
            check_out,
            from_forks,
            ..
        } => (check_out, from_forks),
        other => panic!("{other:?}"),
    };
    assert_eq!(of(&rig), (true, true));
    let shown = items(&rig).check_out.expect("the checkout");
    assert!(shown.from_forks && shown.from_forks_warning.contains("setup commands"));
    assert_eq!(saved(&rig).access, ChatAccess::Auto);

    rig.screen
        .update(Event::WorkspaceSelected(Some(rig.primary.id)));
    assert_eq!(of(&rig), (false, false));
    let shown = items(&rig).check_out.expect("the checkout");
    assert!(!shown.on && shown.disabled_reason.is_some());
    assert_eq!(saved(&rig).access, ChatAccess::AutoAcceptEdits, "A10");
    rig.screen.update(Event::WorkspaceSelected(None));
    assert_eq!(of(&rig), (true, true), "what was picked is kept");
}

#[test]
fn a_command_reads_the_item_from_its_file() {
    let mut rig = rig();
    kind(&mut rig, Kind::IssueOpened);
    rig.screen
        .update(Event::Command(AutomationCommandInput::ActionSelected(
            AutomationActionKind::Command,
        )));
    assert!(items(&rig).placeholders.is_empty());
    let command = rig.screen.view().command.expect("the command");
    assert!(command.event_example.contains(".item.url"));
}

#[test]
fn a_bad_tag_or_label_is_said_beside_it() {
    let mut rig = rig();
    rig.screen.update(Event::NameChanged("Any".to_owned()));
    rig.screen.update(Event::PromptChanged("Go".to_owned()));
    typed(&mut rig, AutomationNameList::Tags, &"x".repeat(51));
    assert!(rig.screen.view().tags.error.is_some());
    assert!(rig.screen.plan().is_err());
    typed(&mut rig, AutomationNameList::Tags, "ok");
    assert!(rig.screen.plan().is_ok());
    rig.screen.update(Event::SaveFailed {
        failure: ClientFailure::field(FieldError {
            field: AutomationField::Tags,
            message: "tag: no".to_owned(),
        }),
    });
    assert_eq!(rig.screen.view().tags.error.as_deref(), Some("tag: no"));
    kind(&mut rig, Kind::IssueOpened);
    typed(&mut rig, AutomationNameList::Labels, &"x".repeat(256));
    assert!(items(&rig).labels.error.is_some());
    assert!(rig.screen.view().spec_error.is_none());
}

#[test]
fn a_saved_one_is_edited_here_and_only_read_on_a_paired_device() {
    let spec = AutomationSpec::PullRequestOpened {
        authors: ItemAuthors::MeAnd {
            names: vec!["grace".to_owned()],
        },
        labels: vec!["bug".to_owned()],
        check_out: false,
        from_forks: false,
    };
    let mut existing = item("Review", NOW - 3_600_000, true);
    let mut rig = rig();
    existing.automation.draft.spec = spec.clone();
    existing.automation.draft.tags = vec!["review".to_owned()];
    existing.automation.draft.workspace = ot_client::domain::Workspace::NewWorktree {
        repository_id: rig.apex.id,
        base_branch: None,
        additional_repositories: Vec::new(),
    };
    rig.screen.automation_id = Some(existing.automation.id);
    assert!(
        rig.screen
            .automation_loaded(&existing)
            .iter()
            .any(|effect| matches!(effect, Effect::LoadItemSource { .. }))
    );
    input(
        &mut rig,
        AutomationItemsInput::NameRemoved {
            list: AutomationNameList::Tags,
            name: "review".to_owned(),
        },
    );
    assert_eq!((saved(&rig).spec, saved(&rig).tags), (spec, Vec::new()));

    rig.screen.set_remote(true);
    assert!(rig.screen.refresh().is_empty(), "a phone may not ask");
    input(
        &mut rig,
        AutomationItemsInput::AuthorsSelected(AutomationAuthorsKind::Anyone),
    );
    let v = rig.screen.view();
    assert!(!v.can_save && v.read_only_reason.is_some());
    assert!(items(&rig).authors.is_some_and(|a| a.names == ["grace"]));
}

#[test]
fn a_paired_device_is_not_offered_these_triggers() {
    let mut rig = rig();
    rig.screen.set_remote(true);
    kind(&mut rig, Kind::IssueOpened);
    let v = rig.screen.view();
    assert!(v.items.is_none());
    assert!(v.kinds.iter().all(|k| k.kind.item_trigger().is_none()));
}
