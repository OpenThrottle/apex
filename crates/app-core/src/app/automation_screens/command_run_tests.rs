//! A command run's view and its questions through the whole app (plan 735b50a9): what the daemon
//! sends, what the user does, and what the view and the Needs-you counts say.

use ot_client::domain::{
    AnsweredBy, AutomationAction, AutomationRun, AutomationRunStatus, AutomationRunTrigger,
    ChatAttention, CommandAnswer, CommandQuestion, CommandRun, NewCommandQuestion, UnixMillis,
};
use ot_client::{
    AutomationListItem, Base64Bytes, CommandLogEvent, CommandRunDetail, CommandRunEvent,
    CommandStepItem, CommandStepState,
};

use super::*;
use crate::app::{AppConfig, Event, ScreenView, Tab};
use crate::automation_detail::CommandRunView;
use crate::automations::tests::{NOW, item, run};
use crate::client::FailureKind;
use crate::common::Clock;
use crate::connection::ConnectionEvent;
use crate::needs_you::NeedsYouRequestView;
use crate::{automations, chat_list, sidebar};

const STARTED: i64 = NOW - 90_000;

fn command_run(automation: AutomationId, status: AutomationRunStatus) -> AutomationRun {
    let open = status.is_open();
    AutomationRun {
        trigger: AutomationRunTrigger::RunNow,
        created_at: UnixMillis(STARTED),
        started_at: Some(UnixMillis(STARTED)),
        finished_at: (!open).then_some(UnixMillis(NOW - 30_000)),
        command: Some(CommandRun {
            command: "./nightly.sh".to_owned(),
            pid: None,
            process_started_at: None,
            exit_code: (status == AutomationRunStatus::Failed).then_some(2),
            resume_count: 0,
            paused_ms: 0,
            waiting_since: None,
            log_path: None,
            changed_step: None,
            cleaned_at: None,
        }),
        ..run(automation, status, None)
    }
}

fn question(run_id: AutomationRunId, name: &str, asked_at: i64) -> CommandQuestion {
    CommandQuestion {
        question: NewCommandQuestion {
            run_id,
            name: name.to_owned(),
            title: "Ship it?".to_owned(),
            choices: vec!["yes".to_owned(), "no".to_owned()],
            deadline: None,
        },
        asked_at: UnixMillis(asked_at),
        answer: None,
    }
}

fn step(name: &str, at: i64, state: CommandStepState) -> CommandStepItem {
    CommandStepItem {
        name: name.to_owned(),
        command: Some(format!("make {name}")),
        state,
        at: UnixMillis(at),
    }
}

const DONE: CommandStepState = CommandStepState::Finished {
    output_bytes: 4,
    truncated: false,
};

fn automation() -> AutomationListItem {
    let mut item = item("Nightly", 1, true);
    item.automation.draft.action = AutomationAction::Command {
        command: "./nightly.sh".to_owned(),
    };
    item
}

/// An app that is connected and has `items` as its automations.
fn app(items: Vec<AutomationListItem>) -> App {
    let config = AppConfig {
        clock: Clock::fixed(NOW),
        ..AppConfig::default()
    };
    let mut app = App::new(config, None, 0);
    app.update(Event::Connection(ConnectionEvent::Connected));
    let effects = app.update(Event::StatusSubscribed);
    let generation = effects
        .iter()
        .find_map(|e| match e {
            Effect::LoadAutomations { generation } => Some(*generation),
            _ => None,
        })
        .expect("the automations are followed from the start");
    app.update(Event::Automations(automations::Event::Loaded {
        generation,
        items,
    }));
    app
}

fn open(app: &mut App, automation_id: AutomationId, run_id: AutomationRunId) -> Vec<Effect> {
    app.update(Event::Intent(Intent::OpenAutomationRun {
        automation_id: automation_id.to_string(),
        run_id: run_id.to_string(),
    }))
}

fn detail(run: &AutomationRun) -> CommandRunDetail {
    CommandRunDetail {
        run: run.clone(),
        automation_name: "Nightly".to_owned(),
        steps: Vec::new(),
        questions: Vec::new(),
        chats: Vec::new(),
    }
}

fn load(app: &mut App, detail: CommandRunDetail) -> Vec<Effect> {
    app.update(Event::CommandRun {
        run_id: detail.run.id,
        update: CommandRunUpdate::Loaded(Ok(Box::new(detail))),
    })
}

fn shown(app: &App) -> CommandRunView {
    match app.view().screen {
        ScreenView::AutomationDetail { view, .. } => view.run.expect("a run is open"),
        other => panic!("not a run: {other:?}"),
    }
}

