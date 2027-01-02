//! The registry of agent drivers, by id.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::SystemTime;

use ot_api::domain::{
    AgentAccount, AgentModels, AgentStatus, DriverCapabilities, ModelOverrides, UnattributedReason,
};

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
use crate::model_overrides;
use crate::opencode::OpencodeDriver;
use crate::pi::PiDriver;

/// One registered driver and, once found, where its CLI is.
struct Entry {
    driver: Arc<dyn AgentDriver>,
    /// Kept only once found: a CLI installed while `otd` runs is picked up on the next ask.
    /// [`Drivers::forget`] clears it.
    binary: Mutex<Option<PathBuf>>,
    /// The version its CLI printed last, for [`Drivers::version_refusal`]: reused while the CLI's
    /// file is unchanged, so an update is seen on the next run.
    version: Mutex<Option<SeenVersion>>,
}

/// A version line a CLI printed, and the file it came from as it was then.
struct SeenVersion {
    path: PathBuf,
    modified: SystemTime,
    line: String,
}

/// When the file at `path` (through its symlinks) last changed; `None` when that cannot be read.
fn modified(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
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
    /// The user's added and renamed models, for whoever saves them.
    overrides: Arc<RwLock<ModelOverrides>>,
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
                version: Mutex::new(None),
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

    /// What each driver declares (ADR-24), by driver id, with the user's added and renamed
    /// models: `chat.capabilities`.
    #[must_use]
    pub fn capabilities(&self) -> Vec<DriverCapabilities> {
        self.drivers
            .values()
            .map(|entry| self.with_overrides(entry.driver.capabilities()))
            .collect()
    }

    /// What people call the driver named `id`: its id when no driver has it.
    #[must_use]
    pub fn name_of(&self, id: &str) -> String {
        self.drivers
            .get(id)
            .map_or_else(|| id.to_owned(), |entry| entry.driver.capabilities().name)
    }

    /// [`Self::capabilities`] of the driver named `id`.
    #[must_use]
    pub fn capabilities_of(&self, id: &str) -> Option<DriverCapabilities> {
        self.drivers
            .get(id)
            .map(|entry| self.with_overrides(entry.driver.capabilities()))
    }

    fn with_overrides(&self, mut caps: DriverCapabilities) -> DriverCapabilities {
        let models = std::mem::take(&mut caps.models);
        caps.models = model_overrides::merged(&caps.id, models, &self.model_overrides());
        caps
    }

    /// The user's added and renamed models as they are now.
    #[must_use]
    pub fn model_overrides(&self) -> ModelOverrides {
        self.overrides
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Replace the user's added and renamed models: every capability asked from now on has them.
    pub fn set_model_overrides(&self, overrides: ModelOverrides) {
        *self
            .overrides
            .write()
            .unwrap_or_else(PoisonError::into_inner) = overrides;
    }

    /// Each agent's list as Settings › Models shows it.
    #[must_use]
    pub fn agent_models(&self) -> Vec<AgentModels> {
        let overrides = self.model_overrides();
        self.drivers
            .values()
            .map(|entry| {
                let caps = entry.driver.capabilities();
                AgentModels {
                    models: model_overrides::listed(&caps.id, &caps.models, &overrides),
                    driver: caps.id,
                    driver_name: caps.name,
                }
            })
            .collect()
    }

    /// Whether the driver itself lists `model`, without the user's changes.
    #[must_use]
    pub fn lists_model(&self, driver: &str, model: &str) -> bool {
        self.drivers.get(driver).is_some_and(|entry| {
            entry
                .driver
                .capabilities()
                .models
                .iter()
                .any(|m| m.id == model)
        })
    }

    /// The model of `caps` that a chat saved on `model` runs on: `model` itself when `caps` lists
    /// it (the user's added models included), else the one its driver maps it to
    /// ([`AgentDriver::listed_model`]). `None` when `caps` lists neither.
    #[must_use]
    pub fn listed_model(&self, caps: &DriverCapabilities, model: &str) -> Option<String> {
        let listed = |id: &str| caps.models.iter().any(|option| option.id == id);
        if listed(model) {
            return Some(model.to_owned());
        }
        self.drivers
            .get(&caps.id)?
            .driver
            .listed_model(model)
            .filter(|id| listed(id))
    }

    /// `message`, a failed turn's error on `model`, naming the model and where to fix it when the
    /// user added that model and the error reads as the CLI refusing it: it speaks of a model, or
    /// the CLI gave no result at all (`refused_without_result`).
    #[must_use]
    pub fn explain_added_model(
        &self,
        driver: &str,
        model: Option<&str>,
        message: String,
        refused_without_result: bool,
    ) -> String {
        let Some(model) = model.filter(|model| !self.lists_model(driver, model)) else {
            return message;
        };
        let added = self
            .model_overrides()
            .models
            .iter()
            .any(|own| own.driver == driver && own.id == model);
        let lower = message.to_lowercase();
        if !added
            || !(refused_without_result
                || lower.contains("model")
                || lower.contains(&model.to_lowercase()))
        {
            return message;
        }
        let name = self
            .drivers
            .get(driver)
            .map_or_else(|| driver.to_owned(), |e| e.driver.capabilities().name);
        format!(
            "{message}\n\n\"{model}\" is a model you added. If {name} does not know it, fix or \
             remove it in Settings › Models."
        )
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

    /// Ask the CLI of the driver named `id` how much of its subscription is left
    /// ([`crate::account::limits::read`]); `None` when there is no such driver. Starts the CLI every
    /// time, so whoever calls it decides how often, and whether the user allowed it.
    pub async fn limits(&self, id: &str) -> Option<crate::LimitsAnswer> {
        crate::search_path::settled().await;
        let entry = self.drivers.get(id)?;
        let path = self.resolve_binary(id);
        Some(
            crate::account::limits::read(&SystemHost, entry.driver.as_ref(), path.as_deref()).await,
        )
    }

    /// The driver named `id`.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<Arc<dyn AgentDriver>> {
        self.drivers.get(id).map(|entry| entry.driver.clone())
    }

    /// What the allowed command `entry` grants on the driver named `id`
    /// ([`crate::express_allowed_command`]), so the automation store, the editor and the permission
    /// card show and refuse an entry the same way; `None` when there is no such driver.
    #[must_use]
    pub fn express_allowed_command(
        &self,
        id: &str,
        entry: &str,
    ) -> Option<crate::AllowedCommandForm> {
        let entry_driver = self.drivers.get(id)?;
        Some(crate::express_allowed_command(
            entry_driver.driver.as_ref(),
            entry,
        ))
    }

    /// The guard's form on the driver named `id` ([`crate::driver_guard`]); `None` when there is
    /// no such driver, or it declares no form.
    #[must_use]
    pub fn guard(&self, id: &str) -> Option<crate::DriverGuard> {
        self.drivers.get(id)?;
        crate::driver_guard(id)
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

    /// Why a run on the driver named `id` must not start, by its CLI's version, for people: the
    /// installed CLI is one the driver does not support ([`AgentDriver::unsupported_version`]),
    /// or its version cannot be read and the driver refuses that
    /// ([`AgentDriver::unreadable_version`]). Asked before every run and thread turn; only a
    /// [`AgentDriver::version_gated`] driver spawns its CLI for it, once per change of the file.
    /// `None` when the run may start, and for no such driver or a CLI that is not installed.
    pub async fn version_refusal(&self, id: &str) -> Option<String> {
        let entry = self.drivers.get(id)?;
        let driver = entry.driver.as_ref();
        if !driver.version_gated() {
            return None;
        }
        let line = self.version_line(id).await;
        crate::account::version_refusal(driver, line.as_deref())
    }

    /// Why the installed CLI of the driver named `id` cannot fork a session natively
    /// ([`AgentDriver::fork_unsupported`]), for people; `None` when it can, and for a driver that
    /// forks on any version. The chat then forks through the handoff history instead.
    pub async fn fork_refusal(&self, id: &str) -> Option<String> {
        let entry = self.drivers.get(id)?;
        let driver = entry.driver.as_ref();
        if !driver.fork_version_gated() {
            return None;
        }
        let line = self.version_line(id).await?;
        driver.fork_unsupported(&line)
    }

    /// The version line the driver's CLI prints, cached while the file is unchanged.
    async fn version_line(&self, id: &str) -> Option<String> {
        let entry = self.drivers.get(id)?;
        let driver = entry.driver.as_ref();
        crate::search_path::settled().await;
        let path = self.resolve_binary(id)?;
        let stamp = modified(&path);
        let cached = {
            let seen = entry.version.lock().unwrap_or_else(PoisonError::into_inner);
            seen.as_ref()
                .filter(|seen| seen.path == path && Some(seen.modified) == stamp)
                .map(|seen| seen.line.clone())
        };
        match cached {
            Some(line) => Some(line),
            None => {
                let line = crate::account::version(&SystemHost, driver, &path).await;
                // A version that could not be read is asked again next time.
                if let (Some(line), Some(modified)) = (&line, stamp) {
                    *entry.version.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some(SeenVersion {
                            path: path.clone(),
                            modified,
                            line: line.clone(),
                        });
                }
                line
            }
        }
    }

    /// Forget every CLI found and every cached status, so the next ask looks again: after the
    /// PATH changed ([`crate::search_path::adopt`]) or on an explicit refresh.
    pub fn forget(&self) {
        for entry in self.drivers.values() {
            *entry.binary.lock().unwrap_or_else(PoisonError::into_inner) = None;
            *entry.version.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
        self.statuses.clear();
    }

    /// Have every driver remove what it keeps for the sessions `session_ids`
    /// ([`AgentDriver::forget_session`]): their thread or run is gone. A driver that keeps nothing
    /// for an id ignores it, so the ids need not say whose they are. A failure is logged, never
    /// returned: it must not undo the removal that called this.
    pub fn forget_sessions<S: AsRef<str>>(&self, session_ids: &[S]) {
        for entry in self.drivers.values() {
            for id in session_ids {
                let id = id.as_ref();
                if let Err(err) = entry.driver.forget_session(id) {
                    tracing::warn!(driver = entry.driver.id(), session = id, %err, "could not remove a session's folder");
                }
            }
        }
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
    fn a_saved_model_is_mapped_only_when_it_is_not_listed_itself() {
        let drivers = Drivers::standard().with("fake", Arc::new(Fake(None)));
        let mapped = |model: &str| {
            let caps = drivers.capabilities_of("claude").expect("claude");
            drivers.listed_model(&caps, model)
        };
        assert_eq!(mapped("opus").as_deref(), Some("opus"));
        assert_eq!(mapped("claude-sonnet-5-5").as_deref(), Some("sonnet"));
        assert_eq!(mapped("claude-haiku-5-5"), None);
        // The user added that exact version: it is what the chat ran on.
        drivers.set_model_overrides(ModelOverrides {
            models: vec![ot_api::domain::ModelOverride {
                driver: "claude".to_owned(),
                id: "claude-sonnet-5-5".to_owned(),
                name: None,
                context_window: None,
            }],
            removed: Vec::new(),
        });
        assert_eq!(
            mapped("claude-sonnet-5-5").as_deref(),
            Some("claude-sonnet-5-5")
        );

        // A driver with no mapping of its own knows only the ids it lists.
        let fake = Fake(None);
        assert_eq!(fake.listed_model("opus").as_deref(), Some("opus"));
        assert_eq!(fake.listed_model("claude-opus-5-5"), None);
    }

    #[test]
    fn a_refused_added_model_is_named_and_points_to_the_setting() {
        let drivers = Drivers::standard();
        drivers.set_model_overrides(ModelOverrides {
            models: vec![ot_api::domain::ModelOverride {
                driver: "claude".to_owned(),
                id: "claude-x".to_owned(),
                name: None,
                context_window: None,
            }],
            removed: Vec::new(),
        });
        let said = |model, message: &str, silent| {
            drivers.explain_added_model("claude", model, message.to_owned(), silent)
        };
        let refused = said(Some("claude-x"), "model not found", false);
        assert!(refused.contains("\"claude-x\"") && refused.contains("Settings › Models"));
        assert!(said(Some("claude-x"), "no result", true).contains("Settings › Models"));
        assert_eq!(said(Some("claude-x"), "disk full", false), "disk full");
        assert_eq!(
            said(Some("opus"), "model not found", false),
            "model not found"
        );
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
            ["claude", "copilot", "grok", "local", "opencode", "pi"]
        );
    }

    #[test]
    fn every_driver_but_local_takes_images() {
        let without: Vec<String> = Drivers::standard()
            .capabilities()
            .into_iter()
            .filter(|caps| !caps.images)
            .map(|caps| caps.id)
            .collect();
        assert_eq!(without, ["local"]);
    }
}
