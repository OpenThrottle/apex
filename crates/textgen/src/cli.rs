//! The default generator: the user's signed-in agent CLI, on its cheapest fast model. No API key,
//! no extra account: it bills the same login a chat would.
//!
//! A generation is one non-interactive run with no tools where the CLI can do that
//! (`DriverCapabilities::no_tools`; elsewhere default permissions, under which a headless run
//! refuses all but reading), no MCP servers, in a scratch directory so no repository's agent files
//! are read, and at the CLI's lowest effort.

use std::path::PathBuf;
use std::sync::Arc;

use ot_agents::{AgentEvent, Drivers, Outcome, PermissionMode, RunRequest, Session};
use ot_api::domain::{LoginStatus, McpResolution};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{GenError, GenFuture, Generator, Prompt};

/// The drivers tried, in order, when settings leave the choice to `otd`.
pub const PREFERENCE: [&str; 6] = [
    "claude",
    "codex",
    "cursor",
    "opencode",
    "copilot",
    "antigravity",
];

/// The cheapest fast model of the driver `id`, in its CLI's own vocabulary; `None` keeps the
/// CLI's default. Not every CLI's own list includes it (Claude's composer offers no Haiku), but
/// each CLI accepts it.
#[must_use]
pub fn fast_model(id: &str) -> Option<&'static str> {
    match id {
        "claude" => Some("haiku"),
        "codex" => Some("gpt-5.6-luna"),
        "cursor" | "copilot" => Some("auto"),
        "opencode" => Some("opencode/deepseek-v4.1-flash-free"),
        _ => None,
    }
}

/// A generator that runs the agent CLI `driver` once per generation.
#[derive(Clone, Debug)]
pub struct CliGenerator {
    drivers: Drivers,
    driver: String,
    model: Option<String>,
    scratch: PathBuf,
}

impl CliGenerator {
    /// Generate with the driver `driver`, on `model` (its [`fast_model`] when `None`).
    #[must_use]
    pub fn new(drivers: Drivers, driver: impl Into<String>, model: Option<String>) -> Self {
        let driver = driver.into();
        let model = model
            .filter(|m| !m.trim().is_empty())
            .or_else(|| fast_model(&driver).map(str::to_owned));
        Self {
            drivers,
            driver,
            model,
            scratch: std::env::temp_dir().join("openthrottle-textgen"),
        }
    }

    /// Generate on the driver's default model instead of its [`fast_model`].
    #[must_use]
    pub fn on_default_model(mut self) -> Self {
        self.model = None;
        self
    }

    /// The first driver in [`PREFERENCE`] whose CLI is installed and not known to be logged out,
    /// as a generator; `None` when there is none.
    pub async fn automatic(drivers: &Drivers) -> Option<Self> {
        ot_agents::search_path::settled().await;
        for id in PREFERENCE {
            if !drivers.available(id) {
                continue;
            }
            let Some(status) = drivers.status(id).await else {
                continue;
            };
            if status.installed && status.login != LoginStatus::Unauthenticated {
                return Some(Self::new(drivers.clone(), id, None));
            }
        }
        None
    }

    /// The driver id it runs.
    #[must_use]
    pub fn driver(&self) -> &str {
        &self.driver
    }

    /// The request a generation sends.
    fn request(&self, prompt: &Prompt, effort: Option<String>) -> RunRequest {
        RunRequest {
            session: Session::New(Uuid::now_v7()),
            model: self.model.clone(),
            permission: PermissionMode::Default,
            effort,
            append_system_prompt: Some(prompt.system.clone()),
            cwd: Some(self.scratch.clone()),
            partial: false,
            mcp: Some(McpResolution::default()),
            no_tools: true,
            ..RunRequest::new(prompt.user.clone(), Uuid::now_v7())
        }
    }

    async fn run(&self, prompt: &Prompt) -> Result<String, GenError> {
        ot_agents::search_path::settled().await;
        let driver: Arc<dyn ot_agents::AgentDriver> =
            self.drivers.get(&self.driver).ok_or_else(|| {
                GenError::Unavailable(format!("there is no agent named {}", self.driver))
            })?;
        if !self.drivers.available(&self.driver) {
            return Err(GenError::Unavailable(format!(
                "{} is not installed",
                driver.capabilities().name
            )));
        }
        let traits = driver.traits();
        let effort = driver.capabilities().efforts.first().cloned();
        let request = self.request(prompt, effort).adapted(&traits);
        driver.before_run().await.map_err(GenError::Unavailable)?;
        let mut spec = driver.command(&request).map_err(GenError::Failed)?;
        if let Some(path) = self.drivers.resolve_binary(&self.driver) {
            spec.program = path.into_os_string();
        }
        std::fs::create_dir_all(&self.scratch)
            .map_err(|err| GenError::Failed(format!("creating a scratch directory: {err}")))?;
        let (events, mut received) = mpsc::unbounded_channel();
        ot_agents::process::run_request(driver.as_ref(), &request, spec, events, None)
            .await
            .map_err(|err| GenError::Failed(err.to_string()))?;
        let mut texts = Vec::new();
        let mut finished = None;
        while let Some(event) = received.recv().await {
            match event {
                AgentEvent::Text(text) => texts.push(text),
                AgentEvent::Finished {
                    outcome, result, ..
                } => finished = Some((outcome, result)),
                _ => {}
            }
        }
        match finished {
            Some((Outcome::Success, result)) => Ok(result
                .filter(|r| !r.trim().is_empty())
                .unwrap_or_else(|| texts.join("\n"))),
            Some((Outcome::Error { message } | Outcome::ContextOverflow { message }, _)) => {
                Err(GenError::Failed(message))
            }
            Some((Outcome::UsageLimited(_), _)) => Err(GenError::Failed(
                "the agent's usage limit is reached".to_owned(),
            )),
            None => Err(GenError::Failed(
                "the agent ended without an answer".to_owned(),
            )),
        }
    }
}

