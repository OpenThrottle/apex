//! A thread's goal (plan 01a29437): what must be true, and how OpenThrottle decides, on every
//! driver, whether it is. The agent is asked to end each goal turn with one marker line; a reply
//! without it is not met.

use serde::{Deserialize, Serialize};

/// The turn limit a goal gets when its command names none.
pub const DEFAULT_GOAL_TURNS: u32 = 20;

/// The highest turn limit a goal can be given.
pub const MAX_GOAL_TURNS: u32 = 200;

/// Turns in a row with no progress that stop a goal.
pub const GOAL_STALL_TURNS: u32 = 2;

/// What `/goal <criteria>` asks of `chat.send`: the prompt is the criteria.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalRequest {
    /// Absent is [`DEFAULT_GOAL_TURNS`].
    #[serde(default)]
    pub turn_limit: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GoalState {
    /// otd queues the next turn when one ends.
    Active,
    /// The user paused it.
    Paused,
    /// It stopped on its own, or on Stop: [`ChatGoal::reason`] says why.
    Stopped,
    Met,
}

impl GoalState {
    /// The stored form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
            Self::Met => "met",
        }
    }
}

impl std::str::FromStr for GoalState {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "active" => Ok(Self::Active),
            "paused" => Ok(Self::Paused),
            "stopped" => Ok(Self::Stopped),
            "met" => Ok(Self::Met),
            other => Err(format!("unknown goal state {other:?}")),
        }
    }
}

/// What `chat.goal.control` does: `/goal pause`, `resume` and `clear`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GoalAction {
    Pause,
    Resume,
    Clear,
}

/// The goal of one thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatGoal {
    pub criteria: String,
    pub state: GoalState,
    /// Why it is [`GoalState::Stopped`].
    pub reason: Option<String>,
    pub turns_used: u32,
    pub turn_limit: u32,
}

/// What a goal turn's reply says about its goal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoalVerdict {
    Met,
    /// Not met, with what is left when the reply says. A reply with no marker is this with none.
    NotMet(Option<String>),
}

/// The verdict of a reply: its last non-empty line, when it is `GOAL: MET` or
/// `GOAL: NOT MET - <what is left>`. Anything else is not met.
#[must_use]
pub fn goal_verdict(reply: &str) -> GoalVerdict {
    let decoration: &[char] = &['*', '_', '`', '#', '>', ' ', '\t'];
    let Some(line) = reply.lines().rev().map(str::trim).find(|l| {
        // A closing code fence is not the last thing said.
        !l.is_empty() && *l != "```"
    }) else {
        return GoalVerdict::NotMet(None);
    };
    let line = line.trim_matches(decoration);
    let Some((head, rest)) = line.split_once(':') else {
        return GoalVerdict::NotMet(None);
    };
    if !head.trim_matches(decoration).eq_ignore_ascii_case("goal") {
        return GoalVerdict::NotMet(None);
    }
    let rest = rest.trim_matches(decoration);
    let lower = rest.to_ascii_lowercase();
    if lower.trim_end_matches('.') == "met" {
        return GoalVerdict::Met;
    }
    let left = lower.strip_prefix("not met").and_then(|_| {
        let left = rest["not met".len()..]
            .trim_start_matches([' ', '-', '—', '–', ':', ','])
            .trim();
        (!left.is_empty()).then(|| left.to_owned())
    });
    GoalVerdict::NotMet(left)
}

/// The prompt of a goal turn after the first, as the transcript shows it.
#[must_use]
pub fn goal_continuation(criteria: &str, left: Option<&str>) -> String {
    let left = left.map_or_else(String::new, |left| format!("\n\nStill left: {left}"));
    format!("Carry on with the goal:\n{criteria}{left}")
}

/// What is added after the prompt of goal turn `step`, for the agent only.
#[must_use]
pub fn goal_instruction(step: u32) -> String {
    format!(
        "---\nOpenThrottle goal turn {step}: keep working until the goal above is met. End your \
         reply with one line on its own: `GOAL: MET` only if all of it is met, otherwise \
         `GOAL: NOT MET - <what is left>`."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_exact_last_line_says_met() {
        for reply in [
            "Done.\nGOAL: MET",
            "Done.\n\n**Goal: met.**\n",
            "`GOAL: MET`",
            "```\nGOAL: MET\n```",
        ] {
            assert_eq!(goal_verdict(reply), GoalVerdict::Met, "{reply}");
        }
        for reply in [
            "",
            "All good.",
            "GOAL: MET\nOne more thing.",
            "GOAL: MET except the docs",
            "The goal: met",
        ] {
            assert_eq!(goal_verdict(reply), GoalVerdict::NotMet(None), "{reply}");
        }
    }

    #[test]
    fn not_met_keeps_what_is_left() {
        assert_eq!(
            goal_verdict("x\nGOAL: NOT MET - two tests fail"),
            GoalVerdict::NotMet(Some("two tests fail".to_owned()))
        );
        assert_eq!(
            goal_verdict("goal: not met — Docs"),
            GoalVerdict::NotMet(Some("Docs".to_owned()))
        );
        assert_eq!(goal_verdict("GOAL: NOT MET"), GoalVerdict::NotMet(None));
    }
}
