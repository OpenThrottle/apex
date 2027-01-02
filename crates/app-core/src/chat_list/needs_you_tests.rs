//! The Needs-you panel through the list that owns it: order, stepping, what it shows and drops,
//! and that an answer sent from it is the answer the thread sends.

use ot_client::domain::{
    Chat, ChatActivity, ChatEvent, ChatPlace, ChatTurn, PermissionChoice, TurnStatus,
};
use ot_client::{ChatTurnEvents, ChatTurnsPage};
use serde_json::{Value, json};

use super::tests::item;
use super::*;
use crate::conversation::tests::{event, turn};
use crate::conversation::{self, ConversationScreen};
use crate::needs_you::{NeedsYouRequestView, NeedsYouView};

const COLOR: &str = "Which color?";

fn waiting(title: &str, updated: i64, attention: ChatAttention) -> ChatListItem {
    let mut row = item(title, updated, false, true);
    row.attention = attention;
    row.detail = ChatRowDetail {
        latest_turn: Some(TurnStatus::Running),
        activity: Some(ChatActivity {
            kind: ChatActivityKind::Question,
            tool: None,
            text: COLOR.to_owned(),
            lost: false,
        }),
        place: Some(ChatPlace {
            project: Some("Platform".to_owned()),
            branch: Some("feat/x".to_owned()),
            ..ChatPlace::default()
        }),
        ..ChatRowDetail::default()
    };
    row
}

fn list(rows: Vec<ChatListItem>) -> ChatListScreen {
    let mut screen = ChatListScreen::new(Clock::fixed(2_000_000));
    screen.set_online(true);
    screen.rows = rows;
    screen
}

fn panel(screen: &ChatListScreen) -> Option<NeedsYouView> {
    screen.view(None).needs_you
}

fn asked(id: i64, turn: &ChatTurn, request: &str, questions: Value) -> ChatEvent {
    event(
        id,
        turn,
        "questionAsked",
        json!({"kind": "questionAsked", "requestId": request, "questions": questions}),
    )
}

fn color_question() -> Value {
    json!([{
        "question": COLOR, "header": "Color", "multiSelect": false,
        "options": [{"label": "red"}, {"label": "blue", "description": "Calm"}],
    }])
}

fn permission(id: i64, turn: &ChatTurn, request: &str) -> ChatEvent {
    event(
        id,
        turn,
        "permissionRequested",
        json!({"kind": "permissionRequested", "requestId": request, "tool": "Bash",
               "input": {"command": "cargo test"}, "description": "Run the tests"}),
    )
}

fn call(id: i64, turn: &ChatTurn, name: &str, input: Value) -> ChatEvent {
    event(
        id,
        turn,
        "toolCall",
        json!({"kind": "toolCall", "id": format!("c{id}"), "name": name, "input": input}),
    )
}

fn page(turn: &ChatTurn, events: Vec<ChatEvent>) -> ChatTurnsPage {
    ChatTurnsPage {
        undo_edit: None,
        turns: vec![ChatTurnEvents {
            turn: turn.clone(),
            events,
        }],
        earlier: None,
        last_event_id: 99,
        agent_sessions: Vec::new(),
        goal: None,
    }
}

/// The token of the read `effects` ask for the thread `chat_id`.
fn read_token(effects: &[Effect], chat_id: ChatId) -> u64 {
    effects
        .iter()
        .find_map(|e| match e {
            Effect::LoadNeedsYou { chat_id: id, token } if *id == chat_id => Some(*token),
            _ => None,
        })
        .expect("a read of the thread")
}

/// Show the panel's thread with `events` as its newest turn.
fn load(
    screen: &mut ChatListScreen,
    chat_id: ChatId,
    token: u64,
    turn: &ChatTurn,
    events: Vec<ChatEvent>,
) {
    screen.update(Event::NeedsYou(needs_you::Event::Loaded {
        chat_id,
        token,
        page: page(turn, events),
    }));
}

fn question_view(panel: &NeedsYouView) -> &crate::needs_you::NeedsYouQuestionView {
    match &panel.request {
        NeedsYouRequestView::Question { view } => view,
        other => panic!("not a question: {other:?}"),
    }
}

