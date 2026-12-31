use std::sync::{Arc, Mutex};

use ot_client::domain::{ChatId, MAX_TURN_ATTACHMENTS, PlanId, UnixMillis};
use tokio::sync::mpsc::{self, UnboundedReceiver};

use crate::app::{App, AppConfig, Event, Intent, Tab};
use crate::chat_prefs::ChatPrefs;
use crate::client::ClientFailure;
use crate::commander_prefs::CommanderPrefs;
use crate::composer::{self, ComposerView};
use crate::connection::ConnectionEvent;
use crate::effect::Effect;
use crate::snap_shot::{
    Capture, Event as SnapShot, SnapShotInput, SnapShotPermission, SnapShotSink, SnapShotSupport,
};
use crate::window_group::WindowGroup;

/// Perform `event` as the driver would, as far as these tests need: a draft asked for has nothing
/// saved. No path may send.
fn run(app: &mut App, event: Event) -> Vec<Effect> {
    let mut effects = app.update(event);
    let reads: Vec<_> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::LoadDraft { target } => Some(*target),
            _ => None,
        })
        .collect();
    for target in reads {
        effects.extend(app.update(Event::Composer(composer::Event::DraftLoaded {
            target,
            result: Ok(None),
        })));
    }
    effects
}

fn unsent(effects: Vec<Effect>) -> Vec<Effect> {
    assert!(
        !effects.iter().any(|e| matches!(
            e,
            Effect::SendChat { .. } | Effect::SendQueuedTurnNow { .. }
        )),
        "nothing is sent: {effects:?}"
    );
    effects
}

fn setup_loaded() -> Event {
    Event::Composer(composer::Event::SetupLoaded {
        capabilities: vec![ot_client::domain::DriverCapabilities {
            target_required: false,
            ..crate::composer::tests::caps()
        }],
        checkouts: Vec::new(),
        repositories: Vec::new(),
    })
}

fn app() -> App {
    let config = AppConfig {
        snap_shots: Some(SnapShotSupport {
            app_text: true,
            modifier_pairs: true,
        }),
        ..AppConfig::default()
    };
    let mut app = App::new(config, None, 0);
    run(&mut app, Event::Connection(ConnectionEvent::Connected));
    run(&mut app, setup_loaded());
    app
}

fn window(title: &str) -> Capture {
    Capture {
        png: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2],
        app_name: "Safari".to_owned(),
        window_title: title.to_owned(),
        text: None,
        text_cut: false,
    }
}

fn capture(app: &mut App, title: &str) -> Vec<Effect> {
    let effects = run(app, Event::SnapShot(SnapShot::Captured(window(title))));
    unsent(effects)
}

fn composer(app: &App) -> ComposerView {
    app.composer_view(false)
}

fn chips(app: &App) -> Vec<String> {
    composer(app)
        .context_chips
        .into_iter()
        .map(|chip| chip.title)
        .collect()
}

fn tabs(app: &App) -> usize {
    app.view().open_tabs.tabs.len()
}

fn open(app: &mut App, chat_id: Option<ChatId>) {
    run(
        app,
        Event::Intent(Intent::OpenChat {
            chat_id: chat_id.map(|id| id.to_string()),
        }),
    );
}

/// A thread the list knows, on screen.
fn on_thread(app: &mut App, change: impl FnOnce(&mut ot_client::domain::Chat)) -> ChatId {
    let mut chat = crate::chat_list::tests::chat("Fix the lexer", 1, false);
    chat.driver = crate::composer::tests::caps().id;
    change(&mut chat);
    let id = chat.id;
    app.chat_list.upsert_chat(chat, false);
    open(app, Some(id));
    id
}

fn toasts(app: &App) -> Vec<String> {
    app.view().toasts.into_iter().map(|t| t.title).collect()
}

/// The capture opened a new thread in a tab of its own, holding it alone and ready to type in.
fn assert_new_thread(app: &App, tabs_before: usize, title: &str) {
    assert_eq!(tabs(app), tabs_before + 1);
    assert_eq!(app.thread_on_show(), Some(None), "a new thread");
    assert_eq!(chips(app), [title]);
    assert_eq!(app.composer_focus_epoch, app.conversation_epoch);
}

#[test]
fn a_capture_goes_to_the_thread_on_screen() {
    let mut app = app();
    let id = on_thread(&mut app, |_| {});
    let (before, focus) = (tabs(&app), app.composer_focus);
    let effects = capture(&mut app, "Orders");
    assert!(effects.contains(&Effect::BringForward));
    assert_eq!(chips(&app), ["Orders"]);
    assert_eq!(app.conversation_chat_id(), Some(id));
    assert_eq!(tabs(&app), before);
    assert!(app.composer_focus > focus, "the composer takes focus");
    assert_eq!(app.composer_focus_epoch, app.conversation_epoch);
}

