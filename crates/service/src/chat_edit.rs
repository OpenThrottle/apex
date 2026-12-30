//! `chat.editFrom`, `chat.undoEdit` and `composer.sent.save` (plan 01a29437).

use ot_api::domain::{ChatId, ChatTurn, ChatTurnId};
use ot_api::{
    ApiError, ComposerDraft, ComposerDraftItem, ComposerStashContent, EditFromResult,
    MAX_COMPOSER_STASHES, RewindConfirm, RpcResult,
};

use crate::Service;
use crate::rpc::store_error;

impl Service {
    pub(crate) async fn composer_sent_save_now(
        &self,
        turn_id: ChatTurnId,
        content: &ComposerStashContent,
    ) -> RpcResult<()> {
        self.refuse_agent_draft()?;
        crate::composer_drafts::check_items(&content.items)?;
        self.store
            .set_turn_composed(turn_id, content)
            .await
            .map_err(store_error)
    }

    /// The message `turn` sent as a draft again. Its files are copied: a sent file cannot be sent
    /// a second time, and the hidden turn keeps its own for Undo.
    async fn draft_of_sent(&self, turn: &ChatTurn) -> RpcResult<ComposerDraft> {
        let composed = self
            .store
            .turn_composed(turn.id)
            .await
            .map_err(store_error)?
            .unwrap_or_else(|| ComposerStashContent {
                text: turn.prompt.clone(),
                items: turn
                    .attachments
                    .iter()
                    .map(|a| ComposerDraftItem {
                        attachment_id: Some(a.id),
                        context: None,
                        markup: None,
                    })
                    .collect(),
            });
        let mut items = Vec::with_capacity(composed.items.len());
        for item in composed.items {
            let attachment_id = match item.attachment_id {
                Some(id) => Some(self.copy_attachment(id).await?),
                None => None,
            };
            items.push(ComposerDraftItem {
                attachment_id,
                context: item.context,
                markup: None,
            });
        }
        Ok(ComposerDraft {
            text: composed.text,
            items: self.draft_entries(items).await?,
            worktree: None,
        })
    }

    /// `chat.editFrom`. With `restore`, the files go back first: when they cannot, nothing else
    /// changes.
    pub(crate) async fn chat_edit_from_now(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        stash: Option<ComposerStashContent>,
        restore: Option<RewindConfirm>,
    ) -> RpcResult<EditFromResult> {
        self.refuse_agent_draft()?;
        let chat = self
            .store
            .get_chat(chat_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("chat {chat_id}")))?;
        crate::rpc::refuse_native(&chat)?;
        let turn = self
            .store
            .editable_turn(chat_id, turn_id)
            .await
            .map_err(store_error)?;
        // Everything that can refuse is asked before any file is restored.
        if let Some(content) = &stash {
            crate::composer_drafts::check_stash(content)?;
            let kept = self
                .store
                .list_composer_stashes()
                .await
                .map_err(store_error)?;
            if kept.len() >= MAX_COMPOSER_STASHES {
                return Err(ApiError::Invalid(format!(
                    "You have {MAX_COMPOSER_STASHES} stashes. Delete one to stash this draft."
                ))
                .into());
            }
        }
        let draft = self.draft_of_sent(&turn).await?;
        let rewind = match restore {
            Some(confirm) => Some(self.chat_rewind(chat_id, turn_id, confirm).await?),
            None => None,
        };
        if rewind.as_ref().is_some_and(|r| !r.applied) {
            return Ok(EditFromResult {
                applied: false,
                draft: ComposerDraft {
                    text: String::new(),
                    items: Vec::new(),
                    worktree: None,
                },
                stash_id: None,
                rewind,
            });
        }
        let marker = rewind.as_ref().and_then(|r| r.marker_turn_id);
        let edited = self
            .store
            .edit_from_turn(chat_id, turn_id, marker, stash.as_ref())
            .await
            .map_err(store_error)?;
        Ok(EditFromResult {
            applied: true,
            draft,
            stash_id: edited.stash_id,
            rewind,
        })
    }

    /// `chat.undoEdit`.
    pub(crate) async fn chat_undo_edit_now(&self, chat_id: ChatId) -> RpcResult<()> {
        self.refuse_agent_draft()?;
        self.store.undo_edit(chat_id).await.map_err(store_error)
    }
}
