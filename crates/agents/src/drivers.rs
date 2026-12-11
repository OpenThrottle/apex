//! The registry of agent drivers, by id.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use ot_api::domain::{AgentAccount, AgentStatus, DriverCapabilities, UnattributedReason};

use crate::AgentDriver;
use crate::account::{StatusCache, SystemHost};
use crate::antigravity::AntigravityDriver;
use crate::claude::ClaudeDriver;
use crate::cline::ClineDriver;
use crate::codex::CodexDriver;
use crate::copilot::CopilotDriver;
use crate::cursor::CursorDriver;
use crate::goose::GooseDriver;
use crate::grok::GrokDriver;
use crate::hermes::HermesDriver;
use crate::local::{self, LocalDriver, LocalModels};
use crate::opencode::OpencodeDriver;
use crate::pi::PiDriver;

/// One registered driver and, once found, where its CLI is.
struct Entry {
    driver: Arc<dyn AgentDriver>,
    /// Kept only once found: a CLI installed while `otd` runs is picked up on the next ask.
    /// [`Drivers::forget`] clears it.
    binary: Mutex<Option<PathBuf>>,
}

/// The agent drivers a plan run or a chat can name, by id. Shared by `ot-loop` and `ot-chat`.
///
/// Registering a driver probes nothing: its CLI is looked up the first time someone asks
/// ([`Drivers::available`]), so a CLI that is not installed makes its driver unavailable rather
/// than `otd` fail to start.
#[derive(Clone, Default)]
pub struct Drivers {
    drivers: BTreeMap<String, Arc<Entry>>,
    /// `agents.list` results, reused for about a minute.
    statuses: Arc<StatusCache>,
    /// The endpoint and models of the `local` driver, for whoever keeps them current.
    local: LocalModels,
}

impl fmt::Debug for Drivers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.drivers.keys()).finish()
    }
}

impl Drivers {
    /// The real drivers: `claude`, `codex`, `antigravity`, `cursor`, `grok`, `opencode`, `copilot`,
    /// `pi`, `goose`, `cline`, `hermes` and `local` (each CLI on PATH, or `OT_CLAUDE_BIN` / `OT_CODEX_BIN` / `OT_AGY_BIN` /
    /// `OT_CURSOR_BIN` / `OT_GROK_BIN` / `OT_OPENCODE_BIN` / `OT_COPILOT_BIN` /
    /// `OT_PI_BIN` / `OT_GOOSE_BIN` / `OT_CLINE_BIN` / `OT_HERMES_BIN`; `local` runs OpenCode's).
    #[must_use]
    pub fn standard() -> Self {
        let drivers = Self::default();
        let local = Arc::new(LocalDriver::new(drivers.local.clone()));
        drivers
            .with(local::ID, local)
            .with("claude", Arc::new(ClaudeDriver::default()))
            .with("codex", Arc::new(CodexDriver::default()))
            .with("antigravity", Arc::new(AntigravityDriver::default()))
            .with("cursor", Arc::new(CursorDriver::default()))
            .with("grok", Arc::new(GrokDriver::default()))
            .with("opencode", Arc::new(OpencodeDriver::default()))
            .with("copilot", Arc::new(CopilotDriver::default()))
            .with("pi", Arc::new(PiDriver::default()))
            .with("goose", Arc::new(GooseDriver::default()))
            .with("cline", Arc::new(ClineDriver::default()))
            .with("hermes", Arc::new(HermesDriver::default()))
    }

    /// Add (or replace) the driver named `id`.
    #[must_use]
    pub fn with(mut self, id: &str, driver: Arc<dyn AgentDriver>) -> Self {
        self.drivers.insert(
            id.to_owned(),
            Arc::new(Entry {
                driver,
                binary: Mutex::new(None),
            }),
        );
        self
    }

    /// The `local` driver's endpoint and models: set them and its next run and capabilities
    /// follow. Has no effect on a registry without that driver.
    #[must_use]
    pub fn local(&self) -> &LocalModels {
        &self.local
    }

    /// What each driver declares (ADR-24), by driver id: `chat.capabilities`.
    #[must_use]
    pub fn capabilities(&self) -> Vec<DriverCapabilities> {
        self.drivers
            .values()
            .map(|entry| entry.driver.capabilities())
            .collect()
    }

    /// Every driver's CLI and account, probed concurrently with the environment a run would get
    /// and cached for about a minute; by driver id. A probe that fails shows as `unknown`.
    pub async fn statuses(&self) -> Vec<AgentStatus> {
        crate::search_path::settled().await;
        let mut probes = tokio::task::JoinSet::new();
        for (id, entry) in &self.drivers {
            let driver = entry.driver.clone();
            let path = self.resolve_binary(id);
            let cache = self.statuses.clone();
            probes.spawn(async move { cache.status(&SystemHost, driver.as_ref(), path).await });
        }
        let mut statuses = Vec::new();
        while let Some(done) = probes.join_next().await {
            match done {
                Ok(status) => statuses.push(status),
                Err(error) => tracing::warn!(%error, "an agent probe did not finish"),
            }
        }
        statuses.sort_by(|a, b| a.id.cmp(&b.id));
        statuses
    }

