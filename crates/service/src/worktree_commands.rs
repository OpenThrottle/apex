//! `worktree.commands`, `worktree.approveCommand` and `worktree.revokeCommand` (OT plan a2a61f62,
//! decisions 14 and 15): a repository's own worktree commands and its `setup` and `teardown`
//! lists from `.openthrottle/worktree.json`, and the user's approval of each exact text.
//!
//! Approving and revoking are local clients only, and every one of the three is denied to agents
//! (`AGENT_DENIED`): shell text from a repository runs only after a person approved it here.
//! Approval re-reads the file and stores only a command whose hash is the one the client was
//! shown; what runs later is always re-read from disk and re-hashed against the stored hash
//! (`ot_git::custom_worktree::decide` and `decide_list`). A list's hash covers its commands,
//! not its timeout.

use std::path::PathBuf;

use ot_api::domain::{
    CheckoutKind, RepositoryId, WorktreeCommand, WorktreeCommandKind, WorktreeCommands,
};
use ot_api::{ApiError, RpcResult};
use ot_git::custom_worktree::{
    COMMAND_TIMEOUT, CommandKind, WorktreeConfig, command_hash, read_config,
};
use ot_git::loop_config::{FileList, list_hash};

use crate::Service;
use crate::rpc::store_error;

const KINDS: [WorktreeCommandKind; 4] = [
    WorktreeCommandKind::Create,
    WorktreeCommandKind::Remove,
    WorktreeCommandKind::WorktreeSetup,
    WorktreeCommandKind::WorktreeTeardown,
];

/// The text of `kind` as the file has it now, and the hash an approval of it holds. `None` when
/// the file has nothing to run for it.
fn text_and_hash(config: &WorktreeConfig, kind: WorktreeCommandKind) -> Option<(String, String)> {
    let command = |kind: CommandKind| {
        config
            .command(kind)
            .map(|text| (text.to_owned(), command_hash(text)))
    };
    let list = |list: &Result<Option<FileList>, String>| {
        let list = list.as_ref().ok()?.as_ref()?;
        Some((list.commands.join("\n"), list_hash(&list.commands)))
    };
    match kind {
        WorktreeCommandKind::Create => command(CommandKind::Create),
        WorktreeCommandKind::Remove => command(CommandKind::Remove),
        WorktreeCommandKind::WorktreeSetup => list(&config.setup),
        WorktreeCommandKind::WorktreeTeardown => list(&config.teardown),
    }
}

