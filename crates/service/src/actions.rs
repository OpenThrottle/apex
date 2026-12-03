//! Project actions and their terminals (plan 69db36ec): CRUD over the store, and `actions.run`,
//! `terminals.*` over one [`TerminalRegistry`] per daemon.
//!
//! A terminal's registry key is `"{action_id}:{checkout_id}"`, so an action runs once at a time in
//! a checkout. Starts, exits and dismissals go out on `terminals.subscribe`; changes to the saved
//! actions are durable `projectActionsChanged` events recorded by the store.

use std::collections::BTreeMap;
use std::path::Path;

use jsonrpsee::PendingSubscriptionSink;
use jsonrpsee::core::SubscriptionResult;
use ot_api::domain::{Checkout, CheckoutId, ProjectAction, ProjectActionId};
use ot_api::{
    ApiError, Base64Bytes, RpcResult, TerminalEvent, TerminalExit, TerminalId, TerminalOutput,
    TerminalStatus, TerminalSummary,
};
use ot_terminal::{
    ExitStatus, Terminal, TerminalError, TerminalInfo, TerminalRegistry, TerminalSpec,
    TerminalState,
};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;

use crate::Service;
use crate::rpc::store_error;

/// Terminal events a slow subscriber may miss before it lags.
const EVENT_CAPACITY: usize = 64;

/// The daemon's terminals and the events about them.
#[derive(Clone, Debug)]
pub(crate) struct Terminals {
    registry: TerminalRegistry,
    events: broadcast::Sender<TerminalEvent>,
}

impl Default for Terminals {
    fn default() -> Self {
        Self {
            registry: TerminalRegistry::default(),
            events: broadcast::channel(EVENT_CAPACITY).0,
        }
    }
}

fn key_of(action: ProjectActionId, checkout: CheckoutId) -> String {
    format!("{action}:{checkout}")
}

fn exit_of(status: ExitStatus) -> TerminalExit {
    match status {
        ExitStatus::Code(code) => TerminalExit::Code(code),
        ExitStatus::Signal(name) => TerminalExit::Signal(name),
    }
}

fn status_of(state: TerminalState) -> TerminalStatus {
    match state {
        TerminalState::Running => TerminalStatus::Running,
        TerminalState::Exited(status) => TerminalStatus::Exited {
            exit: exit_of(status),
        },
    }
}

fn summary_of(info: &TerminalInfo) -> TerminalSummary {
    let (action, checkout) = info.key.split_once(':').unzip();
    TerminalSummary {
        id: TerminalId(info.id.to_string()),
        action_id: action.and_then(|id| id.parse().ok()),
        checkout_id: checkout.and_then(|id| id.parse().ok()),
        command: info.command.clone(),
        cwd: info.cwd.to_string_lossy().into_owned(),
        started_at: info
            .started_at
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|since| i64::try_from(since.as_millis()).ok())
            .map_or_else(ot_api::domain::UnixMillis::now, ot_api::domain::UnixMillis),
        status: status_of(info.state.clone()),
    }
}

fn summarize(terminal: &Terminal) -> TerminalSummary {
    summary_of(&TerminalInfo::from(terminal))
}

fn terminal_error(err: TerminalError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        TerminalError::NotFound(id) => ApiError::NotFound(format!("terminal {id}")),
        TerminalError::Exited => ApiError::Invalid("the terminal has exited".to_owned()),
        other => {
            tracing::error!(err = %other, "terminal call failed");
            ApiError::Internal(other.to_string())
        }
    }
    .into()
}

/// The environment a terminal starts with: the daemon's, with the PATH it resolved from the login
/// shell, and a `TERM` the terminal emulators understand.
fn terminal_env() -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = ot_agents::search_path::host_env()
        .into_iter()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    env.entry("TERM".to_owned())
        .or_insert_with(|| "xterm-256color".to_owned());
    env
}

impl Service {
    fn terminal(&self, id: &TerminalId) -> RpcResult<Terminal> {
        self.terminals
            .registry
            .get(&ot_terminal::TerminalId::from(id.0.clone()))
            .ok_or_else(|| ApiError::NotFound(format!("terminal {id}")).into())
    }

    fn emit_terminal_event(&self, event: TerminalEvent) {
        // No subscribers is not an error.
        let _ = self.terminals.events.send(event);
    }

