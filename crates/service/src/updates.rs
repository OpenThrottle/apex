//! The updater (`updates.status`, `updates.check`, `updates.apply`, OT plan 01a2a1c2).
//!
//! otd reads the release feed of the chosen track at start and every 6 hours, downloads an update
//! in the background once it finds one, and installs it only when asked. How an install updates
//! follows how it was made (`system.info`'s `installMethod`): a DMG or a script install replaces
//! its own files through `ot update finish`, a detached helper that outlives otd; Homebrew runs
//! `brew upgrade --cask openthrottle`; any other manager is named and left alone.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use jsonrpsee::core::RpcResult;
use ot_api::domain::{AutomationRunStatus, SettingKey, SettingsScope, UnixMillis};
use ot_api::version::InstallMethod;
use ot_api::{ApiError, UpdateState, UpdateStatus};
use ot_store::StoreError;
use ot_update::{AssetKind, Feed, Fetched, Platform, Release, Selection, Track, Version, select};
use tokio::sync::{broadcast, watch};

use crate::Service;
use crate::background::Background;

/// How often otd looks for an update by itself.
pub(crate) const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// How often an install that waits for running commands looks at them again.
const COMMANDS_POLL: Duration = Duration::from_millis(500);

/// The release feed and where an update goes. The defaults are for real use; tests point the feed at
/// a fake one.
#[derive(Clone, Debug)]
pub struct UpdatesConfig {
    /// Look for updates at start and every [`CHECK_EVERY`] (when `updates.checkAutomatically` is
    /// on). Off by default so a test never reaches the network; `otd` turns it on.
    pub enabled: bool,
    /// The GitHub repository whose releases are the feed.
    pub repo: String,
    /// Another API root (a test's fake feed).
    pub api_base: Option<String>,
    /// Another minisign public key (a test's).
    pub public_key: Option<String>,
    pub check_every: Duration,
    /// Where downloads and staged files go; default `<data folder>/updates`.
    pub dir: Option<PathBuf>,
    /// The version to compare with instead of the build's.
    pub current_version: Option<String>,
    /// How this copy was installed, instead of detecting it.
    pub install_method: Option<InstallMethod>,
    /// The platform to ask assets for, instead of this one.
    pub platform: Option<Platform>,
    /// The socket the new otd must answer on (the one this otd listens on).
    pub socket: Option<PathBuf>,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            repo: "OpenThrottle/apex".to_owned(),
            api_base: None,
            public_key: None,
            check_every: CHECK_EVERY,
            dir: None,
            current_version: None,
            install_method: None,
            platform: None,
            socket: None,
        }
    }
}

/// A downloaded, checked file waiting for `updates.apply`.
#[derive(Clone, Debug)]
struct Staged {
    version: String,
    path: PathBuf,
}

struct Inner {
    state: UpdateState,
    etag: Option<String>,
    releases: Vec<Release>,
    checked_at: Option<UnixMillis>,
    staged: Option<Staged>,
    /// The automations whose commands the install waits for.
    waiting_for: Vec<String>,
    /// The user would rather stop them.
    go_ahead: bool,
}

pub(crate) struct UpdateRuntime {
    inner: Mutex<Inner>,
    changed: broadcast::Sender<UpdateState>,
    /// Set once an update is being installed: no new turn or run starts.
    draining: AtomicBool,
    /// Set earlier, once an install was asked for: no command starts.
    holds_commands: AtomicBool,
}

impl Default for UpdateRuntime {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                state: UpdateState::UpToDate,
                etag: None,
                releases: Vec::new(),
                checked_at: None,
                staged: None,
                waiting_for: Vec::new(),
                go_ahead: false,
            }),
            changed: broadcast::channel(64).0,
            draining: AtomicBool::new(false),
            holds_commands: AtomicBool::new(false),
        }
    }
}

impl std::fmt::Debug for UpdateRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UpdateRuntime")
    }
}

impl UpdateRuntime {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn set(&self, state: UpdateState) {
        {
            let mut inner = self.lock();
            inner.state = state.clone();
            inner.waiting_for.clear();
        }
        let _ = self.changed.send(state);
    }

