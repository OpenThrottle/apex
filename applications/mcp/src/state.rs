//! What the tools share: the connection to `otd`, the agent's current work session and the
//! heartbeats of the plan runs it registered.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use ot_client::domain::{PlanId, RunId, SessionId, TaskId};
use ot_client::{Client, OtApiClient};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::support::ToolError;

/// How often a registered run is stamped alive. `otd` settles an interactive run `STALE` after 15
/// minutes of silence, so this leaves room for several missed beats.
const HEARTBEAT_EVERY: Duration = Duration::from_secs(60);

/// The work session the agent has open and the plan (and task) its artifacts are attributed to.
///
/// v1 kept the same state in the MCP process: the session id is never a tool argument.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SessionState {
    /// The open session, if this process began one.
    pub(crate) current: Option<CurrentSession>,
    /// What `record_artifact` attributes to; set by `begin_task_session` and
    /// `attach_session_subject`.
    pub(crate) subject: Option<Subject>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CurrentSession {
    pub(crate) id: SessionId,
    pub(crate) plan_id: PlanId,
    pub(crate) task_id: TaskId,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Subject {
    pub(crate) plan_id: PlanId,
    pub(crate) task_id: Option<TaskId>,
}

/// Shared by every tool call.
pub(crate) struct Shared {
    socket: PathBuf,
    client: Mutex<Option<Arc<Client>>>,
    session: StdMutex<SessionState>,
    heartbeats: StdMutex<HashMap<RunId, JoinHandle<()>>>,
    cwd: Option<PathBuf>,
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared")
            .field("socket", &self.socket)
            .finish_non_exhaustive()
    }
}

impl Shared {
    pub(crate) fn new(socket: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            socket,
            client: Mutex::new(None),
            session: StdMutex::new(SessionState::default()),
            heartbeats: StdMutex::new(HashMap::new()),
            cwd: std::env::current_dir().ok(),
        })
    }

    pub(crate) fn socket(&self) -> &std::path::Path {
        &self.socket
    }

    /// The folder the agent works in: what a new plan is recorded against.
    pub(crate) fn cwd(&self) -> Option<&std::path::Path> {
        self.cwd.as_deref()
    }

    /// A connection to `otd`, made on first use and again after a lost one, so the server starts
    /// (and lists its tools) even when the daemon is not up yet.
    pub(crate) async fn client(&self) -> Result<Arc<Client>, ToolError> {
        let mut slot = self.client.lock().await;
        if let Some(client) = slot.as_ref()
            && client.is_connected()
        {
            return Ok(Arc::clone(client));
        }
        let client = ot_client::connect_unix_as_agent(&self.socket).await.map_err(|err| {
            ToolError::new(format!(
                "could not reach otd at {}: {err}. Start the daemon (`otd`), or point ot-mcp at its \
                 socket with --socket or OTD_SOCKET.",
                self.socket.display()
            ))
        })?;
        let client = Arc::new(client);
        *slot = Some(Arc::clone(&client));
        Ok(client)
    }

    pub(crate) fn session(&self) -> SessionState {
        match self.session.lock() {
            Ok(state) => *state,
            Err(poisoned) => *poisoned.into_inner(),
        }
    }

    pub(crate) fn update_session(&self, change: impl FnOnce(&mut SessionState)) {
        let mut state = match self.session.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        change(&mut state);
    }

    /// Keep a registered run alive until it settles or this process exits (an agent that dies
    /// stops beating, and `otd` then settles its run `STALE`).
    pub(crate) fn start_heartbeat(self: &Arc<Self>, run_id: RunId) {
        let shared = Arc::clone(self);
        let handle = tokio::spawn(async move {
            loop {
                tokio::time::sleep(HEARTBEAT_EVERY).await;
                let Ok(client) = shared.client().await else {
                    continue;
                };
                match client.run_heartbeat(run_id).await {
                    Ok(run) if run.status.is_settled() => break,
                    Ok(_) | Err(_) => {}
                }
            }
        });
        let mut beats = match self.heartbeats.lock() {
            Ok(beats) => beats,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(old) = beats.insert(run_id, handle) {
            old.abort();
        }
    }

    pub(crate) fn stop_heartbeat(&self, run_id: RunId) {
        let mut beats = match self.heartbeats.lock() {
            Ok(beats) => beats,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(handle) = beats.remove(&run_id) {
            handle.abort();
        }
    }
}
