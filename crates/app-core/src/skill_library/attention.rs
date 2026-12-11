//! Which skills are worth a look, and why: the one place the rule lives.
//!
//! **The rule.** A skill that is not hidden in Settings is worth a look when it was called at
//! least [`MIN_CALLS`] times in the range and at least [`ERROR_PERCENT`] of those calls ended in
//! an error, or else at least [`ABANDONED_PERCENT`] were abandoned. A skill whose copies differ is
//! also listed in the inspector, but counts toward neither the tab nor the sidebar's badge (see
//! [`Attention::counts`]).

use ot_client::CatalogSkill;
use ot_client::domain::SkillUsageStats;

use super::list::differ_label;
use crate::catalog::Catalog;
use crate::common::Tone;

/// Fewer calls than this say nothing about how a skill does.
pub(super) const MIN_CALLS: u64 = 5;
/// The share of calls, in percent, that ended in an error from which a skill is worth a look.
pub(super) const ERROR_PERCENT: u64 = 15;
/// As [`ERROR_PERCENT`], for abandoned calls: they are often just a stopped run.
pub(super) const ABANDONED_PERCENT: u64 = 25;

/// Why a skill is worth a look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Attention {
    Errors { count: u64, calls: u64 },
    Abandoned { count: u64, calls: u64 },
    CopiesDiffer,
}

impl Attention {
    /// The first rule that flags `skill`, whose calls in the range are `stats`. A hidden skill is
    /// dealt with already.
    pub(super) fn of(skill: &CatalogSkill, stats: Option<&SkillUsageStats>) -> Option<Self> {
        if skill.hidden_globally {
            return None;
        }
        stats
            .and_then(Self::of_calls)
            .or_else(|| skill.differs.then_some(Self::CopiesDiffer))
    }

    fn of_calls(stats: &SkillUsageStats) -> Option<Self> {
        let calls = stats.calls;
        let (error, abandoned) = (stats.outcomes.error, stats.outcomes.abandoned);
        let over = |part: u64, percent: u64| part * 100 >= calls * percent;
        if calls < MIN_CALLS {
            None
        } else if over(error, ERROR_PERCENT) {
            Some(Self::Errors {
                count: error,
                calls,
            })
        } else if over(abandoned, ABANDONED_PERCENT) {
            Some(Self::Abandoned {
                count: abandoned,
                calls,
            })
        } else {
            None
        }
    }

    /// Whether it counts toward the "Worth a look" tab and the sidebar's badge; otherwise only the
    /// inspector lists it. Return `true` for differing copies to count them too.
    pub(super) const fn counts(self) -> bool {
        !matches!(self, Self::CopiesDiffer)
    }

    /// "7 of 38 calls ended in an error".
    pub(super) fn reason(self, skill: &CatalogSkill, catalog: &Catalog) -> String {
        match self {
            Self::Errors { count, calls } => format!("{count} of {calls} calls ended in an error"),
            Self::Abandoned { count, calls } => format!("{count} of {calls} calls were abandoned"),
            Self::CopiesDiffer => differ_label(skill, catalog),
        }
    }

    pub(super) const fn tone(self) -> Tone {
        match self {
            Self::Errors { .. } => Tone::Danger,
            Self::Abandoned { .. } => Tone::Warning,
            Self::CopiesDiffer => Tone::Neutral,
        }
    }
}
