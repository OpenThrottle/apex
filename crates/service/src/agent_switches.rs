//! Refusing work on an agent that is switched off where it would run (`agents.enabled`, OT plan
//! 01a2bf4f, decision 9), as it is asked for, so the user hears it at once. The chat and loop
//! runners check again when a turn starts, for one that waited.

use jsonrpsee::core::RpcResult;
use ot_api::ApiError;
use ot_api::domain::{Automation, AutomationDraft, CheckoutId, RepositoryId, Workspace};
use ot_store::StoreError;

use crate::Service;
use crate::rpc::store_error;

impl Service {
    /// Why the driver named `driver` may not run in `repositories` (none: work outside any).
    pub(crate) async fn agent_refusal(
        &self,
        driver: &str,
        repositories: &[RepositoryId],
    ) -> Result<Option<String>, StoreError> {
        let off = self.store.agent_off(driver, repositories).await?;
        Ok(off.map(|off| off.refusal(&self.drivers.name_of(driver))))
    }

    /// [`Self::agent_refusal`] as the error a call answers with.
    pub(crate) async fn refuse_agent_off(
        &self,
        driver: &str,
        repositories: &[RepositoryId],
    ) -> RpcResult<()> {
        match self
            .agent_refusal(driver, repositories)
            .await
            .map_err(store_error)?
        {
            Some(why) => Err(ApiError::Invalid(why).into()),
            None => Ok(()),
        }
    }

    /// The repositories of `targets`. An unknown checkout is left out.
    pub(crate) async fn repositories_of(
        &self,
        targets: &[CheckoutId],
    ) -> RpcResult<Vec<RepositoryId>> {
        let mut repositories = Vec::with_capacity(targets.len());
        for target in targets {
            let checkout = self.store.get_checkout(*target).await;
            if let Some(checkout) = checkout.map_err(store_error)? {
                repositories.push(checkout.repository_id);
            }
        }
        Ok(repositories)
    }

    /// Why a run of `automation` may not start now for its agent being switched off. One that runs a
    /// command has no agent.
    pub(crate) async fn automation_agent_refusal(
        &self,
        automation: &Automation,
    ) -> Result<Option<String>, StoreError> {
        let draft = &automation.draft;
        if draft.command().is_some() {
            return Ok(None);
        }
        self.agent_refusal(&draft.driver, &automation_repositories(draft))
            .await
    }
}

/// Every repository a run of the automation works in.
pub(crate) fn automation_repositories(draft: &AutomationDraft) -> Vec<RepositoryId> {
    let mut repositories = vec![draft.workspace.repository_id()];
    if let Workspace::NewWorktree {
        additional_repositories,
        ..
    } = &draft.workspace
    {
        repositories.extend(
            additional_repositories
                .iter()
                .map(|more| more.repository_id),
        );
    }
    repositories
}
