//! `ot skill-usage outcome --skill <name> --outcome success|error|abandoned` (plan 01a25698).
//!
//! A skill ends by running it. It only checks its arguments: it contacts nothing, prints nothing
//! when they are good, and always exits 0, so a report can never fail the skill that makes it.
//! `otd`'s transcript scan reads the command line back from the agent's transcript; the exact line
//! is `ot_client::domain::outcome_command`, which both sides are tested against.

use clap::Subcommand;
use ot_client::domain::SkillOutcome;

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Report how a skill run ended. Checks its arguments and exits 0 whatever they are; the
    /// report reaches OpenThrottle when otd next scans the agent's transcript.
    Outcome {
        /// The skill's name, e.g. `github-commit`.
        #[arg(long)]
        skill: Option<String>,
        /// How it ended: success, error or abandoned.
        #[arg(long)]
        outcome: Option<String>,
    },
}

pub(crate) fn run(action: Action) {
    let Action::Outcome { skill, outcome } = action;
    if let Some(problem) = problem(skill.as_deref(), outcome.as_deref()) {
        warn(&problem);
    }
}

/// What is wrong with the arguments, if anything.
fn problem(skill: Option<&str>, outcome: Option<&str>) -> Option<String> {
    let skill = match skill.map(str::trim) {
        Some(skill) if !skill.is_empty() => skill,
        _ => return Some("--skill <name> is missing".to_owned()),
    };
    let Some(outcome) = outcome else {
        return Some(format!("--outcome is missing for skill {skill}"));
    };
    match outcome.parse::<SkillOutcome>() {
        Ok(_) => None,
        Err(_) => Some(format!(
            "--outcome {outcome:?} is not one of success, error, abandoned"
        )),
    }
}

/// Print a warning about a report that will not be read; the caller still exits 0.
pub(crate) fn warn(problem: &str) {
    eprintln!("ot skill-usage: {problem}; the outcome is not recorded");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_arguments_have_no_problem() {
        for outcome in SkillOutcome::ALL {
            assert_eq!(problem(Some("ot-plans"), Some(outcome.as_str())), None);
        }
    }

    #[test]
    fn bad_arguments_are_named() {
        assert!(problem(None, Some("success")).is_some());
        assert!(problem(Some(" "), Some("success")).is_some());
        assert!(problem(Some("a"), None).is_some());
        assert!(problem(Some("a"), Some("done")).is_some());
    }
}
