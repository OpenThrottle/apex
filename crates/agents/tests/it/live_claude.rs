//! What the real `claude` says is left of this machine's own plan. It spends no model turn and may take
//! a minute, so it is ignored by default:
//! `cargo nextest run --workspace --run-ignored only -E 'package(ot-agents) & test(/^live_claude::/)'`.
//! A real turn is the daemon's `loop_runs` test (`crates/AGENTS.md`, *Live driver tests*).

use ot_agents::{Drivers, LimitsAnswer};
use ot_api::domain::LimitsGap;

/// Nothing of the account is printed.
#[tokio::test]
#[ignore = "asks the real claude CLI for its login's limits"]
async fn the_limits_are_read_with_the_local_login() -> anyhow::Result<()> {
    match Drivers::standard().limits("claude").await {
        Some(LimitsAnswer::Read { reading, .. }) => {
            anyhow::ensure!(!reading.windows.is_empty(), "no window: {reading:?}");
            println!("{reading:?}");
        }
        Some(LimitsAnswer::NotAsked(LimitsGap::ApiKey)) => {}
        Some(LimitsAnswer::Failed { message, .. }) => anyhow::bail!(message),
        other => anyhow::bail!("claude was not asked: {other:?}"),
    }
    Ok(())
}
