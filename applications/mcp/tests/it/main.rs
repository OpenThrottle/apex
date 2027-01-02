//! The crate's integration tests, one module per area, linked as a single `it` binary.

mod automations;
#[path = "../../../../tests/support/bins.rs"]
mod bins;
mod browser;
mod devices;
mod feedback;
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
