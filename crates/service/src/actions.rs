//! Project actions and their terminals (plan 69db36ec): CRUD over the store, and `actions.run`,
//! `terminals.*` over one [`TerminalRegistry`] per daemon. Shell terminals (plan 74423800):
//! `terminals.open` starts the user's login shell, at most [`MAX_RUNNING_SHELLS`] at once.
//!
//! An action terminal's registry key is `"{action_id}:{checkout_id}"`, so an action runs once at a
//! time in a checkout; a shell's is `"shell:{n}"`, so every open is a new one. What a terminal is
//! (kind, title, checkout) is kept beside the registry by terminal id. Starts, exits and dismissals
//! go out on `terminals.subscribe`; changes to the saved actions are durable
//! `projectActionsChanged` events recorded by the store.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use jsonrpsee::PendingSubscriptionSink;
use jsonrpsee::core::SubscriptionResult;
use ot_api::domain::{
    ChatId, Checkout, CheckoutId, DeviceScope, ProjectAction, ProjectActionId, SettingKey,
    SettingsScope, shell_args,
};
use ot_api::{
    ApiError, Base64Bytes, MAX_RUNNING_SHELLS, PREVIEW_WAIT, RpcResult,
    TERMINAL_FOREGROUND_IGNORED, TERMINAL_READ_MAX_SCROLLBACK, TERMINAL_SEARCH_MAX_MATCHES,
    TerminalEvent, TerminalExit, TerminalForeground, TerminalId, TerminalKind, TerminalOutput,
    TerminalScreenText, TerminalSearchMatch, TerminalSearchResult, TerminalStatus, TerminalSummary,
};
use ot_terminal::{
    ExitStatus, Terminal, TerminalError, TerminalInfo, TerminalRegistry, TerminalSpec,
    TerminalState,
};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};

use crate::preview_probe;
use crate::rpc::store_error;
use crate::shared_actions::refuse_shared;
use crate::{Caller, Service};

/// Terminal events a slow subscriber may miss before it lags.
const EVENT_CAPACITY: usize = 64;
/// How often a running terminal's busy state is read when nothing was typed or printed.
const BUSY_TICK: Duration = Duration::from_millis(500);
/// How long after input or output the busy state is read, so a burst is read once and the shell
/// has forked the job it was asked to run.
const BUSY_DEBOUNCE: Duration = Duration::from_millis(100);

/// What a terminal is, fixed when it starts.
#[derive(Clone, Debug)]
struct Meta {
    kind: TerminalKind,
    title: String,
    action_id: Option<ProjectActionId>,
    checkout_id: Option<CheckoutId>,
    /// The thread `actions.run` or `terminals.open` was called from, if any.
    chat_id: Option<ChatId>,
    preview: Preview,
}

/// An action's preview URL, as it was when its terminal started (plan 01a2bf50).
#[derive(Clone, Debug, Default)]
struct Preview {
    url: Option<String>,
    /// The action's `openPreview`.
    open: bool,
    state: PreviewState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PreviewState {
    /// Nobody waits for it: not asked for, or given up on.
    #[default]
    Idle,
    Waiting,
    Ready,
}

/// The daemon's terminals and the events about them.
#[derive(Clone, Debug)]
pub(crate) struct Terminals {
    registry: TerminalRegistry,
    /// By terminal id; pruned with the registry's list.
    meta: Arc<Mutex<HashMap<String, Meta>>>,
    events: broadcast::Sender<TerminalEvent>,
}

impl Default for Terminals {
    fn default() -> Self {
        Self {
            registry: TerminalRegistry::default(),
            meta: Arc::default(),
            events: broadcast::channel(EVENT_CAPACITY).0,
        }
    }
}

impl Terminals {
    fn meta(&self) -> MutexGuard<'_, HashMap<String, Meta>> {
        self.meta.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn follow(&self) -> broadcast::Receiver<TerminalEvent> {
        self.events.subscribe()
    }

    fn summary(&self, info: &TerminalInfo) -> TerminalSummary {
        let meta = self.meta().get(info.id.as_str()).cloned();
        summary_of(info, meta)
    }

    pub(crate) fn summarize(&self, terminal: &Terminal) -> TerminalSummary {
        self.summary(&TerminalInfo::from(terminal))
    }

    /// The running action terminals started from `chat`, each with its action and checkout.
    pub(crate) fn started_from(
        &self,
        chat: ChatId,
    ) -> Vec<(Terminal, ProjectActionId, CheckoutId)> {
        let running = self.registry.list();
        let meta = self.meta();
        running
            .iter()
            .filter(|info| info.state == TerminalState::Running)
            .filter_map(|info| {
                let meta = meta.get(info.id.as_str())?;
                if meta.kind != TerminalKind::Action || meta.chat_id != Some(chat) {
                    return None;
                }
                let terminal = self.registry.get(&info.id)?;
                Some((terminal, meta.action_id?, meta.checkout_id?))
            })
            .collect()
    }

    /// The terminal running `action` in `checkout` now.
    pub(crate) fn running(
        &self,
        action: ProjectActionId,
        checkout: CheckoutId,
    ) -> Option<Terminal> {
        self.registry.find_running(&key_of(action, checkout))
    }

    /// Wait for the preview of the action terminal `id` and say whether it answered, unless the
    /// action does not open one, it answered already, or someone waits for it.
    fn watch_preview(&self, id: &TerminalId) {
        let url = {
            let mut meta = self.meta();
            let Some(preview) = meta.get_mut(&id.0).map(|meta| &mut meta.preview) else {
                return;
            };
            if !preview.open || preview.state != PreviewState::Idle {
                return;
            }
            let Some(url) = preview.url.clone() else {
                return;
            };
            preview.state = PreviewState::Waiting;
            url
        };
        let Some(addresses) = preview_probe::loopback(&url) else {
            self.preview_answered(id, true);
            return;
        };
        let terminals = self.clone();
        let id = id.clone();
        tokio::spawn(async move {
            let ready =
                preview_probe::answers(&addresses, PREVIEW_WAIT, || terminals.may_serve(&id)).await;
            terminals.preview_answered(&id, ready);
        });
    }