/// A list with one thread that asks the colour question, loaded.
fn asking() -> (ChatListScreen, ChatId, ChatTurn) {
    let row = waiting("Pick a colour", 100, ChatAttention::NeedsInput);
    let id = row.chat.id;
    let mut screen = list(vec![row]);
    let effects = screen.sync_needs_you();
    let token = read_token(&effects, id);
    let t = turn(id, 1, TurnStatus::Running, "go");
    load(
        &mut screen,
        id,
        token,
        &t,
        vec![
            call(1, &t, "Read", json!({"file_path": "/a"})),
            call(2, &t, "Edit", json!({"file_path": "/a"})),
            call(3, &t, "Bash", json!({"command": "ls"})),
            asked(4, &t, "q1", color_question()),
        ],
    );
    (screen, id, t)
}

#[test]
fn the_panel_is_hidden_while_nothing_waits_and_in_the_archived_view() {
    let mut screen = list(vec![
        item("Working", 10, false, true),
        item("Idle", 20, false, false),
    ]);
    assert_eq!(panel(&screen), None);
    assert_eq!(screen.sync_needs_you(), []);
    screen
        .rows
        .push(waiting("Asks", 30, ChatAttention::NeedsInput));
    assert!(panel(&screen).is_some());
    screen.archived = true;
    assert_eq!(panel(&screen), None);
}

#[test]
fn the_longest_wait_leads_and_previous_and_next_wrap_with_n_of_m() {
    let (a, b, c) = (
        waiting("c", 300, ChatAttention::NeedsInput),
        waiting("a", 100, ChatAttention::NeedsApproval),
        waiting("b", 200, ChatAttention::NeedsInput),
    );
    let mut screen = list(vec![a, b, c, item("not waiting", 50, false, true)]);
    screen.sync_needs_you();
    let view = panel(&screen).unwrap();
    assert_eq!(
        (
            view.thread_title.as_str(),
            view.position.as_str(),
            view.count
        ),
        ("a", "1 of 3", 3)
    );
    assert!(view.can_step);
    assert_eq!(view.badge_label, "3 need you");
    screen.update(Event::NeedsYou(needs_you::Event::Step(StepDirection::Next)));
    assert_eq!(panel(&screen).unwrap().thread_title, "b");
    screen.update(Event::NeedsYou(needs_you::Event::Step(StepDirection::Next)));
    screen.update(Event::NeedsYou(needs_you::Event::Step(StepDirection::Next)));
    assert_eq!(panel(&screen).unwrap().position, "1 of 3");
    screen.update(Event::NeedsYou(needs_you::Event::Step(
        StepDirection::Previous,
    )));
    assert_eq!(panel(&screen).unwrap().position, "3 of 3");
}

#[test]
fn n_steps_to_the_next_thread_and_a_single_thread_has_nothing_to_step_to() {
    let mut screen = list(vec![
        waiting("a", 100, ChatAttention::NeedsInput),
        waiting("b", 200, ChatAttention::NeedsInput),
    ]);
    screen.sync_needs_you();
    screen.update(Event::ShortcutPressed {
        key: 'n',
        selected: None,
    });
    assert_eq!(panel(&screen).unwrap().thread_title, "b");
    assert_eq!(panel(&screen).unwrap().next_key, "N");
    let mut one = list(vec![waiting("only", 100, ChatAttention::NeedsInput)]);
    one.sync_needs_you();
    one.update(Event::ShortcutPressed {
        key: 'N',
        selected: None,
    });
    let view = panel(&one).unwrap();
    assert_eq!((view.position.as_str(), view.can_step), ("1 of 1", false));
    assert_eq!(view.badge_label, "1 needs you");
}

