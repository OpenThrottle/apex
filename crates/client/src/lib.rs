//! Typed client for the daemon's API over a Unix socket or TCP+TLS.
//!
//! Empty until a plan task gives it work; it exists so the dependency graph is real from day one.

// Placeholder edges: they make the dependency graph real before any code uses it. Delete each
// line once the crate imports from that dependency for real.
use ot_api as _;
