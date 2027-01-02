//! `automation.state.*`: what an automation's scripts keep from one run to the next (`ot state`, plan
//! 01a2cfe3, B4 to B6). Local clients write it and a paired device may read it; an agent does neither.

use jsonrpsee::core::RpcResult;
use ot_api::domain::AutomationId;
use ot_api::{ApiError, AutomationStateEntry, AutomationStateOf, SavedValue};

use crate::rpc::store_error;
use crate::{Caller, Service};

impl Service {
    /// The automation meant. A run has to be running here, as for a step, so that what a stopped
    /// script left behind changes nothing.
    async fn state_owner(&self, of: AutomationStateOf) -> RpcResult<AutomationId> {
        match of {
            AutomationStateOf::Automation { id } => Ok(id),
            AutomationStateOf::Run { run_id } => {
                self.commands.running(run_id).map_err(ApiError::Invalid)?;
                let run = self.store.get_automation_run(run_id).await;
                let run = run.map_err(store_error)?;
                let run = run.ok_or_else(|| ApiError::NotFound("automation run".to_owned()))?;
                Ok(run.automation_id)
            }
        }
    }

    /// An agent's connection does not have these methods; this is the second lock.
    fn may_read_state(&self) -> RpcResult<()> {
        match self.caller {
            Caller::Local | Caller::Device(_) => Ok(()),
            Caller::Agent { .. } | Caller::Anonymous => Err(ApiError::Forbidden(
                "an agent may not read an automation's saved state".to_owned(),
            )
            .into()),
        }
    }

    pub(crate) async fn state_get(
        &self,
        of: AutomationStateOf,
        key: &str,
    ) -> RpcResult<Option<SavedValue>> {
        self.may_read_state()?;
        let id = self.state_owner(of).await?;
        let value = self.store.get_automation_state(id, key).await;
        value.map_err(store_error)
    }

    pub(crate) async fn state_list(
        &self,
        of: AutomationStateOf,
    ) -> RpcResult<Vec<AutomationStateEntry>> {
        self.may_read_state()?;
        let id = self.state_owner(of).await?;
        let entries = self.store.list_automation_state(id).await;
        entries.map_err(store_error)
    }

    pub(crate) async fn state_set(
        &self,
        of: AutomationStateOf,
        key: &str,
        value: &SavedValue,
    ) -> RpcResult<()> {
        self.local_only("save an automation's state")?;
        let id = self.state_owner(of).await?;
        let now = self.now();
        let saved = self.store.set_automation_state(id, key, value, now).await;
        saved.map_err(store_error)
    }

    pub(crate) async fn state_delete(&self, of: AutomationStateOf, key: &str) -> RpcResult<()> {
        self.local_only("delete an automation's state")?;
        let id = self.state_owner(of).await?;
        let deleted = self.store.delete_automation_state(id, key, self.now());
        deleted.await.map_err(store_error)
    }

    pub(crate) async fn state_clear(&self, id: AutomationId) -> RpcResult<()> {
        self.local_only("clear an automation's state")?;
        let cleared = self.store.clear_automation_state(id, self.now()).await;
        cleared.map_err(store_error)
    }
}