/// The run's buttons, the main one first, each with why it is off.
fn actions(view: &CommandRunView) -> Vec<(String, Option<String>)> {
    view.toolbar
        .primary
        .iter()
        .map(|p| &p.action)
        .chain(&view.toolbar.secondary)
        .map(|a| (a.label.clone(), a.disabled_reason.clone()))
        .collect()
}

fn labels(view: &CommandRunView) -> Vec<String> {
    actions(view).into_iter().map(|(label, _)| label).collect()
}

fn send(app: &mut App, input: CommandRunInput) -> Vec<Effect> {
    app.update(Event::Intent(Intent::CommandRun { input }))
}

fn log_token(effects: &[Effect]) -> (Option<u64>, u64) {
    effects
        .iter()
        .find_map(|e| match e {
            Effect::FollowRunLog { from, token, .. } => Some((*from, *token)),
            _ => None,
        })
        .expect("the log is followed")
}

#[test]
fn a_running_command_shows_its_steps_and_its_log_grows() {
    let item = automation();
    let id = item.automation.id;
    let run = command_run(id, AutomationRunStatus::Running);
    let mut app = app(vec![item]);
    let effects = open(&mut app, id, run.id);
    assert!(effects.contains(&Effect::LoadCommandRun { run_id: run.id }));
    assert!(shown(&app).loading);

    let mut loaded = detail(&run);
    loaded.steps = vec![
        step("fetch", STARTED - 60_000, DONE),
        step("build", STARTED + 10_000, DONE),
        step("test", STARTED + 20_000, CommandStepState::Running),
    ];
    let effects = load(&mut app, loaded);
    let (from, token) = log_token(&effects);
    assert_eq!(from, None, "a first look starts from the last page");
    let view = shown(&app);
    let steps: Vec<_> = view
        .steps
        .iter()
        .map(|s| (s.name.as_str(), s.state_label.as_str()))
        .collect();
    assert_eq!(
        steps,
        [
            ("fetch", "Skipped, already done"),
            ("build", "Finished"),
            ("test", "Running")
        ]
    );
    assert_eq!(view.status_label, "Running");
    assert_eq!(view.trigger_label, "Run now");
    assert_eq!(view.duration_label.as_deref(), Some("1m 30s"));
    assert_eq!(labels(&view), ["Cancel"]);
    assert!(view.log_live);

    let mut print = |start: u64, text: &str| {
        app.update(Event::CommandRun {
            run_id: run.id,
            update: CommandRunUpdate::Log {
                token,
                event: CommandLogEvent::Data {
                    start,
                    data: Base64Bytes(text.as_bytes().to_vec()),
                },
            },
        });
        shown(&app).log
    };
    assert_eq!(print(0, "one\n"), "one\n");
    assert_eq!(print(4, "two\n"), "one\ntwo\n");

    // The stream was cut: it goes on from the last byte.
    let effects = app.update(Event::CommandRun {
        run_id: run.id,
        update: CommandRunUpdate::LogCut { token },
    });
    assert_eq!(log_token(&effects).0, Some(8));

    // Leaving the run stops the follow.
    let effects = app.update(Event::Intent(Intent::Back));
    assert!(effects.contains(&Effect::UnfollowRunLog));
}

#[test]
fn a_finished_steps_output_is_read_when_it_is_opened() {
    let item = automation();
    let id = item.automation.id;
    let run = command_run(id, AutomationRunStatus::Running);
    let mut app = app(vec![item]);
    open(&mut app, id, run.id);
    let mut loaded = detail(&run);
    loaded.steps = vec![step("build", STARTED + 1, DONE)];
    load(&mut app, loaded);
    let toggle = CommandRunInput::ToggleStep {
        name: "build".to_owned(),
    };
    let effects = send(&mut app, toggle.clone());
    assert_eq!(
        effects,
        [Effect::LoadStepOutput {
            run_id: run.id,
            name: "build".to_owned()
        }]
    );
    app.update(Event::CommandRun {
        run_id: run.id,
        update: CommandRunUpdate::StepOutput {
            name: "build".to_owned(),
            outcome: Ok(ot_client::CommandStepOutput {
                output: Base64Bytes(b"\x1b[32mok\x1b[0m\n".to_vec()),
                truncated: true,
            }),
        },
    });
    let step = shown(&app).steps.remove(0);
    assert_eq!(step.output.as_deref(), Some("ok\n"));
    assert_eq!(
        step.output_note.as_deref(),
        Some("It printed more than was saved.")
    );
    send(&mut app, toggle);
    assert!(!shown(&app).steps[0].open);
}

