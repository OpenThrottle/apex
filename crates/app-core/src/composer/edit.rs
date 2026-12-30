//! The composer's side of Edit from here (plan 01a29437): the draft it held is stashed, the edited
//! message takes its place, and Undo takes the message out again while it is untouched.

use ot_client::domain::{ChatId, ComposerStashId};
use ot_client::{ComposerDraftTarget, ComposerStashContent, EditFromResult};

use super::ComposerScreen;
use super::drafts::DraftContent;
use crate::effect::Effect;

/// What an edit put in the composer.
#[derive(Debug)]
pub(super) struct Edited {
    chat_id: ChatId,
    content: DraftContent,
    /// The stash made of the draft it replaced.
    stash_id: Option<ComposerStashId>,
}

impl ComposerScreen {
    /// The draft to stash before an edit, `None` when there is nothing to keep. Refused while it
    /// cannot be stashed. The answer ([`Self::edit_finished`]) takes it out of the composer.
    pub(crate) fn begin_edit(&mut self) -> Result<Option<ComposerStashContent>, String> {
        if self.sending.is_some() || self.stashes.busy() {
            return Err("Wait for the composer to finish".to_owned());
        }
        self.begin_replacing()
    }

    pub(super) fn edit_finished(&mut self, chat_id: ChatId, result: Option<EditFromResult>) {
        let Some(result) = result else {
            self.stashes.abandon();
            return;
        };
        let chips = self.restored_chips(result.draft.items);
        let content = DraftContent::of(&result.draft.text, &chips);
        self.finish_replacing(result.draft.text, chips);
        self.edited = Some(Edited {
            chat_id,
            content,
            stash_id: result.stash_id,
        });
    }

    /// The hidden turns are back: take the edited message out of the composer, unless it was
    /// changed, and bring back the draft it replaced.
    pub(super) fn edit_undone(&mut self, chat_id: ChatId) -> Vec<Effect> {
        let Some(edited) = self.edited.take() else {
            return Vec::new();
        };
        let untouched = edited.chat_id == chat_id
            && self.draft_target() == ComposerDraftTarget::Chat { chat_id }
            && DraftContent::of(&self.draft, &self.attachments) == edited.content;
        if !untouched || self.sending.is_some() || self.stashes.busy() {
            return Vec::new();
        }
        self.clear_edited();
        match edited.stash_id {
            Some(id) => self.pick_stash(id),
            None => Vec::new(),
        }
    }

    /// What the send carries beside its prompt, when an edit could not rebuild the draft from it.
    pub(super) fn composed_for_send(&self) -> Option<ComposerStashContent> {
        let chips = self.attachments.iter().any(|a| a.context.is_some());
        (chips || self.send_prompt().trim() != self.draft.trim()).then(|| {
            let content = DraftContent::of(&self.draft, &self.attachments);
            ComposerStashContent {
                text: content.text,
                items: content.items,
            }
        })
    }

    /// The content kept for send `token`, once it is stored.
    pub(crate) fn take_composed(&mut self, token: u64) -> Option<ComposerStashContent> {
        if self.sending == Some(token) {
            self.composed.take()
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::{ComposerDraft, ComposerDraftEntry};

    use super::*;
    use crate::composer::ChatPrefs;
    use crate::composer::tests::ready;

    fn screen(chat_id: ChatId) -> ComposerScreen {
        let (mut screen, _) = ready(ChatPrefs::default());
        screen.chat_id = Some(chat_id);
        screen
    }

    fn result(text: &str) -> EditFromResult {
        EditFromResult {
            applied: true,
            draft: ComposerDraft {
                text: text.to_owned(),
                items: Vec::<ComposerDraftEntry>::new(),
                worktree: None,
            },
            stash_id: Some(ComposerStashId::new_v7()),
            rewind: None,
        }
    }

    #[test]
    fn the_edited_message_replaces_the_draft_and_undo_brings_the_stash_back() {
        let chat_id = ChatId::new_v7();
        let mut screen = screen(chat_id);
        screen.draft = "half typed".to_owned();
        let stash = screen.begin_edit().ok().flatten().map(|s| s.text);
        assert_eq!(stash.as_deref(), Some("half typed"));
        let revision = screen.draft_revision;
        screen.edit_finished(chat_id, Some(result("the third message")));
        assert_eq!(screen.draft, "the third message");
        // The field holds text, so it takes the new one only on a new revision.
        assert!(screen.draft_revision > revision);

        let effects = screen.edit_undone(chat_id);
        assert_eq!(screen.draft, "");
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::TakeStash {
                    replacement: None,
                    ..
                }]
            ),
            "{effects:?}"
        );
    }

    #[test]
    fn undo_leaves_a_message_that_was_changed_since() {
        let chat_id = ChatId::new_v7();
        let mut screen = screen(chat_id);
        assert_eq!(screen.begin_edit(), Ok(None));
        screen.edit_finished(chat_id, Some(result("the third message")));
        screen.draft.push_str(", reworded");
        assert!(screen.edit_undone(chat_id).is_empty());
        assert_eq!(screen.draft, "the third message, reworded");
    }
}