    /// Whether what terminal `id` started may still come to serve its preview: it runs, or it
    /// ended well, as a command that starts a server in the background does.
    fn may_serve(&self, id: &TerminalId) -> bool {
        self.find(id)
            .is_some_and(|terminal| match TerminalInfo::from(&terminal).state {
                TerminalState::Running => true,
                TerminalState::Exited(status) => exit_of(status).success(),
            })
    }

    fn preview_answered(&self, id: &TerminalId, ready: bool) {
        if let Some(meta) = self.meta().get_mut(&id.0) {
            meta.preview.state = if ready {
                PreviewState::Ready
            } else {
                PreviewState::Idle
            };
        } else {
            return;
        }
        // No subscribers is not an error.
        let _ = self.events.send(TerminalEvent::Preview {
            id: id.clone(),
            ready,
        });
    }

    /// The terminal, unless it was dismissed or replaced.
    pub(crate) fn find(&self, id: &TerminalId) -> Option<Terminal> {
        self.registry
            .get(&ot_terminal::TerminalId::from(id.0.clone()))
    }

    /// Remove a terminal and say so; an unknown one is an error.
    pub(crate) fn dismiss(&self, id: &TerminalId) -> Result<(), TerminalError> {
        self.registry
            .dismiss(&ot_terminal::TerminalId::from(id.0.clone()))?;
        self.meta().remove(&id.0);
        // No subscribers is not an error.
        let _ = self
            .events
            .send(TerminalEvent::Dismissed { id: id.clone() });
        Ok(())
    }
}

fn key_of(action: ProjectActionId, checkout: CheckoutId) -> String {
    format!("{action}:{checkout}")
}

/// A key no other terminal has, so every open starts a new shell.
fn shell_key() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("shell:{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// A shell's tab title: the shell's name and the folder's (`zsh · apex`), `~` for the home folder.
fn shell_title(shell: &Path, cwd: &Path, home: Option<&Path>) -> String {
    let name = ot_platform::program::name_of(shell).unwrap_or("shell");
    let folder = if home == Some(cwd) {
        "~".into()
    } else {
        cwd.file_name()
            .map_or_else(|| cwd.to_string_lossy(), |n| n.to_string_lossy())
    };
    format!("{name} · {folder}")
}

/// The shell a terminal runs and its arguments: `terminal.shell` when set, else the login shell
/// ([`user_shell`]); `terminal.shellArgs` when set, else
/// what that shell needs ([`ot_terminal::default_shell_args`]).
fn configured_shell(
    shell: Option<&serde_json::Value>,
    args: Option<&serde_json::Value>,
) -> (Option<PathBuf>, Vec<String>) {
    let shell = shell
        .and_then(serde_json::Value::as_str)
        .map(PathBuf::from)
        .or_else(user_shell);
    let args = match args.filter(|args| !args.is_null()) {
        Some(args) => shell_args(args),
        None => ot_terminal::default_shell_args(shell.as_deref()),
    };
    (shell, args)
}

/// The shell that runs an automation's command line: the user's login shell, and on Windows Git's
/// ([`ot_platform::shell`]).
///
/// # Errors
///
/// Returns why there is none, on Windows.
pub(crate) fn command_shell() -> std::io::Result<PathBuf> {
    if cfg!(windows) {
        return ot_platform::shell::sh(ot_agents::search_path::current().as_deref());
    }
    Ok(user_shell().unwrap_or_else(|| PathBuf::from("/bin/sh")))
}

/// The user's login shell: the account record, then `$SHELL`, then the crate's own fallback. On
/// Windows, which has none, the one a terminal starts.
pub(crate) fn user_shell() -> Option<PathBuf> {
    #[cfg(windows)]
    return Some(ot_terminal::interactive_shell());
    #[cfg(not(windows))]
    crate::path_env::passwd_shell().or_else(|| {
        std::env::var_os("SHELL")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    })
}

/// The user's home folder: `HOME`, else the account record.
fn home_folder() -> Option<PathBuf> {
    crate::path_env::home().or_else(|| crate::account::current().map(|account| account.home))
}

pub(crate) fn exit_of(status: ExitStatus) -> TerminalExit {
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

fn summary_of(info: &TerminalInfo, meta: Option<Meta>) -> TerminalSummary {
    let meta = meta.unwrap_or_else(|| {
        // Only a terminal started before its meta was recorded lands here; read the key.
        let (action, checkout) = info.key.split_once(':').unzip();
        Meta {
            kind: if info.interactive {
                TerminalKind::Shell
            } else {
                TerminalKind::Action
            },
            title: info.command.clone(),
            action_id: action.and_then(|id| id.parse().ok()),
            checkout_id: checkout.and_then(|id| id.parse().ok()),
            chat_id: None,
            preview: Preview::default(),
        }
    });
    TerminalSummary {
        id: TerminalId(info.id.to_string()),
        kind: meta.kind,
        // The program's own title wins while it holds one.
        title: info.title.clone().unwrap_or(meta.title),
        program: info.program.clone(),
        action_id: meta.action_id,
        checkout_id: meta.checkout_id,
        chat_id: meta.chat_id,
        command: info.command.clone(),
        cwd: info.cwd.to_string_lossy().into_owned(),
        started_at: info
            .started_at
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|since| i64::try_from(since.as_millis()).ok())
            .map_or_else(ot_api::domain::UnixMillis::now, ot_api::domain::UnixMillis),
        status: status_of(info.state.clone()),
        busy: info.busy,
        urls: info.urls.clone(),
        preview_ready: meta.preview.state == PreviewState::Ready,
        preview_url: meta.preview.url,
    }
}

/// Sends a [`TerminalEvent::Busy`] each time `terminal` flips between busy and idle, and a
/// [`TerminalEvent::Retitled`] each time its title or foreground program changes, and a
/// [`TerminalEvent::Urls`] each time it prints a new local URL, until it exits.
/// It reads the state on a slow tick and, shortly after input or output (debounced), so a typed
/// command shows at once without a read per byte.
async fn watch_busy(
    terminal: Terminal,
    mut busy: bool,
    id: TerminalId,
    started_title: String,
    events: broadcast::Sender<TerminalEvent>,
) {
    let mut shown = (started_title.clone(), terminal.foreground_program());
    let mut urls = terminal.local_urls();
    let mut tick = tokio::time::interval(BUSY_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            () = terminal.activity() => tokio::time::sleep(BUSY_DEBOUNCE).await,
        }
        if !terminal.is_running() {
            return;
        }
        let now = terminal.is_busy();
        if now != busy {
            busy = now;
            let _ = events.send(TerminalEvent::Busy {
                id: id.clone(),
                busy,
            });
        }
        // Naming a program may read its process, and finding URLs reads the screen, so both stay
        // off the async threads.
        let read = terminal.clone();
        let Ok((title, program, now_urls)) = tokio::task::spawn_blocking(move || {
            (read.title(), read.foreground_program(), read.local_urls())
        })
        .await
        else {
            continue;
        };
        if now_urls != urls && terminal.is_running() {
            urls = now_urls;
            let _ = events.send(TerminalEvent::Urls {
                id: id.clone(),
                urls: urls.clone(),
            });
        }
        let now = (title.unwrap_or_else(|| started_title.clone()), program);
        if now != shown {
            shown = now.clone();
            let _ = events.send(TerminalEvent::Retitled {
                id: id.clone(),
                title: now.0,
                program: now.1,
            });
        }
    }
}

fn terminal_error(err: TerminalError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        TerminalError::NotFound(id) => ApiError::NotFound(format!("terminal {id}")),
        TerminalError::Exited => ApiError::Invalid("the terminal has exited".to_owned()),
        TerminalError::InvalidQuery(why) => ApiError::Invalid(format!("invalid search: {why}")),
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

/// A shell's environment: [`terminal_env`], with the terminal's own name and abilities and the
/// shell it runs as `SHELL`.
fn shell_env(shell: Option<&Path>) -> BTreeMap<String, String> {
    let mut env = terminal_env();
    env.insert("TERM".to_owned(), "xterm-256color".to_owned());
    env.insert("COLORTERM".to_owned(), "truecolor".to_owned());
    env.insert("TERM_PROGRAM".to_owned(), "OpenThrottle".to_owned());
    if let Some(shell) = shell {
        env.insert("SHELL".to_owned(), shell.to_string_lossy().into_owned());
    }
    env
}

impl Service {
    /// Only a local client, or a device that holds the `terminal` scope, may use terminals and
    /// project actions; an agent's tool server and an anonymous caller may not.
    ///
    /// A device without the scope has none of these methods registered, so this is the second lock.
    /// It reads the scopes the device holds now, not those its connection was opened with: a revoked
    /// or lowered device's connection takes a moment to close, and what arrives on it meanwhile must
    /// not reach a shell.
    pub(crate) async fn terminal_access(&self, what: &str) -> RpcResult<()> {
        let allowed = match self.caller {
            Caller::Local => true,
            Caller::Device(device) => self
                .device_scopes(device)
                .await
                .map_err(store_error)?
                .is_some_and(|scopes| scopes.contains(DeviceScope::Terminal)),
            Caller::Anonymous | Caller::Agent { .. } => false,
        };
        if allowed {
            return Ok(());
        }
        Err(ApiError::Forbidden(format!(
            "only a local client or a device with terminal access may {what}"
        ))
        .into())
    }

    pub(crate) fn terminal(&self, id: &TerminalId) -> RpcResult<Terminal> {
        self.terminals
            .registry
            .get(&ot_terminal::TerminalId::from(id.0.clone()))
            .ok_or_else(|| ApiError::NotFound(format!("terminal {id}")).into())
    }

    pub(crate) fn emit_terminal_event(&self, event: TerminalEvent) {
        // No subscribers is not an error.
        let _ = self.terminals.events.send(event);
    }

    pub(crate) async fn actions_list_impl(
        &self,
        repository_id: ot_api::domain::RepositoryId,
    ) -> RpcResult<Vec<ProjectAction>> {
        self.merged_actions(repository_id).await
    }

    pub(crate) async fn actions_get_impl(&self, id: ProjectActionId) -> RpcResult<ProjectAction> {
        if id.is_shared() {
            return self.find_shared_action(id).await;
        }
        self.store.get_project_action(id).await.map_err(store_error)
    }

    pub(crate) async fn actions_create_impl(
        &self,
        action: ot_api::domain::NewProjectAction,
    ) -> RpcResult<ProjectAction> {
        self.terminal_access("create an action").await?;
        let shared = self.shared_action_names(action.repository_id).await?;
        self.store
            .create_project_action(action, &shared)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn actions_update_impl(
        &self,
        id: ProjectActionId,
        patch: ot_api::domain::ProjectActionPatch,
    ) -> RpcResult<ProjectAction> {
        self.terminal_access("change an action").await?;
        refuse_shared(id)?;
        let repository_id = self
            .store
            .get_project_action(id)
            .await
            .map_err(store_error)?
            .repository_id;
        let shared = self.shared_action_names(repository_id).await?;
        self.store
            .update_project_action(id, patch, &shared)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn actions_delete_impl(&self, id: ProjectActionId) -> RpcResult<()> {
        self.terminal_access("delete an action").await?;
        refuse_shared(id)?;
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
        self.terminal_access("reorder actions").await?;
        for id in &ids {
            refuse_shared(*id)?;
        }
        self.store
            .reorder_project_actions(repository_id, &ids)
            .await
            .map_err(store_error)?;
        self.merged_actions(repository_id).await
    }

    pub(crate) async fn actions_run_impl(
        &self,
        action_id: ProjectActionId,
        checkout_id: CheckoutId,
        chat_id: Option<ChatId>,
    ) -> RpcResult<TerminalSummary> {
        self.terminal_access("run an action").await?;
        self.known_chat(chat_id).await?;
        self.run_action(action_id, checkout_id, chat_id).await
    }

    /// The thread a terminal is started from has to exist. A restart does not ask: its thread may
    /// have been deleted since, and the terminal still restarts.
    async fn known_chat(&self, chat_id: Option<ChatId>) -> RpcResult<()> {
        if let Some(id) = chat_id
            && self
                .store
                .get_chat(id)
                .await
                .map_err(store_error)?
                .is_none_or(|chat| chat.deleted_at.is_some())
        {
            return Err(ApiError::NotFound("chat".to_owned()).into());
        }
        Ok(())
    }

    /// Starts the action in the checkout, or returns the terminal already running it, which keeps
    /// the thread it was started from. A shared action must be approved as it is now. With
    /// `openPreview`, its preview URL is waited for.
    async fn run_action(
        &self,
        action_id: ProjectActionId,
        checkout_id: CheckoutId,
        chat_id: Option<ChatId>,
    ) -> RpcResult<TerminalSummary> {
        let checkout = self
            .store
            .get_checkout(checkout_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("checkout".to_owned()))?;
        let action = self.runnable_action(action_id, &checkout).await?;
        let started = self.start_terminal(&action, &checkout, chat_id)?;
        // Only a run someone asked for opens a preview: a settling thread's does not come here.
        self.terminals.watch_preview(&started.id);
        Ok(self
            .terminals
            .find(&started.id)
            .map_or(started, |terminal| self.terminals.summarize(&terminal)))
    }

    pub(crate) fn start_terminal(
        &self,
        action: &ProjectAction,
        checkout: &Checkout,
        chat_id: Option<ChatId>,
    ) -> RpcResult<TerminalSummary> {
        let key = key_of(action.id, checkout.id);
        let registry = &self.terminals.registry;
        if let Some(running) = registry.find_running(&key) {
            return Ok(self.terminals.summarize(&running));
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
        self.give_launcher(&mut spec);
        let terminal = match registry.start(&key, spec) {
            Ok(terminal) => terminal,
            // Another call started it between the check and now.
            Err(TerminalError::AlreadyRunning(id)) => {
                return registry
                    .get(&id)
                    .map(|running| self.terminals.summarize(&running))
                    .ok_or_else(|| ApiError::NotFound(format!("terminal {id}")).into());
            }
            Err(other) => return Err(terminal_error(other)),
        };
        if let Some(old) = replaced {
            self.terminals.meta().remove(old.as_str());
            self.emit_terminal_event(TerminalEvent::Dismissed {
                id: TerminalId(old.to_string()),
            });
        }
        let meta = Meta {
            kind: TerminalKind::Action,
            title: action.name.clone(),
            action_id: Some(action.id),
            checkout_id: Some(checkout.id),
            chat_id,
            preview: Preview {
                url: action.preview_url.clone(),
                open: action.open_preview,
                state: PreviewState::Idle,
            },
        };
        Ok(self.announce(terminal, meta))
    }

    /// Records what a new terminal is, says it started, and follows it to its exit. A shell that
    /// exits with status 0 is then dismissed (decision 6 of plan 74423800); one that fails stays
    /// until the app, which closes every ended shell tab, dismisses it (plan a80e5bd0).
    fn announce(&self, terminal: Terminal, meta: Meta) -> TerminalSummary {
        let dismiss_on_success = meta.kind == TerminalKind::Shell;
        let meta_title = meta.title.clone();
        self.terminals
            .meta()
            .insert(terminal.id().to_string(), meta);
        let summary = self.terminals.summarize(&terminal);
        self.emit_terminal_event(TerminalEvent::Started {
            terminal: summary.clone(),
        });
        let terminals = self.terminals.clone();
        let id = summary.id.clone();
        tokio::spawn(watch_busy(
            terminal.clone(),
            summary.busy,
            id.clone(),
            meta_title,
            terminals.events.clone(),
        ));
        tokio::spawn(async move {
            let exit = exit_of(terminal.wait_exit().await);
            let success = exit.success();
            let _ = terminals.events.send(TerminalEvent::Exited {
                id: id.clone(),
                exit,
            });
            // Restarted or dismissed in the meantime: someone else removed it already.
            if dismiss_on_success && success {
                let _ = terminals.dismiss(&id);
            }
        });
        summary
    }

    pub(crate) async fn terminals_open_impl(
        &self,
        checkout_id: Option<CheckoutId>,
        chat_id: Option<ChatId>,
    ) -> RpcResult<TerminalSummary> {
        // Plan a80e5bd0: the `ot_timing` debug events mark each hop of an open and of an echo.
        tracing::debug!(target: "ot_timing", hop = "rpc.open.received");
        self.terminal_access("open a terminal").await?;
        self.known_chat(chat_id).await?;
        let cwd = match checkout_id {
            Some(id) => {
                let checkout = self
                    .store
                    .get_checkout(id)
                    .await
                    .map_err(store_error)?
                    .ok_or_else(|| ApiError::NotFound("checkout".to_owned()))?;
                PathBuf::from(checkout.path)
            }
            None => home_folder().ok_or_else(|| {
                ApiError::Invalid("there is no home folder to open a terminal in".to_owned())
            })?,
        };
        self.open_shell(cwd, checkout_id, chat_id).await
    }

    /// Run `line` (an interactive `ssh` sign-in) in a terminal the app shows (plan 01a2a1cb, R9). One
    /// already running for `key` is returned instead of a second. It counts as a shell: it goes
    /// away when it exits with status 0.
    pub(crate) fn start_ssh_login(
        &self,
        key: &str,
        title: String,
        line: &str,
    ) -> RpcResult<TerminalSummary> {
        let registry = &self.terminals.registry;
        if let Some(running) = registry.find_running(key) {
            return Ok(self.terminals.summarize(&running));
        }
        let cwd = home_folder().ok_or_else(|| {
            ApiError::Invalid("there is no home folder to sign in from".to_owned())
        })?;
        let mut spec = TerminalSpec::new(line, cwd);
        spec.env = terminal_env();
        let terminal = match registry.start(key, spec) {
            Ok(terminal) => terminal,
            Err(TerminalError::AlreadyRunning(id)) => {
                return registry
                    .get(&id)
                    .map(|running| self.terminals.summarize(&running))
                    .ok_or_else(|| ApiError::NotFound(format!("terminal {id}")).into());
            }
            Err(other) => return Err(terminal_error(other)),
        };
        let meta = Meta {
            kind: TerminalKind::Shell,
            title,
            action_id: None,
            checkout_id: None,
            chat_id: None,
            preview: Preview::default(),
        };
        Ok(self.announce(terminal, meta))
    }

    /// Starts the configured shell in `cwd`, unless [`MAX_RUNNING_SHELLS`] already run.
    async fn open_shell(
        &self,
        cwd: PathBuf,
        checkout_id: Option<CheckoutId>,
        chat_id: Option<ChatId>,
    ) -> RpcResult<TerminalSummary> {
        if !cwd.is_dir() {
            return Err(ApiError::Invalid(format!("the folder {} is gone", cwd.display())).into());
        }
        let running = self
            .terminals
            .registry
            .list()
            .iter()
            .filter(|t| t.interactive && t.state == TerminalState::Running)
            .count();
        if running >= MAX_RUNNING_SHELLS {
            return Err(ApiError::Invalid(format!(
                "{MAX_RUNNING_SHELLS} terminals are already running; close one to open another"
            ))
            .into());
        }
        // The two settings are read together: each is a round trip to the store (plan a80e5bd0).
        let (stored_shell, stored_args) = tokio::try_join!(
            self.store
                .get_setting(SettingsScope::Global, SettingKey::TerminalShell),
            self.store
                .get_setting(SettingsScope::Global, SettingKey::TerminalShellArgs),
        )
        .map_err(store_error)?;
        let (shell, args) = configured_shell(stored_shell.as_ref(), stored_args.as_ref());
        tracing::debug!(target: "ot_timing", hop = "rpc.open.settings_read");
        let mut spec = TerminalSpec::interactive(&cwd);
        spec.env = shell_env(shell.as_deref());
        self.give_launcher(&mut spec);
        spec.shell = shell;
        spec.shell_args = args;
        let title = shell_title(&spec.resolve_shell(), &cwd, home_folder().as_deref());
        let terminal = self
            .terminals
            .registry
            .start(&shell_key(), spec)
            .map_err(terminal_error)?;
        tracing::debug!(target: "ot_timing", hop = "rpc.open.spawned");
        let meta = Meta {
            kind: TerminalKind::Shell,
            title,
            action_id: None,
            checkout_id,
            chat_id,
            preview: Preview::default(),
        };
        Ok(self.announce(terminal, meta))
    }

    /// Stops every running terminal and waits for them, for the daemon's shutdown: a terminal
    /// left running keeps its blocking PTY reader alive, and with it the process.
    pub async fn stop_terminals(&self) {
        self.terminals.registry.stop_all().await;
    }

    pub(crate) fn terminals_list_impl(&self) -> Vec<TerminalSummary> {
        let listed = self.terminals.registry.list();
        // Forget what the registry pruned.
        self.terminals
            .meta()
            .retain(|id, _| listed.iter().any(|t| t.id.as_str() == id));
        listed.iter().map(|t| self.terminals.summary(t)).collect()
    }

    pub(crate) async fn terminals_restart_impl(
        &self,
        terminal_id: TerminalId,
    ) -> RpcResult<TerminalSummary> {
        self.terminal_access("restart a terminal").await?;
        let terminal = self.terminal(&terminal_id)?;
        if terminal.is_interactive() {
            let (checkout_id, chat_id) = self
                .terminals
                .meta()
                .get(terminal.id().as_str())
                .map_or((None, None), |m| (m.checkout_id, m.chat_id));
            terminal.stop().await;
            // Shell keys are unique, so nothing replaces the old one: remove it here.
            if self.terminals.registry.dismiss(terminal.id()).is_ok() {
                self.terminals.meta().remove(terminal.id().as_str());
                self.emit_terminal_event(TerminalEvent::Dismissed {
                    id: terminal_id.clone(),
                });
            }
            return self
                .open_shell(terminal.cwd().to_path_buf(), checkout_id, chat_id)
                .await;
        }
        let (action, checkout) = terminal
            .key()
            .split_once(':')
            .and_then(|(action, checkout)| Some((action.parse().ok()?, checkout.parse().ok()?)))
            .ok_or_else(|| ApiError::Invalid("this terminal runs no action".to_owned()))?;
        // Check both still exist, and may still run, before stopping anything.
        let found = self
            .store
            .get_checkout(checkout)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("checkout".to_owned()))?;
        self.runnable_action(action, &found).await?;
        let chat_id = self
            .terminals
            .meta()
            .get(terminal.id().as_str())
            .and_then(|meta| meta.chat_id);
        terminal.stop().await;
        self.run_action(action, checkout, chat_id).await
    }

    pub(crate) async fn terminals_input_impl(
        &self,
        terminal_id: TerminalId,
        data: Base64Bytes,
    ) -> RpcResult<()> {
        tracing::debug!(target: "ot_timing", hop = "rpc.input.received", bytes = data.0.len());
        self.terminal_access("type into a terminal").await?;
        let written = self
            .terminal(&terminal_id)?
            .write(data.0)
            .await
            .map_err(terminal_error);
        tracing::debug!(target: "ot_timing", hop = "rpc.input.written");
        written
    }

    /// Clears a running terminal ([`Terminal::clear`]); its output subscribers learn of it through
    /// [`ot_terminal::Attach::cleared`]. On the alternate screen it changes nothing and still
    /// answers `Ok`: vim keeping its screen through ⌘K is not an error.
    pub(crate) async fn terminals_clear_impl(&self, terminal_id: TerminalId) -> RpcResult<()> {
        self.terminal_access("clear a terminal").await?;
        let terminal = self.terminal(&terminal_id)?;
        if !terminal.is_running() {
            return Err(terminal_error(TerminalError::Exited));
        }
        let cleared = terminal.clear();
        tracing::debug!(?cleared, "terminal cleared");
        Ok(())
    }

    /// Searches the parsed screen and its history on a blocking thread: the scan holds the lock the
    /// terminal's reader feeds the screen under, so it is capped.
    pub(crate) async fn terminals_search_impl(
        &self,
        terminal_id: TerminalId,
        query: String,
        case_sensitive: bool,
        max_matches: Option<u32>,
    ) -> RpcResult<TerminalSearchResult> {
        let terminal = self.terminal(&terminal_id)?;
        let cap = max_matches
            .unwrap_or(TERMINAL_SEARCH_MAX_MATCHES)
            .min(TERMINAL_SEARCH_MAX_MATCHES);
        let found = tokio::task::spawn_blocking(move || {
            terminal.search(&query, case_sensitive, cap as usize)
        })
        .await
        .map_err(|e| ApiError::Internal(format!("terminal search failed: {e}")))?
        .map_err(terminal_error)?;
        Ok(TerminalSearchResult {
            matches: found
                .hits
                .into_iter()
                .map(|h| TerminalSearchMatch {
                    start_line: h.start_line,
                    start_col: h.start_col,
                    end_line: h.end_line,
                    end_col: h.end_col,
                    text: h.text,
                    line_text: h.line_text,
                })
                .collect(),
            truncated: found.truncated,
            total_lines: found.total_lines,
        })
    }

    /// Reads the parsed screen (and history) as text on a blocking thread, under the screen's lock.
    pub(crate) async fn terminals_read_screen_impl(
        &self,
        terminal_id: TerminalId,
        scrollback_lines: Option<u32>,
    ) -> RpcResult<TerminalScreenText> {
        let terminal = self.terminal(&terminal_id)?;
        let scrollback = scrollback_lines
            .unwrap_or(0)
            .min(TERMINAL_READ_MAX_SCROLLBACK);
        let text = tokio::task::spawn_blocking(move || terminal.read_screen(scrollback as usize))
            .await
            .map_err(|e| ApiError::Internal(format!("terminal read failed: {e}")))?;
        Ok(TerminalScreenText {
            lines: text.lines,
            wrapped: text.wrapped,
            rows: text.rows,
            cols: text.cols,
            cursor_row: text.cursor_row,
            cursor_col: text.cursor_col,
            scrollback_lines: text.scrollback_lines,
            alt_screen: text.alt_screen,
        })
    }

    pub(crate) async fn terminals_resize_impl(
        &self,
        terminal_id: TerminalId,
        rows: u16,
        cols: u16,
    ) -> RpcResult<()> {
        self.terminal_access("resize a terminal").await?;
        self.terminal(&terminal_id)?
            .resize(rows, cols)
            .map_err(terminal_error)
    }

    /// Signals the terminal and answers at once (plan a80e5bd0): the summary still reads running,
    /// and the exit arrives later as the usual `exited` event, after the SIGKILL escalation if the
    /// process ignores the signal.
    pub(crate) async fn terminals_stop_impl(
        &self,
        terminal_id: TerminalId,
    ) -> RpcResult<TerminalSummary> {
        self.terminal_access("stop a terminal").await?;
        let terminal = self.terminal(&terminal_id)?;
        terminal.request_stop();
        Ok(self.terminals.summarize(&terminal))
    }

    /// Reads the PTY's foreground group on a blocking thread (plan 01a2445b decisions 1, 4, 5).
    pub(crate) async fn terminals_foreground_impl(
        &self,
        terminal_id: TerminalId,
    ) -> RpcResult<TerminalForeground> {
        self.terminal_access("read a terminal's foreground job")
            .await?;
        let terminal = self.terminal(&terminal_id)?;
        let foreground = tokio::task::spawn_blocking(move || {
            (terminal.is_interactive() && terminal.is_running()).then(|| terminal.foreground())
        })
        .await
        .map_err(|e| ApiError::Internal(format!("terminal foreground failed: {e}")))?;
        Ok(foreground.map_or_else(TerminalForeground::default, closing_asks))
    }

    /// Removes the terminal at once; the registry stops its process in the background.
    pub(crate) async fn terminals_dismiss_impl(&self, terminal_id: TerminalId) -> RpcResult<()> {
        self.terminal_access("dismiss a terminal").await?;
        self.terminals.dismiss(&terminal_id).map_err(terminal_error)
    }

    pub(crate) async fn terminals_subscribe_output_impl(
        &self,
        pending: PendingSubscriptionSink,
        terminal_id: TerminalId,
        from: Option<u64>,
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
        let mut attach = catch_up(&terminal, from).await?;
        let snapshot = std::mem::take(&mut attach.snapshot);
        tracing::debug!(target: "ot_timing", hop = "rpc.output.attached", bytes = snapshot.len());
        sink.send(send(TerminalOutput::Snapshot {
            data: Base64Bytes(snapshot),
            start: attach.start,
            end: Some(attach.end),
            replace: false,
        })?)
        .await?;
        // How much of the output this client has been given: where it catches up from if it lags.
        let mut sent = attach.end;
        tracing::debug!(target: "ot_timing", hop = "rpc.output.snapshot_sent");
        loop {
            let resync = tokio::select! {
                () = sink.closed() => return Ok(()),
                () = next_clear(&mut attach.cleared) => Some(Resync::Cleared),
                chunk = attach.live.recv() => match chunk {
                    Ok(bytes) => {
                        // Everything already queued goes in the same message: one notification
                        // per PTY read lets a burst outrun the client and lag.
                        let (data, lagged) = coalesce(&bytes, &mut attach.live);
                        sent += data.len() as u64;
                        tracing::debug!(target: "ot_timing", hop = "rpc.output.broadcast_recv", bytes = data.len());
                        sink.send(send(TerminalOutput::Data { data: Base64Bytes(data) })?)
                            .await?;
                        tracing::debug!(target: "ot_timing", hop = "rpc.output.sent");
                        lagged.then_some(Resync::Lagged)
                    }
                    Err(RecvError::Lagged(_)) => Some(Resync::Lagged),
                    Err(RecvError::Closed) => break,
                },
            };
            let Some(resync) = resync else { continue };
            // A clear seen late, after chunks printed since it, still replaces: the cleared screen
            // is rendered afresh, not caught up from `sent`, which may lie after the clear.
            let replace =
                resync == Resync::Cleared || attach.cleared.has_changed().unwrap_or(false);
            tracing::debug!(sent, ?resync, "terminal subscriber resyncing");
            // The new attach brings new receivers for the bytes and the clears, both starting where
            // its snapshot ends, so dropping the old ones' queues misses nothing.
            attach = catch_up(&terminal, (!replace).then_some(sent)).await?;
            sink.send(send(TerminalOutput::Snapshot {
                data: Base64Bytes(std::mem::take(&mut attach.snapshot)),
                start: attach.start,
                end: Some(attach.end),
                replace,
            })?)
            .await?;
            sent = attach.end;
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

/// Why a subscriber is sent a fresh snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resync {
    /// It fell behind the live stream.
    Lagged,
    /// The terminal was cleared.
    Cleared,
}

/// Resolves at the terminal's next clear. The sender lives as long as the terminal, which the
/// subscription holds, so it never closes; if it did, no clear could come.
async fn next_clear(cleared: &mut tokio::sync::watch::Receiver<u64>) {
    if cleared.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// The most one `Data` message carries when it gathers what is queued behind the chunk it got.
const COALESCE_BYTES: usize = 256 * 1024;

/// `first` and every chunk already queued behind it, up to [`COALESCE_BYTES`], and whether the
/// receiver lagged while draining (the caller catches up from what it has sent).
/// Whether closing a running shell would kill a job the user started. `Unknown` asks: the shell
/// is running but its foreground can't be read, and when in doubt the UI asks.
fn closing_asks(foreground: ot_terminal::Foreground) -> TerminalForeground {
    match foreground {
        ot_terminal::Foreground::Shell => TerminalForeground::default(),
        ot_terminal::Foreground::Job { name, .. } => match name {
            Some(name) if TERMINAL_FOREGROUND_IGNORED.contains(&name.as_str()) => {
                TerminalForeground::default()
            }
            process => TerminalForeground {
                busy: true,
                process,
            },
        },
        ot_terminal::Foreground::Unknown => TerminalForeground {
            busy: true,
            process: None,
        },
    }
}

fn coalesce(first: &[u8], live: &mut broadcast::Receiver<Arc<[u8]>>) -> (Vec<u8>, bool) {
    let mut data = first.to_vec();
    while data.len() < COALESCE_BYTES {
        match live.try_recv() {
            Ok(more) => data.extend_from_slice(&more),
            Err(TryRecvError::Lagged(_)) => return (data, true),
            Err(TryRecvError::Empty | TryRecvError::Closed) => break,
        }
    }
    (data, false)
}

/// [`Terminal::attach_from`] off the async workers: rendering a screen snapshot holds the
/// terminal's output lock and walks every cell.
async fn catch_up(terminal: &Terminal, from: Option<u64>) -> Result<ot_terminal::Attach, ApiError> {
    let terminal = terminal.clone();
    tokio::task::spawn_blocking(move || terminal.attach_from(from))
        .await
        .map_err(|err| ApiError::Internal(format!("attaching to a terminal: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_asks_for_a_job_but_not_the_shell_or_tmux() {
        use ot_terminal::Foreground;
        let job = |name: Option<&str>| Foreground::Job {
            pid: 7,
            name: name.map(str::to_owned),
        };
        assert_eq!(
            closing_asks(Foreground::Shell),
            TerminalForeground::default()
        );
        for ignored in ["tmux", "screen"] {
            assert_eq!(
                closing_asks(job(Some(ignored))),
                TerminalForeground::default()
            );
        }
        let vim = closing_asks(job(Some("vim")));
        assert!(vim.busy);
        assert_eq!(vim.process.as_deref(), Some("vim"));
        for unnamed in [job(None), Foreground::Unknown] {
            assert_eq!(
                closing_asks(unnamed),
                TerminalForeground {
                    busy: true,
                    process: None
                }
            );
        }
    }

    #[test]
    fn coalescing_gathers_what_is_queued_up_to_the_cap() {
        let (tx, mut rx) = broadcast::channel::<Arc<[u8]>>(8);
        for chunk in [&b"b"[..], b"c", b"d"] {
            tx.send(Arc::from(chunk)).ok();
        }
        assert_eq!(coalesce(b"a", &mut rx), (b"abcd".to_vec(), false));

        let big = vec![b'x'; COALESCE_BYTES];
        tx.send(Arc::from(&b"later"[..])).ok();
        let (data, lagged) = coalesce(&big, &mut rx);
        assert_eq!((data.len(), lagged), (COALESCE_BYTES, false));
        assert_eq!(&*rx.try_recv().ok().unwrap_or_default(), b"later");
    }

    #[test]
    fn coalescing_reports_a_lag_met_while_draining() {
        let (tx, mut rx) = broadcast::channel::<Arc<[u8]>>(2);
        for chunk in [&b"1"[..], b"2", b"3"] {
            tx.send(Arc::from(chunk)).ok();
        }
        assert_eq!(coalesce(b"0", &mut rx), (b"0".to_vec(), true));
    }

    #[test]
    fn a_shell_title_names_the_shell_and_the_folder() {
        let home = Path::new("/Users/me");
        assert_eq!(
            shell_title(
                Path::new("/bin/zsh"),
                Path::new("/Users/me/dev/apex"),
                Some(home)
            ),
            "zsh · apex"
        );
        assert_eq!(
            shell_title(Path::new("/opt/homebrew/bin/fish"), home, Some(home)),
            "fish · ~"
        );
        assert_eq!(
            shell_title(Path::new("/bin/bash"), Path::new("/"), None),
            "bash · /"
        );
    }

    #[test]
    fn a_shell_says_what_terminal_it_is_in() {
        let env = shell_env(Some(Path::new("/bin/zsh")));
        assert_eq!(env.get("TERM").map(String::as_str), Some("xterm-256color"));
        assert_eq!(env.get("COLORTERM").map(String::as_str), Some("truecolor"));
        assert_eq!(
            env.get("TERM_PROGRAM").map(String::as_str),
            Some("OpenThrottle")
        );
        assert_eq!(env.get("SHELL").map(String::as_str), Some("/bin/zsh"));
    }

    #[test]
    fn a_set_shell_wins_over_the_login_shell() {
        let shell = serde_json::json!("/bin/sh");
        let args = serde_json::json!(["-i"]);
        let (path, argv) = configured_shell(Some(&shell), Some(&args));
        assert_eq!(path, Some(PathBuf::from("/bin/sh")));
        assert_eq!(argv, ["-i"]);
        let env = shell_env(path.as_deref());
        assert_eq!(env.get("SHELL").map(String::as_str), Some("/bin/sh"));
        assert_eq!(
            shell_title(Path::new("/bin/sh"), Path::new("/tmp"), None),
            "sh · tmp"
        );
    }

    #[test]
    fn an_unset_shell_is_the_login_shell_with_dash_l_dash_i() {
        let null = serde_json::Value::Null;
        let (path, argv) = configured_shell(None, None);
        assert_eq!(path, user_shell());
        if cfg!(windows) {
            // PowerShell is no login shell.
            assert_eq!(argv, ot_terminal::default_shell_args(path.as_deref()));
        } else {
            assert_eq!(argv, ["-l", "-i"]);
        }
        assert_eq!(
            configured_shell(Some(&null), Some(&null)),
            (user_shell(), argv)
        );
    }

    #[test]
    fn every_shell_key_is_new() {
        assert_ne!(shell_key(), shell_key());
    }

    /// The thread an action was run from is kept with its terminal, across a restart of it.
    #[tokio::test]
    async fn a_terminal_remembers_the_thread_it_was_run_from() -> anyhow::Result<()> {
        use ot_api::domain::{CheckoutKind, NewCheckout, NewProjectAction, NewRepository};
        let dir = tempfile::tempdir()?;
        let config = crate::Config {
            model_dir: dir.path().join("no-model"),
            ..crate::Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let repository_id = service
            .store
            .register_repository(NewRepository {
                name: "app".to_owned(),
                ..NewRepository::default()
            })
            .await?
            .id;
        let checkout = service
            .store
            .register_checkout(NewCheckout {
                repository_id,
                kind: CheckoutKind::Primary,
                path: dir.path().display().to_string(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        let action = NewProjectAction {
            repository_id,
            name: "Wait".to_owned(),
            command: "sleep 30".to_owned(),
            shortcut: None,
            run_on_settle: false,
            stop_on_settle: true,
            preview_url: None,
            open_preview: false,
        };
        let action = service.actions_create_impl(action).await?;
        let unknown = Some(ChatId::new_v7());
        for refused in [
            service
                .actions_run_impl(action.id, checkout.id, unknown)
                .await,
            service.terminals_open_impl(None, unknown).await,
        ] {
            assert!(refused.is_err_and(|err| err.code() == ot_api::codes::NOT_FOUND));
        }
        assert!(service.terminals_list_impl().is_empty());
        let chat = service
            .store
            .create_chat(ot_api::domain::NewChat {
                id: None,
                title: "c".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ot_api::domain::ChatAccess::Supervised,
                targets: Vec::new(),
            })
            .await?
            .id;
        let chat_of = |id: &TerminalId| {
            let listed = service.terminals_list_impl();
            listed
                .into_iter()
                .find(|t| t.id == *id)
                .and_then(|t| t.chat_id)
        };
        for from in [Some(chat), None] {
            let shell = service.terminals_open_impl(Some(checkout.id), from).await?;
            assert_eq!((shell.chat_id, chat_of(&shell.id)), (from, from));
            let again = service.terminals_restart_impl(shell.id.clone()).await?;
            assert_ne!(again.id, shell.id);
            assert_eq!((again.chat_id, chat_of(&again.id)), (from, from));
        }
        let first = service
            .actions_run_impl(action.id, checkout.id, Some(chat))
            .await?;
        assert_eq!(chat_of(&first.id), Some(chat));
        let restarted = service.terminals_restart_impl(first.id.clone()).await?;
        assert_ne!(restarted.id, first.id);
        assert_eq!(chat_of(&restarted.id), Some(chat));
        service.stop_terminals().await;
        Ok(())
    }

    /// The second lock, on its own: the caller is refused even with the method registered, and a
    /// device is judged by the scopes it holds now.
    #[tokio::test]
    async fn terminal_access_follows_the_scopes_a_device_holds_now() -> anyhow::Result<()> {
        use ot_api::domain::{DeviceId, DevicePreset};
        let dir = tempfile::tempdir()?;
        let config = crate::Config {
            model_dir: dir.path().join("no-model"),
            ..crate::Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let allowed = async |caller: Caller| {
            let refused = service.as_caller(caller).terminal_access("type").await;
            if let Err(err) = &refused {
                assert_eq!(err.code(), ot_api::codes::FORBIDDEN, "{err:?}");
            }
            refused.is_ok()
        };
        assert!(allowed(Caller::Local).await);
        assert!(!allowed(Caller::Anonymous).await);
        for tier in [
            ot_api::domain::AgentTier::ReadOnly,
            ot_api::domain::AgentTier::Launch,
            ot_api::domain::AgentTier::Full,
        ] {
            assert!(!allowed(Caller::Agent { client: None, tier }).await);
        }

        let id = DeviceId::new_v7();
        assert!(!allowed(Caller::Device(id)).await, "never paired");
        service
            .store
            .create_device(id, "laptop", &"0".repeat(64), DevicePreset::Full.scopes())
            .await?;
        assert!(allowed(Caller::Device(id)).await);
        for lowered in [DevicePreset::Standard, DevicePreset::ReadOnly] {
            service
                .store
                .set_device_scopes(id, lowered.scopes())
                .await?;
            assert!(!allowed(Caller::Device(id)).await, "{lowered:?}");
        }
        service
            .store
            .set_device_scopes(id, DevicePreset::Full.scopes())
            .await?;
        assert!(allowed(Caller::Device(id)).await);
        service.store.delete_device(id).await?;
        assert!(!allowed(Caller::Device(id)).await, "revoked");
        Ok(())
    }
}
