//! Shared actions (plan 01a2bf50): the ones a repository lists in its `.openthrottle/project.json`,
//! served beside the user's own.
//!
//! They are live: the file is read from the primary checkout on every list and every run, and
//! nothing is copied or watched. An own action with the same name replaces a shared one.
//!
//! A shared action is repository text that ends up as a shell command, so it runs only as the user
//! approved it. Approving re-reads the file and stores the action only when its hash is the one the
//! client was shown; [`Service::runnable_action`] hashes the very text it is about to run. The
//! methods that decide anything are for local clients only and denied to agents (`AGENT_DENIED`).

use std::path::PathBuf;
use std::sync::Arc;

use ot_api::domain::{
    ActionShortcut, Checkout, CheckoutKind, ProjectAction, ProjectActionId, ProjectConfig,
    RepositoryId, RepositoryThreadMode, SharedActionApproval, SharedActionInfo, ThreadModeDefaults,
    UnixMillis,
};
use ot_api::{ApiError, Conflict, RpcResult};
use ot_git::project_config::{action_hash, read_project_config};
use ot_store::SharedActionState;

use crate::Service;
use crate::rpc::store_error;

/// The user's `own` actions, then the file's that none of them replaces, with what the user decided
/// about each.
fn merge(
    repository: RepositoryId,
    own: Vec<ProjectAction>,
    config: ProjectConfig,
    states: &[SharedActionState],
) -> Vec<ProjectAction> {
    let first = own.last().map_or(0, |action| action.sort_order + 1);
    let shared: Vec<ProjectAction> = config
        .actions
        .into_iter()
        .filter(|shared| {
            !own.iter()
                .any(|own| own.name.eq_ignore_ascii_case(&shared.name))
        })
        .zip(first..)
        .map(|(action, sort_order)| {
            let state = states
                .iter()
                .find(|state| state.name.eq_ignore_ascii_case(&action.name));
            let hash = action_hash(&action);
            let approval = match state.and_then(|state| state.approved_hash.as_ref()) {
                None => SharedActionApproval::Unapproved,
                Some(approved) if *approved == hash => SharedActionApproval::Approved,
                Some(_) => SharedActionApproval::Changed,
            };
            ProjectAction {
                id: ProjectActionId::shared(repository, &action.name),
                repository_id: repository,
                name: action.name,
                command: action.command,
                shortcut: state.and_then(|state| state.shortcut.clone()),
                run_on_settle: action.run_on_settle,
                stop_on_settle: action.stop_on_settle,
                preview_url: action.preview_url,
                open_preview: action.open_preview,
                shared: Some(SharedActionInfo {
                    hash,
                    approval,
                    hidden: state.is_some_and(|state| state.hidden),
                }),
                sort_order,
                created_at: UnixMillis(0),
                updated_at: UnixMillis(0),
            }
        })
        .collect();
    own.into_iter().chain(shared).collect()
}

fn not_in_file(name: &str) -> ApiError {
    ApiError::NotFound(format!("shared action {name:?}"))
}

