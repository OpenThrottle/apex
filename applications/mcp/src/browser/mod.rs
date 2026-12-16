//! `ot-mcp --browser`: the browser tools (plan 01a25310), served on their own, with none of the OT
//! tools. Offered to an agent as the `browser` MCP server (`mcp__browser__<tool>`).
//!
//! `otd` owns the one browser process on the dedicated profile; this process asks it for the DevTools
//! port (`browser.ensure`) and drives the browser over a websocket itself. Each process opens its own
//! tabs, lists and switches only those, and closes them when it exits, so two agents share the
//! profile's cookies and nothing else.
//!
//! A loop run's process (`--run-grant`, plan 01a2631d) is also held to the run's own site list,
//! which `otd` keeps under the grant it issued, and stops serving, closing its tabs, when the run's
//! grant ends.
//!
//! Each process with a grant (a thread's turn has one too, plan 01a27bad) attaches to `otd` with
//! `browser.agentTabs.attach` and reports every tab it opens, moves on in and closes, so the user
//! can watch it: `otd` lists them under the grant's chat or run until the process exits.
//!
//! Page content is untrusted: every text result is wrapped by [`untrusted`]. The server has no file,
//! shell or download tool, opens only `http` and `https` URLs, and does not hide that it is automated.

mod page;
mod session;
mod tools;

#[cfg(test)]
mod tests;

pub(crate) use session::Session;
pub(crate) use tools::tools;

/// The marker every text result wears: shared with the composer's page chips (`ot-domain`).
pub(crate) use ot_client::domain::{untrusted, untrusted_from};
