//! The composer's part of a side chat (`/side`, `/btw`; [`crate::side_chat`]): the fork's first
//! message taken from the draft, the draft leaving the parent once the fork is made, and a
//! refusal shown under the composer.

use ot_client::ComposerDraftTarget;
use ot_client::TurnSettings;
use ot_client::domain::ChatId;

use super::ComposerScreen;
use crate::attachments::{DraftAttachment, Upload};
use crate::common::OFFLINE_REASON;
use crate::context_chips;
use crate::side_chat::SideMessage;

impl ComposerScreen {
    /// The fork's first message: `text` (what follows the command) with the draft's chips and
    /// files, under the model, effort and access picked here. `Err` says why it cannot go now;
    /// `Err(None)` is a send already on its way.
    pub(crate) fn side_message(&self, text: &str) -> Result<Option<SideMessage>, Option<String>> {
        // Only what stops this message: the fork keeps the parent's agent and folders, and
        // `chat.fork` says itself when the thread cannot be forked.
        if !self.online {
            return Err(Some(OFFLINE_REASON.to_owned()));
        }
        if self.sending.is_some() || self.stashes.busy() {
            return Err(None);
        }
        let images = self.attachments.iter().filter(|a| a.has_image());
        if images
            .clone()
            .any(|a| matches!(a.upload, Upload::Failed(_)))
        {
            return Err(Some(
                "Remove the attachments that failed to upload".to_owned(),
            ));
        }
        if images.clone().any(|a| matches!(a.upload, Upload::InFlight)) {
            return Err(Some("Waiting for the attachments to upload…".to_owned()));
        }
        if let Some(reason) = self.length_refusal() {
            return Err(Some(reason));
        }
        let chips = self
            .attachments
            .iter()
            .filter_map(|a| Some((a.context.as_ref()?, a.uploaded().is_some())));
        let prompt = context_chips::prompt_with_chips(text, chips);
        let attachments: Vec<_> = self
            .attachments
            .iter()
            .filter_map(DraftAttachment::uploaded)
            .collect();
        if prompt.trim().is_empty() && attachments.is_empty() {
            return Ok(None);
        }
        Ok(Some(SideMessage {
            prompt,
            settings: TurnSettings {
                model: self.model.clone(),
                effort: self.effort.clone(),
                access: self.access_from.is_none().then_some(self.access),
                ..TurnSettings::default()
            },
            attachments,
        }))
    }

    /// The side chat of `source` was made: the `typed` command leaves that thread with its files
    /// and chips, unless the draft has changed since.
    pub(crate) fn side_chat_made(&mut self, source: ChatId, typed: &str) {
        if self.chat_id == Some(source) {
            if self.draft == typed {
                self.draft_sync.sent(self.draft_target());
                self.draft.clear();
                self.caret = None;
                self.attachments.clear();
                self.error = None;
            }
        } else if self.drafts.get(&source).is_some_and(|held| held == typed) {
            self.drafts.remove(&source);
            self.stored_attachments.remove(&source);
            self.draft_sync
                .sent(ComposerDraftTarget::Chat { chat_id: source });
        }
    }

    /// `chat.fork` refused the side chat of `source`: say why under its composer, the draft kept.
    pub(crate) fn side_chat_refused(&mut self, source: ChatId, message: String) {
        if self.chat_id == Some(source) {
            self.error = Some(message);
        }
    }
}