#[test]
fn only_the_shown_thread_is_read_and_stepping_reads_the_next() {
    let (a, b) = (
        waiting("a", 100, ChatAttention::NeedsInput),
        waiting("b", 200, ChatAttention::NeedsInput),
    );
    let (a_id, b_id) = (a.chat.id, b.chat.id);
    let mut screen = list(vec![a, b]);
    let effects = screen.sync_needs_you();
    assert_eq!(effects.len(), 1);
    read_token(&effects, a_id);
    assert_eq!(
        panel(&screen).unwrap().request,
        NeedsYouRequestView::Loading
    );
    let effects = screen.update(Event::NeedsYou(needs_you::Event::Step(StepDirection::Next)));
    read_token(&effects, b_id);
    // Back to the first: it is remembered, not read again.
    let effects = screen.update(Event::NeedsYou(needs_you::Event::Step(
        StepDirection::Previous,
    )));
    assert_eq!(effects, []);
}

#[test]
fn a_question_shows_its_numbered_options_what_led_up_to_it_and_where_the_thread_works() {
    let (screen, id, _) = asking();
    let view = panel(&screen).unwrap();
    assert_eq!(view.chat_id, id.to_string());
    assert_eq!(
        (
            view.project.as_deref(),
            view.agent.as_str(),
            view.branch.as_deref()
        ),
        (Some("Platform"), "claude", Some("feat/x"))
    );
    assert_eq!(
        view.before.as_deref(),
        Some("Read 1 file, edited 1 file, ran 1 command")
    );
    let question = question_view(&view);
    assert_eq!(question.question, COLOR);
    assert_eq!(
        question
            .options
            .iter()
            .map(|o| (o.index, o.label.as_str(), o.key_hint.as_deref()))
            .collect::<Vec<_>>(),
        [(0, "red", Some("1")), (1, "blue", Some("2"))]
    );
    assert!(question.can_answer);
    assert_eq!(view.reply.unwrap().label, "Or answer in your own words");
    assert_eq!(view.open_label, "Open thread");
}

#[test]
fn a_permission_request_shows_the_command_with_allow_once_and_deny() {
    let row = waiting("Runs", 100, ChatAttention::NeedsApproval);
    let id = row.chat.id;
    let mut screen = list(vec![row]);
    let token = read_token(&screen.sync_needs_you(), id);
    let t = turn(id, 1, TurnStatus::Running, "go");
    load(&mut screen, id, token, &t, vec![permission(1, &t, "p1")]);
    let view = panel(&screen).unwrap();
    let NeedsYouRequestView::Permission { view: card } = &view.request else {
        panic!("not a permission: {:?}", view.request);
    };
    assert_eq!(card.title, "Run this command?");
    assert_eq!(card.command, "cargo test");
    assert_eq!(
        (card.allow_label.as_str(), card.allow_key.as_str()),
        ("Allow once", "1")
    );
    assert_eq!(
        (card.always_label.as_str(), card.always_key.as_str()),
        ("Always allow cargo test in this thread", "2")
    );
    assert_eq!(
        (card.deny_label.as_str(), card.deny_key.as_str()),
        ("Deny", "3")
    );
    assert!(view.reply.is_some());
}

#[test]
fn a_request_answered_elsewhere_is_never_shown_and_a_thread_that_stops_waiting_leaves() {
    let (mut screen, id, t) = asking();
    // The read itself shows the question answered: nothing of its own is open.
    let answered = event(
        5,
        &t,
        "questionAnswered",
        json!({"kind": "questionAnswered", "requestId": "q1",
               "answers": {COLOR: "red"}, "by": "user"}),
    );
    let stale = pending_of_events(&t, vec![asked(4, &t, "q1", color_question()), answered]);
    assert!(matches!(stale.request_kind(), "elsewhere"));
    // The daemon publishes the chat again: it no longer waits, so the panel drops it.
    let mut now = screen.rows[0].clone();
    now.attention = ChatAttention::Working;
    let sub = screen.sub_generation;
    screen.update(Event::Changed {
        generation: sub,
        item: now,
    });
    assert_eq!(panel(&screen), None);
    assert!(!screen.needs_you_has_entry(id));
}

/// What a read of `events` makes of a turn, for the cases a view cannot tell apart.
struct Read(NeedsYouRequestView);

impl Read {
    fn request_kind(&self) -> &'static str {
        match self.0 {
            NeedsYouRequestView::Loading => "loading",
            NeedsYouRequestView::Question { .. } => "question",
            NeedsYouRequestView::Permission { .. } => "permission",
            NeedsYouRequestView::RunQuestion { .. } => "run question",
            NeedsYouRequestView::OpenToAnswer { .. } => "elsewhere",
        }
    }
}

