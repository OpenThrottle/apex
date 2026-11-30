//! Records agent scenarios with the real CLI into `fixtures/replays/<backend>/`.
//!
//! ```text
//! cargo run -p ot-agents --example record_agent -- [--out DIR] <scenario>...   # or `all`
//! ```
//!
//! `--resanitize` instead re-applies the sanitizer to the recordings already in `--out`, in place,
//! with no CLI run.
//!
//! Runs the installed `claude` (or `$OT_CLAUDE_BIN`) and spends usage: one run per turn, no
//! retries. Scenarios: see `ot_agents::record::scenarios`. Each runs in a fresh temp directory.

use std::path::PathBuf;

use ot_agents::claude::ClaudeDriver;
use ot_agents::record::{record_scenario, resanitize_dir, scenarios};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays/claude");
    let mut wanted: Vec<String> = Vec::new();
    let mut resanitize = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--resanitize" {
            resanitize = true;
        } else if arg == "--out" {
            out = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("--out needs a directory"))?
                .into();
        } else {
            wanted.push(arg);
        }
    }
    if resanitize {
        for (path, changed) in resanitize_dir(&out)? {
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
        all.iter().map(|s| s.slug).collect::<Vec<_>>().join(", ")
    );
    let chosen: Vec<_> = all
        .iter()
        .filter(|s| wanted.iter().any(|w| w == "all" || w == s.slug))
        .collect();
    for name in &wanted {
        anyhow::ensure!(
            name == "all" || all.iter().any(|s| s.slug == name),
            "no scenario {name:?}"
        );
    }

    let driver = ClaudeDriver::default();
    let mut failed = false;
    for scenario in chosen {
        eprintln!("recording {} ({})", scenario.slug, scenario.description);
        match record_scenario(&driver, scenario, &out).await {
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
