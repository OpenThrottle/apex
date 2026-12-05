//! `worktree.commands`, `worktree.approveCommand` and `worktree.revokeCommand` (OT plan a2a61f62,
//! decisions 14 and 15): a repository's own worktree commands from `.openthrottle/worktree.json`,
//! and the user's approval of each exact text.
//!
//! Approving and revoking are local clients only, and every one of the three is denied to agents
//! (`AGENT_DENIED`): shell text from a repository runs only after a person approved it here.
//! Approval re-reads the file and stores only a command whose hash is the one the client was
//! shown; what runs later is always re-read from disk and re-hashed against the stored hash
//! (`ot_git::custom_worktree::decide`).

use std::path::PathBuf;

use ot_api::domain::{
    CheckoutKind, RepositoryId, WorktreeCommand, WorktreeCommandKind, WorktreeCommands,
};
use ot_api::{ApiError, RpcResult};
use ot_git::custom_worktree::{CommandKind, WorktreeConfig, command_hash, read_config};

use crate::Service;
use crate::rpc::store_error;

fn kind_of(kind: WorktreeCommandKind) -> CommandKind {
    match kind {
        WorktreeCommandKind::Create => CommandKind::Create,
        WorktreeCommandKind::Remove => CommandKind::Remove,
    }
}