fn pending_of_events(turn: &ChatTurn, events: Vec<ChatEvent>) -> Read {
    let row = waiting("x", 1, ChatAttention::NeedsInput);
    let id = row.chat.id;
    let mut screen = list(vec![row]);
    let token = read_token(&screen.sync_needs_you(), id);
    let mut t = turn.clone();
    t.chat_id = id;
    screen.update(Event::NeedsYou(needs_you::Event::Loaded {
        chat_id: id,
        token,
        page: page(&t, events),
    }));
    Read(panel(&screen).unwrap().request)
}

#[test]
fn when_a_thread_leaves_the_one_that_took_its_place_is_shown_and_an_old_read_is_ignored() {
    let (a, b, c) = (
        waiting("a", 100, ChatAttention::NeedsInput),
        waiting("b", 200, ChatAttention::NeedsInput),
        waiting("c", 300, ChatAttention::NeedsInput),
    );
    let b_id = b.chat.id;
    let mut screen = list(vec![a, b.clone(), c]);
    screen.sync_needs_you();
    let step = Event::NeedsYou(needs_you::Event::Step(StepDirection::Next));
    let effects = screen.update(step);
    let stale_token = read_token(&effects, b_id);
    // b is answered in its thread: it stops waiting.
    let mut done = b;
    done.attention = ChatAttention::Working;
    let sub = screen.sub_generation;
    let effects = screen.update(Event::Changed {
        generation: sub,
        item: done,
    });
    let view = panel(&screen).unwrap();
    assert_eq!(
        (view.thread_title.as_str(), view.position.as_str()),
        ("c", "2 of 2")
    );
    read_token(
        &effects,
        screen
            .rows
            .iter()
            .find(|r| r.chat.title == "c")
            .unwrap()
            .chat
            .id,
    );
    // The read of b, started before, lands now: dropped.
    let t = turn(b_id, 1, TurnStatus::Running, "go");
    load(
        &mut screen,
        b_id,
        stale_token,
        &t,
        vec![asked(1, &t, "q", color_question())],
    );
    assert!(!screen.needs_you_has_entry(b_id));
}

#[test]
fn a_changed_ask_on_the_same_thread_is_read_again() {
    let (mut screen, id, _) = asking();
    let mut next = screen.rows[0].clone();
    next.detail.activity = Some(ChatActivity {
        kind: ChatActivityKind::Approval,
        tool: Some("Bash".to_owned()),
        text: "cargo test".to_owned(),
        lost: false,
    });
    next.attention = ChatAttention::NeedsApproval;
    let sub = screen.sub_generation;
    let effects = screen.update(Event::Changed {
        generation: sub,
        item: next,
    });
    read_token(&effects, id);
    assert_eq!(
        panel(&screen).unwrap().request,
        NeedsYouRequestView::Loading
    );
}

/// What the thread's own card does for the same request, on the same turn.
fn thread_for(chat: &Chat, t: &ChatTurn, events: Vec<ChatEvent>) -> ConversationScreen {
    let mut thread = ConversationScreen::new(Some(chat.id), None);
    thread.set_online(true);
    thread.update(conversation::Event::Opened);
    thread.update(conversation::Event::Loaded {
        generation: 1,
        before: None,
        chat: None,
        page: page(t, events),
    });
    thread
}

fn request_of(view: &NeedsYouView) -> String {
    match &view.request {
        NeedsYouRequestView::Question { view } => view.request_id.clone(),
        NeedsYouRequestView::Permission { view } => view.request_id.clone(),
        other => panic!("no request: {other:?}"),
    }
}

