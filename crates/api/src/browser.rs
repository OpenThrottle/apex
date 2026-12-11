//! Wire types for the dedicated browser profile (plan 01a25310): where the profile lives, which
//! browser is installed, and whether the one `otd` started is running. Never cookies or tokens: the
//! daemon does not read them.

use ot_domain::DEFAULT_BROWSER_ROOT;
use serde::{Deserialize, Serialize};

/// The variable `ot-mcp --browser --run-grant` reads its run's grant from (plan 01a2631d): an
/// opaque token `otd` issued, which it shows `browser.ensure` and `browser.checkGrant`.
pub const BROWSER_GRANT_ENV: &str = "OT_BROWSER_GRANT";

/// An installed Chromium-family browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInstall {
    /// "Google Chrome", "Microsoft Edge".
    pub name: String,
    /// The executable `otd` launches.
    pub path: String,
}

/// Where the profile folder is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserLocation {
    /// What is stored (`browser.location`); `None` uses the default.
    pub stored: Option<String>,
    /// What applies: the stored value, else the default. `~` is unexpanded.
    pub effective: String,
    /// `~/.openthrottle/browser`.
    pub default: String,
    /// `effective` with `~` expanded: the folder on disk.
    pub folder: String,
}

impl BrowserLocation {
    /// The location for a stored value (`None` when unset), `folder` being its expansion.
    #[must_use]
    pub fn new(stored: Option<String>, folder: String) -> Self {
        let default = DEFAULT_BROWSER_ROOT.to_owned();
        Self {
            effective: stored.clone().unwrap_or_else(|| default.clone()),
            stored,
            default,
            folder,
        }
    }
}

/// `browser.status`: the profile, the browser and whether it runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserStatus {
    /// The browser `otd` would launch. `None` is a normal state (no Chromium-family browser is
    /// installed), not an error.
    pub installed: Option<BrowserInstall>,
    pub profile: BrowserLocation,
    /// A browser is running on the profile: one `otd` started, or one its lock names.
    pub running: bool,
    /// The DevTools port Chrome wrote to the profile's `DevToolsActivePort`, while one is running.
    pub debugging_port: Option<u16>,
    /// The profile folder exists and holds something: the browser was opened on it at least once.
    /// `false` means no site can be signed in yet. The daemon never looks at what is inside.
    #[serde(default)]
    pub profile_used: bool,
    /// The sites an agent's browser may open (`browser.allowedSites`); empty allows any site.
    #[serde(default)]
    pub allowed_sites: Vec<String>,
}

/// `browser.open`: what opening the sign-in window did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserOpened {
    /// The profile's browser was already running and was asked for a new window, not started.
    pub new_window: bool,
    pub status: BrowserStatus,
}

/// `browser.ensure`: where the running browser listens for DevTools. Agents get this, and the port is
/// all they get: `ot-mcp --browser` connects to `ws://127.0.0.1:<port>` itself, so `otd` never relays
/// or reads a page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserEndpoint {
    /// The DevTools port, from the profile's `DevToolsActivePort`.
    pub port: u16,
    /// The sites the agent may open (`browser.allowedSites`), normalized hosts; each also allows its
    /// subdomains. Empty allows any site. Read fresh by each `ot-mcp --browser` session when it
    /// connects.
    #[serde(default)]
    pub allowed_sites: Vec<String>,
    /// For a call with a run's grant: the run's own sites, which a URL must match as well as
    /// `allowed_sites`. Empty allows none. Absent for a call without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_sites: Option<Vec<String>>,
}
