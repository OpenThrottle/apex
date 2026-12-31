//! Whether a usage-limited automation run resumes by itself (plan 9be2c046, ported from v1's
//! scheduled-agent-jobs-usage.md § Usage limits).
//!
//! A run that stopped on a subscription usage limit resumes one minute after the limit lifts, as a
//! continuation run of the same chat session, unless one of the hold rules applies. [`decide`] is
//! the whole policy, with no I/O and no clock (the caller passes `now`), so each rule has a unit
//! test. A held run stays `USAGE_LIMITED` and records [`Hold::describe`] as the reason.

use ot_domain::UnixMillis;
/// How long after the reset the continuation starts, and a reset further away than which is a
/// weekly window (the run is held): shared with an interactive thread's resume (plan 01a29ab9).
pub use ot_domain::{MAX_RESET_AHEAD_MS, RESUME_DELAY_MS};
/// A reset already further in the past than this is stale: the run is held.
pub const MAX_RESET_PAST_MS: i64 = 15 * 60_000;
/// A chain is held once it has been limited this many times (the limited run plus two resumes).
pub const MAX_LIMITED_IN_CHAIN: u32 = 3;

/// What the policy needs to know about the limited run's automation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutomationState {
    /// The automation still exists (is not soft-deleted).
    pub exists: bool,
    pub enabled: bool,
    /// A person has approved it (an agent-made automation starts unapproved).
    pub approved: bool,
    /// Its next regular fire.
    pub next_fire_at: Option<UnixMillis>,
}

/// The chat the limited run wrote, which the continuation would join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatState {
    Free,
    /// Another turn of it is in flight, so a delayed turn could not start on time.
    Busy,
    /// Deleted, or hard-deleted: there is no session to resume.
    Gone,
}

/// One limited run, to decide on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limited {
    pub now: UnixMillis,
    /// When the limit lifts, in Unix seconds as the agent reports it; `None` when it did not say.
    pub resets_at: Option<i64>,
    /// How many runs of this chain ended on a usage limit, counting this one.
    pub limited_in_chain: u32,
    pub automation: AutomationState,
    pub chat: ChatState,
}

/// Why a limited run is not resumed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    ResetUnknown,
    ResetTooFar,
    ResetTooOld,
    ChainLimit,
    AutomationDeleted,
    AutomationDisabled,
    PendingApproval,
    /// The automation's next regular fire comes at or before the resume time, so it supersedes the
    /// continuation: the work runs once, not twice.
    NextFireFirst,
    ChatBusy,
    ChatGone,
}

impl Hold {
    /// The reason, as a line for the run's detail.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::ResetUnknown => "not resumed: the reset time is unknown",
            Self::ResetTooFar => "not resumed: the limit resets more than 24 hours from now",
            Self::ResetTooOld => "not resumed: the limit reset more than 15 minutes ago",
            Self::ChainLimit => "not resumed: this run was already limited 3 times in a row",
            Self::AutomationDeleted => "not resumed: the automation was deleted",
            Self::AutomationDisabled => "not resumed: the automation is disabled",
            Self::PendingApproval => "not resumed: the automation is waiting for approval",
            Self::NextFireFirst => "not resumed: the automation's next run comes first",
            Self::ChatBusy => "not resumed: the chat has another turn running",
            Self::ChatGone => "not resumed: its chat was deleted",
        }
    }
}

/// The policy's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Start a continuation at this time.
    ResumeAt(UnixMillis),
    Hold(Hold),
}