impl Service {
    /// The repository's primary checkout, if it has one registered.
    async fn worktree_command_primary(&self, repository: RepositoryId) -> RpcResult<PathBuf> {
        if self
            .store
            .get_repository(repository)
            .await
            .map_err(store_error)?
            .is_none()
        {
            return Err(ApiError::NotFound("repository".to_owned()).into());
        }
        self.store
            .list_checkouts(Some(repository))
            .await
            .map_err(store_error)?
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)
            .map(|checkout| PathBuf::from(checkout.path))
            .ok_or_else(|| {
                ApiError::Invalid("the repository has no primary checkout".to_owned()).into()
            })
    }

    /// The file as it reads now, with each command's approval state.
    async fn worktree_commands_state(
        &self,
        repository: RepositoryId,
        config: &WorktreeConfig,
    ) -> RpcResult<WorktreeCommands> {
        let mut commands = WorktreeCommands {
            repository_id: repository,
            create: None,
            remove: None,
            warnings: config.warnings.clone(),
        };
        for kind in [WorktreeCommandKind::Create, WorktreeCommandKind::Remove] {
            let Some(text) = config.command(kind_of(kind)) else {
                continue;
            };
            let hash = command_hash(text);
            let approved = self
                .store
                .worktree_command_approved_hash(repository, kind)
                .await
                .map_err(store_error)?
                .is_some_and(|stored| stored == hash);
            let command = WorktreeCommand {
                kind,
                command: text.to_owned(),
                hash,
                approved,
            };
            match kind {
                WorktreeCommandKind::Create => commands.create = Some(command),
                WorktreeCommandKind::Remove => commands.remove = Some(command),
            }
        }
        Ok(commands)
    }

    async fn read_worktree_config(&self, repository: RepositoryId) -> RpcResult<WorktreeConfig> {
        let primary = self.worktree_command_primary(repository).await?;
        tokio::task::spawn_blocking(move || read_config(&primary))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()).into())
    }

    pub(crate) async fn worktree_commands_impl(
        &self,
        repository: RepositoryId,
    ) -> RpcResult<WorktreeCommands> {
        let config = self.read_worktree_config(repository).await?;
        self.worktree_commands_state(repository, &config).await
    }

    pub(crate) async fn worktree_approve_command_impl(
        &self,
        repository: RepositoryId,
        kind: WorktreeCommandKind,
        hash: String,
    ) -> RpcResult<WorktreeCommands> {
        self.local_only("approve a worktree command")?;
        let config = self.read_worktree_config(repository).await?;
        let current = config
            .command(kind_of(kind))
            .filter(|text| command_hash(text) == hash)
            .ok_or_else(|| ApiError::Invalid("the command changed, review it again".to_owned()))?;
        self.store
            .approve_worktree_command(repository, kind, &hash, current)
            .await
            .map_err(store_error)?;
        self.worktree_commands_state(repository, &config).await
    }

    pub(crate) async fn worktree_revoke_command_impl(
        &self,
        repository: RepositoryId,
        kind: WorktreeCommandKind,
    ) -> RpcResult<WorktreeCommands> {
        self.local_only("revoke a worktree command")?;
        let config = self.read_worktree_config(repository).await?;
        self.store
            .revoke_worktree_command(repository, kind)
            .await
            .map_err(store_error)?;
        self.worktree_commands_state(repository, &config).await
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;
    use ot_api::domain::{NewCheckout, NewRepository};
    use ot_git::custom_worktree::{CONFIG_PATH, command_hash};

    use super::*;
    use crate::{Caller, Config, Service};

    async fn service_with_repository()
    -> anyhow::Result<(tempfile::TempDir, Service, RepositoryId, PathBuf)> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let primary = dir.path().join("repo");
        std::fs::create_dir_all(primary.join(".openthrottle"))?;
        let repository = service
            .store
            .register_repository(NewRepository {
                id: None,
                name: "repo".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
            })
            .await?;
        service
            .store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: primary.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok((dir, service, repository.id, primary))
    }

    fn write(primary: &std::path::Path, create: &str) -> anyhow::Result<()> {
        std::fs::write(
            primary.join(CONFIG_PATH),
            serde_json::json!({ "create": create }).to_string(),
        )?;
        Ok(())
    }

    #[tokio::test]
    async fn approval_needs_the_hash_of_the_command_now_in_the_file() -> anyhow::Result<()> {
        let (_dir, service, repository, primary) = service_with_repository().await?;
        write(&primary, "make-one")?;
        let shown = service.worktree_commands_impl(repository).await?;
        let create = shown.create.clone().context("create")?;
        assert!(!create.approved && shown.remove.is_none());
        assert_eq!(create.hash, command_hash("make-one"));

        // The file changes after the client looked: the shown hash is stale.
        write(&primary, "make-two")?;
        let stale = service
            .worktree_approve_command_impl(repository, WorktreeCommandKind::Create, create.hash)
            .await;
        assert!(stale.is_err());
        assert!(
            service
                .store
                .worktree_command_approved_hash(repository, WorktreeCommandKind::Create)
                .await?
                .is_none()
        );

        let fresh = service.worktree_commands_impl(repository).await?;
        let hash = fresh.create.context("create")?.hash;
        let approved = service
            .worktree_approve_command_impl(repository, WorktreeCommandKind::Create, hash)
            .await?;
        assert!(approved.create.context("create")?.approved);

        // A changed file is not approved, and approving the new text replaces the old approval.
        write(&primary, "make-three")?;
        let now = service.worktree_commands_impl(repository).await?;
        let third = now.create.context("create")?;
        assert!(!third.approved);
        service
            .worktree_approve_command_impl(repository, WorktreeCommandKind::Create, third.hash)
            .await?;
        let rows = service.store.worktree_command_approvals(repository).await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].command, "make-three");

        let revoked = service
            .worktree_revoke_command_impl(repository, WorktreeCommandKind::Create)
            .await?;
        assert!(!revoked.create.context("create")?.approved);
        assert!(
            service
                .store
                .worktree_command_approvals(repository)
                .await?
                .is_empty()
        );
        Ok(())
    }

    #[tokio::test]
    async fn only_a_local_client_may_approve_or_revoke() -> anyhow::Result<()> {
        let (_dir, service, repository, primary) = service_with_repository().await?;
        write(&primary, "make-one")?;
        let hash = command_hash("make-one");
        for caller in [Caller::LEGACY_AGENT, Caller::Anonymous] {
            let other = service.as_caller(caller);
            assert!(
                other
                    .worktree_approve_command_impl(
                        repository,
                        WorktreeCommandKind::Create,
                        hash.clone()
                    )
                    .await
                    .is_err()
            );
            assert!(
                other
                    .worktree_revoke_command_impl(repository, WorktreeCommandKind::Create)
                    .await
                    .is_err()
            );
        }
        assert!(
            service
                .store
                .worktree_command_approvals(repository)
                .await?
                .is_empty()
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_agent_is_not_given_the_worktree_command_methods() -> anyhow::Result<()> {
        let (_dir, service, _, _) = service_with_repository().await?;
        let agent = service.methods_for(Caller::LEGACY_AGENT)?;
        let names: Vec<&str> = agent.method_names().collect();
        for denied in [
            "worktree.commands",
            "worktree.approveCommand",
            "worktree.revokeCommand",
        ] {
            assert!(!names.contains(&denied), "{denied}");
        }
        Ok(())
    }
}
