//! The demo daemon's repository onboarding: a host folder browser, the forge pickers, clone jobs
//! that a test (or the demo) advances by hand, new projects and publishing.
//!
//! Nothing here touches the disk: folders are listings the daemon was given, and a clone "runs"
//! until [`MemoryDaemon::finish_clone`] (or its siblings) says how it ended.

use std::collections::BTreeMap;

use ot_client::domain::{
    AddedFolder, Checkout, CheckoutId, CheckoutKind, CloneEvent, CloneStart, CloneState,
    CloneStatus, CreatedRepository, DEFAULT_REPOSITORIES_ROOT, ForgeKind, JobId, NewProjectRemote,
    OwnerKind, PublishStep, PublishedRepository, RemoteOwner, RemoteRepository, Repository,
    RepositoryId, SettingKey, UnixMillis, clone_owner_and_name, normalize_clone_url,
    normalize_remote_url,
};
use ot_client::{Change, Conflict, DirectoryEntry, DirectoryListing};
use tokio::sync::mpsc;

use super::{MemoryDaemon, State, conflict};
use crate::client::{
    ClientFailure, CloneSource, CloneStream, FailureKind, Fallible, PublishTarget,
};

/// The home folder the demo's host browser starts in.
const DEMO_HOME: &str = "/Users/demo";

#[derive(Debug)]
struct CloneJob {
    status: CloneStatus,
    watchers: Vec<mpsc::UnboundedSender<CloneEvent>>,
}

/// What the demo daemon holds for onboarding.
#[derive(Debug, Default)]
pub(super) struct OnboardingState {
    /// `fs.listDirectories` answers by path.
    directories: BTreeMap<String, DirectoryListing>,
    /// Folders that are not git repositories, with the files they hold.
    plain_folders: BTreeMap<String, u32>,
    remote_repositories: Vec<(ForgeKind, RemoteRepository)>,
    owners: Vec<(ForgeKind, Vec<RemoteOwner>)>,
    jobs: Vec<CloneJob>,
    /// The next `repository.publish` (or `create` with a remote) stops after finishing these.
    publish_failure: Option<(Vec<PublishStep>, PublishStep, String)>,
    add_folder_calls: Vec<(String, bool)>,
    clone_calls: Vec<(CloneSource, Option<String>)>,
    create_calls: Vec<(String, Option<String>, Option<NewProjectRemote>)>,
    publish_calls: Vec<(RepositoryId, PublishTarget)>,
    list_repository_calls: Vec<(ForgeKind, Option<String>, Option<String>)>,
    /// New clones sit at "Receiving objects" with some output (screenshots).
    clone_stalls: bool,
}

/// Staged states of the onboarding screens for screenshots and demos: what the demo daemon starts
/// with, beyond its usual data. All off by default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DemoOnboarding {
    /// Browse the daemon's folders, as a phone does, instead of asking for the native panel.
    pub host_browser: bool,
    /// No repositories at all: the empty Repositories list.
    pub no_repositories: bool,
    /// A repository without a remote (`00000000-0000-7000-8000-00000000138c`), to publish.
    pub local_repository: bool,
    /// The first publish stops after creating the remote.
    pub publish_fails: bool,
    /// A clone that stays at "Receiving objects" with some output.
    pub clone_stalls: bool,
}

impl DemoOnboarding {
    /// From a comma-separated list: `host-browser`, `no-repositories`, `local-repository`,
    /// `publish-fails`, `clone-stalls`. Anything else is ignored.
    #[must_use]
    pub fn parse(list: &str) -> Self {
        let mut staged = Self::default();
        for name in list.split(',').map(str::trim) {
            match name {
                "host-browser" => staged.host_browser = true,
                "no-repositories" => staged.no_repositories = true,
                "local-repository" => staged.local_repository = true,
                "publish-fails" => staged.publish_fails = true,
                "clone-stalls" => staged.clone_stalls = true,
                _ => {}
            }
        }
        staged
    }
}