#[test]
fn a_failed_run_offers_resume_and_start_over() {
    let item = automation();
    let id = item.automation.id;
    let run = command_run(id, AutomationRunStatus::Failed);
    let mut app = app(vec![item]);
    open(&mut app, id, run.id);
    load(&mut app, detail(&run));
    let view = shown(&app);
    assert_eq!(
        actions(&view),
        [("Resume".to_owned(), None), ("Start over".to_owned(), None)]
    );
    assert_eq!(view.exit_label.as_deref(), Some("Exit code 2"));
    assert_eq!(view.notice.unwrap().title, "The run failed");

    let effects = send(&mut app, CommandRunInput::Resume);
    assert_eq!(
        effects,
        [Effect::WriteCommandRun {
            run_id: run.id,
            write: CommandRunWrite::Resume
        }]
    );
    assert!(send(&mut app, CommandRunInput::StartOver).is_empty());
    assert!(
        actions(&shown(&app))
            .iter()
            .all(|(_, why)| why.as_deref() == Some("Resuming…"))
    );
    let resumed = command_run(id, AutomationRunStatus::Running);
    let resumed = AutomationRun {
        id: run.id,
        ..resumed
    };
    app.update(Event::CommandRun {
        run_id: run.id,
        update: CommandRunUpdate::Wrote {
            write: CommandRunWrite::Resume,
            outcome: Ok(Box::new(resumed)),
        },
    });
    assert_eq!(labels(&shown(&app)), ["Cancel"]);
}

#[test]
fn a_run_stopped_by_a_changed_step_names_it_and_only_starts_over_as_a_new_run() {
    let item = automation();
    let id = item.automation.id;
    let mut run = command_run(id, AutomationRunStatus::Failed);
    run.command.as_mut().unwrap().changed_step = Some("build".to_owned());
    let mut app = app(vec![item]);
    open(&mut app, id, run.id);
    load(&mut app, detail(&run));
    let view = shown(&app);
    assert_eq!(actions(&view), [("Start over".to_owned(), None)]);
    assert_eq!(view.notice.unwrap().title, "The step “build” changed");
    assert!(send(&mut app, CommandRunInput::Resume).is_empty());

    send(&mut app, CommandRunInput::StartOver);
    let new = command_run(id, AutomationRunStatus::Queued);
    let effects = app.update(Event::CommandRun {
        run_id: run.id,
        update: CommandRunUpdate::Wrote {
            write: CommandRunWrite::StartOver,
            outcome: Ok(Box::new(new.clone())),
        },
    });
    assert!(effects.contains(&Effect::LoadCommandRun { run_id: new.id }));
    assert_eq!(shown(&app).run_id, new.id.to_string());
}

#[test]
fn an_action_that_cannot_be_used_says_why() {
    let item = automation();
    let id = item.automation.id;
    let mut run = command_run(id, AutomationRunStatus::Failed);
    run.command.as_mut().unwrap().cleaned_at = Some(UnixMillis(NOW));
    let mut app = app(vec![item]);
    open(&mut app, id, run.id);
    load(&mut app, detail(&run));
    let view = shown(&app);
    assert_eq!(actions(&view)[1], ("Start over".to_owned(), None));
    assert!(actions(&view)[0].1.is_some(), "its steps are gone");
    assert!(view.blocked_note.unwrap().starts_with("Resume is off: its"));

    // A webhook run whose delivery is gone cannot run again at all.
    run.trigger = AutomationRunTrigger::Webhook;
    load(&mut app, detail(&run));
    app.update(Event::CommandRun {
        run_id: run.id,
        update: CommandRunUpdate::EventLoaded(Ok(CommandRunEvent {
            text: None,
            truncated: false,
        })),
    });
    assert!(actions(&shown(&app)).iter().all(|(_, why)| why.is_some()));
}

/// The app with one thread and one run waiting; the run's question is the older one.
fn waiting_app() -> (App, AutomationListItem, AutomationRunId) {
    let mut item = automation();
    let run = command_run(item.automation.id, AutomationRunStatus::Waiting);
    item.questions = vec![question(run.id, "ship", NOW - 120_000)];
    item.last_run = Some(run.clone());
    let mut app = app(vec![item.clone()]);
    app.update(Event::Intent(Intent::OpenTab { tab: Tab::Chats }));
    let mut thread = chat_list::tests::item("Asks", NOW - 60_000, false, true);
    thread.attention = ChatAttention::NeedsApproval;
    app.update(Event::LiveThreads(sidebar::ThreadEvent::Loaded {
        generation: 1,
        items: vec![thread],
    }));
    (app, item, run.id)
}

