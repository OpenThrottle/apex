//! The start-of-run check that a run's driver can run at all, so a run fails fast with a fix to
//! apply instead of mid-task, and before it gets a worktree.

use std::fmt;

use ot_agents::Drivers;

use crate::forge::BoxFuture;

/// Whether the driver named `id` can run now. `Err` is the reason, for people.
///
/// The runner asks before it makes a worktree; tests give it a stub.
pub trait DriverCheck: fmt::Debug + Send + Sync {
    fn check<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), String>>;
}

/// The real check: the registry's `agents.list` status for the driver. An id no driver has, a CLI
/// that is not installed and a login the CLI says is gone fail it; a login status the probe could
/// not read does not.
#[derive(Clone, Debug)]
pub struct RegistryCheck(pub Drivers);

impl DriverCheck for RegistryCheck {
    fn check<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            match self.0.status(id).await {
                None => Err(format!("no agent driver named {id:?}")),
                Some(status) => status.blocker().map_or(Ok(()), Err),
            }
        })
    }
}

/// Whether a browser is installed for a run that may have one, asked as the attempt starts.
pub trait BrowserCheck: Send + Sync + std::fmt::Debug {
    fn installed(&self) -> bool;
}

/// Takes the runner's [`McpContext`](ot_agents::mcp::McpContext) at its word: the default.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AssumeBrowser;

impl BrowserCheck for AssumeBrowser {
    fn installed(&self) -> bool {
        true
    }
}
