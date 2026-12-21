//! The suggested next message (plan 01a29437): grey text in the empty composer after a turn, that
//! Tab puts in the draft. It is for one turn: typing, Esc, a newer turn or another thread drops
//! it, and an answer that arrives after that is ignored.

use ot_client::domain::ChatTurnId;

use crate::effect::Effect;

use super::ComposerScreen;

/// The suggestion asked for, or on show.
#[derive(Debug)]
pub(super) struct Suggestion {
    turn_id: ChatTurnId,
    /// None while it is being written.
    text: Option<String>,
}

impl ComposerScreen {
    /// Whether the setting is on.
    #[must_use]
    pub(crate) fn suggest_prompts(&self) -> bool {
        self.prefs.suggest_prompts
    }

    /// Whether an empty composer is waiting for the user, who asked for suggestions.
    fn takes_suggestion(&self) -> bool {
        self.prefs.suggest_prompts
            && self.online
            && self.sending.is_none()
            && !self.read_only()
            && self.draft.is_empty()
            && self.attachments.is_empty()
    }

    /// `turn_id` just completed in the thread on screen.
    pub(crate) fn suggest_after(&mut self, turn_id: ChatTurnId) -> Vec<Effect> {
        if !self.takes_suggestion() {
            return Vec::new();
        }
        self.suggestion = Some(Suggestion {
            turn_id,
            text: None,
        });
        vec![Effect::SuggestNextPrompt { turn_id }]
    }

    /// The thread's latest turn is `latest`: a suggestion for another one is out of date.
    pub(crate) fn suggestion_follows(&mut self, latest: Option<ChatTurnId>) {
        self.suggestion.take_if(|held| latest != Some(held.turn_id));
    }

    pub(super) fn suggested(&mut self, turn_id: ChatTurnId, text: Option<String>) {
        if let Some(held) = self.suggestion.as_mut()
            && held.turn_id == turn_id
        {
            held.text = text;
        }
    }

    /// Drop the suggestion once there is anything in the composer, or nobody wants it.
    pub(super) fn sync_suggestion(&mut self) {
        if !self.takes_suggestion() {
            self.suggestion = None;
        }
    }

    /// The suggestion to draw; `busy` is whether a turn of this chat is open.
    pub(super) fn suggestion_view(&self, busy: bool) -> Option<String> {
        self.suggestion
            .as_ref()
            .filter(|_| !busy)
            .and_then(|held| held.text.clone())
    }

    /// Tab: the suggestion becomes the draft. It is not sent.
    pub(super) fn suggestion_accepted(&mut self) {
        if let Some(text) = self.suggestion.take().and_then(|held| held.text) {
            self.draft = text;
            self.caret = None;
            self.draft_revision += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Event;
    use super::super::tests::ready;
    use super::*;
    use crate::chat_prefs::ChatPrefs;

    fn screen(suggest_prompts: bool) -> ComposerScreen {
        ready(ChatPrefs {
            suggest_prompts,
            ..ChatPrefs::default()
        })
        .0
    }

    fn turn() -> ChatTurnId {
        ChatTurnId::new_v7()
    }

    fn shown(screen: &ComposerScreen) -> Option<String> {
        screen.view(false).suggestion
    }

    fn answer(screen: &mut ComposerScreen, turn_id: ChatTurnId) {
        screen.update(Event::Suggested {
            turn_id,
            text: Some("Add a test".to_owned()),
        });
    }

    #[test]
    fn nothing_is_asked_while_the_setting_is_off_or_the_composer_holds_a_draft() {
        assert!(screen(false).suggest_after(turn()).is_empty());
        let mut typed = screen(true);
        typed.update(Event::DraftChanged("mine".to_owned()));
        assert!(typed.suggest_after(turn()).is_empty());
    }

    #[test]
    fn tab_puts_it_in_the_draft_without_sending() {
        let mut screen = screen(true);
        let id = turn();
        assert_eq!(
            screen.suggest_after(id),
            vec![Effect::SuggestNextPrompt { turn_id: id }]
        );
        answer(&mut screen, id);
        assert_eq!(shown(&screen).as_deref(), Some("Add a test"));
        assert_eq!(screen.view(true).suggestion, None, "not while a turn runs");
        let effects = screen.update(Event::SuggestionAccepted);
        assert_eq!(screen.view(false).draft, "Add a test");
        assert_eq!(shown(&screen), None);
        assert!(!effects.iter().any(|e| matches!(e, Effect::SendChat { .. })));
    }

    #[test]
    fn typing_esc_and_a_newer_turn_drop_it_and_a_late_one_never_shows() {
        let id = turn();
        for event in [
            Event::DraftChanged("a".to_owned()),
            Event::SuggestionDismissed,
            Event::SuggestPromptsChanged(false),
        ] {
            let mut screen = screen(true);
            screen.suggest_after(id);
            screen.update(event);
            screen.update(Event::DraftChanged(String::new()));
            answer(&mut screen, id);
            assert_eq!(shown(&screen), None);
        }
        let mut screen = screen(true);
        screen.suggest_after(id);
        screen.suggestion_follows(Some(turn()));
        answer(&mut screen, id);
        assert_eq!(shown(&screen), None);
    }
}
