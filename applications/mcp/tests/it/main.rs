//! The crate's integration tests, one module per area, linked as a single `it` binary.
//!
//! They run on Windows too; the few tests that cannot are marked `#[cfg(unix)]` and listed in
//! docs/windows.md (plan 01a291c5).

mod automations;
#[path = "../../../../tests/support/bins.rs"]
mod bins;
mod browser;
mod devices;
mod http;
mod machine;
mod plan_arguments;
mod pr_sharing;
mod pull_requests;
mod request_secret;
mod session;
mod task_outcomes;
mod themes;
mod toolsets;