#[test]
fn picking_an_option_or_replying_sends_what_the_thread_sends_and_only_once() {
    let (mut screen, id, t) = asking();
    let chat = screen.rows[0].chat.clone();
    let events = vec![asked(4, &t, "q1", color_question())];
    let mut thread = thread_for(&chat, &t, events);
    let theirs = thread.update(conversation::Event::QuestionAnswerTapped {
        turn_id: t.id,
        request_id: "q1".to_owned(),
        answers: Some(std::iter::once((COLOR.to_owned(), "blue".to_owned())).collect()),
        attachments: Default::default(),
    });
    let request_id = request_of(&panel(&screen).unwrap());
    // A request the panel is not showing is not answered.
    assert_eq!(
        screen.update(Event::NeedsYou(needs_you::Event::Pick {
            request_id: "other".to_owned(),
            index: 1
        })),
        []
    );
    let ours = screen.update(Event::NeedsYou(needs_you::Event::Pick {
        request_id: request_id.clone(),
        index: 1,
    }));
    assert_eq!(ours, theirs);
    assert!(matches!(&ours[..], [Effect::AnswerQuestion { chat_id, .. }] if *chat_id == id));
    // Sent: the buttons wait, and a second tap sends nothing.
    let view = panel(&screen).unwrap();
    assert!(!question_view(&view).can_answer);
    assert!(question_view(&view).in_flight);
    assert_eq!(
        screen.update(Event::NeedsYou(needs_you::Event::Pick {
            request_id,
            index: 0
        })),
        []
    );
}

#[test]
fn a_free_text_reply_answers_the_question_in_the_users_own_words() {
    let (mut screen, _, t) = asking();
    let chat = screen.rows[0].chat.clone();
    let mut thread = thread_for(&chat, &t, vec![asked(4, &t, "q1", color_question())]);
    let theirs = thread.update(conversation::Event::QuestionAnswerTapped {
        turn_id: t.id,
        request_id: "q1".to_owned(),
        answers: Some(std::iter::once((COLOR.to_owned(), "teal".to_owned())).collect()),
        attachments: Default::default(),
    });
    let request_id = request_of(&panel(&screen).unwrap());
    assert_eq!(
        screen.update(Event::NeedsYou(needs_you::Event::Reply {
            request_id: request_id.clone(),
            text: "   ".to_owned()
        })),
        []
    );
    assert_eq!(
        screen.update(Event::NeedsYou(needs_you::Event::Reply {
            request_id,
            text: " teal ".to_owned()
        })),
        theirs
    );
}

#[test]
fn allow_deny_and_a_reply_to_a_permission_are_the_threads_allow_and_deny() {
    let row = waiting("Runs", 100, ChatAttention::NeedsApproval);
    let id = row.chat.id;
    let chat = row.chat.clone();
    // One turn for the panel and the thread to compare.
    let t = turn(id, 1, TurnStatus::Running, "go");
    let send = |event: needs_you::Event| {
        let mut screen = list(vec![row.clone()]);
        let token = read_token(&screen.sync_needs_you(), id);
        load(&mut screen, id, token, &t, vec![permission(1, &t, "p1")]);
        screen.update(Event::NeedsYou(event))
    };
    let mut thread = thread_for(&chat, &t, vec![permission(1, &t, "p1")]);
    let tap = |choice, message: Option<&str>| conversation::Event::PermissionAnswerTapped {
        turn_id: t.id,
        request_id: "p1".to_owned(),
        choice,
        message: message.map(str::to_owned),
        scope: None,
    };
    let allow = thread.update(tap(PermissionChoice::Allow, None));
    assert_eq!(
        send(needs_you::Event::Permission {
            request_id: "p1".to_owned(),
            choice: PermissionChoice::Allow
        }),
        allow
    );
    let mut thread = thread_for(&chat, &t, vec![permission(1, &t, "p1")]);
    let always = thread.update(tap(PermissionChoice::AlwaysAllow, None));
    assert_eq!(
        send(needs_you::Event::Permission {
            request_id: "p1".to_owned(),
            choice: PermissionChoice::AlwaysAllow
        }),
        always
    );
    let mut thread = thread_for(&chat, &t, vec![permission(1, &t, "p1")]);
    let deny = thread.update(tap(PermissionChoice::Deny, None));
    assert_eq!(
        send(needs_you::Event::Permission {
            request_id: "p1".to_owned(),
            choice: PermissionChoice::Deny
        }),
        deny
    );
    // The reply is a deny that tells the agent what to do instead.
    let mut thread = thread_for(&chat, &t, vec![permission(1, &t, "p1")]);
    let said = thread.update(tap(PermissionChoice::Deny, Some("use cargo nextest")));
    assert_eq!(
        send(needs_you::Event::Reply {
            request_id: "p1".to_owned(),
            text: " use cargo nextest ".to_owned()
        }),
        said
    );
}