    /// The install waits for the commands of these automations.
    fn wait_for(&self, version: &str, automations: Vec<String>) {
        let state = UpdateState::Installing {
            version: version.to_owned(),
            message: format!("Waiting for {} to finish", in_words(&automations)),
        };
        {
            let mut inner = self.lock();
            inner.state = state.clone();
            inner.waiting_for = automations;
        }
        let _ = self.changed.send(state);
    }

    fn state(&self) -> UpdateState {
        self.lock().state.clone()
    }
}

/// "Build", "Build and Deploy" or "Build, Deploy and Test".
fn in_words(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// The command that updates an install the manager owns, when there is one.
fn manager_command(method: &InstallMethod) -> Option<(String, String)> {
    match method {
        InstallMethod::Homebrew => Some((
            "Homebrew".to_owned(),
            "brew upgrade --cask openthrottle".to_owned(),
        )),
        InstallMethod::PackageManager { name } => {
            let command = match name.as_str() {
                "winget" => "winget upgrade OpenThrottle.OpenThrottle",
                "scoop" => "scoop update openthrottle",
                "nix" => "nix profile upgrade openthrottle",
                _ => "update openthrottle with your package manager",
            };
            Some((name.clone(), command.to_owned()))
        }
        _ => None,
    }
}

/// The `.app` bundle that holds `exe`, when it is inside one.
pub(crate) fn bundle_of(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .find(|dir| dir.extension().is_some_and(|ext| ext == "app"))
        .map(Path::to_path_buf)
}

impl Service {
    fn update_version(&self) -> String {
        self.config
            .updates
            .current_version
            .clone()
            .unwrap_or_else(ot_api::version::version)
    }

    fn update_method(&self) -> InstallMethod {
        self.config
            .updates
            .install_method
            .clone()
            .unwrap_or_else(ot_api::version::install_method)
    }

    fn update_dir(&self) -> PathBuf {
        self.config.updates.dir.clone().unwrap_or_else(|| {
            self.db_path
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .join("updates")
        })
    }

    async fn setting_text(&self, key: SettingKey) -> Option<String> {
        self.store
            .get_setting(SettingsScope::Global, key)
            .await
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(str::to_owned))
    }

    async fn update_track(&self) -> String {
        self.setting_text(SettingKey::UpdatesTrack)
            .await
            .filter(|t| ot_api::UPDATE_TRACKS.contains(&t.as_str()))
            .unwrap_or_else(|| "stable".to_owned())
    }

    async fn update_auto(&self) -> bool {
        self.store
            .get_setting(SettingsScope::Global, SettingKey::UpdatesCheckAutomatically)
            .await
            .ok()
            .flatten()
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
    }

    pub(crate) fn updates_changed(&self) -> broadcast::Receiver<UpdateState> {
        self.updates.changed.subscribe()
    }

    /// Whether an update is being installed: a turn or run must not start.
    pub(crate) fn updating(&self) -> bool {
        self.updates.draining.load(Ordering::SeqCst)
    }

    /// Whether an update is waiting to be installed, or is being: a command must not start.
    pub(crate) fn update_holds_commands(&self) -> bool {
        self.updates.holds_commands.load(Ordering::SeqCst)
    }

    /// The automations whose commands are working now, by name. One waiting on a question is not.
    async fn commands_working(&self) -> Result<Vec<String>, StoreError> {
        let mut names = Vec::new();
        for run in self.store.open_automation_runs().await? {
            if run.status == AutomationRunStatus::Waiting || !self.commands.is_live(run.id) {
                continue;
            }
            let automation = self.store.get_automation(run.automation_id).await?;
            names.push(automation.map_or_else(|| "a command".to_owned(), |s| s.draft.name));
        }
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }

    /// Refuse a new turn or run while an update is being installed.
    pub(crate) fn refuse_while_updating(&self) -> RpcResult<()> {
        if self.updating() {
            return Err(ApiError::Invalid(
                "OpenThrottle is installing an update and restarts in a moment; try again then"
                    .to_owned(),
            )
            .into());
        }
        Ok(())
    }

    pub(crate) async fn updates_status(&self) -> UpdateStatus {
        let method = self.update_method();
        let (state, checked_at, waiting_for) = {
            let inner = self.updates.lock();
            (
                inner.state.clone(),
                inner.checked_at,
                inner.waiting_for.clone(),
            )
        };
        UpdateStatus {
            command: manager_command(&method).map(|(_, command)| command),
            state,
            current_version: self.update_version(),
            track: self.update_track().await,
            install_method: method,
            check_automatically: self.update_auto().await,
            checked_at,
            waiting_for,
        }
    }

    fn update_feed(&self) -> Result<Feed, String> {
        let client = ot_oauth::download_client(Duration::from_secs(20), Duration::from_secs(60))
            .map_err(|e| e.to_string())?;
        let mut feed = Feed::new(client, &self.config.updates.repo);
        if let Some(base) = &self.config.updates.api_base {
            feed = feed.with_api_base(base);
        }
        if let Some(key) = &self.config.updates.public_key {
            feed = feed.with_public_key(key);
        }
        Ok(feed)
    }

    /// `updates.check`: read the feed now. `track` overrides the setting for this check; an
    /// explicit track also offers an older release ("switch now", Nightly to Stable).
    pub(crate) async fn updates_check(&self, track: Option<String>) -> RpcResult<UpdateStatus> {
        if let Some(track) = &track
            && !ot_api::UPDATE_TRACKS.contains(&track.as_str())
        {
            return Err(ApiError::Invalid("a track is `stable` or `nightly`".to_owned()).into());
        }
        self.check_for_update(track).await;
        Ok(self.updates_status().await)
    }

    async fn check_for_update(&self, track: Option<String>) {
        if matches!(
            self.updates.state(),
            UpdateState::Downloading { .. } | UpdateState::Installing { .. }
        ) {
            return;
        }
        let switch_now = track.is_some();
        let track = match track {
            Some(t) => t,
            None => self.update_track().await,
        };
        let fail = |reason: String| self.updates.set(UpdateState::Failed { reason });
        let feed = match self.update_feed() {
            Ok(feed) => feed,
            Err(reason) => return fail(reason),
        };
        let etag = self.updates.lock().etag.clone();
        // A switch must see every release, not a cached answer to another question.
        let etag = if switch_now { None } else { etag };
        let releases = match feed.releases(etag.as_deref()).await {
            Ok(Fetched::NotModified) => self.updates.lock().releases.clone(),
            Ok(Fetched::Releases { releases, etag }) => {
                let mut inner = self.updates.lock();
                inner.etag = etag;
                inner.releases.clone_from(&releases);
                releases
            }
            Err(err) => return fail(err.to_string()),
        };
        self.updates.lock().checked_at = Some(UnixMillis::now());
        let current = match Version::parse(&self.update_version()) {
            Ok(v) => v,
            Err(err) => return fail(err.to_string()),
        };
        let chosen = if track == "nightly" {
            Track::Nightly
        } else {
            Track::Stable
        };
        let release = match select(&releases, chosen, &current, switch_now) {
            Selection::Update(release) => release,
            Selection::UpToDate | Selection::Older(_) => {
                self.updates.lock().staged = None;
                return self.updates.set(UpdateState::UpToDate);
            }
        };
        // Already on its way: do not start over.
        let version = release.version.to_string();
        if self.updates.state().version() == Some(version.as_str()) {
            return;
        }
        let platform = self
            .config
            .updates
            .platform
            .clone()
            .unwrap_or_else(Platform::current);
        let update = match feed.resolve(&release, &platform).await {
            Ok(update) => update,
            Err(err) => return fail(err.to_string()),
        };
        self.updates.lock().staged = None;
        self.updates.set(UpdateState::Available {
            version: version.clone(),
            notes: update.notes.clone(),
        });
        let kind = match self.update_method() {
            InstallMethod::Dmg => AssetKind::App,
            InstallMethod::Script => AssetKind::Cli,
            // Homebrew and other managers fetch their own files.
            _ => return,
        };
        let Some(asset) = update.asset(kind).cloned() else {
            return fail(format!("release {version} has no file for this install"));
        };

        self.updates.set(UpdateState::Downloading {
            version: version.clone(),
            received_bytes: 0,
            total_bytes: asset.size,
        });
        // In the background: the check has answered, and the download reports as it goes.
        let service = self.clone();
        tokio::spawn(async move { service.download_update(feed, asset, version).await });
    }

    async fn download_update(&self, feed: Feed, asset: ot_update::Asset, version: String) {
        let dir = self.update_dir();
        let runtime = std::sync::Arc::clone(&self.updates);
        let total = asset.size;
        let mut last = 0u64;
        let mut progress = |received: u64| {
            // An event per megabyte, not per chunk.
            if received.saturating_sub(last) >= 1 << 20 || received == total {
                last = received;
                runtime.set(UpdateState::Downloading {
                    version: version.clone(),
                    received_bytes: received,
                    total_bytes: total,
                });
            }
        };
        match feed
            .download_with_progress(&asset, &dir, &mut progress)
            .await
        {
            Ok(path) => {
                self.updates.lock().staged = Some(Staged {
                    version: version.clone(),
                    path,
                });
                self.updates.set(UpdateState::Ready { version });
            }
            Err(err) => self.updates.set(UpdateState::Failed {
                reason: err.to_string(),
            }),
        }
    }

    /// Check at start and every `check_every` (as `power.profile` paces it), while `updates.checkAutomatically` is on.
    pub(crate) async fn update_loop(&self, mut shutdown: watch::Receiver<bool>) {
        if !self.config.updates.enabled {
            return;
        }
        // Not in the first seconds of a start: the daemon has other work to do then.
        let mut pace = self.pace(
            Background::UpdateCheck,
            self.config.updates.check_every,
            Duration::from_secs(20),
        );
        while !*shutdown.borrow() {
            tokio::select! {
                () = pace.due() => {}
                _ = shutdown.changed() => continue,
            }
            if self.update_auto().await {
                self.check_for_update(None).await;
            }
        }
    }

    /// `updates.apply`. While commands run it leaves the install to a task that waits for them,
    /// unless `now`.
    pub(crate) async fn updates_apply(&self, now: bool) -> RpcResult<UpdateStatus> {
        let method = self.update_method();
        let state = self.updates.state();
        if let Some((manager, command)) = manager_command(&method)
            && !matches!(method, InstallMethod::Homebrew)
        {
            let reason = format!("Updated by {manager}: run {command}");
            self.updates.set(UpdateState::Failed { reason });
            return Ok(self.updates_status().await);
        }
        let version = match (&state, &method) {
            (UpdateState::Ready { version }, _) => version.clone(),
            (UpdateState::Available { version, .. }, InstallMethod::Homebrew) => version.clone(),
            (UpdateState::Installing { .. }, _) => {
                if now {
                    self.updates.lock().go_ahead = true;
                }
                return Ok(self.updates_status().await);
            }
            _ => {
                return Err(ApiError::Invalid(
                    "there is no downloaded update to install; check for one first".to_owned(),
                )
                .into());
            }
        };
        self.updates.lock().go_ahead = now;
        self.updates.set(UpdateState::Installing {
            version: version.clone(),
            message: String::new(),
        });
        {
            // Whoever is starting a run has started it once this is ours, so it is seen below.
            let _starting = self.start_lock().await;
            self.updates.holds_commands.store(true, Ordering::SeqCst);
        }
        if self.wait_for_commands(&version).await {
            self.install_update(&version, &method).await;
        } else {
            let service = self.clone();
            tokio::spawn(async move {
                while !service.wait_for_commands(&version).await {
                    tokio::time::sleep(COMMANDS_POLL).await;
                }
                service.install_update(&version, &method).await;
            });
        }
        Ok(self.updates_status().await)
    }

    /// Whether the install may start; if not, say for what it waits.
    async fn wait_for_commands(&self, version: &str) -> bool {
        if self.updates.lock().go_ahead {
            return true;
        }
        let working = match self.commands_working().await {
            Ok(working) => working,
            Err(err) => {
                tracing::warn!(%err, "could not look for running commands before an update");
                return false;
            }
        };
        if !working.is_empty() && self.updates.lock().waiting_for != working {
            tracing::info!(?working, "an update waits for running commands");
            self.updates.wait_for(version, working.clone());
        }
        working.is_empty()
    }

    async fn install_update(&self, version: &str, method: &InstallMethod) {
        self.updates.draining.store(true, Ordering::SeqCst);
        self.updates.set(UpdateState::Installing {
            version: version.to_owned(),
            message: String::new(),
        });
        let installed = match method {
            InstallMethod::Homebrew => self.install_homebrew(version).await,
            InstallMethod::Dmg => self.install_dmg(version).await,
            InstallMethod::Script => self.install_script(version).await,
            InstallMethod::Source
            | InstallMethod::Unknown
            | InstallMethod::PackageManager { .. } => {
                Err("this copy was not installed by a release; reinstall to update it".to_owned())
            }
        };
        match installed {
            Ok(()) => {
                // New turns are refused from here; the ones running are left to the restart:
                // otd stops with them `Running`, and the next start continues each in its session.
                self.shutdown_requested.notify_one();
            }
            Err(reason) => {
                self.updates.draining.store(false, Ordering::SeqCst);
                self.updates.holds_commands.store(false, Ordering::SeqCst);
                self.updates.set(UpdateState::Failed { reason });
                // The commands it held back start now.
                self.automation_changed().notify_one();
            }
        }
    }

    fn finish_helper(&self) -> Result<PathBuf, String> {
        let exe = std::env::current_exe()
            .and_then(std::fs::canonicalize)
            .map_err(|e| format!("could not find ot: {e}"))?;
        let ot = exe
            .parent()
            .map(|dir| dir.join("ot"))
            .filter(|p| p.is_file())
            .ok_or_else(|| "the `ot` tool is not next to otd".to_owned())?;
        // A copy, so swapping the files it came from cannot pull it out from under itself.
        let dir = self.update_dir();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let copy = dir.join("ot-finish");
        let _ = std::fs::remove_file(&copy);
        std::fs::copy(&ot, &copy).map_err(|e| format!("could not copy ot: {e}"))?;
        Ok(copy)
    }

    fn spawn_finish(
        &self,
        kind: &str,
        target: &Path,
        staged: &Path,
        backup: &Path,
        version: &str,
    ) -> Result<(), String> {
        use std::os::unix::process::CommandExt as _;
        let helper = self.finish_helper()?;
        let mut command = std::process::Command::new(helper);
        command
            .args(["update", "finish", "--kind", kind, "--target"])
            .arg(target)
            .arg("--staged")
            .arg(staged)
            .arg("--backup")
            .arg(backup)
            .args(["--wait-pid", &std::process::id().to_string()])
            .args(["--expect-version", version]);
        match &self.config.updates.socket {
            Some(socket) => command.arg("--socket").arg(socket),
            None => command.arg("--db").arg(&self.db_path),
        };
        command
            .process_group(0)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(drop)
            .map_err(|e| format!("could not start the update helper: {e}"))
    }

    async fn install_homebrew(&self, version: &str) -> Result<(), String> {
        use tokio::io::{AsyncBufReadExt as _, BufReader};
        let path = self.path.info().effective;
        let brew = crate::path_env::find_program("brew", &path)
            .ok_or_else(|| "Homebrew's `brew` is not on otd's PATH".to_owned())?;
        let mut child = tokio::process::Command::new(brew)
            .args(["upgrade", "--cask", "openthrottle"])
            .env("PATH", &path)
            .env("HOMEBREW_NO_AUTO_UPDATE", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("could not run brew: {e}"))?;
        let runtime = std::sync::Arc::clone(&self.updates);
        let pump = |reader: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>| {
            let runtime = std::sync::Arc::clone(&runtime);
            let version = version.to_owned();
            async move {
                let Some(reader) = reader else { return };
                let mut lines = BufReader::new(reader).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::info!(line, "brew upgrade");
                    runtime.set(UpdateState::Installing {
                        version: version.clone(),
                        message: line,
                    });
                }
            }
        };
        let out = child.stdout.take().map(|r| Box::new(r) as Box<_>);
        let err = child.stderr.take().map(|r| Box::new(r) as Box<_>);
        let (_, _, status) = tokio::join!(pump(out), pump(err), child.wait());
        let status = status.map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!(
                "brew upgrade --cask openthrottle failed ({status}); run it in a terminal to see why"
            ));
        }
        // Homebrew replaced the bundle: have the helper quit the app, open the new one and check
        // that the new otd answers.
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let bundle = bundle_of(&std::fs::canonicalize(&exe).unwrap_or(exe))
            .ok_or_else(|| "the upgrade ran, but this otd is not in an app bundle".to_owned())?;
        self.spawn_finish("reopen", &bundle, &bundle, &bundle, version)
    }

    #[cfg(target_os = "macos")]
    async fn install_dmg(&self, version: &str) -> Result<(), String> {
        let staged = self
            .updates
            .lock()
            .staged
            .clone()
            .filter(|s| s.version == version)
            .ok_or_else(|| "the downloaded update is gone; check again".to_owned())?;
        let exe = std::fs::canonicalize(std::env::current_exe().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let bundle =
            bundle_of(&exe).ok_or_else(|| "this otd is not inside an app bundle".to_owned())?;
        let parent = bundle
            .parent()
            .ok_or_else(|| "the app has no folder".to_owned())?;
        let name = bundle
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "OpenThrottle.app".to_owned());
        let stage_dir = parent.join(format!(".{name}.update"));
        let mount = self.update_dir().join("mount");
        let result = macos::stage(&staged.path, &mount, &bundle, &stage_dir).await;
        result?;
        let backup = parent.join(format!(".{name}.old"));
        self.spawn_finish("app", &bundle, &stage_dir, &backup, version)
    }

    #[cfg(not(target_os = "macos"))]
    #[allow(clippy::unused_async)]
    async fn install_dmg(&self, _version: &str) -> Result<(), String> {
        Err("DMG installs are for macOS".to_owned())
    }

    async fn install_script(&self, version: &str) -> Result<(), String> {
        let staged = self
            .updates
            .lock()
            .staged
            .clone()
            .filter(|s| s.version == version)
            .ok_or_else(|| "the downloaded update is gone; check again".to_owned())?;
        let exe = std::fs::canonicalize(std::env::current_exe().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let target = exe
            .parent()
            .ok_or_else(|| "otd has no folder".to_owned())?
            .to_path_buf();
        let stage_dir = target.join(".update-new");
        let _ = std::fs::remove_dir_all(&stage_dir);
        std::fs::create_dir_all(&stage_dir).map_err(|e| e.to_string())?;
        let out = tokio::process::Command::new("tar")
            .arg("-xzf")
            .arg(&staged.path)
            .arg("-C")
            .arg(&stage_dir)
            .output()
            .await
            .map_err(|e| format!("could not run tar: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "could not unpack the update: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        // Only the three binaries, and each must be there: a short tarball never half-installs.
        for name in ["otd", "ot", "ot-mcp"] {
            if !stage_dir.join(name).is_file() {
                return Err(format!("the update has no `{name}`"));
            }
        }
        let backup = target.join(".update-old");
        let _ = std::fs::remove_dir_all(&backup);
        self.spawn_finish("binaries", &target, &stage_dir, &backup, version)
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::path::Path;

    async fn run(program: &str, args: &[&std::ffi::OsStr]) -> Result<std::process::Output, String> {
        tokio::process::Command::new(program)
            .args(args)
            .output()
            .await
            .map_err(|e| format!("could not run {program}: {e}"))
    }

    fn text(out: &std::process::Output) -> String {
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }

    /// The `TeamIdentifier` a bundle is signed with; `None` when it has none.
    pub(super) fn team_id(output: &str) -> Option<String> {
        output
            .lines()
            .find_map(|line| line.strip_prefix("TeamIdentifier="))
            .map(str::trim)
            .filter(|team| !team.is_empty() && *team != "not set")
            .map(str::to_owned)
    }

    async fn team_of(app: &Path) -> Result<Option<String>, String> {
        let out = run(
            "codesign",
            &["-dv".as_ref(), "--verbose=4".as_ref(), app.as_os_str()],
        )
        .await?;
        Ok(team_id(&text(&out)))
    }

    /// Mount `dmg`, check its app is validly signed by the same team as `running`, and copy it to
    /// `stage_dir` beside the installed one. Always unmounts.
    pub(super) async fn stage(
        dmg: &Path,
        mount: &Path,
        running: &Path,
        stage_dir: &Path,
    ) -> Result<(), String> {
        let _ = std::fs::remove_dir_all(mount);
        std::fs::create_dir_all(mount).map_err(|e| e.to_string())?;
        let attach = run(
            "hdiutil",
            &[
                "attach".as_ref(),
                "-nobrowse".as_ref(),
                "-readonly".as_ref(),
                "-mountpoint".as_ref(),
                mount.as_os_str(),
                dmg.as_os_str(),
            ],
        )
        .await?;
        if !attach.status.success() {
            return Err(format!(
                "could not open the update's disk image: {}",
                text(&attach).trim()
            ));
        }
        let result = copy_checked(mount, running, stage_dir).await;
        let _ = run(
            "hdiutil",
            &["detach".as_ref(), "-force".as_ref(), mount.as_os_str()],
        )
        .await;
        let _ = std::fs::remove_dir_all(mount);
        if result.is_err() {
            let _ = std::fs::remove_dir_all(stage_dir);
        }
        result
    }

    async fn copy_checked(mount: &Path, running: &Path, stage_dir: &Path) -> Result<(), String> {
        let app = std::fs::read_dir(mount)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|ext| ext == "app"))
            .ok_or_else(|| "the update's disk image has no app".to_owned())?;
        let verify = run(
            "codesign",
            &[
                "--verify".as_ref(),
                "--deep".as_ref(),
                "--strict".as_ref(),
                app.as_os_str(),
            ],
        )
        .await?;
        if !verify.status.success() {
            return Err(format!(
                "the new app's signature is not valid: {}",
                text(&verify).trim()
            ));
        }
        let new_team = team_of(&app).await?;
        let old_team = team_of(running).await?;
        match (&new_team, &old_team) {
            (Some(new), Some(old)) if new == old => {}
            _ => {
                return Err(format!(
                    "the new app is not signed by the same team as this one ({} and {})",
                    new_team.as_deref().unwrap_or("no team"),
                    old_team.as_deref().unwrap_or("no team")
                ));
            }
        }
        let _ = std::fs::remove_dir_all(stage_dir);
        let copy = run("ditto", &[app.as_os_str(), stage_dir.as_os_str()]).await?;
        if !copy.status.success() {
            return Err(format!(
                "could not copy the new app next to this one: {}",
                text(&copy).trim()
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::team_id;

        #[test]
        fn a_team_is_read_from_codesign_output() {
            let out = "Identifier=ai.openthrottle.app\nTeamIdentifier=ABCDE12345\nSealed Resources";
            assert_eq!(team_id(out).as_deref(), Some("ABCDE12345"));
            assert_eq!(team_id("TeamIdentifier=not set\n"), None);
            assert_eq!(team_id("nothing"), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_is_found_from_a_binary_inside_it() {
        let exe = Path::new("/Applications/OpenThrottle.app/Contents/MacOS/otd");
        assert_eq!(
            bundle_of(exe),
            Some(PathBuf::from("/Applications/OpenThrottle.app"))
        );
        assert_eq!(bundle_of(Path::new("/usr/local/bin/otd")), None);
    }

    #[test]
    fn other_managers_name_their_command() {
        let (manager, command) = manager_command(&InstallMethod::PackageManager {
            name: "winget".to_owned(),
        })
        .expect("a command");
        assert_eq!(manager, "winget");
        assert!(command.starts_with("winget upgrade"));
        assert!(manager_command(&InstallMethod::Dmg).is_none());
    }
}