/// Applies [`DemoOnboarding`] to a freshly seeded demo.
pub(super) fn stage(state: &mut State, staged: &DemoOnboarding) {
    if staged.no_repositories {
        state.repositories.clear();
        state.checkouts.clear();
        state.links.clear();
    }
    if staged.local_repository {
        let now = UnixMillis::now();
        let repository = Repository {
            id: RepositoryId::from(super::id(5_004)),
            name: "scratch".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            created_at: now,
            updated_at: now,
            archived_at: None,
        };
        state.checkouts.push(Checkout {
            id: CheckoutId::from(super::id(5_104)),
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: format!("{DEMO_HOME}/code/scratch"),
            branch: Some("main".to_owned()),
            display_name: "scratch".to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy: false,
            missing_since: None,
            created_at: now,
            updated_at: now,
        });
        state.repositories.push(repository);
    }
    if staged.publish_fails {
        state.onboarding.publish_failure = Some((
            vec![PublishStep::CreateRemote],
            PublishStep::AddOrigin,
            "Could not add the origin remote.".to_owned(),
        ));
    }
    state.onboarding.clone_stalls = staged.clone_stalls;
}

fn invalid(message: impl Into<String>) -> ClientFailure {
    ClientFailure::new(FailureKind::Invalid, message)
}

fn base_name(path: &str) -> String {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .to_owned()
}

fn entry(name: &str, parent: &str, git: bool) -> DirectoryEntry {
    DirectoryEntry {
        name: name.to_owned(),
        path: format!("{}/{name}", parent.trim_end_matches('/')),
        hidden: name.starts_with('.'),
        is_git_repository: git,
        is_symlink: false,
        registered_repository_id: None,
        error: None,
    }
}

fn listing(path: &str, parent: Option<&str>, entries: Vec<DirectoryEntry>) -> DirectoryListing {
    DirectoryListing {
        path: path.to_owned(),
        parent: parent.map(str::to_owned),
        entries,
        truncated: false,
    }
}

pub(super) fn seed(state: &mut State) {
    let on = &mut state.onboarding;
    on.directories.insert(
        DEMO_HOME.to_owned(),
        listing(
            DEMO_HOME,
            Some("/Users"),
            vec![
                entry("code", DEMO_HOME, false),
                entry("notes", DEMO_HOME, false),
            ],
        ),
    );
    on.directories.insert(
        format!("{DEMO_HOME}/code"),
        listing(
            &format!("{DEMO_HOME}/code"),
            Some(DEMO_HOME),
            vec![
                entry("apex", &format!("{DEMO_HOME}/code"), true),
                entry("sketch", &format!("{DEMO_HOME}/code"), true),
            ],
        ),
    );
    on.plain_folders.insert(format!("{DEMO_HOME}/notes"), 12);
    let owner = |id: &str, display: &str, kind| RemoteOwner {
        id: id.to_owned(),
        display: display.to_owned(),
        kind,
    };
    on.owners.push((
        ForgeKind::GitHub,
        vec![
            owner("octo", "octo", OwnerKind::Personal),
            owner("OpenThrottle", "OpenThrottle", OwnerKind::Org),
        ],
    ));
    let remote = |owner: &str, name: &str, private: bool| RemoteRepository {
        owner: owner.to_owned(),
        name: name.to_owned(),
        clone_url_ssh: format!("git@github.com:{owner}/{name}.git"),
        clone_url_https: format!("https://github.com/{owner}/{name}.git"),
        web_url: format!("https://github.com/{owner}/{name}"),
        private,
        default_branch: "main".to_owned(),
    };
    for repository in [
        remote("octo", "dotfiles", true),
        remote("octo", "rig", false),
        remote("OpenThrottle", "apex", false),
        remote("OpenThrottle", "docs-site", false),
    ] {
        on.remote_repositories.push((ForgeKind::GitHub, repository));
    }
}

fn repositories_root(state: &State) -> String {
    state
        .source_control
        .global_value(SettingKey::RepositoriesLocation)
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| DEFAULT_REPOSITORIES_ROOT.to_owned())
}

