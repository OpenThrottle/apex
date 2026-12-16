//! `browser.status`, `browser.open`, `browser.ensure` and `browser.clearProfile` (plan 01a25310): the dedicated browser
//! profile folder, and the one browser `otd` runs on it (see `ot-browser`). The user's streamed tabs
//! (plan 01a27bad) are otd's own DevTools connection to that browser: [`Service::browser_tabs`].
//!
//! The folder is the global `browser.location` setting, `~/.openthrottle/browser` unless changed.
//! Nothing here reads the profile's contents; only `DevToolsActivePort`'s port number is read.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ot_agents::browser_grant::BrowserGrants;
use ot_api::domain::{SettingKey, SettingsScope, expand_home};
use ot_api::{
    ApiError, BrowserEndpoint, BrowserInstall, BrowserLocation, BrowserOpened, BrowserStatus,
    RpcResult,
};
use ot_browser::tabs::TabSession;
use ot_browser::{BrowserHost, Error, Opened};

use crate::Service;
use crate::rpc::store_error;

/// Whether a loop run can be offered the browser: one is installed.
#[derive(Debug)]
pub(crate) struct Installed(pub(crate) BrowserHost);

impl ot_loop::BrowserCheck for Installed {
    fn installed(&self) -> bool {
        self.0.installed()
    }
}

/// How long `browser.ensure` waits for `DevToolsActivePort` to appear.
const ENSURE_WAIT: Duration = Duration::from_secs(10);

impl Service {
    /// The profile folder: the stored location, else the default, `~` expanded.
    async fn browser_location(&self) -> RpcResult<(BrowserLocation, PathBuf)> {
        let stored = self
            .store
            .get_setting(SettingsScope::Global, SettingKey::BrowserLocation)
            .await
            .map_err(store_error)?
            .and_then(|value| value.as_str().map(str::to_owned));
        let effective = stored
            .clone()
            .unwrap_or_else(|| ot_api::domain::DEFAULT_BROWSER_ROOT.to_owned());
        let home = crate::path_env::home();
        let folder = expand_home(&effective, home.as_deref());
        Ok((
            BrowserLocation::new(stored, folder.display().to_string()),
            folder,
        ))
    }

    /// The grants that hold a run's browser to its own sites (plan 01a2631d): the table
    /// `browser.ensure` answers from, shared with the runners.
    #[must_use]
    pub fn browser_grants(&self) -> BrowserGrants {
        self.mcp.browser_grants.clone()
    }

    /// The `browser.allowedSites` setting: empty when unset.
    async fn browser_allowed_sites(&self) -> RpcResult<Vec<String>> {
        Ok(self
            .store
            .get_setting(SettingsScope::Global, SettingKey::BrowserAllowedSites)
            .await
            .map_err(store_error)?
            .map(|value| ot_api::domain::allowed_sites(&value))
            .unwrap_or_default())
    }

    fn browser_state(
        host: &BrowserHost,
        location: BrowserLocation,
        folder: &std::path::Path,
        allowed_sites: Vec<String>,
    ) -> BrowserStatus {
        let status = host.status_of(Some(folder));
        BrowserStatus {
            installed: status.installed.map(|browser| BrowserInstall {
                name: browser.name,
                path: browser.path.display().to_string(),
            }),
            debugging_port: if status.running {
                ot_browser::debugging_port(folder)
            } else {
                None
            },
            running: status.running,
            profile: location,
            // Only whether the folder has any entry: nothing inside is read.
            profile_used: std::fs::read_dir(folder)
                .is_ok_and(|mut entries| entries.next().is_some()),
            allowed_sites,
        }
    }

    pub(crate) async fn browser_status_now(&self) -> RpcResult<BrowserStatus> {
        let (location, folder) = self.browser_location().await?;
        let sites = self.browser_allowed_sites().await?;
        Ok(Self::browser_state(
            &self.config.browser,
            location,
            &folder,
            sites,
        ))
    }

