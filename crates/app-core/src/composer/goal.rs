//! `/goal` as typed in the composer (plan 01a29437).

use ot_client::domain::{GoalAction, MAX_GOAL_TURNS};

/// What a draft that is a `/goal` command asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GoalCommand<'a> {
    /// `/goal` alone.
    Show,
    /// `/goal pause`, `resume` or `clear`.
    Control(GoalAction),
    /// `/goal [--turns N] <criteria>`: it is sent, the criteria as its prompt.
    Set {
        criteria: &'a str,
        turn_limit: Option<u32>,
    },
    /// It cannot be read; why.
    Refused(String),
}

/// The `/goal` command `draft` is, when it is one.
#[must_use]
pub(crate) fn parse(draft: &str) -> Option<GoalCommand<'_>> {
    let rest = draft.trim().strip_prefix('/')?;
    let (name, rest) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    if !name.eq_ignore_ascii_case("goal") {
        return None;
    }
    let rest = rest.trim();
    let control = [
        ("pause", GoalAction::Pause),
        ("resume", GoalAction::Resume),
        ("clear", GoalAction::Clear),
    ]
    .into_iter()
    .find(|(word, _)| rest.eq_ignore_ascii_case(word));
    if rest.is_empty() {
        return Some(GoalCommand::Show);
    }
    if let Some((_, action)) = control {
        return Some(GoalCommand::Control(action));
    }
    let Some(flagged) = rest.strip_prefix("--turns") else {
        return Some(GoalCommand::Set {
            criteria: rest,
            turn_limit: None,
        });
    };
    let flagged = flagged.trim_start_matches(['=', ' ']);
    let (number, criteria) = flagged
        .split_once(char::is_whitespace)
        .unwrap_or((flagged, ""));
    let limit = number
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=MAX_GOAL_TURNS).contains(n));
    Some(match (limit, criteria.trim()) {
        (None, _) => {
            GoalCommand::Refused(format!("--turns takes a number from 1 to {MAX_GOAL_TURNS}"))
        }
        (Some(_), "") => GoalCommand::Refused("Say what must be true after --turns N".to_owned()),
        (turn_limit, criteria) => GoalCommand::Set {
            criteria,
            turn_limit,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_prefs::ChatPrefs;
    use crate::composer::Event;
    use crate::composer::tests::ready;
    use crate::effect::Effect;

    #[test]
    fn a_goal_is_sent_as_its_criteria_and_never_steered() {
        let prefs = ChatPrefs {
            steer_follow_ups: true,
            ..ChatPrefs::default()
        };
        let (mut screen, checkouts) = ready(prefs);
        screen.update(Event::TargetToggled(checkouts[0].id));
        screen.update(Event::DraftChanged(
            "/goal --turns 3 the tests pass".to_owned(),
        ));
        let effects = screen.send(true, false);
        let sent = effects.iter().find_map(|e| match e {
            Effect::SendChat {
                token,
                prompt,
                settings,
                ..
            } => Some((
                *token,
                prompt.clone(),
                settings.goal.and_then(|g| g.turn_limit),
            )),
            _ => None,
        });
        let (token, prompt, limit) = sent.expect("sent");
        assert_eq!((prompt.as_str(), limit), ("the tests pass", Some(3)));
        assert!(!screen.take_steer(token));
    }

    #[test]
    fn goal_commands_are_read_and_other_words_are_criteria() {
        assert_eq!(parse(" /Goal "), Some(GoalCommand::Show));
        assert_eq!(
            parse("/goal pause"),
            Some(GoalCommand::Control(GoalAction::Pause))
        );
        assert_eq!(
            parse("/goal Clear"),
            Some(GoalCommand::Control(GoalAction::Clear))
        );
        assert_eq!(
            parse("/goal clear the warnings"),
            Some(GoalCommand::Set {
                criteria: "clear the warnings",
                turn_limit: None
            })
        );
        assert_eq!(
            parse("/goal --turns 5 tests pass\nand docs"),
            Some(GoalCommand::Set {
                criteria: "tests pass\nand docs",
                turn_limit: Some(5)
            })
        );
        for refused in ["/goal --turns 0 x", "/goal --turns x y", "/goal --turns 5"] {
            assert!(matches!(parse(refused), Some(GoalCommand::Refused(_))));
        }
        assert_eq!(parse("/goals"), None);
        assert_eq!(parse("fix the /goal"), None);
    }
}