impl Generator for CliGenerator {
    fn label(&self) -> String {
        match &self.model {
            Some(model) => format!("{} · {model}", self.driver),
            None => self.driver.clone(),
        }
    }

    fn complete<'a>(&'a self, prompt: &'a Prompt) -> GenFuture<'a> {
        Box::pin(self.run(prompt))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TextContext, TextKind};

    #[test]
    fn every_preferred_driver_is_a_standard_one() {
        let drivers = Drivers::standard();
        for id in PREFERENCE {
            assert!(drivers.get(id).is_some(), "{id}");
        }
    }

    #[test]
    fn the_fast_model_is_the_default_and_an_explicit_one_wins() {
        let drivers = Drivers::standard();
        assert_eq!(
            CliGenerator::new(drivers.clone(), "claude", None).label(),
            "claude · haiku"
        );
        assert_eq!(
            CliGenerator::new(drivers.clone(), "claude", Some("sonnet".to_owned())).label(),
            "claude · sonnet"
        );
        assert_eq!(
            CliGenerator::new(drivers, "antigravity", Some(" ".to_owned())).label(),
            "antigravity"
        );
    }

    #[test]
    fn a_generation_runs_without_tools_servers_or_a_repository() -> anyhow::Result<()> {
        let drivers = Drivers::standard();
        let generator = CliGenerator::new(drivers.clone(), "claude", None);
        let prompt = Prompt::new(TextKind::Title, &TextContext::new("why won't otd start"));
        let request = generator.request(&prompt, Some("low".to_owned()));
        assert_eq!(request.prompt, "why won't otd start");
        assert_eq!(request.model.as_deref(), Some("haiku"));
        assert_eq!(request.permission, PermissionMode::Default);
        assert_eq!(request.mcp, Some(McpResolution::default()));
        assert_eq!(request.cwd.as_ref(), Some(&generator.scratch));
        assert!(request.no_tools);
        assert!(!request.partial);
        let driver = drivers
            .get("claude")
            .ok_or_else(|| anyhow::anyhow!("no claude driver"))?;
        let spec = driver
            .command(&request)
            .map_err(|err| anyhow::anyhow!(err))?;
        let args: Vec<String> = spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.windows(2).any(|w| w == ["--model", "haiku"]));

        // Every driver that says it can run without tools is told to, by its own means.
        for capabilities in drivers.capabilities() {
            let id = capabilities.id.as_str();
            // `local` has no endpoint to run on here, and is `opencode` underneath; `cline`,
            // `goose` and `hermes` run only with full access, so they write no text.
            if ["local", "cline", "goose", "hermes"].contains(&id) {
                continue;
            }
            let generator = CliGenerator::new(drivers.clone(), id, None);
            let driver = drivers
                .get(id)
                .ok_or_else(|| anyhow::anyhow!("no {id} driver"))?;
            let spec = driver
                .command(&generator.request(&prompt, capabilities.efforts.first().cloned()))
                .map_err(|err| anyhow::anyhow!(err))?;
            let args: Vec<_> = spec.args.iter().map(|a| a.to_string_lossy()).collect();
            let passes = |wanted: &[&str]| args.windows(wanted.len()).any(|w| w == wanted);
            let told = match id {
                "claude" => passes(&["--tools", "", "--mcp-config"]),
                "copilot" => passes(&["--available-tools="]),
                "grok" => passes(&[
                    "--tools",
                    "todo_write",
                    "--disallowed-tools",
                    "todo_write,search_tool,use_tool",
                ]),
                "pi" => passes(&["--no-tools", "--no-mcp", "--no-skills"]),
                "opencode" => spec.env.iter().any(|(name, value)| {
                    name == "OPENCODE_CONFIG_CONTENT"
                        && value == r#"{"permission":{"*":"deny"},"automations":false}"#
                }),
                _ => false,
            };
            assert_eq!(told, capabilities.no_tools, "{id}: {args:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_unknown_driver_is_unavailable() {
        let generator = CliGenerator::new(Drivers::default(), "nope", None);
        let prompt = Prompt::new(TextKind::Title, &TextContext::new("x"));
        assert!(matches!(
            generator.complete(&prompt).await,
            Err(GenError::Unavailable(_))
        ));
    }
}