#[test]
fn a_secret_is_given_in_the_thread_and_never_here() {
    let row = waiting("Asks", 100, ChatAttention::NeedsInput);
    let id = row.chat.id;
    let mut screen = list(vec![row]);
    let token = read_token(&screen.sync_needs_you(), id);
    let t = turn(id, 1, TurnStatus::Running, "go");
    let mut wants = asked(1, &t, "s", json!([]));
    wants.kind = "secretRequested".to_owned();
    wants.payload = json!({
        "kind": "secretRequested", "requestId": "s", "name": "STRIPE_KEY",
        "reason": "to test a charge", "destination": {"kind": "file"},
    });
    load(&mut screen, id, token, &t, vec![wants]);
    let view = panel(&screen).unwrap();
    let NeedsYouRequestView::OpenToAnswer { text, .. } = view.request else {
        panic!("{:?}", view.request);
    };
    assert_eq!(text, "Wants a secret: STRIPE_KEY");
    assert_eq!(view.reply, None);
}

#[test]
fn several_questions_or_several_choices_are_left_to_the_thread() {
    let two = json!([
        {"question": "A?", "options": [{"label": "x"}], "multiSelect": false},
        {"question": "B?", "options": [{"label": "y"}], "multiSelect": false},
    ]);
    let many = json!([{"question": "C?", "options": [{"label": "x"}], "multiSelect": true}]);
    for questions in [two, many] {
        let row = waiting("Asks", 100, ChatAttention::NeedsInput);
        let id = row.chat.id;
        let mut screen = list(vec![row]);
        let token = read_token(&screen.sync_needs_you(), id);
        let t = turn(id, 1, TurnStatus::Running, "go");
        load(
            &mut screen,
            id,
            token,
            &t,
            vec![asked(1, &t, "q", questions)],
        );
        let view = panel(&screen).unwrap();
        assert!(matches!(
            view.request,
            NeedsYouRequestView::OpenToAnswer { .. }
        ));
        assert_eq!(view.reply, None);
        assert_eq!(
            screen.update(Event::NeedsYou(needs_you::Event::Pick {
                request_id: "q".to_owned(),
                index: 0
            })),
            []
        );
    }
}

#[test]
fn offline_nothing_is_sent_and_a_refused_answer_is_read_again() {
    let (mut screen, id, _) = asking();
    let request_id = request_of(&panel(&screen).unwrap());
    screen.set_online(false);
    let view = panel(&screen).unwrap();
    assert!(!question_view(&view).can_answer);
    assert_eq!(
        question_view(&view).disabled_reason.as_deref(),
        Some(OFFLINE_REASON)
    );
    assert_eq!(
        screen.update(Event::NeedsYou(needs_you::Event::Pick {
            request_id: request_id.clone(),
            index: 0
        })),
        []
    );
    screen.set_online(true);
    screen.update(Event::NeedsYou(needs_you::Event::Pick {
        request_id: request_id.clone(),
        index: 0,
    }));
    let effects = screen.update(Event::NeedsYou(needs_you::Event::AnswerFailed {
        chat_id: id,
        request_id,
    }));
    read_token(&effects, id);
}

#[test]
fn a_chat_published_again_while_an_answer_is_in_flight_reads_the_thread_again() {
    let (mut screen, id, _) = asking();
    let request_id = request_of(&panel(&screen).unwrap());
    screen.update(Event::NeedsYou(needs_you::Event::Pick {
        request_id,
        index: 0,
    }));
    let same = screen.rows[0].clone();
    let sub = screen.sub_generation;
    let effects = screen.update(Event::Changed {
        generation: sub,
        item: same,
    });
    read_token(&effects, id);
}