#[test]
fn a_capture_goes_to_the_new_thread_on_screen_beside_what_is_typed() {
    let mut app = app();
    open(&mut app, None);
    run(
        &mut app,
        Event::Intent(Intent::SetChatDraft {
            text: "why?".to_owned(),
        }),
    );
    let before = tabs(&app);
    capture(&mut app, "Orders");
    assert_eq!(tabs(&app), before);
    assert_eq!(chips(&app), ["Orders"]);
    assert_eq!(composer(&app).draft, "why?");
}

#[test]
fn a_capture_goes_to_the_plan_dock_on_screen() {
    let mut app = app();
    let plan_id = PlanId::new_v7();
    run(
        &mut app,
        Event::Intent(Intent::OpenPlan {
            plan_id: plan_id.to_string(),
        }),
    );
    run(
        &mut app,
        Event::PlanChatLoaded {
            plan_id,
            outcome: Ok(None),
        },
    );
    let before = tabs(&app);
    capture(&mut app, "Orders");
    assert_eq!(tabs(&app), before);
    assert_eq!(app.conversation_plan, Some(plan_id));
    assert_eq!(chips(&app), ["Orders"]);
}

#[test]
fn with_no_composer_on_screen_it_opens_a_new_thread_and_leaves_other_drafts_alone() {
    let mut app = app();
    open(&mut app, None);
    run(
        &mut app,
        Event::Intent(Intent::SetChatDraft {
            text: "half written".to_owned(),
        }),
    );
    run(&mut app, Event::Intent(Intent::OpenTab { tab: Tab::Plans }));
    let before = tabs(&app);
    capture(&mut app, "Orders");
    assert_new_thread(&app, before, "Orders");
    assert_eq!(composer(&app).draft, "");
}

#[test]
fn a_draft_being_sent_keeps_out_the_capture_which_opens_a_new_thread() {
    let mut app = app();
    on_thread(&mut app, |_| {});
    run(
        &mut app,
        Event::Intent(Intent::SetChatDraft {
            text: "go".to_owned(),
        }),
    );
    let sent = app.update(Event::Composer(composer::Event::SendTapped));
    assert!(
        sent.iter().any(|e| matches!(e, Effect::SendChat { .. })),
        "{sent:?}"
    );
    let before = tabs(&app);
    capture(&mut app, "Orders");
    assert_new_thread(&app, before, "Orders");
    assert!(
        toasts(&app).contains(&"SnapShot added to a new thread".to_owned()),
        "says why it is not in the thread"
    );
}

#[test]
fn a_read_only_thread_sends_it_to_a_new_one() {
    let mut app = app();
    on_thread(&mut app, |chat| chat.driver = "gone".to_owned());
    let before = tabs(&app);
    capture(&mut app, "Orders");
    assert_new_thread(&app, before, "Orders");
}

#[test]
fn an_archived_thread_has_no_composer_so_it_opens_a_new_one() {
    let mut app = app();
    let id = on_thread(&mut app, |_| {});
    let mut chat = app.chat_list.chat(id).expect("listed").chat.clone();
    chat.archived_at = Some(UnixMillis(5));
    run(
        &mut app,
        Event::ChatList(crate::chat_list::Event::Archived { chat }),
    );
    let before = tabs(&app);
    capture(&mut app, "Orders");
    assert_new_thread(&app, before, "Orders");
}

#[test]
fn a_full_draft_sends_it_to_a_new_thread() {
    let mut app = app();
    let id = on_thread(&mut app, |_| {});
    let before = tabs(&app);
    for _ in 0..MAX_TURN_ATTACHMENTS {
        capture(&mut app, "Orders");
    }
    assert_eq!(chips(&app).len(), MAX_TURN_ATTACHMENTS);
    assert_eq!(app.conversation_chat_id(), Some(id));
    capture(&mut app, "One more");
    assert_new_thread(&app, before, "One more");
}

#[test]
fn quick_captures_land_in_one_draft_in_order() {
    let mut app = app();
    run(&mut app, Event::Intent(Intent::OpenTab { tab: Tab::Plans }));
    let before = tabs(&app);
    // Straight after each other: no answer comes back in between.
    for title in ["First", "Second"] {
        unsent(app.update(Event::SnapShot(SnapShot::Captured(window(title)))));
    }
    assert_eq!(tabs(&app), before + 1);
    assert_eq!(chips(&app), ["First", "Second"]);
}

