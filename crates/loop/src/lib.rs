//! The OT Loop: plan-run orchestration over jobs and agents.
//!
//! Empty until a plan task gives it work; it exists so the dependency graph is real from day one.

// Placeholder edges: they make the dependency graph real before any code uses it. Delete each
// line once the crate imports from that dependency for real.
use ot_agents as _;
use ot_jobs as _;
use ot_search as _;
use ot_store as _;