    pub(crate) async fn actions_list_impl(
        &self,
        repository_id: ot_api::domain::RepositoryId,
    ) -> RpcResult<Vec<ProjectAction>> {
        self.store
            .list_project_actions(repository_id)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn actions_get_impl(&self, id: ProjectActionId) -> RpcResult<ProjectAction> {
        self.store.get_project_action(id).await.map_err(store_error)
    }

    pub(crate) async fn actions_create_impl(
        &self,
        action: ot_api::domain::NewProjectAction,
    ) -> RpcResult<ProjectAction> {
        self.local_only("create an action")?;
        self.store
            .create_project_action(action)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn actions_update_impl(
        &self,
        id: ProjectActionId,
        patch: ot_api::domain::ProjectActionPatch,
    ) -> RpcResult<ProjectAction> {
        self.local_only("change an action")?;
        self.store
            .update_project_action(id, patch)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn actions_delete_impl(&self, id: ProjectActionId) -> RpcResult<()> {
        self.local_only("delete an action")?;
        self.store
            .delete_project_action(id)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn actions_reorder_impl(
        &self,
        repository_id: ot_api::domain::RepositoryId,
        ids: Vec<ProjectActionId>,
    ) -> RpcResult<Vec<ProjectAction>> {
        self.local_only("reorder actions")?;
        self.store
            .reorder_project_actions(repository_id, &ids)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn actions_run_impl(
        &self,
        action_id: ProjectActionId,
        checkout_id: CheckoutId,
    ) -> RpcResult<TerminalSummary> {
        self.local_only("run an action")?;
        self.run_action(action_id, checkout_id).await
    }

    /// Starts the action in the checkout, or returns the terminal already running it.
    async fn run_action(
        &self,
        action_id: ProjectActionId,
        checkout_id: CheckoutId,
    ) -> RpcResult<TerminalSummary> {
        let action = self
            .store
            .get_project_action(action_id)
            .await
            .map_err(store_error)?;
        let checkout = self
            .store
            .get_checkout(checkout_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("checkout".to_owned()))?;
        if checkout.repository_id != action.repository_id {
            return Err(ApiError::Invalid(
                "the checkout belongs to another repository than the action".to_owned(),
            )
            .into());
        }
        self.start_terminal(&action, &checkout)
    }

    fn start_terminal(
        &self,
        action: &ProjectAction,
        checkout: &Checkout,
    ) -> RpcResult<TerminalSummary> {
        let key = key_of(action.id, checkout.id);
        let registry = &self.terminals.registry;
        if let Some(running) = registry.find_running(&key) {
            return Ok(summarize(&running));
        }
        if !Path::new(&checkout.path).is_dir() {
            return Err(ApiError::Invalid(format!(
                "the checkout's folder {} is gone",
                checkout.path
            ))
            .into());
        }
        // A finished terminal of this key is replaced by the start.
        let replaced = registry
            .list()
            .into_iter()
            .find(|info| info.key == key)
            .map(|info| info.id);
        let mut spec = TerminalSpec::new(&action.command, &checkout.path);
        spec.env = terminal_env();
        let terminal = match registry.start(&key, spec) {
            Ok(terminal) => terminal,
            // Another call started it between the check and now.
            Err(TerminalError::AlreadyRunning(id)) => {
                return registry
                    .get(&id)
                    .map(|running| summarize(&running))
                    .ok_or_else(|| ApiError::NotFound(format!("terminal {id}")).into());
            }
            Err(other) => return Err(terminal_error(other)),
        };
        if let Some(old) = replaced {
            self.emit_terminal_event(TerminalEvent::Dismissed {
                id: TerminalId(old.to_string()),
            });
        }
        let summary = summarize(&terminal);
        self.emit_terminal_event(TerminalEvent::Started {
            terminal: summary.clone(),
        });
        let events = self.terminals.events.clone();
        let id = summary.id.clone();
        tokio::spawn(async move {
            let exit = exit_of(terminal.wait_exit().await);
            let _ = events.send(TerminalEvent::Exited { id, exit });
        });
        Ok(summary)
    }

    pub(crate) fn terminals_list_impl(&self) -> Vec<TerminalSummary> {
        self.terminals
            .registry
            .list()
            .iter()
            .map(summary_of)
            .collect()
    }

    pub(crate) async fn terminals_restart_impl(
        &self,
        terminal_id: TerminalId,
    ) -> RpcResult<TerminalSummary> {
        self.local_only("restart a terminal")?;
        let terminal = self.terminal(&terminal_id)?;
        let (action, checkout) = terminal
            .key()
            .split_once(':')
            .and_then(|(action, checkout)| Some((action.parse().ok()?, checkout.parse().ok()?)))
            .ok_or_else(|| ApiError::Invalid("this terminal runs no action".to_owned()))?;
        // Check both still exist before stopping anything.
        self.store
            .get_project_action(action)
            .await
            .map_err(store_error)?;
        self.store
            .get_checkout(checkout)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("checkout".to_owned()))?;
        terminal.stop().await;
        self.run_action(action, checkout).await
    }

    pub(crate) async fn terminals_input_impl(
        &self,
        terminal_id: TerminalId,
        data: Base64Bytes,
    ) -> RpcResult<()> {
        self.local_only("type into a terminal")?;
        self.terminal(&terminal_id)?
            .write(data.0)
            .await
            .map_err(terminal_error)
    }

    pub(crate) fn terminals_resize_impl(
        &self,
        terminal_id: TerminalId,
        rows: u16,
        cols: u16,
    ) -> RpcResult<()> {
        self.local_only("resize a terminal")?;
        self.terminal(&terminal_id)?
            .resize(rows, cols)
            .map_err(terminal_error)
    }

    pub(crate) async fn terminals_stop_impl(
        &self,
        terminal_id: TerminalId,
    ) -> RpcResult<TerminalSummary> {
        self.local_only("stop a terminal")?;
        let terminal = self.terminal(&terminal_id)?;
        terminal.stop().await;
        Ok(summarize(&terminal))
    }

    pub(crate) async fn terminals_dismiss_impl(&self, terminal_id: TerminalId) -> RpcResult<()> {
        self.local_only("dismiss a terminal")?;
        self.terminals
            .registry
            .dismiss(&ot_terminal::TerminalId::from(terminal_id.0.clone()))
            .await
            .map_err(terminal_error)?;
        self.emit_terminal_event(TerminalEvent::Dismissed { id: terminal_id });
        Ok(())
    }

    pub(crate) async fn terminals_subscribe_output_impl(
        &self,
        pending: PendingSubscriptionSink,
        terminal_id: TerminalId,
    ) -> SubscriptionResult {
        let terminal = match self.terminal(&terminal_id) {
            Ok(terminal) => terminal,
            Err(err) => {
                pending.reject(err).await;
                return Ok(());
            }
        };
        let sink = pending.accept().await?;
        let send = |item: TerminalOutput| serde_json::value::to_raw_value(&item);
        let mut attach = terminal.attach();
        sink.send(send(TerminalOutput::Snapshot {
            data: Base64Bytes(std::mem::take(&mut attach.snapshot)),
        })?)
        .await?;
        loop {
            tokio::select! {
                () = sink.closed() => return Ok(()),
                chunk = attach.live.recv() => match chunk {
                    Ok(bytes) => {
                        sink.send(send(TerminalOutput::Data { data: Base64Bytes(bytes.to_vec()) })?)
                            .await?;
                    }
                    Err(RecvError::Lagged(missed)) => {
                        tracing::debug!(missed, "terminal subscriber lagged; sending a snapshot");
                        attach = terminal.attach();
                        sink.send(send(TerminalOutput::Snapshot {
                            data: Base64Bytes(std::mem::take(&mut attach.snapshot)),
                        })?)
                        .await?;
                    }
                    Err(RecvError::Closed) => break,
                },
            }
        }
        let exit = exit_of(terminal.wait_exit().await);
        sink.send(send(TerminalOutput::Exited { exit })?).await?;
        Ok(())
    }

    pub(crate) async fn terminals_subscribe_impl(
        &self,
        pending: PendingSubscriptionSink,
    ) -> SubscriptionResult {
        let mut events = self.terminals.events.subscribe();
        let sink = pending.accept().await?;
        loop {
            tokio::select! {
                () = sink.closed() => return Ok(()),
                event = events.recv() => match event {
                    Ok(event) => sink.send(serde_json::value::to_raw_value(&event)?).await?,
                    Err(RecvError::Lagged(missed)) => {
                        tracing::debug!(missed, "terminal event subscriber lagged");
                    }
                    Err(RecvError::Closed) => return Ok(()),
                },
            }
        }
    }
}