/// What "Allow on every run" offers on `cargo test` (plan 01a2804e): the exact command and its
/// family, on Claude.
fn cargo_test_offer(
    automation: ot_client::domain::AutomationId,
) -> ot_client::AutomationGrantOffer {
    let rule = |kind, value: &str| ot_client::domain::RuleSpec {
        tool: "Bash".to_owned(),
        kind,
        value: value.to_owned(),
    };
    ot_client::AutomationGrantOffer {
        automation_id: automation,
        automation_name: "Nightly tests".to_owned(),
        driver_name: "Claude Code".to_owned(),
        scopes: vec![
            ot_client::AutomationGrantScope {
                rule: rule(ot_client::domain::RuleKind::ExactCommand, "cargo test"),
                entry: "cargo test".to_owned(),
                effective: None,
            },
            ot_client::AutomationGrantScope {
                rule: rule(ot_client::domain::RuleKind::Command, "cargo test"),
                entry: "cargo test *".to_owned(),
                effective: None,
            },
        ],
        refused: None,
        full: false,
        max: 20,
    }
}

fn permission_view(panel: &NeedsYouView) -> &crate::needs_you::NeedsYouPermissionView {
    match &panel.request {
        NeedsYouRequestView::Permission { view } => view,
        other => panic!("not a permission: {other:?}"),
    }
}

#[test]
fn an_automationd_threads_prompt_gets_an_allow_on_every_run_button_with_the_default_scope() {
    let automation = ot_client::domain::AutomationId::new_v7();
    let mut row = waiting("Nightly tests", 100, ChatAttention::NeedsApproval);
    row.chat.automation_id = Some(automation);
    let id = row.chat.id;
    let t = turn(id, 1, TurnStatus::Running, "go");
    let mut screen = list(vec![row.clone()]);
    let token = read_token(&screen.sync_needs_you(), id);
    // The read asks the daemon what the request may add to the automation.
    let effects = screen.update(Event::NeedsYou(needs_you::Event::Loaded {
        chat_id: id,
        token,
        page: page(&t, vec![permission(1, &t, "p1")]),
    }));
    assert_eq!(
        effects,
        [
            Effect::LoadAutomationOffer {
                chat_id: id,
                turn_id: t.id,
                request_id: "p1".to_owned(),
            },
            Effect::LoadRepositoryOffer {
                chat_id: id,
                turn_id: t.id,
                request_id: "p1".to_owned(),
            }
        ]
    );
    assert_eq!(permission_view(&panel(&screen).unwrap()).automation, None);

    let offered = needs_you::Event::OfferLoaded {
        chat_id: id,
        turn_id: t.id,
        request_id: "p1".to_owned(),
        offer: Some(cargo_test_offer(automation)),
    };
    screen.update(Event::NeedsYou(offered.clone()));
    let view = panel(&screen).unwrap();
    let button = permission_view(&view)
        .automation
        .clone()
        .expect("the button");
    assert_eq!(
        (
            button.label.as_str(),
            button.entry.as_str(),
            button.key.as_str()
        ),
        ("Allow on every run of Nightly tests", "cargo test *", "4")
    );
    assert!(button.can_choose);

    // Pressed, it sends what the thread's key 4 sends: the widest scope, with no picker.
    let sent = screen.update(Event::NeedsYou(needs_you::Event::Permission {
        request_id: "p1".to_owned(),
        choice: PermissionChoice::AllowOnAutomation,
    }));
    let mut thread = ConversationScreen::new(Some(id), Some(&row));
    thread.set_online(true);
    thread.update(conversation::Event::Opened);
    thread.update(conversation::Event::Loaded {
        generation: 1,
        before: None,
        chat: None,
        page: page(&t, vec![permission(1, &t, "p1")]),
    });
    thread.update(conversation::Event::AutomationOfferLoaded {
        turn_id: t.id,
        request_id: "p1".to_owned(),
        offer: Some(cargo_test_offer(automation)),
    });
    let key = thread.update(conversation::Event::PermissionAnswerTapped {
        turn_id: t.id,
        request_id: "p1".to_owned(),
        choice: PermissionChoice::AllowOnAutomation,
        message: None,
        scope: None,
    });
    assert_eq!(sent, key);
    let [
        Effect::RespondPermission {
            rule: Some(rule), ..
        },
    ] = sent.as_slice()
    else {
        panic!("an answer with the family: {sent:?}");
    };
    assert_eq!(rule.kind, ot_client::domain::RuleKind::Command);
}

