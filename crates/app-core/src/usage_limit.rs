//! The card under a turn that stopped on a usage limit (plan 01a29ab9, decision 7): Resume now,
//! Resume at the reset and Snooze until it, or the pending resume with Cancel.
//!
//! Resume now sends the shared resume text ([`RESUME_PROMPT`]) as a new turn. Resume at the reset
//! asks otd to send it a minute after the reset (`chat.resumeAtReset`), which it keeps across a
//! restart and drops when anything is sent first; with Settings › Threads' automatic resume on, otd
//! sets it by itself. With the reset unknown, past or more than a day away (a weekly window) only
//! Resume now and Snooze are offered, and Snooze opens the presets.

use ot_client::domain::{Chat, RESUME_PROMPT, UnixMillis, resume_at_reset};

use crate::common::{OFFLINE_REASON, when_label};

/// What the user does on the card (`Intent::UsageLimit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UsageLimitAction {
    /// Send the resume text now.
    ResumeNow,
    /// Resume a minute after the reset.
    ResumeAtReset,
    /// Snooze the thread until the reset. With no usable reset the UI opens the snooze presets
    /// instead (`UsageLimitView::snooze_opens_presets`).
    SnoozeUntilReset,
    /// Drop the pending resume.
    CancelResume,
}

/// The card, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageLimitView {
    /// The thread, for Snooze's presets (`SnoozeInput::OpenDialog`).
    pub chat_id: String,
    /// "Resumes at 2:05 PM", while otd holds a resume for the thread.
    pub pending_label: Option<String>,
    /// "Cancel", for the pending resume.
    pub cancel_label: String,
    /// "Resume now".
    pub resume_now_label: String,
    /// "Resume at 2:05 PM"; `None` when the reset is unknown, past or more than 24 hours away,
    /// and while a resume is pending.
    pub resume_at_label: Option<String>,
    /// "Snooze until 2:04 PM", or "Snooze…" when it opens the presets.
    pub snooze_label: String,
    /// Snooze has no reset to snooze until: it opens the snooze presets for the thread.
    pub snooze_opens_presets: bool,
    /// The buttons can be used: online, nothing running and nothing just sent.
    pub enabled: bool,
    /// Why they cannot, when that is worth saying.
    pub disabled_reason: Option<String>,
}

/// What the card needs to know.
pub(crate) struct Card<'a> {
    pub chat_id: String,
    pub resets_at: Option<i64>,
    pub chat: Option<&'a Chat>,
    pub now_ms: i64,
    pub utc_offset_secs: i32,
    pub online: bool,
    /// A turn is running or was just sent.
    pub busy: bool,
}

impl Card<'_> {
    pub(crate) fn view(&self) -> UsageLimitView {
        let label = |ms: i64| when_label(self.now_ms, ms, self.utc_offset_secs);
        let pending = self.chat.and_then(|chat| chat.resume_at);
        let resume_at = resume_at_reset(self.resets_at, UnixMillis(self.now_ms));
        let snooze_until = self.snooze_until();
        UsageLimitView {
            chat_id: self.chat_id.clone(),
            pending_label: pending.map(|at| format!("Resumes at {}", label(at.0))),
            cancel_label: "Cancel".to_owned(),
            resume_now_label: "Resume now".to_owned(),
            resume_at_label: resume_at
                .filter(|_| pending.is_none())
                .map(|at| format!("Resume at {}", label(at.0))),
            snooze_label: snooze_until.map_or_else(
                || "Snooze…".to_owned(),
                |until| format!("Snooze until {}", label(until.0)),
            ),
            snooze_opens_presets: snooze_until.is_none(),
            enabled: self.online && !self.busy,
            disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
        }
    }

    /// The reset itself, when Resume at the reset is offered for it.
    pub(crate) fn snooze_until(&self) -> Option<UnixMillis> {
        resume_at_reset(self.resets_at, UnixMillis(self.now_ms))
            .and(self.resets_at)
            .map(|secs| UnixMillis(secs.saturating_mul(1000)))
    }
}

/// The prompt Resume now sends: the one an automation run's continuation sends too.
pub(crate) const fn resume_prompt() -> &'static str {
    RESUME_PROMPT
}

/// What a thread row says about a pending resume: "Resumes Mon 14:05".
pub(crate) fn caption(chat: &Chat, now_ms: i64, zone: &jiff::tz::TimeZone) -> Option<String> {
    let at = chat.resume_at.filter(|_| chat.archived_at.is_none())?;
    Some(format!(
        "Resumes {}",
        crate::snooze::day_time(at.0, now_ms, zone)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;
    const HOUR: i64 = 3_600_000;

    fn card(resets_in_ms: Option<i64>) -> Card<'static> {
        Card {
            chat_id: String::new(),
            resets_at: resets_in_ms.map(|ms| (NOW + ms) / 1000),
            chat: None,
            now_ms: NOW,
            utc_offset_secs: 0,
            online: true,
            busy: false,
        }
    }

    #[test]
    fn a_known_reset_offers_all_three() {
        let view = card(Some(2 * HOUR)).view();
        // 8:00 AM UTC now: the reset is at 10:00, the resume a minute after.
        assert_eq!(view.resume_now_label, "Resume now");
        assert_eq!(view.resume_at_label.as_deref(), Some("Resume at 10:01 AM"));
        assert_eq!(view.snooze_label, "Snooze until 10:00 AM");
        assert!(!view.snooze_opens_presets && view.enabled);
        assert_eq!(view.pending_label, None);
    }

    #[test]
    fn an_unknown_or_far_reset_offers_resume_now_and_the_presets() {
        for view in [
            card(None).view(),
            card(Some(30 * HOUR)).view(),
            card(Some(-HOUR)).view(),
        ] {
            assert_eq!(view.resume_at_label, None);
            assert_eq!(view.snooze_label, "Snooze…");
            assert!(view.snooze_opens_presets);
        }
    }

    #[test]
    fn a_pending_resume_shows_its_time_with_cancel() {
        let mut chat: Chat = serde_json::from_value(serde_json::json!({
            "id": "01900000-0000-7000-8000-000000000001",
            "title": "t", "titleSetByUser": false, "pinned": false, "driver": "claude",
            "model": null, "effort": null, "access": "supervised", "targets": [],
            "resumeSessionId": null, "deletedAt": null,
            "createdAt": 0, "updatedAt": 0,
        }))
        .expect("chat");
        chat.resume_at = Some(UnixMillis(NOW + HOUR));
        let mut card = card(Some(HOUR - 60_000));
        card.chat = Some(&chat);
        let view = card.view();
        assert_eq!(view.pending_label.as_deref(), Some("Resumes at 9:00 AM"));
        assert_eq!(view.resume_at_label, None, "already set");
        card.online = false;
        assert!(!card.view().enabled);
    }
}