    pub(crate) async fn browser_open_now(&self) -> RpcResult<BrowserOpened> {
        let (location, folder) = self.browser_location().await?;
        let host = self.config.browser.clone();
        let target = folder.clone();
        let opened = tokio::task::spawn_blocking(move || host.open(&target))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?
            .map_err(browser_error)?;
        Ok(BrowserOpened {
            new_window: opened == Opened::NewWindow,
            status: Self::browser_state(
                &self.config.browser,
                location,
                &folder,
                self.browser_allowed_sites().await?,
            ),
        })
    }

    /// Start the browser on the profile when it is not running and return its DevTools port. A fresh
    /// launch writes `DevToolsActivePort` a moment later, so this waits for it. A port file left by
    /// a browser that has since quit is removed first, so it cannot be mistaken for the new one.
    ///
    /// With a run's `grant`, the sites it was issued for come back too; one that is not live is
    /// refused before any browser starts.
    pub(crate) async fn browser_ensure_now(
        &self,
        grant: Option<String>,
    ) -> RpcResult<BrowserEndpoint> {
        // A thread's grant only names its chat: it has no sites of its own.
        let run_sites = match grant {
            Some(grant) => self.browser_grants().sites(&grant).ok_or_else(|| {
                ApiError::Invalid("this run's access to the browser has ended".to_owned())
            })?,
            None => None,
        };
        let (_, folder) = self.browser_location().await?;
        let host = self.config.browser.clone();
        let target = folder.clone();
        let launched = tokio::task::spawn_blocking(move || host.start_for_agents(&target))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?
            .map_err(browser_error)?;
        let deadline = tokio::time::Instant::now() + ENSURE_WAIT;
        loop {
            if let Some(port) = ot_browser::debugging_port(&folder) {
                return Ok(BrowserEndpoint {
                    port,
                    allowed_sites: self.browser_allowed_sites().await?,
                    run_sites,
                });
            }
            if tokio::time::Instant::now() >= deadline {
                let why = if launched {
                    "the browser started but did not report a DevTools port"
                } else {
                    "a browser is running on the profile without remote debugging (open for signing in?): quit it (⌘Q on a Mac), then try again"
                };
                return Err(ApiError::Invalid(why.to_owned()).into());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The session that streams the user's tabs (plan 01a27bad): the Agents-mode browser started
    /// as `browser.ensure` does, and otd's own DevTools connection to it. A connection that has
    /// ended (the browser quit or restarted) is made again; its tabs went with the browser.
    ///
    /// # Errors
    /// `Invalid` when no browser is installed or one runs on the profile without a debugging port
    /// (signing in), internal when the port does not answer.
    pub async fn browser_tabs(&self) -> RpcResult<Arc<TabSession>> {
        let mut slot = self.browser_tabs.lock().await;
        if let Some(tabs) = slot.as_ref()
            && tabs.is_open()
        {
            return Ok(Arc::clone(tabs));
        }
        let endpoint = self.browser_ensure_now(None).await?;
        let tabs = Arc::new(
            TabSession::connect_port(endpoint.port)
                .await
                .map_err(|err| ApiError::Internal(err.to_string()))?,
        );
        *slot = Some(Arc::clone(&tabs));
        Ok(tabs)
    }

    pub(crate) async fn browser_clear_now(&self) -> RpcResult<BrowserStatus> {
        let (location, folder) = self.browser_location().await?;
        let host = self.config.browser.clone();
        let target = folder.clone();
        tokio::task::spawn_blocking(move || host.clear_profile(&target))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?
            .map_err(browser_error)?;
        let sites = self.browser_allowed_sites().await?;
        Ok(Self::browser_state(
            &self.config.browser,
            location,
            &folder,
            sites,
        ))
    }
}

/// A refusal the user can act on is `Invalid` with its reason; a failed launch or delete is internal.
fn browser_error(err: Error) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        Error::NotInstalled | Error::Running | Error::SigningIn | Error::Unsafe(..) => {
            ApiError::Invalid(err.to_string())
        }
        Error::Launch(_) | Error::Clear(_) => ApiError::Internal(err.to_string()),
    }
    .into()
}
