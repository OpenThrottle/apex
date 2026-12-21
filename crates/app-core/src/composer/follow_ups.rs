//! Queue or steer (plan 01a29437): what a message sent while the agent works does. Settings ›
//! Composer picks what Enter does; ⌘↵ does the other. A steered message is sent as any other,
//! so it queues, and is then handed to the running turn with `chat.steer`: a refusal leaves it
//! queued. On a driver that cannot steer both keys queue.

use super::{ComposerScreen, Event};
use crate::effect::Effect;

/// The send button's words.
pub(super) struct FollowUp {
    pub label: String,
    pub hint: String,
    pub steers: bool,
}

impl ComposerScreen {
    /// Whether the setting is Steer.
    #[must_use]
    pub(crate) fn steer_follow_ups(&self) -> bool {
        self.prefs.steer_follow_ups
    }

    /// Why this chat's agent cannot take a message while it works.
    pub(super) fn steer_refusal(&self) -> Option<String> {
        // The running turn is the chat's agent's, whatever the picker says for the next one.
        let driver = self
            .origin
            .as_ref()
            .map_or(self.driver.as_str(), |chat| chat.driver.as_str());
        let caps = self.capabilities.iter().find(|c| c.id == driver)?;
        (!caps.steer).then(|| format!("{} cannot take a message while it works", caps.name))
    }

    /// Why this chat's agent cannot fork a thread.
    pub(crate) fn fork_refusal(&self) -> Option<String> {
        let driver = self
            .origin
            .as_ref()
            .map_or(self.driver.as_str(), |chat| chat.driver.as_str());
        let caps = self.capabilities.iter().find(|c| c.id == driver)?;
        (!caps.fork).then(|| format!("{} cannot fork a thread", caps.name))
    }

    /// What the send button says; `busy` is whether a turn of this chat is open.
    pub(super) fn follow_up(&self, busy: bool) -> FollowUp {
        let refusal = self.steer_refusal();
        let steers = busy && refusal.is_none() && self.prefs.steer_follow_ups;
        let (label, hint) = match (busy, refusal) {
            (false, _) => ("Send", "Send".to_owned()),
            (true, Some(why)) => (
                "Queue",
                format!("Queue: sends after this turn. {why}, so ⌘↵ queues too"),
            ),
            (true, None) if steers => (
                "Steer",
                "Steer: goes into this turn. ⌘↵ queues it for after".to_owned(),
            ),
            (true, None) => (
                "Queue",
                "Queue: sends after this turn. ⌘↵ steers it into this one".to_owned(),
            ),
        };
        FollowUp {
            label: label.to_owned(),
            hint,
            steers,
        }
    }

    /// Send the draft. `running` is whether a turn is running that could take it, and `other`
    /// asks for what the setting does not (⌘↵).
    pub(crate) fn send(&mut self, running: bool, other: bool) -> Vec<Effect> {
        // A goal starts a turn of its own, so it is never steered into this one.
        let goal = super::goal::parse(&self.draft).is_some();
        let effects = self.update(Event::SendTapped);
        let steer = running
            && !goal
            && self.steer_refusal().is_none()
            && self.prefs.steer_follow_ups != other;
        if effects.iter().any(|e| matches!(e, Effect::SendChat { .. })) {
            self.steer_send = self.sending.filter(|_| steer);
        }
        effects
    }

    /// Whether the send `token` was to be steered; asked once, when it finishes.
    pub(crate) fn take_steer(&mut self, token: u64) -> bool {
        self.steer_send.take_if(|held| *held == token).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::ready;
    use super::*;
    use crate::chat_prefs::ChatPrefs;

    fn composing(steer_setting: bool, can_steer: bool) -> ComposerScreen {
        let prefs = ChatPrefs {
            steer_follow_ups: steer_setting,
            ..ChatPrefs::default()
        };
        let (mut screen, checkouts) = ready(prefs);
        screen.capabilities[0].steer = can_steer;
        screen.update(Event::TargetToggled(checkouts[0].id));
        screen.update(Event::DraftChanged("and this".to_owned()));
        screen
    }

    /// Whether the send was to be steered.
    fn steered(steer_setting: bool, can_steer: bool, running: bool, other: bool) -> bool {
        let mut screen = composing(steer_setting, can_steer);
        let effects = screen.send(running, other);
        let Some(Effect::SendChat { token, .. }) = effects
            .iter()
            .find(|e| matches!(e, Effect::SendChat { .. }))
        else {
            panic!("nothing sent: {effects:?}");
        };
        screen.take_steer(*token)
    }

    #[test]
    fn enter_does_the_setting_and_the_other_key_the_other() {
        assert!(!steered(false, true, true, false));
        assert!(steered(false, true, true, true));
        assert!(steered(true, true, true, false));
        assert!(!steered(true, true, true, true));
        for setting in [false, true] {
            for other in [false, true] {
                assert!(!steered(setting, true, false, other), "nothing runs");
                assert!(!steered(setting, false, true, other), "cannot steer");
            }
        }
    }

    #[test]
    fn the_button_names_what_enter_does_and_why_a_driver_queues() {
        let view = composing(false, true).view(true);
        assert_eq!(view.send_label, "Queue");
        assert!(view.send_hint.contains("⌘↵ steers"));
        assert!(view.will_queue && !view.will_steer);

        let view = composing(true, true).view(true);
        assert_eq!(view.send_label, "Steer");
        assert!(view.send_hint.contains("⌘↵ queues"));
        assert!(view.will_steer && !view.will_queue);

        let view = composing(true, false).view(true);
        assert_eq!(view.send_label, "Queue");
        assert!(
            view.send_hint
                .contains("Claude Code cannot take a message while it works")
        );
        assert!(view.will_queue && !view.will_steer);

        assert_eq!(composing(true, true).view(false).send_label, "Send");
    }

    #[test]
    fn the_setting_is_saved() {
        let (mut screen, _) = ready(ChatPrefs::default());
        let effects = screen.update(Event::FollowUpsChanged(true));
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("saved: {effects:?}");
        };
        assert!(prefs.steer_follow_ups);
        assert_eq!(screen.update(Event::FollowUpsChanged(true)), []);
    }
}