/// The minutes the list `kind` may run, as `decide_list` will have it. `None` for a single
/// command, or a list with nothing to run.
fn timeout_minutes(config: &WorktreeConfig, kind: WorktreeCommandKind) -> Option<u32> {
    let list = match kind {
        WorktreeCommandKind::Create | WorktreeCommandKind::Remove => return None,
        WorktreeCommandKind::WorktreeSetup => &config.setup,
        WorktreeCommandKind::WorktreeTeardown => &config.teardown,
    };
    let default = u32::try_from(COMMAND_TIMEOUT.as_secs() / 60).unwrap_or(u32::MAX);
    Some(
        list.as_ref()
            .ok()?
            .as_ref()?
            .timeout_minutes
            .unwrap_or(default),
    )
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
            setup: None,
            teardown: None,
            warnings: config.warnings.clone(),
        };
        for kind in KINDS {
            let Some((text, hash)) = text_and_hash(config, kind) else {
                continue;
            };
            let approved = self
                .store
                .worktree_command_approved_hash(repository, kind)
                .await
                .map_err(store_error)?
                .is_some_and(|stored| stored == hash);
            let command = WorktreeCommand {
                kind,
                command: text,
                hash,
                approved,
                timeout_minutes: timeout_minutes(config, kind),
            };
            match kind {
                WorktreeCommandKind::Create => commands.create = Some(command),
                WorktreeCommandKind::Remove => commands.remove = Some(command),
                WorktreeCommandKind::WorktreeSetup => commands.setup = Some(command),
                WorktreeCommandKind::WorktreeTeardown => commands.teardown = Some(command),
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
        let (current, _) = text_and_hash(&config, kind)
            .filter(|(_, current)| *current == hash)
            .ok_or_else(|| ApiError::Invalid("the command changed, review it again".to_owned()))?;
        self.store
            .approve_worktree_command(repository, kind, &hash, &current)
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

    fn write_lists(
        primary: &std::path::Path,
        setup: &[&str],
        teardown: &[&str],
        timeout: u32,
    ) -> anyhow::Result<()> {
        std::fs::write(
            primary.join(CONFIG_PATH),
            serde_json::json!({
                "setup": { "commands": setup, "timeoutMinutes": timeout },
                "teardown": { "commands": teardown },
            })
            .to_string(),
        )?;
        Ok(())
    }

    #[tokio::test]
    async fn each_list_is_approved_and_revoked_by_the_hash_of_its_commands() -> anyhow::Result<()> {
        let (_dir, service, repository, primary) = service_with_repository().await?;
        write_lists(&primary, &["one", "two"], &["stop"], 5)?;
        let shown = service.worktree_commands_impl(repository).await?;
        let setup = shown.setup.context("setup")?;
        let teardown = shown.teardown.context("teardown")?;
        assert!(!setup.approved && !teardown.approved);
        assert_eq!(setup.command, "one\ntwo");
        assert_eq!(setup.hash, list_hash(&["one".to_owned(), "two".to_owned()]));
        // The file's timeout, or the default for a block without one.
        assert_eq!(setup.timeout_minutes, Some(5));
        assert_eq!(teardown.timeout_minutes, Some(10));

        // A hash the file no longer has is refused.
        let stale = service
            .worktree_approve_command_impl(
                repository,
                WorktreeCommandKind::WorktreeSetup,
                teardown.hash.clone(),
            )
            .await;
        assert!(stale.is_err());

        service
            .worktree_approve_command_impl(
                repository,
                WorktreeCommandKind::WorktreeSetup,
                setup.hash,
            )
            .await?;
        let both = service
            .worktree_approve_command_impl(
                repository,
                WorktreeCommandKind::WorktreeTeardown,
                teardown.hash,
            )
            .await?;
        assert!(both.setup.context("setup")?.approved);
        assert!(both.teardown.context("teardown")?.approved);
        assert_eq!(
            service
                .store
                .worktree_command_approvals(repository)
                .await?
                .len(),
            2
        );

        // The timeout is not part of what was approved.
        write_lists(&primary, &["one", "two"], &["stop"], 30)?;
        let longer = service.worktree_commands_impl(repository).await?;
        assert!(longer.setup.context("setup")?.approved);

        // A changed list loses its approval; the other keeps its own.
        write_lists(&primary, &["one", "three"], &["stop"], 30)?;
        let changed = service.worktree_commands_impl(repository).await?;
        assert!(!changed.setup.context("setup")?.approved);
        assert!(changed.teardown.context("teardown")?.approved);

        let revoked = service
            .worktree_revoke_command_impl(repository, WorktreeCommandKind::WorktreeTeardown)
            .await?;
        assert!(!revoked.teardown.context("teardown")?.approved);
        Ok(())
    }

    #[tokio::test]
    async fn only_a_local_client_may_approve_or_revoke() -> anyhow::Result<()> {
        let (_dir, service, repository, primary) = service_with_repository().await?;
        std::fs::write(
            primary.join(CONFIG_PATH),
            serde_json::json!({
                "create": "make-one",
                "remove": "drop-one",
                "setup": { "commands": ["set-up"] },
                "teardown": { "commands": ["tear-down"] },
            })
            .to_string(),
        )?;
        let config = service.read_worktree_config(repository).await?;
        for caller in [Caller::LEGACY_AGENT, Caller::Anonymous] {
            let other = service.as_caller(caller);
            for kind in KINDS {
                let (_, hash) = text_and_hash(&config, kind).context("in the file")?;
                assert!(
                    other
                        .worktree_approve_command_impl(repository, kind, hash)
                        .await
                        .is_err()
                );
                assert!(
                    other
                        .worktree_revoke_command_impl(repository, kind)
                        .await
                        .is_err()
                );
            }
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
