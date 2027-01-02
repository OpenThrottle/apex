use ot_client::domain::{AgentFeedbackKind, ChatTurnId, RunId, UnixMillis};

use super::*;

fn report(chat: Option<ChatId>, turn: Option<ChatTurnId>) -> AgentFeedback {
    AgentFeedback {
        id: AgentFeedbackId::new_v7(),
        kind: AgentFeedbackKind::Confusing,
        subject: "ot run".to_owned(),
        expected: "an id".to_owned(),
        actual: "nothing".to_owned(),
        workaround: String::new(),
        user_asked: true,
        chat_id: chat,
        turn_id: turn,
        run_id: None,
        driver: Some("claude".to_owned()),
        version: "1.0.0".to_owned(),
        title: "Agent report (confusing): ot run".to_owned(),
        body: "the exact body".to_owned(),
        created_at: UnixMillis(0),
        state: AgentFeedbackState::Pending,
    }
}

const HERE: Drawing<'static> = Drawing {
    local: true,
    offline_reason: None,
    utc_offset_secs: 0,
};

fn held(reports: Vec<AgentFeedback>) -> AgentFeedbackReports {
    let mut held = AgentFeedbackReports::default();
    let effects = held.reload();
    let [Effect::LoadAgentFeedback { generation }] = effects.as_slice() else {
        panic!("{effects:?}");
    };
    held.update(
        Event::Loaded {
            generation: *generation,
            result: Ok(reports),
        },
        true,
        true,
    );
    held
}

fn panel(held: &AgentFeedbackReports, drawing: Drawing<'_>) -> AgentFeedbackPanelView {
    let Some(panel) = held.panel(drawing) else {
        panic!("no panel");
    };
    panel
}

fn card(held: &AgentFeedbackReports) -> AgentFeedbackCardView {
    panel(held, HERE).reports.remove(0)
}

fn send(held: &mut AgentFeedbackReports, input: AgentFeedbackInput) -> Vec<Effect> {
    held.update(Event::Input(input), true, true)
}

#[test]
fn a_pending_card_shows_the_whole_text_and_that_it_is_public() {
    let held = held(vec![report(None, None)]);
    let card = card(&held);
    assert_eq!(card.heading, "Send this to OpenThrottle?");
    assert_eq!(card.body, "the exact body");
    assert!(card.note.is_some_and(|note| note.contains("public")));
    assert_eq!(card.file_label, "File issue");
    assert!(card.can_answer);
    assert_eq!(card.origin, "claude, from the command line · Jan 1, 00:00");
}

#[test]
fn an_answer_is_sent_once_and_a_failure_can_be_retried() {
    let mut loop_report = report(None, None);
    loop_report.run_id = Some(RunId::new_v7());
    let mut held = held(vec![loop_report.clone()]);
    let id = loop_report.id.to_string();
    let file = AgentFeedbackInput::File { id };
    assert_eq!(
        send(&mut held, file.clone()),
        [Effect::ApproveAgentFeedback { id: loop_report.id }]
    );
    assert!(send(&mut held, file.clone()).is_empty());
    assert!(!card(&held).can_answer);

    let mut failed = loop_report.clone();
    failed.state = AgentFeedbackState::Failed {
        reason: "Not signed in: run `gh auth login`".to_owned(),
    };
    held.update(
        Event::Answered {
            id: loop_report.id,
            result: Ok(Box::new(failed)),
        },
        true,
        true,
    );
    let card = card(&held);
    assert_eq!(card.file_label, "Retry");
    assert!(card.status.is_some_and(|why| why.contains("gh auth login")));
    assert!(card.can_answer);
    assert_eq!(send(&mut held, file).len(), 1);
}

#[test]
fn an_answered_report_says_how_it_ended() {
    let mut filed = report(None, None);
    filed.state = AgentFeedbackState::Filed {
        number: 7,
        url: "https://github.com/OpenThrottle/apex/issues/7".to_owned(),
    };
    let mut declined = report(None, None);
    declined.state = AgentFeedbackState::Declined;
    let mut held = held(vec![filed.clone(), declined]);
    let reports = panel(&held, HERE).reports;
    assert!(reports.iter().all(|card| !card.open && card.note.is_none()));
    assert_eq!(
        reports[0].url.as_deref().map(|url| url.ends_with('7')),
        Some(true)
    );
    assert_eq!(reports[1].status.as_deref(), Some("Nothing was sent."));
    let id = filed.id.to_string();
    assert!(send(&mut held, AgentFeedbackInput::Decline { id }).is_empty());
}

#[test]
fn a_card_sits_under_its_turn_and_otherwise_at_the_end() {
    let chat = ChatId::new_v7();
    let shown = ChatTurnId::new_v7();
    let held = held(vec![
        report(Some(chat), Some(ChatTurnId::new_v7())),
        report(Some(chat), Some(shown)),
        report(Some(ChatId::new_v7()), None),
    ]);
    let turns = BTreeSet::from([shown.to_string()]);
    let cards = held.thread_cards(chat, &turns, HERE);
    let places: Vec<_> = cards.into_iter().map(|card| card.after_turn).collect();
    assert_eq!(places, [Some(shown.to_string()), None]);
}

#[test]
fn only_the_daemons_own_computer_answers() {
    let only = report(None, None);
    let mut held = held(vec![only.clone()]);
    let away = Drawing {
        local: false,
        ..HERE
    };
    let card = panel(&held, away).reports.remove(0);
    assert!(!card.can_answer);
    assert_eq!(card.disabled_reason.as_deref(), Some(LOCAL_ONLY));
    let input = Event::Input(AgentFeedbackInput::File {
        id: only.id.to_string(),
    });
    assert!(held.update(input, true, false).is_empty());
}