/// Register a folder as a new local-only repository with its primary checkout.
fn register(state: &mut State, path: &str, name: &str, remote: Option<String>) -> AddedFolder {
    let now = UnixMillis::now();
    let repository = Repository {
        id: RepositoryId::new_v7(),
        name: name.to_owned(),
        remote_url: remote,
        default_branch: Some("main".to_owned()),
        created_at: now,
        updated_at: now,
        archived_at: None,
    };
    let checkout = Checkout {
        id: CheckoutId::new_v7(),
        repository_id: repository.id,
        kind: CheckoutKind::Primary,
        path: path.to_owned(),
        branch: Some("main".to_owned()),
        display_name: base_name(path),
        foreign_skill_injection_enabled: false,
        managed: false,
        busy: false,
        missing_since: None,
        created_at: now,
        updated_at: now,
    };
    state.repositories.push(repository.clone());
    state.checkouts.push(checkout.clone());
    MemoryDaemon::publish(state, Change::RepositoryChanged(repository.id));
    AddedFolder {
        repository,
        checkout,
        local_origin: None,
    }
}

fn primary_at(state: &State, path: &str) -> Option<AddedFolder> {
    let checkout = state.checkouts.iter().find(|c| c.path == path)?;
    let repository = state
        .repositories
        .iter()
        .find(|r| r.id == checkout.repository_id)?;
    Some(AddedFolder {
        repository: repository.clone(),
        checkout: checkout.clone(),
        local_origin: None,
    })
}

fn forge_usable(state: &State, kind: ForgeKind) -> Fallible<()> {
    match state.source_control.forge_problem(kind) {
        Some(reason) => Err(invalid(reason)),
        None => Ok(()),
    }
}

impl MemoryDaemon {
    // ----- scripting, for tests and the demo -----

    /// Answer `fs.listDirectories` for `listing.path` with `listing`.
    pub fn set_directory(&self, listing: DirectoryListing) {
        self.state()
            .onboarding
            .directories
            .insert(listing.path.clone(), listing);
    }

    /// Make `path` a folder that is not a git repository, holding `file_count` files.
    pub fn set_plain_folder(&self, path: &str, file_count: u32) {
        self.state()
            .onboarding
            .plain_folders
            .insert(path.to_owned(), file_count);
    }

    /// What a forge lists for the signed-in account.
    pub fn set_remote_repositories(&self, kind: ForgeKind, repositories: Vec<RemoteRepository>) {
        let mut state = self.state();
        state
            .onboarding
            .remote_repositories
            .retain(|(k, _)| *k != kind);
        state
            .onboarding
            .remote_repositories
            .extend(repositories.into_iter().map(|r| (kind, r)));
    }

    /// Where a forge's account can create repositories.
    pub fn set_owners(&self, kind: ForgeKind, owners: Vec<RemoteOwner>) {
        let mut state = self.state();
        state.onboarding.owners.retain(|(k, _)| *k != kind);
        state.onboarding.owners.push((kind, owners));
    }

    /// The next publish finishes `finished`, then fails at `failed` with `message`, once.
    pub fn fail_next_publish(
        &self,
        finished: Vec<PublishStep>,
        failed: PublishStep,
        message: &str,
    ) {
        self.state().onboarding.publish_failure = Some((finished, failed, message.to_owned()));
    }

    /// Every clone job so far, oldest first.
    #[must_use]
    pub fn clone_jobs(&self) -> Vec<CloneStatus> {
        self.state()
            .onboarding
            .jobs
            .iter()
            .map(|job| job.status.clone())
            .collect()
    }

    /// Report a clone's phase and percent, as git does while it runs.
    pub fn clone_progress(&self, job_id: JobId, phase: &str, percent: Option<u8>) {
        self.with_job(job_id, |job| {
            job.status.state = CloneState::Running;
            job.status.phase = Some(phase.to_owned());
            job.status.percent = percent;
            Some(CloneEvent::Progress {
                phase: phase.to_owned(),
                percent,
            })
        });
    }