#[test]
fn a_full_automation_disables_the_button_and_an_unautomation_thread_has_none() {
    let automation = ot_client::domain::AutomationId::new_v7();
    let mut row = waiting("Nightly tests", 100, ChatAttention::NeedsApproval);
    row.chat.automation_id = Some(automation);
    let id = row.chat.id;
    let t = turn(id, 1, TurnStatus::Running, "go");
    let mut screen = list(vec![row]);
    let token = read_token(&screen.sync_needs_you(), id);
    load(&mut screen, id, token, &t, vec![permission(1, &t, "p1")]);
    let mut full = cargo_test_offer(automation);
    full.full = true;
    screen.update(Event::NeedsYou(needs_you::Event::OfferLoaded {
        chat_id: id,
        turn_id: t.id,
        request_id: "p1".to_owned(),
        offer: Some(full),
    }));
    let view = panel(&screen).unwrap();
    let button = permission_view(&view)
        .automation
        .clone()
        .expect("the button");
    assert!(!button.can_choose && button.key.is_empty());
    assert_eq!(
        button.disabled_reason.as_deref(),
        Some("This automation already allows 20 commands; remove one in the automation editor")
    );
    assert_eq!(
        screen.update(Event::NeedsYou(needs_you::Event::Permission {
            request_id: "p1".to_owned(),
            choice: PermissionChoice::AllowOnAutomation,
        })),
        []
    );

    // A thread no automation made asks for no offer and shows no button.
    let row = waiting("Runs", 100, ChatAttention::NeedsApproval);
    let id = row.chat.id;
    let t = turn(id, 1, TurnStatus::Running, "go");
    let mut screen = list(vec![row]);
    let token = read_token(&screen.sync_needs_you(), id);
    let effects = screen.update(Event::NeedsYou(needs_you::Event::Loaded {
        chat_id: id,
        token,
        page: page(&t, vec![permission(1, &t, "p1")]),
    }));
    assert!(matches!(effects[..], [Effect::LoadRepositoryOffer { .. }]));
    assert_eq!(permission_view(&panel(&screen).unwrap()).automation, None);
}

#[test]
fn the_repository_offer_adds_a_button_that_sends_its_default_rule() {
    let row = waiting("Runs", 100, ChatAttention::NeedsApproval);
    let id = row.chat.id;
    let t = turn(id, 1, TurnStatus::Running, "go");
    let mut screen = list(vec![row]);
    let token = read_token(&screen.sync_needs_you(), id);
    load(&mut screen, id, token, &t, vec![permission(1, &t, "p1")]);
    assert_eq!(
        permission_view(&panel(&screen).unwrap()).repository_label,
        ""
    );
    let rule = ot_client::domain::RuleSpec {
        tool: "Bash".to_owned(),
        kind: ot_client::domain::RuleKind::Command,
        value: "cargo test".to_owned(),
    };
    screen.update(Event::NeedsYou(needs_you::Event::RepositoryOfferLoaded {
        chat_id: id,
        turn_id: t.id,
        request_id: "p1".to_owned(),
        offer: Some(ot_client::RepositoryGrantOffer {
            repository_id: ot_client::domain::RepositoryId::new_v7(),
            repository_name: "apex".to_owned(),
            scopes: vec![rule.clone()],
            default_scope: 0,
        }),
    }));
    let view = panel(&screen).unwrap();
    let shown = permission_view(&view);
    assert_eq!(
        (
            shown.repository_label.as_str(),
            shown.repository_key.as_str()
        ),
        ("Always allow cargo test in this repository", "5")
    );
    assert_eq!(
        screen.update(Event::NeedsYou(needs_you::Event::Permission {
            request_id: "p1".to_owned(),
            choice: PermissionChoice::AlwaysAllowInRepository,
        })),
        [Effect::RespondPermission {
            chat_id: id,
            turn_id: t.id,
            request_id: "p1".to_owned(),
            choice: PermissionChoice::AlwaysAllowInRepository,
            message: None,
            rule: Some(rule),
        }]
    );
}
