//! `composer.draft.*` and `composer.stash.*` (plan 01a29437): the user's unsent and stashed drafts.
//! Only the user's own clients reach them: an agent must not put words in the composer.

use ot_api::domain::{Attachment, AttachmentId, ComposerStashId, RepositoryId, UnixMillis};
use ot_api::{
    ApiError, ComposerDraft, ComposerDraftEntry, ComposerDraftItem, ComposerDraftTarget,
    ComposerStash, ComposerStashContent, DraftMarkupEntry, MAX_DRAFT_ITEMS, RpcResult,
};

use crate::Service;
use crate::rpc::store_error;

pub(crate) fn check_items(items: &[ComposerDraftItem]) -> RpcResult<()> {
    if items.len() > MAX_DRAFT_ITEMS {
        return Err(
            ApiError::Invalid(format!("a draft holds at most {MAX_DRAFT_ITEMS} chips")).into(),
        );
    }
    Ok(())
}

pub(crate) fn check_stash(content: &ComposerStashContent) -> RpcResult<()> {
    if content.text.is_empty() && content.items.is_empty() {
        return Err(ApiError::Invalid("there is nothing to stash".to_owned()).into());
    }
    check_items(&content.items)
}

impl Service {
    pub(crate) fn refuse_agent_draft(&self) -> RpcResult<()> {
        if self.caller.is_agent() {
            return Err(ApiError::Forbidden(
                "an agent cannot read or write composer drafts".to_owned(),
            )
            .into());
        }
        Ok(())
    }

    pub(crate) async fn composer_draft_get_now(
        &self,
        target: ComposerDraftTarget,
    ) -> RpcResult<Option<ComposerDraft>> {
        self.refuse_agent_draft()?;
        let Some(saved) = self
            .store
            .get_composer_draft(target)
            .await
            .map_err(store_error)?
        else {
            return Ok(None);
        };
        Ok(Some(ComposerDraft {
            text: saved.text,
            items: self.draft_entries(saved.items).await?,
            worktree: saved.worktree,
        }))
    }

    pub(crate) async fn composer_draft_save_now(
        &self,
        target: ComposerDraftTarget,
        text: &str,
        items: &[ComposerDraftItem],
        worktree: Option<&[RepositoryId]>,
    ) -> RpcResult<()> {
        self.refuse_agent_draft()?;
        check_items(items)?;
        if worktree.is_some_and(|repositories| repositories.len() > MAX_DRAFT_ITEMS) {
            return Err(ApiError::Invalid(format!(
                "a draft's worktree holds at most {MAX_DRAFT_ITEMS} repositories"
            ))
            .into());
        }
        self.store
            .save_composer_draft(target, text, items, worktree, UnixMillis::now())
            .await
            .map_err(store_error)
    }

    /// Each chip with its attachment's record; one that was sent or is gone is left out.
    pub(crate) async fn draft_entries(
        &self,
        saved: Vec<ComposerDraftItem>,
    ) -> RpcResult<Vec<ComposerDraftEntry>> {
        let mut items = Vec::with_capacity(saved.len());
        for item in saved {
            let attachment = match item.attachment_id {
                Some(id) => self.unsent_attachment(id).await?,
                None => None,
            };
            let markup = match item.markup {
                Some(markup) => self
                    .unsent_attachment(markup.original_attachment_id)
                    .await?
                    .map(|original| DraftMarkupEntry {
                        original,
                        marks: markup.marks,
                    }),
                None => None,
            };
            if attachment.is_some() || item.context.is_some() {
                items.push(ComposerDraftEntry {
                    attachment,
                    context: item.context,
                    markup,
                });
            }
        }
        Ok(items)
    }

    /// The attachment `id`, unless it is gone or a turn has sent it: it cannot be sent again.
    async fn unsent_attachment(&self, id: AttachmentId) -> RpcResult<Option<Attachment>> {
        Ok(self
            .store
            .get_attachment(id)
            .await
            .map_err(store_error)?
            .map(|stored| stored.attachment)
            .filter(|attachment| attachment.turn_id.is_none()))
    }

    pub(crate) async fn composer_prompts_recent_now(&self) -> RpcResult<Vec<String>> {
        self.refuse_agent_draft()?;
        self.store
            .recent_sent_prompts(ot_api::RECENT_PROMPTS)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn composer_stash_list_now(&self) -> RpcResult<Vec<ComposerStash>> {
        self.refuse_agent_draft()?;
        let saved = self
            .store
            .list_composer_stashes()
            .await
            .map_err(store_error)?;
        let mut stashes = Vec::with_capacity(saved.len());
        for stash in saved {
            stashes.push(ComposerStash {
                id: stash.id,
                text: stash.content.text,
                items: self.draft_entries(stash.content.items).await?,
                stashed_at: stash.stashed_at,
            });
        }
        Ok(stashes)
    }

    pub(crate) async fn composer_stash_add_now(
        &self,
        content: &ComposerStashContent,
    ) -> RpcResult<()> {
        self.refuse_agent_draft()?;
        check_stash(content)?;
        self.store
            .add_composer_stash(content, UnixMillis::now())
            .await
            .map_err(store_error)
    }

    pub(crate) async fn composer_stash_take_now(
        &self,
        id: ComposerStashId,
        replacement: Option<&ComposerStashContent>,
    ) -> RpcResult<ComposerStash> {
        self.refuse_agent_draft()?;
        if let Some(replacement) = replacement {
            check_stash(replacement)?;
        }
        let stash = self
            .store
            .take_composer_stash(id, replacement, UnixMillis::now())
            .await
            .map_err(store_error)?;
        Ok(ComposerStash {
            id: stash.id,
            text: stash.content.text,
            items: self.draft_entries(stash.content.items).await?,
            stashed_at: stash.stashed_at,
        })
    }

    pub(crate) async fn composer_stash_delete_now(&self, id: ComposerStashId) -> RpcResult<()> {
        self.refuse_agent_draft()?;
        self.store
            .delete_composer_stash(id)
            .await
            .map_err(store_error)
    }
}
