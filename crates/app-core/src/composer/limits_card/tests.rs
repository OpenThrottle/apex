use ot_client::domain::UnixMillis;

use super::*;
use crate::composer::tests::imaging;
use crate::composer::{Event, MentionKey};
use crate::subscription_limits::Question;

fn ask_in(effects: &[Effect]) -> Ask {
    let mut asked = effects.iter().filter_map(|effect| match effect {
        Effect::AskLimits { ask } => Some(ask.clone()),
        _ => None,
    });
    asked.next().expect("asked")
}

fn entry(agent: &str, gap: Option<LimitsGap>) -> AccountLimits {
    AccountLimits::of_agent(agent, gap)
}

fn account(agent: &str, id: &str) -> AccountLimits {
    AccountLimits {
        account: Some(id.to_owned()),
        email: Some(format!("{id}@example.com")),
        read_at: Some(UnixMillis(0)),
        ..entry(agent, None)
    }
}

/// The card, opened in an empty draft, once its machine has answered with `accounts`.
fn card(accounts: impl Fn(&str) -> Vec<AccountLimits>) -> (LimitsCardView, Vec<Effect>) {
    let mut screen = imaging();
    let effects = screen.open_limits_card();
    let limits = UsageLimits {
        accounts: accounts(&screen.driver),
        reading: Vec::new(),
    };
    let effects = screen.limits_answered(&ask_in(&effects), Ok(limits));
    (screen.view(false).limits_card.expect("open"), effects)
}

#[test]
fn picking_it_starts_no_turn_and_keeps_the_rest_of_the_draft() {
    let mut screen = imaging();
    screen.update(Event::DraftChanged("look /usage-lim at this".to_owned()));
    screen.update(Event::CaretMoved(15));
    let names = screen.view(false).slash_commands;
    assert_eq!(names[0].name, "/usage-limits");
    let effects = screen.update(Event::MentionKey(MentionKey::Accept));
    assert!(matches!(ask_in(&effects).question, Question::Stored));
    assert!(!effects.iter().any(|e| matches!(e, Effect::SendChat { .. })));
    assert_eq!(screen.draft(), "look at this");
    let view = screen.view(false);
    assert!(view.slash_commands.is_empty());
    assert!(
        view.limits_card
            .is_some_and(|card| card.reading_label.is_some())
    );
    screen.close_limits_card();
    assert!(screen.view(false).limits_card.is_none());
}

#[test]
fn sent_as_the_whole_message_it_still_goes_to_no_agent() {
    let mut screen = imaging();
    screen.update(Event::DraftChanged("/usage-limits ".to_owned()));
    let effects = screen.update(Event::SendTapped);
    assert!(matches!(ask_in(&effects).question, Question::Stored));
    assert!(!effects.iter().any(|e| matches!(e, Effect::SendChat { .. })));
    assert_eq!(screen.draft(), "");
}

#[test]
fn it_shows_the_account_the_agent_is_signed_in_to() {
    let (view, effects) = card(|agent| {
        vec![
            account(agent, "now"),
            account(agent, "before"),
            account("other", "other"),
        ]
    });
    let titles: Vec<&str> = view.accounts.iter().map(|a| a.title.as_str()).collect();
    assert_eq!(titles, ["now@example.com"]);
    assert_eq!(view.note, None);
    assert!(matches!(
        ask_in(&effects).question,
        Question::Fresh { agent: Some(_) }
    ));

    // On an API key, a login from before is not what the thread runs on.
    let (view, _) = card(|agent| {
        vec![
            entry(agent, Some(LimitsGap::ApiKey)),
            account(agent, "before"),
        ]
    });
    assert!(view.accounts.is_empty());
    assert!(view.note.is_some_and(|note| note.text.contains("API key")));
}

#[test]
fn an_agent_that_reports_no_limits_says_so_and_is_not_asked_again() {
    for gap in [None, Some(LimitsGap::NotReported)] {
        let (view, effects) = card(|agent| match &gap {
            None => Vec::new(),
            gap => vec![entry(agent, gap.clone())],
        });
        assert_eq!(effects, []);
        assert!(
            view.note
                .is_some_and(|note| note.text.ends_with("does not report its limits."))
        );
        assert!(!view.can_refresh);
    }
}

#[test]
fn another_agent_closes_the_card() {
    let mut screen = imaging();
    screen.open_limits_card();
    screen.driver = "another".to_owned();
    screen.update(Event::CaretMoved(0));
    assert!(screen.view(false).limits_card.is_none());
}
