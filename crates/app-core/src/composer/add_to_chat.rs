//! The composer's part of Add to chat ([`crate::add_to_chat`]): a reply's quote chip and the link
//! chip of the thread it came from, at the end of the draft.

use super::ComposerScreen;
use crate::context_chips::{ContextChip, ReplyQuote};

impl ComposerScreen {
    /// The chat whose draft this composer holds now.
    pub(crate) const fn open_chat_id(&self) -> Option<ot_client::domain::ChatId> {
        self.chat_id
    }

    /// `quote`'s chip with its token at the end of the draft, then `link` (a chat link chip's
    /// Markdown) after it. Each call adds its own pair. `false` when the composer cannot take a
    /// chip now.
    pub(crate) fn add_reply_from(&mut self, quote: &ReplyQuote, link: &str) -> bool {
        if !self.can_add_context() {
            return false;
        }
        // No caret: the end of the draft.
        self.caret = None;
        self.add_context(|number| ContextChip::Quote {
            number,
            quote: quote.clone(),
        });
        self.caret = None;
        self.insert_token(link);
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::chat_prefs::ChatPrefs;
    use crate::composer::{ComposerScreen, Event};
    use crate::context_chips::ReplyQuote;
    use crate::effect::Effect;

    #[test]
    fn a_reply_and_its_link_go_at_the_end_of_the_draft_each_time() {
        let mut screen = ComposerScreen::new(ChatPrefs::default());
        screen.set_online(true);
        screen.update(Event::DraftChanged("Look at this".to_owned()));
        screen.update(Event::CaretMoved(2));
        let quote = ReplyQuote::new("t1", "why", "It returns a token").expect("a quote");
        let link = "[Side](openthrottle://chat/01a2344c-9c46-7d8e-8b63-3a266532109f)";
        assert!(screen.add_reply_from(&quote, link));
        assert_eq!(screen.draft(), format!("Look at this [Quote 1] {link} "));
        assert!(screen.add_reply_from(&quote, link));
        assert_eq!(
            screen.draft(),
            format!("Look at this [Quote 1] {link} [Quote 2] {link} ")
        );
        assert_eq!(screen.view(false).context_chips.len(), 2);
    }

    #[test]
    fn the_sent_message_carries_the_quote_and_the_link() {
        let mut screen = crate::composer::tests::imaging();
        let quote = ReplyQuote::new("t1", "why", "It returns a token").expect("a quote");
        let link = "[Side](openthrottle://chat/01a2344c-9c46-7d8e-8b63-3a266532109f)";
        screen.add_reply_from(&quote, link);
        let sent = screen.update(Event::SendTapped);
        let [Effect::SendChat { prompt, .. }] = sent.as_slice() else {
            panic!("a send: {sent:?}");
        };
        assert!(
            prompt.starts_with(&format!("look [Quote 1] {link}")),
            "{prompt}"
        );
        assert!(prompt.contains("> It returns a token"), "{prompt}");
    }
}