    /// Report one line of a clone's output.
    pub fn clone_output(&self, job_id: JobId, line: &str) {
        self.with_job(job_id, |job| {
            job.status.output.push(line.to_owned());
            Some(CloneEvent::Output {
                line: line.to_owned(),
            })
        });
    }

    /// The clone finished: its folder is registered as a repository.
    pub fn finish_clone(&self, job_id: JobId) {
        let mut state = self.state();
        let Some(at) = state
            .onboarding
            .jobs
            .iter()
            .position(|job| job.status.job_id == job_id)
        else {
            return;
        };
        let (url, destination) = {
            let status = &state.onboarding.jobs[at].status;
            (status.url.clone(), status.destination.clone())
        };
        let name = clone_owner_and_name(&url).map_or_else(|| base_name(&destination), |(_, n)| n);
        let remote = normalize_remote_url(&url);
        // A second clone of a registered remote joins its repository as a clone, as otd does.
        let joined = remote.as_deref().and_then(|remote| {
            state
                .repositories
                .iter()
                .find(|r| r.remote_url.as_deref() == Some(remote))
                .cloned()
        });
        let result = match joined {
            Some(repository) => {
                let now = UnixMillis::now();
                let checkout = Checkout {
                    id: CheckoutId::new_v7(),
                    repository_id: repository.id,
                    kind: CheckoutKind::Clone,
                    path: destination.clone(),
                    branch: Some("main".to_owned()),
                    display_name: base_name(&destination),
                    foreign_skill_injection_enabled: false,
                    managed: false,
                    busy: false,
                    missing_since: None,
                    created_at: now,
                    updated_at: now,
                };
                state.checkouts.push(checkout.clone());
                MemoryDaemon::publish(&mut state, Change::RepositoryChanged(repository.id));
                AddedFolder {
                    repository,
                    checkout,
                    local_origin: None,
                }
            }
            None => register(&mut state, &destination, &name, remote),
        };
        let job = &mut state.onboarding.jobs[at];
        job.status.state = CloneState::Completed;
        job.status.percent = Some(100);
        job.status.result = Some(result.clone());
        let event = CloneEvent::Finished { result };
        job.watchers.retain(|w| w.send(event.clone()).is_ok());
        job.watchers.clear();
    }

    /// The clone failed with `message`.
    pub fn fail_clone(&self, job_id: JobId, message: &str) {
        self.with_job(job_id, |job| {
            job.status.state = CloneState::Failed;
            job.status.error = Some(message.to_owned());
            Some(CloneEvent::Failed {
                message: message.to_owned(),
            })
        });
        self.close_job(job_id);
    }

    /// The `repository.addFolder` calls so far: the path and whether it asked to initialise.
    #[must_use]
    pub fn add_folder_calls(&self) -> Vec<(String, bool)> {
        self.state().onboarding.add_folder_calls.clone()
    }

    /// The `repository.clone` calls so far.
    #[must_use]
    pub fn clone_calls(&self) -> Vec<(CloneSource, Option<String>)> {
        self.state().onboarding.clone_calls.clone()
    }

    /// The `repository.create` calls so far.
    #[must_use]
    pub fn create_calls(&self) -> Vec<(String, Option<String>, Option<NewProjectRemote>)> {
        self.state().onboarding.create_calls.clone()
    }

    /// The `repository.publish` calls so far.
    #[must_use]
    pub fn publish_calls(&self) -> Vec<(RepositoryId, PublishTarget)> {
        self.state().onboarding.publish_calls.clone()
    }

    /// The `sourceControl.listRemoteRepositories` calls so far: forge, owner and query.
    #[must_use]
    pub fn list_repository_calls(&self) -> Vec<(ForgeKind, Option<String>, Option<String>)> {
        self.state().onboarding.list_repository_calls.clone()
    }