    /// The status of the driver named `id` (probed, or reused from the last minute); `None` when
    /// there is no such driver.
    pub async fn status(&self, id: &str) -> Option<AgentStatus> {
        crate::search_path::settled().await;
        let entry = self.drivers.get(id)?;
        let path = self.resolve_binary(id);
        Some(
            self.statuses
                .status(&SystemHost, entry.driver.as_ref(), path)
                .await,
        )
    }

    /// The account the driver named `id` would bill now. A driver that does not exist is
    /// unattributed, as is one whose probe failed: asking never fails.
    pub async fn account(&self, id: &str) -> AgentAccount {
        match self.status(id).await {
            Some(status) => status.account,
            None => AgentAccount::unattributed(UnattributedReason::ProbeFailed),
        }
    }

    /// The driver named `id`.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<Arc<dyn AgentDriver>> {
        self.drivers.get(id).map(|entry| entry.driver.clone())
    }

    /// Where the CLI of the driver named `id` is, looked up now unless already found; `None` when
    /// there is no such driver, it runs no installed CLI, or its CLI is not installed.
    #[must_use]
    pub fn resolve_binary(&self, id: &str) -> Option<PathBuf> {
        let entry = self.drivers.get(id)?;
        let mut binary = entry.binary.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = binary.as_ref() {
            return Some(found.clone());
        }
        let found = entry.driver.binary()?.resolve()?;
        *binary = Some(found.clone());
        Some(found)
    }

    /// Forget every CLI found and every cached status, so the next ask looks again: after the
    /// PATH changed ([`crate::search_path::adopt`]) or on an explicit refresh.
    pub fn forget(&self) {
        for entry in self.drivers.values() {
            *entry.binary.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
        self.statuses.clear();
    }

    /// Whether the driver named `id` can run: it exists and its CLI, if it needs one, is installed.
    #[must_use]
    pub fn available(&self, id: &str) -> bool {
        self.drivers.get(id).is_some_and(|entry| {
            entry.driver.binary().is_none() || self.resolve_binary(id).is_some()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Binary, CommandSpec, Decoder, RunRequest};

    #[derive(Debug)]
    struct Fake(Option<Binary>);

    impl AgentDriver for Fake {
        fn id(&self) -> &'static str {
            "fake"
        }

        fn capabilities(&self) -> DriverCapabilities {
            ClaudeDriver::default().capabilities()
        }

        fn binary(&self) -> Option<Binary> {
            self.0
        }

        fn command(&self, _: &RunRequest) -> Result<CommandSpec, String> {
            Err("never run".to_owned())
        }

        fn decoder(&self) -> Box<dyn Decoder> {
            ClaudeDriver::default().decoder()
        }
    }

    fn with(binary: Option<Binary>) -> Drivers {
        Drivers::default().with("fake", Arc::new(Fake(binary)))
    }

    #[test]
    fn a_missing_cli_is_unavailable_not_an_error() {
        let drivers = with(Some(Binary {
            name: "ot-no-such-agent-cli",
            aliases: &[],
            override_env: "OT_NO_SUCH_AGENT_CLI_BIN",
            install: crate::driver::Install::NONE,
            version_args: &["--version"],
        }));
        assert!(!drivers.available("fake"));
        assert_eq!(drivers.resolve_binary("fake"), None);
        assert!(!drivers.available("nobody"));
    }

    #[test]
    fn a_cli_on_path_is_found_and_kept() {
        let drivers = with(Some(Binary {
            name: "sh",
            aliases: &[],
            override_env: "OT_NO_SUCH_AGENT_CLI_BIN",
            install: crate::driver::Install::NONE,
            version_args: &[],
        }));
        let found = drivers.resolve_binary("fake").expect("sh is on PATH");
        assert!(found.ends_with("sh") && found.is_absolute());
        assert!(drivers.available("fake"));
        assert_eq!(drivers.clone().resolve_binary("fake"), Some(found));
    }

    #[test]
    fn a_driver_without_a_cli_is_always_available() {
        let drivers = with(None);
        assert!(drivers.available("fake"));
        assert_eq!(drivers.resolve_binary("fake"), None);
    }

    #[test]
    fn which_drivers_take_mcp_servers() {
        let mcp: Vec<(String, bool)> = Drivers::standard()
            .capabilities()
            .into_iter()
            .map(|caps| (caps.id, caps.mcp))
            .collect();
        assert_eq!(
            mcp,
            [
                ("antigravity", false),
                ("claude", true),
                ("cline", true),
                ("codex", true),
                ("copilot", true),
                ("cursor", true),
                ("goose", true),
                ("grok", false),
                ("hermes", true),
                ("local", true),
                ("opencode", true),
                ("pi", true),
            ]
            .map(|(id, mcp)| (id.to_owned(), mcp))
        );
    }

    #[test]
    fn which_drivers_run_without_tools() {
        let without: Vec<String> = Drivers::standard()
            .capabilities()
            .into_iter()
            .filter(|caps| caps.no_tools)
            .map(|caps| caps.id)
            .collect();
        assert_eq!(
            without,
            [
                "claude", "copilot", "goose", "grok", "local", "opencode", "pi"
            ]
        );
    }

    #[test]
    fn only_claude_and_codex_take_images() {
        let images: Vec<String> = Drivers::standard()
            .capabilities()
            .into_iter()
            .filter(|caps| caps.images)
            .map(|caps| caps.id)
            .collect();
        assert_eq!(images, ["claude", "codex"]);
    }
}
