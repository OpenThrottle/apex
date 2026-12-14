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

/// Whether otd holds the Screen Recording permission, asked at run start for a plan whose
/// remaining tasks need a screenshot (plan 01a272da). Never asked for a plan that needs none.
pub trait PermissionCheck: Send + Sync + std::fmt::Debug {
    /// `false` only when the permission applies here and is not granted.
    fn screen_recording_granted(&self) -> bool;
}

/// Takes the permission as granted: the default (non-macOS, tests).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AssumeGranted;

impl PermissionCheck for AssumeGranted {
    fn screen_recording_granted(&self) -> bool {
        true
    }
}

/// Why a run is refused for lack of Screen Recording: the exact entry and the stale-signature fix.
#[must_use]
pub fn screen_recording_refusal() -> String {
    "a task of this plan needs a screenshot, and Screen Recording is not granted to otd: switch on \
     OpenThrottle in System Settings > Privacy & Security > Screen & System Audio Recording, then \
     run the plan again. If OpenThrottle is already switched on in Screen Recording, its entry is \
     from an earlier signing certificate. Use Reset and ask in OpenThrottle > Settings > \
     Permissions (or run `tccutil reset ScreenCapture ai.openthrottle.apex.dioxus`)."
        .to_owned()
}