    fn with_job(&self, job_id: JobId, change: impl FnOnce(&mut CloneJob) -> Option<CloneEvent>) {
        let mut state = self.state();
        if let Some(job) = state
            .onboarding
            .jobs
            .iter_mut()
            .find(|job| job.status.job_id == job_id)
            && let Some(event) = change(job)
        {
            job.watchers.retain(|w| w.send(event.clone()).is_ok());
        }
    }

    fn close_job(&self, job_id: JobId) {
        self.with_job(job_id, |job| {
            job.watchers.clear();
            None
        });
    }

    // ----- the RPCs -----

    pub(super) fn add_folder_now(&self, path: &str, initialise: bool) -> Fallible<AddedFolder> {
        let mut state = self.state();
        state
            .onboarding
            .add_folder_calls
            .push((path.to_owned(), initialise));
        if let Some(found) = primary_at(&state, path) {
            return Ok(found);
        }
        if !path.starts_with('/') {
            return Err(invalid(format!("{path} is not an absolute path")));
        }
        if let Some(file_count) = state.onboarding.plain_folders.get(path).copied() {
            if !initialise {
                return Err(conflict(&Conflict::NotARepository {
                    path: path.to_owned(),
                    file_count,
                }));
            }
            state.onboarding.plain_folders.remove(path);
        }
        Ok(register(&mut state, path, &base_name(path), None))
    }

    pub(super) fn clone_now(
        &self,
        source: CloneSource,
        destination: Option<String>,
    ) -> Fallible<CloneStart> {
        let mut state = self.state();
        state
            .onboarding
            .clone_calls
            .push((source.clone(), destination.clone()));
        let (url, owner, name) = match &source {
            CloneSource::Url(url) => {
                let url = normalize_clone_url(url);
                let (owner, name) = clone_owner_and_name(&url)
                    .ok_or_else(|| invalid(format!("{url} is not a clone URL")))?;
                (url, owner, name)
            }
            CloneSource::Forge { owner, name, .. } => (
                format!("https://github.com/{owner}/{name}"),
                owner.clone(),
                name.clone(),
            ),
        };
        if let Some(remote) = normalize_remote_url(&url)
            && let Some(found) = state
                .repositories
                .iter()
                .find(|r| r.remote_url.as_deref() == Some(remote.as_str()))
                .and_then(|r| {
                    state
                        .checkouts
                        .iter()
                        .find(|c| c.repository_id == r.id && c.kind == CheckoutKind::Primary)
                        .map(|c| AddedFolder {
                            repository: r.clone(),
                            checkout: c.clone(),
                            local_origin: None,
                        })
                })
            && destination
                .as_deref()
                .map(str::trim)
                .is_none_or(|wanted| wanted.is_empty() || wanted == found.checkout.path)
        {
            let path = found.checkout.path.clone();
            return Ok(CloneStart::Already {
                result: found,
                path,
            });
        }
        let destination = destination.filter(|wanted| !wanted.trim().is_empty());
        let destination = destination.unwrap_or_else(|| {
            format!(
                "{}/{}/{name}",
                repositories_root(&state).trim_end_matches('/'),
                owner.to_lowercase()
            )
        });
        if state.onboarding.plain_folders.contains_key(&destination) {
            return Err(invalid(format!("{destination} exists and is not empty")));
        }
        let job_id = JobId::new_v7();
        state.onboarding.jobs.push(CloneJob {
            status: CloneStatus {
                job_id,
                state: CloneState::Queued,
                url,
                destination: destination.clone(),
                phase: None,
                percent: None,
                output: Vec::new(),
                result: None,
                error: None,
            },
            watchers: Vec::new(),
        });
        if state.onboarding.clone_stalls
            && let Some(job) = state.onboarding.jobs.last_mut()
        {
            job.status.state = CloneState::Running;
            job.status.phase = Some("Receiving objects".to_owned());
            job.status.percent = Some(42);
            job.status.output = vec![
                format!("Cloning into '{}'...", job.status.destination),
                "remote: Enumerating objects: 1284, done.".to_owned(),
                "remote: Counting objects: 100% (1284/1284), done.".to_owned(),
                "Receiving objects:  42% (539/1284)".to_owned(),
            ];
        }
        Ok(CloneStart::Started {
            job_id,
            destination,
        })
    }