/// Resume or hold. The first rule that applies wins, in the order of [`Hold`]'s variants.
#[must_use]
pub fn decide(limited: &Limited) -> Decision {
    let Some(resets_at) = limited.resets_at else {
        return Decision::Hold(Hold::ResetUnknown);
    };
    let reset_ms = resets_at.saturating_mul(1000);
    let until = reset_ms.saturating_sub(limited.now.0);
    if until > MAX_RESET_AHEAD_MS {
        return Decision::Hold(Hold::ResetTooFar);
    }
    if -until > MAX_RESET_PAST_MS {
        return Decision::Hold(Hold::ResetTooOld);
    }
    if limited.limited_in_chain >= MAX_LIMITED_IN_CHAIN {
        return Decision::Hold(Hold::ChainLimit);
    }
    let automation = &limited.automation;
    if !automation.exists {
        return Decision::Hold(Hold::AutomationDeleted);
    }
    if !automation.approved {
        return Decision::Hold(Hold::PendingApproval);
    }
    if !automation.enabled {
        return Decision::Hold(Hold::AutomationDisabled);
    }
    let at = UnixMillis(reset_ms.saturating_add(RESUME_DELAY_MS));
    if automation.next_fire_at.is_some_and(|next| next <= at) {
        return Decision::Hold(Hold::NextFireFirst);
    }
    match limited.chat {
        ChatState::Free => {}
        ChatState::Busy => return Decision::Hold(Hold::ChatBusy),
        ChatState::Gone => return Decision::Hold(Hold::ChatGone),
    }
    Decision::ResumeAt(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;
    const HOUR: i64 = 3_600_000;
    const MINUTE: i64 = 60_000;

    fn limited() -> Limited {
        Limited {
            now: UnixMillis(NOW),
            // Unix seconds: an hour from now.
            resets_at: Some((NOW + HOUR) / 1000),
            limited_in_chain: 1,
            automation: AutomationState {
                exists: true,
                enabled: true,
                approved: true,
                next_fire_at: Some(UnixMillis(NOW + 5 * HOUR)),
            },
            chat: ChatState::Free,
        }
    }

    fn held(limited: &Limited) -> Hold {
        match decide(limited) {
            Decision::Hold(hold) => hold,
            Decision::ResumeAt(at) => panic!("resumed at {at:?}"),
        }
    }

    #[test]
    fn resumes_a_minute_after_the_reset() {
        assert_eq!(
            decide(&limited()),
            Decision::ResumeAt(UnixMillis(NOW + HOUR + MINUTE))
        );
    }

    #[test]
    fn resumes_when_the_next_fire_is_after_the_resume_time() {
        let mut l = limited();
        l.automation.next_fire_at = Some(UnixMillis(NOW + HOUR + MINUTE + 1));
        assert!(matches!(decide(&l), Decision::ResumeAt(_)));
        l.automation.next_fire_at = None;
        assert!(matches!(decide(&l), Decision::ResumeAt(_)));
    }

    #[test]
    fn holds_when_the_reset_is_unknown() {
        let mut l = limited();
        l.resets_at = None;
        assert_eq!(held(&l), Hold::ResetUnknown);
    }

    #[test]
    fn holds_when_the_reset_is_more_than_a_day_away() {
        let mut l = limited();
        l.automation.next_fire_at = None;
        l.resets_at = Some((NOW + 24 * HOUR) / 1000);
        assert!(matches!(decide(&l), Decision::ResumeAt(_)), "exactly 24h");
        l.resets_at = Some((NOW + 24 * HOUR) / 1000 + 1);
        assert_eq!(held(&l), Hold::ResetTooFar);
    }

    #[test]
    fn holds_when_the_reset_is_long_past() {
        let mut l = limited();
        l.resets_at = Some((NOW - 15 * MINUTE) / 1000);
        let Decision::ResumeAt(at) = decide(&l) else {
            panic!("exactly 15 minutes ago still resumes");
        };
        assert_eq!(at, UnixMillis(NOW - 14 * MINUTE));
        l.resets_at = Some((NOW - 15 * MINUTE) / 1000 - 1);
        assert_eq!(held(&l), Hold::ResetTooOld);
    }

    #[test]
    fn holds_after_three_limits_in_a_chain() {
        let mut l = limited();
        l.limited_in_chain = 2;
        assert!(matches!(decide(&l), Decision::ResumeAt(_)));
        l.limited_in_chain = 3;
        assert_eq!(held(&l), Hold::ChainLimit);
    }

    #[test]
    fn holds_when_the_automation_is_gone_disabled_or_pending() {
        let mut l = limited();
        l.automation.exists = false;
        assert_eq!(held(&l), Hold::AutomationDeleted);
        let mut l = limited();
        l.automation.enabled = false;
        assert_eq!(held(&l), Hold::AutomationDisabled);
        let mut l = limited();
        l.automation.approved = false;
        assert_eq!(held(&l), Hold::PendingApproval);
    }

    #[test]
    fn holds_when_the_next_fire_is_at_or_before_the_resume_time() {
        let resume = NOW + HOUR + MINUTE;
        let mut l = limited();
        l.automation.next_fire_at = Some(UnixMillis(resume));
        assert_eq!(held(&l), Hold::NextFireFirst);
        l.automation.next_fire_at = Some(UnixMillis(NOW + MINUTE));
        assert_eq!(held(&l), Hold::NextFireFirst);
    }

    #[test]
    fn holds_when_the_chat_is_busy() {
        let mut l = limited();
        l.chat = ChatState::Busy;
        assert_eq!(held(&l), Hold::ChatBusy);
        l.chat = ChatState::Gone;
        assert_eq!(held(&l), Hold::ChatGone);
    }

    #[test]
    fn every_hold_has_a_reason() {
        for hold in [
            Hold::ResetUnknown,
            Hold::ResetTooFar,
            Hold::ResetTooOld,
            Hold::ChainLimit,
            Hold::AutomationDeleted,
            Hold::AutomationDisabled,
            Hold::PendingApproval,
            Hold::NextFireFirst,
            Hold::ChatBusy,
            Hold::ChatGone,
        ] {
            assert!(hold.describe().starts_with("not resumed"));
        }
    }
}
