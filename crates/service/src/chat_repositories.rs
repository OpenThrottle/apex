//! `chat.addRepositories` (OT plan a2a61f62, decision 11): queue repositories to join a chat's
//! thread. The call only validates and records; the worktrees are made when the chat's next turn
//! starts (`ot_chat::added_repositories`), so it is accepted whether or not a turn is running.

use std::collections::HashSet;
use std::path::PathBuf;

use ot_api::domain::{Chat, ChatId, CheckoutKind, RepositoryId};
use ot_api::{ApiError, RpcResult};
use ot_chat::worktrees::is_submodule_of_any;
use ot_git::Git;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::rpc::store_error;

impl Service {
    /// `chat.addRepositories`.
    pub(crate) async fn chat_add_repositories(
        &self,
        chat_id: ChatId,
        repository_ids: Vec<RepositoryId>,
        base: Option<String>,
    ) -> RpcResult<Chat> {
        if repository_ids.is_empty() {
            return Err(ApiError::Invalid("name at least one repository".to_owned()).into());
        }
        let chat = self
            .store
            .get_chat(chat_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("chat {chat_id}")))?;
        if chat.own_folder().is_some() {
            return Err(ApiError::Invalid(
                "this thread works in its own folder and takes no repositories".to_owned(),
            )
            .into());
        }
        let base = base
            .map(|base| base.trim().to_owned())
            .filter(|base| !base.is_empty());

        // The repositories the thread has (or will have), with their primary checkouts' folders.
        let mut have: HashSet<RepositoryId> = chat.pending_repository_ids.iter().copied().collect();
        for id in &chat.targets {
            if let Some(checkout) = self.store.get_checkout(*id).await.map_err(store_error)? {
                have.insert(checkout.repository_id);
            }
        }
        let mut parents: Vec<PathBuf> = Vec::new();
        for repository in &have {
            if let Some(primary) = self.primary_path_of(*repository).await? {
                parents.push(primary);
            }
        }

        // Every requested repository must exist with a usable primary checkout; the check runs
        // before anything is queued so a bad one leaves the queue as it was.
        let mut wanted: Vec<(RepositoryId, PathBuf)> = Vec::new();
        for id in repository_ids {
            let repository = self
                .store
                .get_repository(id)
                .await
                .map_err(store_error)?
                .ok_or_else(|| ApiError::NotFound(format!("repository {id}")))?;
            let checkouts = self
                .store
                .list_checkouts(Some(id))
                .await
                .map_err(store_error)?;
            let primary = checkouts
                .into_iter()
                .find(|checkout| checkout.kind == CheckoutKind::Primary)
                .ok_or_else(|| {
                    ApiError::Invalid(format!(
                        "repository {} has no primary checkout to add",
                        repository.name
                    ))
                })?;
            if primary.missing_since.is_some() {
                return Err(ApiError::Invalid(format!(
                    "the folder of repository {} is missing",
                    repository.name
                ))
                .into());
            }
            wanted.push((id, PathBuf::from(primary.path)));
        }

        // A repository already in the thread or queued is a no-op, and so is a submodule of one
        // in the thread or in this request (decision 10): its parent's worktree holds it.
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let mut everyone = parents;
        everyone.extend(wanted.iter().map(|(_, path)| path.clone()));
        let mut seen = HashSet::new();
        for (id, path) in &wanted {
            if have.contains(id) || !seen.insert(*id) {
                continue;
            }
            if is_submodule_of_any(&git, path, &everyone, &cancel).await {
                continue;
            }
            self.store
                .add_chat_pending_repository(chat_id, *id, base.as_deref())
                .await
                .map_err(store_error)?;
        }
        self.store
            .get_chat(chat_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("chat {chat_id}")).into())
    }

    pub(crate) async fn primary_path_of(
        &self,
        repository: RepositoryId,
    ) -> RpcResult<Option<PathBuf>> {
        Ok(self
            .store
            .list_checkouts(Some(repository))
            .await
            .map_err(store_error)?
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)
            .map(|checkout| PathBuf::from(checkout.path)))
    }
}
