//! `browser.status`, `browser.open`, `browser.ensure` and `browser.clearProfile` (plan 01a25310): the dedicated browser
//! profile folder, and the one browser `otd` runs on it (see `ot-browser`). The user's streamed tabs
//! (plan 01a27bad) are otd's own DevTools connection to that browser: [`Service::browser_tabs`].
//!
//! Browser profiles (plan 01a27bad-f70c): each profile is a folder, and Chrome allows one process
//! per `--user-data-dir`, so otd keeps one [`BrowserHost`] per profile folder, launched on first
//! use, and one tab session per running browser. The calls here take a profile and default to the
//! default one; a thread's agent and its Browser pane use the thread's profile, loop runs the
//! default. The original profile's folder is the global `browser.location` setting,
//! `~/.openthrottle/browser` unless changed; any other's is its own override, else
//! `~/.openthrottle/browser-profiles/<id>`. Nothing here reads a profile's contents; only
//! `DevToolsActivePort`'s port number is read.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ot_agents::browser_grant::BrowserGrants;
use ot_api::domain::{BrowserProfileId, ChatId, SettingKey, SettingsScope, expand_home};
use ot_api::{
    ApiError, BrowserAgentOwner, BrowserEndpoint, BrowserInstall, BrowserLocation, BrowserOpened,
    BrowserProfile, BrowserProfileRecord, BrowserStatus, NewBrowserProfile, RpcResult,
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

/// The browsers otd runs, one per profile folder, and its own DevTools connection to each (the
/// user's streamed tabs and the agents' tabs it shows). Keyed by the folder, `~` expanded, since
/// that is what Chrome allows one process on.
#[derive(Debug, Default)]
pub(crate) struct Browsers {
    hosts: Mutex<HashMap<PathBuf, BrowserHost>>,
    sessions: tokio::sync::Mutex<HashMap<PathBuf, Arc<TabSession>>>,
}

impl Service {
    /// The process ids of the browsers otd started.
    pub(crate) fn browser_pids(&self) -> Vec<u32> {
        let hosts: Vec<BrowserHost> = self
            .browsers
            .hosts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        hosts.iter().filter_map(BrowserHost::pid).collect()
    }

    /// A profile's folder, `~` expanded: `profile`'s, or the default profile's for `None`.
    /// `NOT_FOUND` for a profile that does not exist.
    async fn browser_location(
        &self,
        profile: Option<BrowserProfileId>,
    ) -> RpcResult<(BrowserLocation, PathBuf)> {
        let record = match profile {
            Some(id) => self.store.browser_profile(id).await,
            None => self.store.default_browser_profile().await,
        }
        .map_err(store_error)?;
        let view = self.browser_profile_view(record).await?;
        let folder = PathBuf::from(&view.location.folder);
        Ok((view.location, folder))
    }

    /// The host that runs the browser on `folder`, made on first use.
    fn browser_host(&self, folder: &Path) -> BrowserHost {
        self.browsers
            .hosts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(folder.to_path_buf())
            .or_insert_with(|| self.config.browser.for_another_profile())
            .clone()
    }

    /// Whether `profile` (the default's for `None`) has a browser otd can show tabs with, running or
    /// not. Starts nothing.
    pub(crate) async fn browser_drivable(
        &self,
        profile: Option<BrowserProfileId>,
    ) -> RpcResult<bool> {
        let (_, folder) = self.browser_location(profile).await?;
        let host = self.browser_host(&folder);
        tokio::task::spawn_blocking(move || host.drivable(&folder))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()).into())
    }

    /// The profile a thread's browser uses: the one it picked, else the default (`None`).
    pub(crate) async fn chat_browser_profile(
        &self,
        chat: ChatId,
    ) -> RpcResult<Option<BrowserProfileId>> {
        Ok(self
            .store
            .get_chat(chat)
            .await
            .map_err(store_error)?
            .and_then(|chat| chat.browser_profile_id))
    }

    /// The profile an agent's browser uses: its thread's, or the default for a run's.
    pub(crate) async fn owner_browser_profile(
        &self,
        owner: BrowserAgentOwner,
    ) -> RpcResult<Option<BrowserProfileId>> {
        match owner {
            BrowserAgentOwner::Chat(chat) => self.chat_browser_profile(chat).await,
            BrowserAgentOwner::Run(_) => Ok(None),
        }
    }

    /// A stored profile with its folder worked out: the original profile's from
    /// `browser.location`, any other's from its own override, else its default folder.
    async fn browser_profile_view(
        &self,
        record: BrowserProfileRecord,
    ) -> RpcResult<BrowserProfile> {
        let stored = if record.original {
            self.store
                .get_setting(SettingsScope::Global, SettingKey::BrowserLocation)
                .await
                .map_err(store_error)?
                .and_then(|value| value.as_str().map(str::to_owned))
        } else {
            record.folder.clone()
        };
        let default = record.default_folder();
        let effective = stored.clone().unwrap_or_else(|| default.clone());
        let home = crate::path_env::home();
        let folder = expand_home(&effective, home.as_deref());
        Ok(BrowserProfile {
            location: BrowserLocation::with_default(stored, default, folder.display().to_string()),
            id: record.id,
            name: record.name,
            is_default: record.is_default,
            original: record.original,
        })
    }

    /// Every profile, with its folder.
    pub(crate) async fn browser_profiles_now(&self) -> RpcResult<Vec<BrowserProfile>> {
        let records = self.store.browser_profiles().await.map_err(store_error)?;
        let mut profiles = Vec::with_capacity(records.len());
        for record in records {
            profiles.push(self.browser_profile_view(record).await?);
        }
        Ok(profiles)
    }

    pub(crate) async fn browser_profile_create_now(
        &self,
        profile: NewBrowserProfile,
    ) -> RpcResult<BrowserProfile> {
        let record = self
            .store
            .create_browser_profile(&profile.name, profile.folder.as_deref())
            .await
            .map_err(store_error)?;
        self.browser_profile_view(record).await
    }

    pub(crate) async fn browser_profile_rename_now(
        &self,
        id: BrowserProfileId,
        name: &str,
    ) -> RpcResult<BrowserProfile> {
        let record = self
            .store
            .rename_browser_profile(id, name)
            .await
            .map_err(store_error)?;
        self.browser_profile_view(record).await
    }

    pub(crate) async fn browser_profile_set_default_now(
        &self,
        id: BrowserProfileId,
    ) -> RpcResult<BrowserProfile> {
        let record = self
            .store
            .set_default_browser_profile(id)
            .await
            .map_err(store_error)?;
        self.browser_profile_view(record).await
    }

    /// Ask a browser on the profile to quit, remove its folder, then forget the profile. The
    /// default is refused before anything is touched; a folder that could not be removed keeps the
    /// profile, so the user can try again.
    pub(crate) async fn browser_profile_delete_now(
        &self,
        id: BrowserProfileId,
    ) -> RpcResult<Vec<BrowserProfile>> {
        let record = self.store.browser_profile(id).await.map_err(store_error)?;
        if record.is_default {
            return Err(ApiError::Invalid(
                "the default browser profile cannot be deleted: make another one the default first"
                    .to_owned(),
            )
            .into());
        }
        let view = self.browser_profile_view(record).await?;
        let folder = PathBuf::from(&view.location.folder);
        let host = self.browser_host(&folder);
        let target = folder.clone();
        tokio::task::spawn_blocking(move || host.remove_profile(&target))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?
            .map_err(browser_error)?;
        self.browsers.sessions.lock().await.remove(&folder);
        self.browsers
            .hosts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&folder);
        self.store
            .delete_browser_profile(id)
            .await
            .map_err(store_error)?;
        self.browser_profiles_now().await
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

    pub(crate) async fn browser_status_now(
        &self,
        profile: Option<BrowserProfileId>,
    ) -> RpcResult<BrowserStatus> {
        let (location, folder) = self.browser_location(profile).await?;
        let sites = self.browser_allowed_sites().await?;
        Ok(Self::browser_state(
            &self.browser_host(&folder),
            location,
            &folder,
            sites,
        ))
    }

    pub(crate) async fn browser_open_now(
        &self,
        profile: Option<BrowserProfileId>,
    ) -> RpcResult<BrowserOpened> {
        let (location, folder) = self.browser_location(profile).await?;
        let host = self.browser_host(&folder);
        let target = folder.clone();
        let opened = tokio::task::spawn_blocking(move || host.open(&target))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?
            .map_err(browser_error)?;
        Ok(BrowserOpened {
            new_window: opened == Opened::NewWindow,
            status: Self::browser_state(
                &self.browser_host(&folder),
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
    /// refused before any browser starts. A grant also says which profile: a thread's grant its
    /// thread's, a run's the default. Without one, `profile` or the default.
    pub(crate) async fn browser_ensure_now(
        &self,
        grant: Option<String>,
        profile: Option<BrowserProfileId>,
    ) -> RpcResult<BrowserEndpoint> {
        // A thread's grant only names its chat: it has no sites of its own.
        let (run_sites, profile) = match grant {
            Some(grant) => {
                let view = self.browser_grants().lookup(&grant).ok_or_else(|| {
                    ApiError::Invalid("this run's access to the browser has ended".to_owned())
                })?;
                if profile.is_some() {
                    return Err(ApiError::Invalid(
                        "a grant decides the browser profile: leave profileId out".to_owned(),
                    )
                    .into());
                }
                (view.sites, self.owner_browser_profile(view.owner).await?)
            }
            None => (None, profile),
        };
        let (_, folder) = self.browser_location(profile).await?;
        self.browser_ensure_folder(&folder, run_sites).await
    }

    /// [`Self::browser_ensure_now`] once the profile's folder is known.
    async fn browser_ensure_folder(
        &self,
        folder: &Path,
        run_sites: Option<Vec<String>>,
    ) -> RpcResult<BrowserEndpoint> {
        let folder = folder.to_path_buf();
        let host = self.browser_host(&folder);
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

    /// The session that streams tabs in `profile`'s browser (the default's for `None`, plan
    /// 01a27bad): the Agents-mode browser started as `browser.ensure` does, and otd's own
    /// DevTools connection to it. A connection that has ended (the browser quit or restarted) is
    /// made again; its tabs went with the browser.
    ///
    /// # Errors
    /// `Invalid` when no browser is installed or one runs on the profile without a debugging port
    /// (signing in), `NOT_FOUND` for a profile that does not exist, internal when the port does
    /// not answer.
    pub async fn browser_tabs(
        &self,
        profile: Option<BrowserProfileId>,
    ) -> RpcResult<Arc<TabSession>> {
        let (_, folder) = self.browser_location(profile).await?;
        let mut sessions = self.browsers.sessions.lock().await;
        if let Some(tabs) = sessions.get(&folder)
            && tabs.is_open()
        {
            return Ok(Arc::clone(tabs));
        }
        let endpoint = self.browser_ensure_folder(&folder, None).await?;
        let tabs = Arc::new(
            TabSession::connect_port(endpoint.port)
                .await
                .map_err(|err| ApiError::Internal(err.to_string()))?,
        );
        sessions.insert(folder, Arc::clone(&tabs));
        Ok(tabs)
    }

    /// The open session to `profile`'s browser, if otd has one; never starts a browser.
    pub(crate) async fn browser_tabs_if_open(
        &self,
        profile: Option<BrowserProfileId>,
    ) -> Option<Arc<TabSession>> {
        let (_, folder) = self.browser_location(profile).await.ok()?;
        self.browsers
            .sessions
            .lock()
            .await
            .get(&folder)
            .filter(|session| session.is_open())
            .cloned()
    }

    pub(crate) async fn browser_clear_now(
        &self,
        profile: Option<BrowserProfileId>,
    ) -> RpcResult<BrowserStatus> {
        let (location, folder) = self.browser_location(profile).await?;
        let host = self.browser_host(&folder);
        let target = folder.clone();
        tokio::task::spawn_blocking(move || host.clear_profile(&target))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?
            .map_err(browser_error)?;
        let sites = self.browser_allowed_sites().await?;
        Ok(Self::browser_state(
            &self.browser_host(&folder),
            location,
            &folder,
            sites,
        ))
    }
}

/// A refusal the user can act on is `Invalid` with its reason; a failed launch or delete is internal.
fn browser_error(err: Error) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        Error::NotInstalled
        | Error::Running
        | Error::SigningIn
        | Error::Unsafe(..)
        | Error::NotAProfile(..) => ApiError::Invalid(err.to_string()),
        Error::Launch(_) | Error::Clear(_) => ApiError::Internal(err.to_string()),
    }
    .into()
}