fn panel(app: &App) -> Option<crate::NeedsYouView> {
    match app.view().screen {
        ScreenView::ChatList { view, .. } => view.needs_you,
        other => panic!("not the threads: {other:?}"),
    }
}

fn alert(app: &App) -> Option<String> {
    let tabs = app.view().tabs;
    tabs.into_iter().find(|t| t.tab == Tab::Chats)?.alert
}

fn answer(run_id: AutomationRunId) -> Event {
    Event::Intent(Intent::AnswerRunQuestion {
        run_id: run_id.to_string(),
        name: "ship".to_owned(),
        choice: "yes".to_owned(),
        note: Some("  after lunch ".to_owned()),
    })
}

#[test]
fn a_runs_question_takes_its_place_by_waiting_time_and_leaves_once_answered() {
    let (mut app, _, run_id) = waiting_app();
    let view = panel(&app).unwrap();
    assert_eq!((view.count, view.position.as_str()), (2, "1 of 2"));
    assert_eq!(view.thread_title, "Nightly");
    assert_eq!(view.run.as_ref().unwrap().run_id, run_id.to_string());
    assert_eq!(view.open_label, "Open run");
    let NeedsYouRequestView::RunQuestion { view: card } = &view.request else {
        panic!("not a run's question: {:?}", view.request);
    };
    assert_eq!(card.waiting_label, "Waiting 2 minutes");
    let keys: Vec<_> = card.options.iter().map(|o| o.key_hint.as_deref()).collect();
    assert_eq!(keys, [Some("1"), Some("2")]);
    assert_eq!(alert(&app).as_deref(), Some("2 need you"));
    assert_eq!(alert(&app), Some(view.badge_label));

    let effects = app.update(answer(run_id));
    assert_eq!(
        effects,
        [Effect::AnswerCommandQuestion {
            run_id,
            name: "ship".to_owned(),
            choice: "yes".to_owned(),
            note: Some("after lunch".to_owned()),
        }]
    );
    assert!(app.update(answer(run_id)).is_empty(), "sent once");
    app.update(Event::RunQuestionAnswered {
        run_id,
        name: "ship".to_owned(),
        outcome: Ok(()),
    });
    let view = panel(&app).unwrap();
    assert_eq!((view.count, view.thread_title.as_str()), (1, "Asks"));
    assert_eq!(alert(&app).as_deref(), Some("1 needs you"));
}

#[test]
fn a_question_answered_elsewhere_leaves_and_a_refused_answer_is_said() {
    let (mut app, mut item, run_id) = waiting_app();
    app.update(answer(run_id));
    let effects = app.update(Event::RunQuestionAnswered {
        run_id,
        name: "ship".to_owned(),
        outcome: Err(ClientFailure::new(
            FailureKind::Conflict,
            "already answered",
        )),
    });
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::LoadAutomations { .. }))
    );
    assert_eq!(app.view().toasts.len(), 1);
    assert_eq!(
        panel(&app).unwrap().count,
        2,
        "until the list says it is gone"
    );

    item.questions.clear();
    app.update(Event::Automations(automations::Event::Written { item }));
    assert_eq!(panel(&app).unwrap().count, 1);
}

#[test]
fn an_answered_question_stays_in_the_run_with_its_answer() {
    let item = automation();
    let id = item.automation.id;
    let run = command_run(id, AutomationRunStatus::Waiting);
    let mut app = app(vec![item]);
    open(&mut app, id, run.id);
    let mut loaded = detail(&run);
    let mut done = question(run.id, "first", NOW - 80_000);
    done.answer = Some(CommandAnswer {
        choice: "no".to_owned(),
        note: Some("later".to_owned()),
        answered_at: UnixMillis(NOW - 70_000),
        answered_by: AnsweredBy::Phone,
    });
    loaded.questions = vec![done, question(run.id, "ship", NOW - 5_000)];
    load(&mut app, loaded);
    let questions = shown(&app).questions;
    assert_eq!(questions[0].name, "ship", "the open one first");
    assert!(questions[0].can_answer);
    assert_eq!(
        questions[1].outcome.as_deref(),
        Some("Answered “no” on a phone 1 min ago")
    );
    assert!(!questions[1].open);
}