impl Service {
    /// Where the repository's primary checkout is, if it has one.
    pub(crate) async fn primary_folder(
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

    /// The repository's `project.json` as it reads now; empty for a repository that is unknown or
    /// has no primary checkout.
    pub(crate) async fn read_project_config(
        &self,
        repository: RepositoryId,
    ) -> RpcResult<ProjectConfig> {
        let Some(primary) = self.primary_folder(repository).await? else {
            return Ok(ProjectConfig::default());
        };
        tokio::task::spawn_blocking(move || read_project_config(&primary))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()).into())
    }

    /// The stored default thread modes, and the one each repository's `project.json` gives now.
    pub(crate) async fn thread_mode_defaults_impl(&self) -> RpcResult<ThreadModeDefaults> {
        let mut defaults = self
            .store
            .thread_mode_defaults()
            .await
            .map_err(store_error)?;
        let primaries: Vec<(RepositoryId, PathBuf)> = self
            .store
            .list_checkouts(None)
            .await
            .map_err(store_error)?
            .into_iter()
            .filter(|checkout| checkout.kind == CheckoutKind::Primary)
            .map(|checkout| (checkout.repository_id, PathBuf::from(checkout.path)))
            .collect();
        defaults.files = tokio::task::spawn_blocking(move || {
            primaries
                .into_iter()
                .filter_map(|(repository_id, primary)| {
                    let mode = read_project_config(&primary).default_thread_mode?;
                    Some(RepositoryThreadMode {
                        repository_id,
                        mode,
                        from_project: false,
                    })
                })
                .collect()
        })
        .await
        .map_err(|err| ApiError::Internal(err.to_string()))?;
        Ok(defaults)
    }

    /// The names of the actions in the file now, for a store write that may take a shortcut.
    pub(crate) async fn shared_action_names(
        &self,
        repository: RepositoryId,
    ) -> RpcResult<Vec<String>> {
        let config = self.read_project_config(repository).await?;
        Ok(config
            .actions
            .into_iter()
            .map(|action| action.name)
            .collect())
    }

    /// The user's own actions of the repository, then its shared ones. Writes nothing.
    pub(crate) async fn merged_actions(
        &self,
        repository: RepositoryId,
    ) -> RpcResult<Vec<ProjectAction>> {
        let config = self.read_project_config(repository).await?;
        let own = self
            .store
            .list_project_actions(repository)
            .await
            .map_err(store_error)?;
        let states = if config.actions.is_empty() {
            Vec::new()
        } else {
            self.store
                .shared_action_states(repository)
                .await
                .map_err(store_error)?
        };
        Ok(merge(repository, own, config, &states))
    }

    /// A shared action by its id alone, which does not say whose it is: every repository is asked.
    pub(crate) async fn find_shared_action(&self, id: ProjectActionId) -> RpcResult<ProjectAction> {
        for repository in self
            .store
            .list_repositories(true)
            .await
            .map_err(store_error)?
        {
            let found = self
                .merged_actions(repository.id)
                .await?
                .into_iter()
                .find(|action| action.id == id);
            if let Some(action) = found {
                return Ok(action);
            }
        }
        Err(ApiError::NotFound("project action".to_owned()).into())
    }

    /// The action `id`, to run in `checkout` now: one of the user's own, or a shared one of the
    /// checkout's repository that is approved exactly as the file has it at this moment. What it
    /// returns is what was checked, so the caller runs that and does not read it again.
    pub(crate) async fn runnable_action(
        &self,
        id: ProjectActionId,
        checkout: &Checkout,
    ) -> RpcResult<ProjectAction> {
        if !id.is_shared() {
            let action = self
                .store
                .get_project_action(id)
                .await
                .map_err(store_error)?;
            if checkout.repository_id != action.repository_id {
                return Err(ApiError::Invalid(
                    "the checkout belongs to another repository than the action".to_owned(),
                )
                .into());
            }
            return Ok(action);
        }
        let action = self
            .merged_actions(checkout.repository_id)
            .await?
            .into_iter()
            .find(|action| action.id == id)
            .ok_or_else(|| {
                ApiError::NotFound("shared action in the repository's project.json".to_owned())
            })?;
        match action.shared.as_ref().map(|shared| shared.approval) {
            Some(SharedActionApproval::Approved) => Ok(action),
            approval => Err(ApiError::Conflict(Conflict::SharedActionNotApproved {
                name: action.name,
                changed: approval == Some(SharedActionApproval::Changed),
            })
            .into()),
        }
    }

    pub(crate) async fn project_config_get_impl(
        &self,
        repository: RepositoryId,
    ) -> RpcResult<ProjectConfig> {
        if self
            .store
            .get_repository(repository)
            .await
            .map_err(store_error)?
            .is_none()
        {
            return Err(ApiError::NotFound("repository".to_owned()).into());
        }
        // Only here is the icon looked at: this is what the repository's page shows as wrong.
        let Some(primary) = self.primary_folder(repository).await? else {
            return Ok(ProjectConfig::default());
        };
        let icons = Arc::clone(&self.project_icons);
        tokio::task::spawn_blocking(move || {
            let mut config = read_project_config(&primary);
            icons.check(&primary, &mut config);
            config
        })
        .await
        .map_err(|err| ApiError::Internal(err.to_string()).into())
    }

    pub(crate) async fn actions_approve_shared_impl(
        &self,
        repository: RepositoryId,
        name: String,
        hash: String,
    ) -> RpcResult<Vec<ProjectAction>> {
        self.local_only("approve a shared action")?;
        let action = self
            .read_project_config(repository)
            .await?
            .actions
            .into_iter()
            .find(|action| action.name.eq_ignore_ascii_case(name.trim()))
            .ok_or_else(|| not_in_file(&name))?;
        if action_hash(&action) != hash {
            return Err(ApiError::Invalid("the action changed, review it again".to_owned()).into());
        }
        let text =
            serde_json::to_string(&action).map_err(|err| ApiError::Internal(err.to_string()))?;
        self.store
            .approve_shared_action(repository, &action.name, &hash, &text)
            .await
            .map_err(store_error)?;
        self.merged_actions(repository).await
    }

    pub(crate) async fn actions_revoke_shared_impl(
        &self,
        repository: RepositoryId,
        name: String,
    ) -> RpcResult<Vec<ProjectAction>> {
        self.local_only("revoke a shared action")?;
        // Also for one that left the file: its approval would count again if it came back.
        self.store
            .revoke_shared_action(repository, name.trim())
            .await
            .map_err(store_error)?;
        self.merged_actions(repository).await
    }

    pub(crate) async fn actions_set_shared_hidden_impl(
        &self,
        repository: RepositoryId,
        name: String,
        hidden: bool,
    ) -> RpcResult<Vec<ProjectAction>> {
        self.local_only("hide or show a shared action")?;
        let (name, _) = self.visible_shared(repository, &name).await?;
        self.store
            .set_shared_action_hidden(repository, &name, hidden)
            .await
            .map_err(store_error)?;
        self.merged_actions(repository).await
    }

    pub(crate) async fn actions_set_shared_shortcut_impl(
        &self,
        repository: RepositoryId,
        name: String,
        shortcut: Option<ActionShortcut>,
    ) -> RpcResult<Vec<ProjectAction>> {
        self.local_only("set a shared action's shortcut")?;
        let (name, visible) = self.visible_shared(repository, &name).await?;
        self.store
            .set_shared_action_shortcut(repository, &name, shortcut.as_ref(), &visible)
            .await
            .map_err(store_error)?;
        self.merged_actions(repository).await
    }

    /// The shared action called `name`, ignoring case, as the file spells it, and the names of all
    /// the repository's shared actions that no own one replaces. `NOT_FOUND` when it is not among
    /// them.
    async fn visible_shared(
        &self,
        repository: RepositoryId,
        name: &str,
    ) -> RpcResult<(String, Vec<String>)> {
        let visible: Vec<String> = self
            .merged_actions(repository)
            .await?
            .into_iter()
            .filter(|action| action.shared.is_some())
            .map(|action| action.name)
            .collect();
        let found = visible
            .iter()
            .find(|other| other.eq_ignore_ascii_case(name.trim()))
            .cloned()
            .ok_or_else(|| not_in_file(name))?;
        Ok((found, visible))
    }
}