    pub(super) fn clone_status_now(&self, job_id: JobId) -> Fallible<CloneStatus> {
        self.state()
            .onboarding
            .jobs
            .iter()
            .find(|job| job.status.job_id == job_id)
            .map(|job| job.status.clone())
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "clone job not found"))
    }

    pub(super) fn clone_cancel_now(&self, job_id: JobId) -> Fallible<CloneStatus> {
        let status = self.clone_status_now(job_id)?;
        if status.state.is_finished() {
            return Ok(status);
        }
        self.with_job(job_id, |job| {
            job.status.state = CloneState::Cancelled;
            Some(CloneEvent::Cancelled)
        });
        self.close_job(job_id);
        self.clone_status_now(job_id)
    }

    pub(super) fn subscribe_clone_now(&self, job_id: JobId) -> Fallible<CloneStream> {
        let mut state = self.state();
        let job = state
            .onboarding
            .jobs
            .iter_mut()
            .find(|job| job.status.job_id == job_id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "clone job not found"))?;
        let (tx, rx) = mpsc::unbounded_channel();
        let _ = tx.send(CloneEvent::Snapshot {
            status: job.status.clone(),
        });
        if !job.status.state.is_finished() {
            job.watchers.push(tx);
        }
        Ok(rx)
    }

    pub(super) fn create_now(
        &self,
        name: &str,
        destination: Option<String>,
        remote: Option<NewProjectRemote>,
    ) -> Fallible<CreatedRepository> {
        let mut state = self.state();
        state
            .onboarding
            .create_calls
            .push((name.to_owned(), destination.clone(), remote.clone()));
        let name = name.trim();
        if name.is_empty() || name.contains('/') {
            return Err(invalid(format!("{name:?} cannot be used as a folder name")));
        }
        let path = destination.unwrap_or_else(|| {
            format!("{}/{name}", repositories_root(&state).trim_end_matches('/'))
        });
        if state.onboarding.plain_folders.contains_key(&path) {
            return Err(invalid(format!("{path} exists and is not empty")));
        }
        let created = register(&mut state, &path, name, None);
        let Some(remote) = remote else {
            return Ok(CreatedRepository {
                repository: created.repository,
                checkout: created.checkout,
                path,
                published: None,
            });
        };
        let target = PublishTarget {
            kind: remote.kind,
            host: remote.host,
            owner: remote.owner,
            name: None,
            private: remote.private,
        };
        match publish(&mut state, created.repository.id, &target) {
            Ok(published) => Ok(CreatedRepository {
                repository: published.repository.clone(),
                checkout: published.checkout.clone(),
                path,
                published: Some(published),
            }),
            Err(failure) => Err(failure),
        }
    }

    pub(super) fn publish_now(
        &self,
        repository_id: RepositoryId,
        target: PublishTarget,
    ) -> Fallible<PublishedRepository> {
        let mut state = self.state();
        state
            .onboarding
            .publish_calls
            .push((repository_id, target.clone()));
        publish(&mut state, repository_id, &target)
    }

    pub(super) fn list_remote_repositories_now(
        &self,
        kind: ForgeKind,
        owner: Option<String>,
        query: Option<String>,
    ) -> Fallible<Vec<RemoteRepository>> {
        let mut state = self.state();
        state
            .onboarding
            .list_repository_calls
            .push((kind, owner.clone(), query.clone()));
        forge_usable(&state, kind)?;
        let words: Vec<String> = query
            .iter()
            .flat_map(|q| q.split_whitespace())
            .map(str::to_lowercase)
            .collect();
        Ok(state
            .onboarding
            .remote_repositories
            .iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, r)| r)
            .filter(|r| owner.as_deref().is_none_or(|o| r.owner == o))
            .filter(|r| {
                let full = format!("{}/{}", r.owner, r.name).to_lowercase();
                words.iter().all(|word| full.contains(word))
            })
            .cloned()
            .collect())
    }

    pub(super) fn list_owners_now(&self, kind: ForgeKind) -> Fallible<Vec<RemoteOwner>> {
        let state = self.state();
        forge_usable(&state, kind)?;
        Ok(state
            .onboarding
            .owners
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, owners)| owners.clone())
            .unwrap_or_default())
    }

    pub(super) fn list_directories_now(&self, path: Option<String>) -> Fallible<DirectoryListing> {
        let state = self.state();
        let path = path.unwrap_or_else(|| DEMO_HOME.to_owned());
        let mut found = state
            .onboarding
            .directories
            .get(path.trim_end_matches('/'))
            .cloned()
            .ok_or_else(|| invalid(format!("{path} is not a folder")))?;
        for entry in &mut found.entries {
            entry.registered_repository_id = state
                .checkouts
                .iter()
                .find(|c| c.path == entry.path)
                .map(|c| c.repository_id);
        }
        Ok(found)
    }
}

