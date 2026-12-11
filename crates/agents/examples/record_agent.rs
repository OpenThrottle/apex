//! Records agent scenarios with the real CLI into `fixtures/replays/<backend>/`.
//!
//! ```text
//! cargo run -p ot-agents --example record_agent -- [--out DIR] <driver> <scenario>...   # or `all`
//! ```
//!
//! `<driver>` is `claude`, `codex`, `antigravity`, `cursor`, `grok`, `opencode`, `copilot`, `pi`, `goose`, `cline`, `hermes` or `local`; recordings go to `fixtures/replays/<driver>/`
//! unless `--out` says otherwise. `--resanitize` instead re-applies the sanitizer to the
//! recordings already in the output directory, in place, with no CLI run.
//!
//! Runs the driver's installed CLI (`claude`, `codex`, `agy`, `cursor-agent`, `grok`, `opencode`, `copilot`, `pi`, `goose`, `cline` or `hermes`, or the `OT_*_BIN` override) and
//! spends usage: one run per turn, no retries. Scenarios: see `ot_agents::record::scenarios`.
//! Each runs in a fresh temp directory.
//!
//! `local` runs OpenCode on an OpenAI-compatible endpoint: Ollama's own
//! (`http://localhost:11434/v1`) unless `OT_RECORD_LOCAL_BASE_URL` names another. The server must be
//! running and serve the profile's model. It spends no usage, but a turn can take minutes.

use std::path::PathBuf;

use ot_agents::AgentDriver;
use ot_agents::antigravity::AntigravityDriver;
use ot_agents::claude::ClaudeDriver;
use ot_agents::cline::ClineDriver;
use ot_agents::codex::CodexDriver;
use ot_agents::copilot::CopilotDriver;
use ot_agents::cursor::CursorDriver;
use ot_agents::goose::GooseDriver;
use ot_agents::grok::GrokDriver;
use ot_agents::hermes::HermesDriver;
use ot_agents::local::{LocalDriver, LocalEndpoint, LocalModels};
use ot_agents::opencode::OpencodeDriver;
use ot_agents::pi::PiDriver;
use ot_agents::record::{record_scenario, resanitize_dir, scenarios};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut out: Option<PathBuf> = None;
    let mut wanted: Vec<String> = Vec::new();
    let mut resanitize = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--resanitize" {
            resanitize = true;
        } else if arg == "--out" {
            out = Some(
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("--out needs a directory"))?
                    .into(),
            );
        } else {
            wanted.push(arg);
        }
    }
    anyhow::ensure!(
        !wanted.is_empty(),
        "usage: record_agent [--out DIR] [--resanitize] <claude|codex|antigravity|cursor|grok|opencode|copilot|pi|goose|cline|hermes|local> <scenario>...|all"
    );
    let driver_id = wanted.remove(0);
    let driver: Box<dyn AgentDriver> = match driver_id.as_str() {
        "claude" => Box::new(ClaudeDriver::default()),
        "codex" => Box::new(CodexDriver::default()),
        "antigravity" => Box::new(AntigravityDriver::default()),
        "cursor" => Box::new(CursorDriver::default()),
        "grok" => Box::new(GrokDriver::default()),
        "opencode" => Box::new(OpencodeDriver::default()),
        "copilot" => Box::new(CopilotDriver::default()),
        "pi" => Box::new(PiDriver::default()),
        "goose" => Box::new(GooseDriver::default()),
        "cline" => Box::new(ClineDriver::default()),
        "hermes" => Box::new(HermesDriver::default()),
        "local" => {
            // The model is each request's (the profile's); the driver needs only the endpoint.
            let models = LocalModels::default();
            models.set_endpoint(Some(LocalEndpoint {
                base_url: std::env::var("OT_RECORD_LOCAL_BASE_URL")
                    .unwrap_or_else(|_| "http://localhost:11434/v1".to_owned()),
                api_key: None,
            }));
            Box::new(LocalDriver::new(models))
        }
        other => {
            anyhow::bail!(
                "no driver {other:?}; use claude, codex, antigravity, cursor, grok, opencode, copilot, pi, goose, cline, hermes or local"
            )
        }
    };
    let out = out.unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/replays")
            .join(&driver_id)
    });
    if resanitize {
        for (path, changed) in resanitize_dir(&driver_id, &out)? {
            eprintln!(
                "{} {}",
                if changed { "changed  " } else { "unchanged" },
                path.display()
            );
        }
        return Ok(());
    }
    let all = scenarios();
    anyhow::ensure!(
        !wanted.is_empty(),
        "name scenarios to record, or `all`: {}",
        all.iter()
            .filter(|s| s.is_for(&driver_id))
            .map(|s| s.slug)
            .collect::<Vec<_>>()
            .join(", ")
    );
    // `all` is every scenario of this driver; a scenario of another driver is refused by name.
    let chosen: Vec<_> = all
        .iter()
        .filter(|s| s.is_for(&driver_id))
        .filter(|s| wanted.iter().any(|w| w == "all" || w == s.slug))
        .collect();
    for name in &wanted {
        anyhow::ensure!(
            name == "all" || chosen.iter().any(|s| s.slug == name),
            "no scenario {name:?} for {driver_id}"
        );
    }

    let mut failed = false;
    for scenario in chosen {
        eprintln!("recording {} ({})", scenario.slug, scenario.description);
        match record_scenario(driver.as_ref(), scenario, &out).await {
            Ok(files) => {
                for file in files {
                    eprintln!("  wrote {}", file.display());
                }
            }
            Err(error) => {
                failed = true;
                eprintln!("  FAILED: {error}");
            }
        }
    }
    anyhow::ensure!(
        !failed,
        "some scenarios failed; nothing was written for them"
    );
    Ok(())
}
