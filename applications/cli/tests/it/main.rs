//! `ot` integration tests: each runs the built binary.
//!
//! They run on Windows too; the few tests that cannot are marked `#[cfg(unix)]` and listed in
//! docs/windows.md (plan 01a291c5).

mod ask;
mod automation_runs;
#[path = "../../../../tests/support/bins.rs"]
mod bins;
mod browser;
mod command_automations;
mod device;
mod hook;
mod loop_cmd;
mod run_labels;
mod skill_usage;
mod step;
mod terminal_pages;
#[cfg(unix)]
mod triage;