/// Refuses a call that edits the action `id` when it is a shared one, which only the file changes.
pub(crate) fn refuse_shared(id: ProjectActionId) -> RpcResult<()> {
    if id.is_shared() {
        return Err(ApiError::Conflict(Conflict::ActionIsShared).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use ot_api::codes;

    use super::*;
    use crate::{Caller, Config};

    /// The second lock, behind the method lists: the caller itself is refused.
    #[tokio::test]
    async fn only_a_local_client_decides_about_a_shared_action() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let repository = RepositoryId::new_v7();
        let device = Caller::Device(ot_api::domain::DeviceId::new_v7());
        for caller in [Caller::LEGACY_AGENT, Caller::Anonymous, device] {
            let other = service.as_caller(caller);
            let dev = || "Dev".to_owned();
            for refused in [
                other
                    .actions_approve_shared_impl(repository, dev(), String::new())
                    .await,
                other.actions_revoke_shared_impl(repository, dev()).await,
                other
                    .actions_set_shared_hidden_impl(repository, dev(), true)
                    .await,
                other
                    .actions_set_shared_shortcut_impl(repository, dev(), None)
                    .await,
            ] {
                assert_eq!(refused.err().map(|err| err.code()), Some(codes::FORBIDDEN));
            }
        }
        Ok(())
    }
}
