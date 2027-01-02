use ot_client::{ChildProcess, LogCursor, LogLevel, LogLine, LogPage, ProcessList, ProcessOwner};

use super::*;
use crate::app::{App, AppConfig, ConnectionEvent, Event as AppEvent, Intent};
use crate::settings::SettingsPage;

fn line(message: &str) -> LogLine {
    LogLine {
        at_ms: 0,
        level: LogLevel::Info,
        context: None,
        target: "otd".to_owned(),
        message: message.to_owned(),
    }
}

fn open() -> Diagnostics {
    let mut page = Diagnostics::new();
    page.set_online(true);
    page.set_shown(true);
    page
}

/// The first page of the log, which the follow then starts from.
fn logs(page: &mut Diagnostics) -> Vec<Effect> {
    let generation = page.log_generation;
    page.update(
        Event::Page {
            generation,
            older: false,
            result: Ok(LogPage {
                lines: vec![line("first")],
                older: None,
                newest: Some(LogCursor {
                    day: "2027-01-02".to_owned(),
                    offset: 10,
                }),
            }),
        },
        true,
    )
}

fn lines(page: &mut Diagnostics, generation: u64, message: &str) {
    let lines = vec![line(message)];
    page.update(Event::Lines { generation, lines }, true);
}

fn messages(page: &Diagnostics) -> Vec<String> {
    page.view(true)
        .logs
        .into_iter()
        .map(|row| row.message)
        .collect()
}

fn follows(effects: &[Effect]) -> bool {
    effects.iter().any(|effect| {
        matches!(
            effect,
            Effect::Diagnostics(DiagnosticsEffect::Follow { .. })
        )
    })
}

fn unfollows(effects: &[Effect]) -> bool {
    effects.contains(&effect(DiagnosticsEffect::Unfollow))
}

#[test]
fn lines_stop_arriving_while_paused_and_start_again_on_resume() {
    let mut page = open();
    assert!(follows(&logs(&mut page)));
    let generation = page.log_generation;
    lines(&mut page, generation, "second");
    assert_eq!(messages(&page), ["second", "first"]);

    let paused = page.update(Event::Input(DiagnosticsInput::TogglePause), true);
    assert!(unfollows(&paused) && !follows(&paused));
    lines(&mut page, generation, "while paused");
    assert_eq!(messages(&page), ["second", "first"]);

    page.update(Event::Input(DiagnosticsInput::TogglePause), true);
    assert!(follows(&logs(&mut page)));
}

#[test]
fn closing_the_page_unfollows_and_ends_the_tick() {
    let mut page = open();
    logs(&mut page);
    let (generation, ticking) = (page.log_generation, page.tick_generation);

    assert!(unfollows(&page.set_shown(false)));
    lines(&mut page, generation, "after closing");
    assert!(messages(&page).is_empty());
    assert!(
        page.update(
            Event::Tick {
                generation: ticking
            },
            true
        )
        .is_empty()
    );
    // Closed already: nothing more to stop.
    assert!(page.set_shown(false).is_empty());
}

#[test]
fn stop_asks_first_and_names_what_it_will_stop() {
    let mut page = open();
    let process = ChildProcess {
        pid: 42,
        program: "claude".to_owned(),
        owner: ProcessOwner::Agent,
        title: Some("Fix the login page".to_owned()),
        cpu_percent: 12.0,
        memory_bytes: 1_000_000,
        started_at_ms: 5,
        descendants: 2,
    };
    page.update(
        Event::Loaded(Loaded::Processes(Ok(ProcessList {
            processes: vec![process],
        }))),
        true,
    );
    let ask = || {
        Event::Input(DiagnosticsInput::AskStop {
            pid: 42,
            started_at_ms: 5,
        })
    };

    assert!(page.update(ask(), true).is_empty());
    let confirm = page.view(true).confirm_stop.expect("asks first");
    assert!(confirm.message.contains("“Fix the login page”"));
    assert!(confirm.message.contains("2 processes under it"));

    let stopped = page.update(Event::Input(DiagnosticsInput::ConfirmStop), true);
    assert_eq!(
        stopped,
        [effect(DiagnosticsEffect::Stop {
            pid: 42,
            started_at_ms: 5
        })]
    );

    // Not from a paired device.
    page.update(ask(), false);
    assert!(page.view(false).confirm_stop.is_none());
    assert!(!page.view(false).can_stop);
}

#[test]
fn a_daemon_without_the_methods_says_so_and_is_left_alone() {
    let mut page = open();
    let refused = ClientFailure::new(FailureKind::MethodNotFound, "no such method");
    page.update(Event::Loaded(Loaded::History(Err(refused))), true);

    let view = page.view(true);
    assert!(view.unavailable.is_some_and(|why| why.contains("older")));
    assert!(view.notice.is_none());
    let generation = page.tick_generation;
    assert!(page.update(Event::Tick { generation }, true).is_empty());
}

#[test]
fn the_page_is_read_only_while_it_is_on_screen() {
    let mut app = App::new(AppConfig::default(), None, 0);
    app.update(AppEvent::Connection(ConnectionEvent::Connected));
    let go = |page| AppEvent::Intent(Intent::OpenSettingsPage { page });

    let opened = app.update(go(SettingsPage::Diagnostics));
    assert!(opened.iter().any(|effect| matches!(
        effect,
        Effect::Diagnostics(DiagnosticsEffect::LoadLogs { .. })
    )));

    let left = app.update(go(SettingsPage::Storage));
    assert!(unfollows(&left));
}
