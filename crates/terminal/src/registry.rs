use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use crate::{Terminal, TerminalError, TerminalId, TerminalSpec, TerminalState};

/// Registry settings.
#[derive(Debug, Clone, Copy)]
pub struct RegistryConfig {
    /// Finished terminals kept; past this the oldest finished are dropped.
    pub max_finished: usize,
}

impl Default for RegistryConfig {
    fn default() -> Self {
        Self { max_finished: 20 }
    }
}

/// A terminal as listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalInfo {
    /// Its id.
    pub id: TerminalId,
    /// The caller's key.
    pub key: String,
    /// The command line, or the shell's path for an interactive shell.
    pub command: String,
    /// Whether it runs the shell itself rather than a command.
    pub interactive: bool,
    /// The working directory.
    pub cwd: PathBuf,
    /// When it started.
    pub started_at: SystemTime,
    /// Running or exited.
    pub state: TerminalState,
    /// Something is running: a command terminal while it runs, a shell while a foreground job
    /// holds it ([`Terminal::is_busy`]).
    pub busy: bool,
    /// The title the program set (OSC 0 or 2) ([`Terminal::title`]).
    pub title: Option<String>,
    /// The foreground program of a shell ([`Terminal::foreground_program`]).
    pub program: Option<String>,
    /// The local URLs it printed while running ([`Terminal::local_urls`]).
    pub urls: Vec<String>,
}

impl From<&Terminal> for TerminalInfo {
    fn from(t: &Terminal) -> Self {
        Self {
            id: t.id().clone(),
            key: t.key().to_string(),
            command: t.command().to_string(),
            interactive: t.is_interactive(),
            cwd: t.cwd().to_path_buf(),
            started_at: t.started_at(),
            state: t.state(),
            busy: t.is_busy(),
            title: t.title(),
            program: t.foreground_program(),
            urls: t.local_urls(),
        }
    }
}

/// Terminals by id, each with an opaque caller-supplied key (the service uses
/// `"action_id:checkout_id"`). Finished terminals stay until dismissed or replaced, at most
/// [`RegistryConfig::max_finished`] of them. Cheap to clone; clones share the registry.
#[derive(Debug, Clone, Default)]
pub struct TerminalRegistry {
    inner: Arc<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    config: RegistryConfig,
    /// In start order.
    terminals: Mutex<Vec<Terminal>>,
}

impl TerminalRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new(config: RegistryConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                terminals: Mutex::new(Vec::new()),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Terminal>> {
        self.inner
            .terminals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Starts `spec` under `key`, replacing any finished terminal with that key. Must run inside a
    /// tokio runtime.
    ///
    /// # Errors
    /// [`TerminalError::AlreadyRunning`] if a terminal with this key is still running (use
    /// [`find_running`](Self::find_running) first and focus it), or the spawn error.
    pub fn start(&self, key: &str, spec: TerminalSpec) -> Result<Terminal, TerminalError> {
        let mut all = self.lock();
        if let Some(live) = all.iter().find(|t| t.key() == key && t.is_running()) {
            return Err(TerminalError::AlreadyRunning(live.id().clone()));
        }
        let terminal = Terminal::spawn(key, spec)?;
        all.retain(|t| t.key() != key);
        all.push(terminal.clone());
        prune(&mut all, self.inner.config.max_finished);
        Ok(terminal)
    }

    /// The running terminal for `key`, if any.
    #[must_use]
    pub fn find_running(&self, key: &str) -> Option<Terminal> {
        self.lock()
            .iter()
            .find(|t| t.key() == key && t.is_running())
            .cloned()
    }

    /// The running terminal whose process is `pid`.
    #[must_use]
    pub fn find_pid(&self, pid: u32) -> Option<Terminal> {
        self.lock().iter().find(|t| t.pid() == Some(pid)).cloned()
    }

    /// A terminal by id.
    #[must_use]
    pub fn get(&self, id: &TerminalId) -> Option<Terminal> {
        self.lock().iter().find(|t| t.id() == id).cloned()
    }

    /// Removes the terminal at once, then stops it if it is running (plan a80e5bd0): the signal
    /// goes out before this returns and the SIGKILL escalation runs in a background task. Must run
    /// inside a tokio runtime.
    ///
    /// # Errors
    /// [`TerminalError::NotFound`] for an unknown id.
    pub fn dismiss(&self, id: &TerminalId) -> Result<(), TerminalError> {
        let terminal = {
            let mut all = self.lock();
            let at = all
                .iter()
                .position(|t| t.id() == id)
                .ok_or_else(|| TerminalError::NotFound(id.clone()))?;
            all.remove(at)
        };
        terminal.request_stop();
        Ok(())
    }

    /// Stops every running terminal at once and waits for them all, for the daemon's shutdown.
    /// Each stop is bounded by the terminal's grace period, so this is too. The terminals stay
    /// listed.
    pub async fn stop_all(&self) {
        let running: Vec<Terminal> = self
            .lock()
            .iter()
            .filter(|t| t.is_running())
            .cloned()
            .collect();
        let mut stopping = tokio::task::JoinSet::new();
        for terminal in running {
            stopping.spawn(async move {
                terminal.stop().await;
            });
        }
        while stopping.join_next().await.is_some() {}
    }

    /// Every terminal in start order, running and finished.
    #[must_use]
    pub fn list(&self) -> Vec<TerminalInfo> {
        let mut all = self.lock();
        prune(&mut all, self.inner.config.max_finished);
        all.iter().map(TerminalInfo::from).collect()
    }
}

/// Drops the oldest finished terminals beyond `max_finished`.
fn prune(all: &mut Vec<Terminal>, max_finished: usize) {
    let mut finished: Vec<u64> = all.iter().filter_map(Terminal::finish_seq).collect();
    if finished.len() <= max_finished {
        return;
    }
    finished.sort_unstable();
    let cutoff = finished[finished.len() - max_finished..]
        .first()
        .copied()
        .unwrap_or(0);
    all.retain(|t| t.finish_seq().is_none_or(|seq| seq >= cutoff));
}