/// `repository.publish` on the demo's data: stops where the scripted failure says, once.
fn publish(
    state: &mut State,
    repository_id: RepositoryId,
    target: &PublishTarget,
) -> Fallible<PublishedRepository> {
    forge_usable(state, target.kind)?;
    let at = state
        .repositories
        .iter()
        .position(|r| r.id == repository_id)
        .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "repository not found"))?;
    if state.repositories[at].remote_url.is_some() {
        return Err(invalid("the repository has a remote already"));
    }
    let owner = target
        .owner
        .clone()
        .or_else(|| {
            state
                .onboarding
                .owners
                .iter()
                .find(|(k, _)| *k == target.kind)
                .and_then(|(_, owners)| owners.first().map(|o| o.id.clone()))
        })
        .unwrap_or_else(|| "octo".to_owned());
    let name = target
        .name
        .clone()
        .unwrap_or_else(|| state.repositories[at].name.clone());
    let web_url = format!("https://github.com/{owner}/{name}");
    if let Some((finished, failed, message)) = state.onboarding.publish_failure.take() {
        return Err(conflict(&Conflict::PublishIncomplete {
            repository_id,
            web_url: finished
                .contains(&PublishStep::CreateRemote)
                .then(|| web_url.clone()),
            remote_url: finished
                .contains(&PublishStep::AddOrigin)
                .then(|| format!("{web_url}.git")),
            finished,
            failed,
            message,
        }));
    }
    state.repositories[at].remote_url = Some(web_url.clone());
    state.repositories[at].updated_at = UnixMillis::now();
    let repository = state.repositories[at].clone();
    let checkout = state
        .checkouts
        .iter()
        .find(|c| c.repository_id == repository_id && c.kind == CheckoutKind::Primary)
        .cloned()
        .ok_or_else(|| invalid("the repository has no primary checkout"))?;
    MemoryDaemon::publish(state, Change::RepositoryChanged(repository_id));
    Ok(PublishedRepository {
        repository,
        checkout,
        web_url: Some(web_url.clone()),
        remote_url: format!("{web_url}.git"),
        branch: "main".to_owned(),
        steps: vec![
            PublishStep::CreateRemote,
            PublishStep::AddOrigin,
            PublishStep::Push,
            PublishStep::Register,
        ],
        merged_from: None,
        demoted_checkout: None,
    })
}

#[cfg(test)]
mod tests {
    use super::DemoOnboarding;

    #[test]
    fn a_demo_stage_list_turns_on_what_it_names() {
        let staged = DemoOnboarding::parse("host-browser, clone-stalls,nonsense");
        assert!(staged.host_browser && staged.clone_stalls);
        assert!(!staged.no_repositories && !staged.local_repository && !staged.publish_fails);
        assert_eq!(DemoOnboarding::parse(""), DemoOnboarding::default());
    }
}
