//! The goal of the thread on screen (`/goal`, plan 01a29437): its strip and the mark on its turns.

use ot_client::domain::{ChatGoal, GoalAction, GoalState};

use super::GoalView;
use crate::Tone;

/// What `/goal` says on a thread without one.
pub(crate) const NO_GOAL: &str = "Type /goal, then what must be true when it is done.";

/// The mark over a goal turn's prompt.
pub(super) fn turn_label(step: u32) -> String {
    if step == 1 {
        "Goal turn 1 · from your /goal".to_owned()
    } else {
        format!("Goal turn {step} · sent by OpenThrottle, not typed by you")
    }
}

pub(super) fn view(goal: &ChatGoal, open: bool, enabled: bool) -> GoalView {
    let (used, limit) = (goal.turns_used, goal.turn_limit);
    let (title, tone, toggle) = match goal.state {
        GoalState::Active => (
            format!("Goal · turn {used} of {limit}"),
            Tone::Active,
            Some(GoalAction::Pause),
        ),
        GoalState::Paused => (
            format!("Goal paused · {used} of {limit} turns used"),
            Tone::Neutral,
            Some(GoalAction::Resume),
        ),
        GoalState::Stopped => (
            format!("Goal stopped · {used} of {limit} turns used"),
            Tone::Warning,
            // Out of turns there is nothing to resume.
            (used < limit).then_some(GoalAction::Resume),
        ),
        GoalState::Met => (
            format!("Goal met · {used} of {limit} turns used"),
            Tone::Success,
            None,
        ),
    };
    GoalView {
        title,
        criteria: goal.criteria.clone(),
        reason: goal.reason.as_deref().map(sentence),
        open,
        tone,
        toggle,
        toggle_label: match toggle {
            Some(GoalAction::Resume) => "Resume",
            _ => "Pause",
        }
        .to_owned(),
        clear_label: "Clear".to_owned(),
        enabled,
    }
}

/// `reason` with a capital, as its own line.
fn sentence(reason: &str) -> String {
    let mut chars = reason.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + chars.as_str()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_goal_out_of_turns_offers_no_resume() {
        let goal = ChatGoal {
            criteria: "tests pass".to_owned(),
            state: GoalState::Stopped,
            reason: Some("it reached its limit of 2 turns".to_owned()),
            turns_used: 2,
            turn_limit: 2,
        };
        let strip = view(&goal, false, true);
        assert_eq!(strip.toggle, None);
        assert_eq!(
            strip.reason.as_deref(),
            Some("It reached its limit of 2 turns")
        );
        assert_eq!(strip.title, "Goal stopped · 2 of 2 turns used");
    }
}