#[test]
fn captures_wait_for_a_thread_still_being_read() {
    let mut app = App::new(AppConfig::default(), None, 0);
    run(&mut app, Event::Connection(ConnectionEvent::Connected));
    on_thread(&mut app, |chat| chat.driver = "gone".to_owned());
    let before = tabs(&app);
    capture(&mut app, "First");
    capture(&mut app, "Second");
    assert_eq!(chips(&app), [""; 0], "whether it is read-only is not known");
    unsent(run(&mut app, setup_loaded()));
    assert_eq!(tabs(&app), before + 1);
    assert_eq!(chips(&app), ["First", "Second"]);
}

#[test]
fn offline_the_capture_stays_in_the_draft_and_its_upload_can_be_retried() {
    let mut app = app();
    on_thread(&mut app, |_| {});
    run(
        &mut app,
        Event::Connection(ConnectionEvent::Lost {
            reason: "gone".to_owned(),
        }),
    );
    let effects = capture(&mut app, "Orders");
    let local = effects
        .iter()
        .find_map(|e| match e {
            Effect::UploadAttachment { local, .. } => Some(*local),
            _ => None,
        })
        .expect("an upload");
    run(
        &mut app,
        Event::Composer(composer::Event::AttachmentUploaded {
            local,
            result: Err(ClientFailure::unreachable("gone")),
        }),
    );
    run(&mut app, Event::Connection(ConnectionEvent::Connected));
    assert_eq!(chips(&app), ["Orders"], "still there once back");
    let retry = composer(&app).context_chips[0].retry.clone();
    let effects = unsent(run(&mut app, Event::Intent(retry.expect("a retry"))));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::UploadAttachment { local: l, .. } if *l == local)),
        "{effects:?}"
    );
}

/// A window of a group: its app, and what the group sends it.
fn windows(group: &Arc<WindowGroup>) -> [(App, UnboundedReceiver<Event>, impl Sized); 2] {
    [0, 1].map(|window| {
        let (tx, rx) = mpsc::unbounded_channel();
        let seat = group.seat(window);
        let joined = seat.join(tx, &ChatPrefs::default(), &CommanderPrefs::default());
        let mut app = app();
        open(&mut app, None);
        (app, rx, joined)
    })
}

#[test]
fn with_two_windows_a_capture_adds_one_chip_in_the_one_used_last() {
    let group = WindowGroup::new();
    let mut windows = windows(&group);
    let mut captured = |title: &str| {
        SnapShotSink::for_windows(Arc::clone(&group)).captured(window(title));
        for (app, rx, _) in &mut windows {
            while let Ok(event) = rx.try_recv() {
                unsent(run(app, event));
            }
        }
        [chips(&windows[0].0), chips(&windows[1].0)]
    };
    let none: Vec<String> = Vec::new();
    group.set_front(0);
    assert_eq!(captured("First"), [vec!["First".to_owned()], none]);
    // Hidden, the first gives way to the open one; with none open it takes it, and is shown.
    group.set_shown(0, false);
    assert_eq!(captured("Second").map(|c| c.len()), [1, 1]);
    group.set_shown(1, false);
    assert_eq!(captured("Third").map(|c| c.len()), [2, 1]);

    let focused = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&focused);
    group.set_focuser(move |window| seen.lock().expect("a lock").push(window));
    group.seat(0).bring_forward();
    assert_eq!(*focused.lock().expect("a lock"), [0]);
}

/// What the window coming to the front asks the engine.
fn checked(app: &mut App) -> Vec<SnapShotPermission> {
    run(app, Event::Intent(Intent::CheckPermissions))
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::CheckSnapShotPermission { permission } => Some(permission),
            Effect::AskSnapShotPermission { .. } | Effect::ResetSnapShotScreenRecording => {
                panic!("only looked at: {effect:?}")
            }
            _ => None,
        })
        .collect()
}

#[test]
fn the_permissions_are_read_again_as_the_window_comes_to_the_front() {
    let mut app = app();
    assert_eq!(checked(&mut app), [], "off: nothing is looked at");
    let set = |input| Event::Intent(Intent::SnapShots { input });
    run(&mut app, set(SnapShotInput::SetEnabled { on: true }));
    assert_eq!(
        checked(&mut app),
        [
            SnapShotPermission::ScreenRecording,
            SnapShotPermission::Accessibility
        ]
    );
    run(&mut app, set(SnapShotInput::SetIncludeText { on: false }));
    assert_eq!(checked(&mut app), [SnapShotPermission::ScreenRecording]);
}
