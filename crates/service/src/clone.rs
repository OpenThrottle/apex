//! Cloning a repository (`repository.clone`): resolving what to clone and where, the
//! `repository_clone` daemon job, and the registry that tracks each job's progress and result for
//! `repository.cloneStatus` and `repository.subscribeClone`.
//!
//! The job lives in the `jobs` table like every other (so it has a lease and a worker lane), but
//! the table has no result or progress column: those are kept in memory in [`Clones`], per job id.
//! After a daemon restart a clone job that was running is not resumed (a half-cloned folder is
//! never reused) and its status is unknown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ot_api::domain::{
    AddedFolder, CheckoutKind, CloneEvent, CloneStart, CloneState, CloneStatus, ForgeKind, JobId,
    RepositoriesLayout, SettingKey, clone_owner_and_name, clone_url_host, expand_home,
    forge_kind_for_host, host_mappings, https_fallback_url, normalize_clone_url,
    normalize_remote_url,
};
use ot_api::{ApiError, RpcResult};
use ot_git::{CloneError, CloneProgress, Git};
use ot_jobs::{HandlerError, Job};
use ot_store::Store;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::rpc::store_error;

/// The job kind of a clone.
pub const REPOSITORY_CLONE: &str = "repository_clone";

/// How many lines of job output a status keeps.
const OUTPUT_LINES_MAX: usize = 100;

/// How many events a slow subscriber may lag behind before it is told to re-read the status.
const EVENT_BUFFER: usize = 256;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the `repository_clone` job needs, as stored in its payload.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Payload {
    /// What to clone first.
    url: String,
    /// The HTTPS twin to retry with when `url` is SSH and SSH fails for want of access.
    #[serde(default)]
    https_url: Option<String>,
    /// `-c` pairs for the HTTPS retry: the forge CLI's git credential helper.
    #[serde(default)]
    https_config: Vec<String>,
    destination: String,
    /// The primary checkout whose folder is gone, to point at the new folder.
    #[serde(default)]
    repoint: Option<ot_api::domain::CheckoutId>,
}

/// One tracked job: its status and the stream of changes to it.
#[derive(Debug)]
struct Tracked {
    status: Mutex<CloneStatus>,
    events: broadcast::Sender<CloneEvent>,
    cancel: CancellationToken,
}

impl Tracked {
    /// Fold `event` into the status and tell every subscriber, in one step, so a subscriber that
    /// joins at any moment sees each event either in its snapshot or on its stream.
    fn emit(&self, event: CloneEvent) {
        let mut status = lock(&self.status);
        match &event {
            CloneEvent::Snapshot { .. } => return,
            CloneEvent::Progress { phase, percent } => {
                status.state = CloneState::Running;
                status.phase = Some(phase.clone());
                status.percent = *percent;
            }
            CloneEvent::Output { line } => {
                if status.output.len() >= OUTPUT_LINES_MAX {
                    status.output.remove(0);
                }
                status.output.push(line.clone());
            }
            CloneEvent::Finished { result } => {
                status.state = CloneState::Completed;
                status.percent = Some(100);
                status.result = Some(result.clone());
            }
            CloneEvent::Failed { message } => {
                status.state = CloneState::Failed;
                status.error = Some(message.clone());
            }
            CloneEvent::Cancelled => status.state = CloneState::Cancelled,
        }
        // No subscriber is not an error.
        let _ = self.events.send(event);
    }

    fn snapshot(&self) -> CloneStatus {
        lock(&self.status).clone()
    }

    fn is_finished(&self) -> bool {
        lock(&self.status).state.is_finished()
    }
}

/// Every clone job this daemon has run, by job id. Cheap to clone.
#[derive(Clone, Debug, Default)]
pub(crate) struct Clones {
    jobs: Arc<Mutex<HashMap<JobId, Arc<Tracked>>>>,
}

impl Clones {
    /// The job's entry, made on first ask (the RPC and the worker race to be first).
    fn ensure(&self, id: JobId, url: &str, destination: &str) -> Arc<Tracked> {
        let mut jobs = lock(&self.jobs);
        Arc::clone(jobs.entry(id).or_insert_with(|| {
            Arc::new(Tracked {
                status: Mutex::new(CloneStatus {
                    job_id: id,
                    state: CloneState::Queued,
                    url: redact(url),
                    destination: destination.to_owned(),
                    phase: None,
                    percent: None,
                    output: Vec::new(),
                    result: None,
                    error: None,
                }),
                events: broadcast::channel(EVENT_BUFFER).0,
                cancel: CancellationToken::new(),
            })
        }))
    }

    fn get(&self, id: JobId) -> Option<Arc<Tracked>> {
        lock(&self.jobs).get(&id).cloned()
    }

    /// Whether an unfinished job is cloning into `destination`.
    fn busy(&self, destination: &str) -> bool {
        lock(&self.jobs).values().any(|tracked| {
            let status = lock(&tracked.status);
            !status.state.is_finished() && status.destination == destination
        })
    }

    /// The job's status; the receiver is `None` when it already finished.
    pub(crate) fn subscribe(
        &self,
        id: JobId,
    ) -> Option<(CloneStatus, Option<broadcast::Receiver<CloneEvent>>)> {
        let tracked = self.get(id)?;
        let status = lock(&tracked.status);
        let receiver = (!status.state.is_finished()).then(|| tracked.events.subscribe());
        Some((status.clone(), receiver))
    }

    pub(crate) fn status(&self, id: JobId) -> Option<CloneStatus> {
        self.get(id).map(|tracked| tracked.snapshot())
    }

    /// Cancel a job: a queued one is settled at once, a running one when its git is killed and
    /// its folder removed.
    pub(crate) fn cancel(&self, id: JobId) -> Option<CloneStatus> {
        let tracked = self.get(id)?;
        let queued = {
            let status = lock(&tracked.status);
            if status.state.is_finished() {
                return Some(status.clone());
            }
            status.state == CloneState::Queued
        };
        tracked.cancel.cancel();
        if queued {
            tracked.emit(CloneEvent::Cancelled);
        }
        Some(tracked.snapshot())
    }
}

/// `url` without credentials (`https://user:token@host/..`).
pub(crate) fn redact(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => match rest.split_once('/') {
            Some((authority, path)) if authority.contains('@') => {
                let host = authority
                    .rsplit_once('@')
                    .map_or(authority, |(_, host)| host);
                format!("{scheme}://{host}/{path}")
            }
            _ => url.to_owned(),
        },
        None => url.to_owned(),
    }
}

/// The git credential helper of a forge's CLI, as the `-c` pairs that make a clone use it alone.
pub(crate) fn credential_helper(kind: Option<ForgeKind>) -> Vec<String> {
    let helper = match kind {
        Some(ForgeKind::GitHub) => "!gh auth git-credential",
        Some(ForgeKind::GitLab) => "!glab auth git-credential",
        _ => return Vec::new(),
    };
    // An empty value first resets the helpers git would otherwise try (a keychain with another
    // account's login).
    vec![
        "credential.helper=".to_owned(),
        format!("credential.helper={helper}"),
    ]
}

/// Whether two paths name the same folder: equal as written, or once symlinks are resolved.
fn same_folder(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (
        ot_platform::files::canonicalize(a),
        ot_platform::files::canonicalize(b),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Why a destination cannot be cloned into, or `None` when it can: absent, or an empty folder.
pub(crate) fn destination_problem(dest: &Path) -> Option<String> {
    match std::fs::read_dir(dest) {
        Ok(mut entries) => entries
            .next()
            .is_some()
            .then(|| format!("{} exists and is not empty", dest.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) if dest.exists() => Some(format!("{} exists and is not a folder", dest.display())),
        Err(err) => Some(format!("{} cannot be used: {err}", dest.display())),
    }
}

/// What a caller asked `repository.clone` for.
#[derive(Debug, Default)]
pub(crate) struct CloneRequest {
    pub url: Option<String>,
    pub kind: Option<ForgeKind>,
    pub host: Option<String>,
    pub owner: Option<String>,
    pub name: Option<String>,
    pub destination: Option<String>,
}

/// Where a clone comes from, resolved.
struct Source {
    url: String,
    https_url: Option<String>,
    forge: Option<ForgeKind>,
    owner: String,
    name: String,
}

fn invalid<T>(why: impl Into<String>) -> RpcResult<T> {
    Err(ApiError::Invalid(why.into()).into())
}

impl Service {
    /// `repository.clone`: resolve the source and destination, answer `already` for a repository
    /// whose checkout is on disk, else queue the clone job.
    pub(crate) async fn clone_repository(&self, request: CloneRequest) -> RpcResult<CloneStart> {
        let source = self.clone_source(&request).await?;
        let remote = normalize_remote_url(&source.url)
            .ok_or_else(|| ApiError::Invalid(format!("{:?} is not a git URL", source.url)))?;

        // Registered already? A primary still on disk answers `already`, unless the caller named
        // another folder: that makes a second clone, registered as a `CheckoutKind::Clone`.
        let explicit = request
            .destination
            .as_deref()
            .is_some_and(|text| !text.trim().is_empty());
        let mut already = None;
        let mut repoint = None;
        if let Some(repository) = self
            .store
            .repository_by_remote(&remote)
            .await
            .map_err(store_error)?
        {
            let checkouts = self
                .store
                .list_checkouts(Some(repository.id))
                .await
                .map_err(store_error)?;
            if let Some(primary) = checkouts
                .into_iter()
                .find(|checkout| checkout.kind == CheckoutKind::Primary)
            {
                if Path::new(&primary.path).exists() {
                    let path = primary.path.clone();
                    let result = AddedFolder {
                        repository,
                        checkout: primary,
                        local_origin: None,
                    };
                    if !explicit {
                        return Ok(CloneStart::Already { result, path });
                    }
                    already = Some((result, path));
                } else {
                    repoint = Some(primary.id);
                }
            }
        }

        let destination = self
            .clone_destination(&source, request.destination.as_deref())
            .await?;
        if let Some((result, path)) = already
            && same_folder(&destination, Path::new(&path))
        {
            return Ok(CloneStart::Already { result, path });
        }
        if let Some(why) = destination_problem(&destination) {
            return invalid(why);
        }
        let destination = destination.to_string_lossy().into_owned();
        if self.clones.busy(&destination) {
            return invalid(format!("a clone into {destination} is already running"));
        }

        let https_config = credential_helper(source.forge);
        let payload = Payload {
            url: source.url.clone(),
            https_url: source.https_url,
            https_config,
            destination: destination.clone(),
            repoint,
        };
        let payload = serde_json::to_value(&payload)
            .map_err(|err| ApiError::Internal(format!("clone payload: {err}")))?;
        let job = self
            .jobs
            .enqueue(REPOSITORY_CLONE, &payload)
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?;
        let job_id = JobId::from(job.id);
        self.clones.ensure(job_id, &source.url, &destination);
        Ok(CloneStart::Started {
            job_id,
            destination,
        })
    }

    /// The clone URL, its HTTPS twin and `owner/name` of what the request names.
    async fn clone_source(&self, request: &CloneRequest) -> RpcResult<Source> {
        let text = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let (url, owner, name) = (
            text(&request.url),
            text(&request.owner),
            text(&request.name),
        );
        if let Some(url) = url {
            if request.kind.is_some() || owner.is_some() || name.is_some() {
                return invalid("name the repository by url, or by kind, owner and name, not both");
            }
            let url = normalize_clone_url(&url);
            let (owner, name) = clone_owner_and_name(&url).ok_or_else(|| {
                ApiError::Invalid(format!("{url:?} does not name an owner and a repository"))
            })?;
            let mappings = self.forge_host_mappings().await?;
            let forge = clone_url_host(&url).and_then(|host| forge_kind_for_host(&host, &mappings));
            return Ok(Source {
                https_url: https_fallback_url(&url),
                url,
                forge,
                owner,
                name,
            });
        }
        let (Some(kind), Some(owner), Some(name)) = (request.kind, owner, name) else {
            return invalid("give a url, or kind, owner and name");
        };
        let host = text(&request.host);
        let found = self
            .list_remote_repositories(kind, host.as_deref(), Some(&owner), Some(&name))
            .await?
            .into_iter()
            .find(|repository| {
                repository.owner.eq_ignore_ascii_case(&owner)
                    && repository.name.eq_ignore_ascii_case(&name)
            })
            .ok_or_else(|| {
                ApiError::NotFound(format!(
                    "repository {owner}/{name} on {}",
                    kind.display_name()
                ))
            })?;
        Ok(Source {
            url: found.clone_url_ssh,
            https_url: Some(found.clone_url_https),
            forge: Some(kind),
            // An Azure DevOps owner is `organization/project`: one folder name needs one segment.
            owner: found.owner.replace('/', "-"),
            name: found.name,
        })
    }

    async fn forge_host_mappings(
        &self,
    ) -> RpcResult<std::collections::BTreeMap<String, ForgeKind>> {
        let value = self
            .store
            .resolve_setting(SettingKey::ForgeHostMappings, None)
            .await
            .map_err(store_error)?;
        Ok(host_mappings(&value.value))
    }

    /// An explicit destination (`~` allowed, absolute), else the repositories location's
    /// `<owner lowercased>/<name>`.
    async fn clone_destination(
        &self,
        source: &Source,
        explicit: Option<&str>,
    ) -> RpcResult<PathBuf> {
        let (layout, explicit) = self.repositories_layout(explicit).await?;
        layout
            .clone_destination(&source.owner, &source.name, explicit.as_deref())
            .map_err(|err| ApiError::Invalid(err.to_string()).into())
    }

    /// The repositories layout (the `repositories.location` setting) and the explicit destination
    /// the caller gave, `~` expanded and required to be absolute.
    pub(crate) async fn repositories_layout(
        &self,
        explicit: Option<&str>,
    ) -> RpcResult<(RepositoriesLayout, Option<PathBuf>)> {
        let home = crate::path_env::home();
        let explicit = explicit.map(str::trim).filter(|text| !text.is_empty());
        let explicit = match explicit {
            Some(text) => {
                let path = expand_home(text, home.as_deref());
                if !path.is_absolute() {
                    return invalid(format!("{text:?} is not an absolute path"));
                }
                Some(path)
            }
            None => None,
        };
        let location = self
            .store
            .resolve_setting(SettingKey::RepositoriesLocation, None)
            .await
            .map_err(store_error)?;
        let layout = RepositoriesLayout::from_setting(
            location
                .value
                .as_str()
                .unwrap_or(ot_api::domain::DEFAULT_REPOSITORIES_ROOT),
            home.as_deref(),
        );
        Ok((layout, explicit))
    }
}

/// Runs the `repository_clone` job.
#[derive(Clone, Debug)]
pub(crate) struct CloneRunner {
    pub(crate) store: Store,
    pub(crate) clones: Clones,
    pub(crate) git: Git,
}

impl CloneRunner {
    pub(crate) async fn handle(
        &self,
        job: Job,
        lease_lost: CancellationToken,
    ) -> Result<(), HandlerError> {
        let payload: Payload = serde_json::from_value(job.payload.clone())
            .map_err(|err| HandlerError::fatal(format!("clone payload: {err}")))?;
        let tracked = self
            .clones
            .ensure(JobId::from(job.id), &payload.url, &payload.destination);
        if tracked.is_finished() {
            // Cancelled while it waited.
            return Ok(());
        }
        if job.attempts > 1 {
            let message = "the daemon restarted while this clone ran; clone again".to_owned();
            tracked.emit(CloneEvent::Failed {
                message: message.clone(),
            });
            return Err(HandlerError::fatal(message));
        }
        // Losing the lease cancels the clone like a cancel request does.
        let forward = {
            let token = tracked.cancel.clone();
            tokio::spawn(async move {
                lease_lost.cancelled().await;
                token.cancel();
            })
        };
        let destination = Path::new(&payload.destination);
        let created = missing_ancestors(destination).await;
        let outcome = self.run(&payload, &tracked).await;
        forward.abort();
        match outcome {
            Ok(added) => {
                tracked.emit(CloneEvent::Finished { result: added });
                Ok(())
            }
            Err(Failure::Cancelled) => {
                remove_partial(destination).await;
                remove_created(&created).await;
                tracked.emit(CloneEvent::Cancelled);
                Ok(())
            }
            Err(Failure::Clone(message)) => {
                remove_partial(destination).await;
                remove_created(&created).await;
                tracked.emit(CloneEvent::Failed {
                    message: message.clone(),
                });
                Err(HandlerError::fatal(message))
            }
            // The clone worked and stays; only registering it failed.
            Err(Failure::Register(message)) => {
                tracked.emit(CloneEvent::Failed {
                    message: message.clone(),
                });
                Err(HandlerError::fatal(message))
            }
        }
    }

    async fn run(&self, payload: &Payload, tracked: &Tracked) -> Result<AddedFolder, Failure> {
        let destination = PathBuf::from(&payload.destination);
        if let Some(why) = destination_problem(&destination) {
            return Err(Failure::Clone(why));
        }
        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|err| {
                Failure::Clone(format!("could not create {}: {err}", parent.display()))
            })?;
        }
        tracked.emit(CloneEvent::Progress {
            phase: "Cloning".to_owned(),
            percent: None,
        });
        let progress = |CloneProgress { phase, percent }: CloneProgress| {
            tracked.emit(CloneEvent::Progress { phase, percent });
        };
        let first = ot_git::clone(
            &self.git,
            &payload.url,
            &destination,
            &[],
            &tracked.cancel,
            progress,
        )
        .await;
        let outcome = match first {
            Err(CloneError::Failed { stderr })
                if payload.https_url.is_some() && ot_git::is_ssh_access_failure(&stderr) =>
            {
                let https = payload.https_url.as_deref().unwrap_or_default();
                remove_partial(&destination).await;
                let helper = if payload.https_config.is_empty() {
                    ""
                } else {
                    " with the forge CLI's credentials"
                };
                tracked.emit(CloneEvent::Output {
                    line: format!(
                        "SSH clone failed ({}); retrying once over HTTPS{helper}: {}",
                        ssh_reason(&stderr),
                        redact(https)
                    ),
                });
                ot_git::clone(
                    &self.git,
                    https,
                    &destination,
                    &payload.https_config,
                    &tracked.cancel,
                    progress,
                )
                .await
            }
            other => other,
        };
        match outcome {
            Ok(()) => {}
            Err(CloneError::Cancelled) => return Err(Failure::Cancelled),
            Err(CloneError::Failed { stderr }) => {
                return Err(Failure::Clone(with_sign_in_hint(
                    first_line_or(&stderr),
                    &stderr,
                )));
            }
            Err(err) => return Err(Failure::Clone(err.to_string())),
        }
        if tracked.cancel.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        tracked.emit(CloneEvent::Output {
            line: format!("cloned into {}", destination.display()),
        });
        self.register(payload, &destination)
            .await
            .map_err(Failure::Register)
    }

    /// Register the clone, or (its old folder gone) point the repository's primary checkout at it.
    async fn register(&self, payload: &Payload, destination: &Path) -> Result<AddedFolder, String> {
        let dir = tokio::fs::canonicalize(destination)
            .await
            .map(ot_platform::files::plain)
            .map_err(|err| format!("{} cannot be read: {err}", destination.display()))?;
        let message = |err: jsonrpsee::types::ErrorObjectOwned| err.message().to_owned();
        let Some(checkout_id) = payload.repoint else {
            return crate::register_folder(&self.store, &self.git, &dir)
                .await
                .map_err(message);
        };
        let cancel = CancellationToken::new();
        let branch = ot_git::current_branch(&self.git, &dir, &cancel)
            .await
            .map_err(|err| err.to_string())?;
        let checkout = self
            .store
            .repoint_checkout(checkout_id, &dir.to_string_lossy(), branch)
            .await
            .map_err(|err| message(store_error(err)))?;
        let repository = self
            .store
            .get_repository(checkout.repository_id)
            .await
            .map_err(|err| message(store_error(err)))?
            .ok_or_else(|| "the repository was deleted while it cloned".to_owned())?;
        Ok(AddedFolder {
            repository,
            checkout,
            local_origin: None,
        })
    }
}

/// Why a clone job ended without a result.
enum Failure {
    Cancelled,
    /// The clone failed; nothing of it remains.
    Clone(String),
    /// The clone worked but could not be registered; its folder stays.
    Register(String),
}

/// The line of git's stderr that says why SSH was refused, trimmed.
pub(crate) fn ssh_reason(stderr: &str) -> String {
    let find = |needle: &str| stderr.lines().find(|line| line.contains(needle));
    find("Permission denied")
        .or_else(|| find("Host key verification failed"))
        .or_else(|| find("Could not read from remote repository"))
        .or_else(|| stderr.lines().find(|line| !line.trim().is_empty()))
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// git's error text, trimmed to what a person needs: all of it, as git wrote it.
pub(crate) fn first_line_or(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        "git clone failed".to_owned()
    } else {
        text.to_owned()
    }
}

/// The folders above `destination` that do not exist yet, outermost first: what a clone creates
/// on its way, and so what it may remove again. Never a folder that exists, nor any above one.
async fn missing_ancestors(destination: &Path) -> Vec<PathBuf> {
    let mut missing = Vec::new();
    let mut current = destination.parent();
    while let Some(dir) = current {
        if tokio::fs::try_exists(dir).await.unwrap_or(true) {
            break;
        }
        missing.push(dir.to_path_buf());
        current = dir.parent();
    }
    missing.reverse();
    missing
}

/// Remove the folders a clone created, innermost first; `remove_dir` leaves any that holds something.
async fn remove_created(created: &[PathBuf]) {
    for dir in created.iter().rev() {
        if tokio::fs::remove_dir(dir).await.is_err() {
            break;
        }
    }
}

/// `message`, with how to get past a forge that wants a sign-in when git's `stderr` says it does.
fn with_sign_in_hint(message: String, stderr: &str) -> String {
    if stderr.contains("terminal prompts disabled") || stderr.contains("could not read Username") {
        format!(
            "{message}\nthe forge needs a sign-in for this URL; sign in with its CLI or use an SSH URL"
        )
    } else {
        message
    }
}

/// Remove what a failed or cancelled clone left. Errors are logged: there is nothing more to do.
async fn remove_partial(destination: &Path) {
    match crate::create::remove_tree(destination).await {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            tracing::warn!(path = %destination.display(), %err, "could not remove a partial clone");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_not_kept_in_a_status() {
        assert_eq!(
            redact("https://user:tok@github.com/o/r.git"),
            "https://github.com/o/r.git"
        );
        assert_eq!(redact("git@github.com:o/r.git"), "git@github.com:o/r.git");
    }

    #[test]
    fn the_ssh_reason_is_the_line_that_names_it() {
        let stderr = "Cloning into 'x'...\ngit@h: Permission denied (publickey).\nfatal: Could not read from remote repository.";
        assert_eq!(ssh_reason(stderr), "git@h: Permission denied (publickey).");
        assert_eq!(
            ssh_reason("Host key verification failed.\nfatal: Could not read"),
            "Host key verification failed."
        );
        assert_eq!(ssh_reason(""), "");
    }

    #[test]
    fn forges_with_a_cli_helper_reset_the_others() {
        assert_eq!(
            credential_helper(Some(ForgeKind::GitHub)),
            [
                "credential.helper=",
                "credential.helper=!gh auth git-credential"
            ]
        );
        assert_eq!(credential_helper(Some(ForgeKind::GitLab)).len(), 2);
        assert!(credential_helper(Some(ForgeKind::Bitbucket)).is_empty());
        assert!(credential_helper(None).is_empty());
    }

    #[test]
    fn only_an_absent_or_empty_folder_can_be_cloned_into() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        assert_eq!(destination_problem(&dir.path().join("new")), None);
        assert_eq!(destination_problem(dir.path()), None);
        std::fs::write(dir.path().join("f"), "x")?;
        assert!(destination_problem(dir.path()).is_some_and(|why| why.contains("not empty")));
        assert!(
            destination_problem(&dir.path().join("f"))
                .is_some_and(|why| why.contains("not a folder"))
        );
        Ok(())
    }

    #[test]
    fn a_status_follows_its_events_and_late_joiners_see_it() {
        let clones = Clones::default();
        let id = JobId::new_v7();
        let tracked = clones.ensure(id, "git@h:o/r.git", "/d");
        let (status, rx) = clones.subscribe(id).expect("tracked");
        assert_eq!(status.state, CloneState::Queued);
        let mut rx = rx.expect("live");
        tracked.emit(CloneEvent::Progress {
            phase: "Receiving objects".to_owned(),
            percent: Some(40),
        });
        assert_eq!(
            rx.try_recv().ok(),
            Some(CloneEvent::Progress {
                phase: "Receiving objects".to_owned(),
                percent: Some(40),
            })
        );
        let status = clones.status(id).expect("tracked");
        assert_eq!(
            (status.state, status.percent),
            (CloneState::Running, Some(40))
        );
        tracked.emit(CloneEvent::Cancelled);
        let (status, rx) = clones.subscribe(id).expect("tracked");
        assert_eq!(status.state, CloneState::Cancelled);
        assert!(rx.is_none());
        // A cancel of a finished job changes nothing.
        assert_eq!(
            clones.cancel(id).map(|s| s.state),
            Some(CloneState::Cancelled)
        );
    }

    #[test]
    fn cancelling_a_queued_job_settles_it_at_once() {
        let clones = Clones::default();
        let id = JobId::new_v7();
        let tracked = clones.ensure(id, "u", "/d");
        assert!(clones.busy("/d"));
        assert_eq!(
            clones.cancel(id).map(|s| s.state),
            Some(CloneState::Cancelled)
        );
        assert!(tracked.cancel.is_cancelled());
        assert!(!clones.busy("/d"));
    }

    use ot_agents::secrets::{MemorySecretStore, SecretStore};
    use ot_api::domain::RemoteRepository;

    async fn fake_service(dir: &Path) -> anyhow::Result<Service> {
        let config = crate::Config {
            model_dir: dir.join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: crate::ForgeChoice::Fake(None),
            ..crate::Config::default()
        };
        Ok(Service::open(&dir.join("otd.db"), config).await?)
    }

    /// A picker choice is looked up through the forge adapter, cloned over SSH with the HTTPS URL
    /// kept for the retry, and lands under the repositories location with the owner lowercased.
    #[tokio::test]
    async fn a_picked_repository_resolves_through_the_forge() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = fake_service(dir.path()).await?;
        let root = dir.path().join("repos");
        service
            .store
            .set_setting(
                ot_api::domain::SettingsScope::Global,
                SettingKey::RepositoriesLocation,
                &serde_json::json!(root.to_string_lossy()),
            )
            .await?;
        let fake = service
            .forges
            .fake_forge()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no fake forge"))?;
        fake.set_repositories(vec![RemoteRepository {
            owner: "Octo".to_owned(),
            name: "Widget".to_owned(),
            clone_url_ssh: "git@example.com:Octo/Widget.git".to_owned(),
            clone_url_https: "https://example.com/Octo/Widget.git".to_owned(),
            web_url: "https://example.com/Octo/Widget".to_owned(),
            private: false,
            default_branch: "main".to_owned(),
        }]);
        let request = CloneRequest {
            kind: Some(ForgeKind::GitLab),
            host: Some("example.com".to_owned()),
            owner: Some("Octo".to_owned()),
            name: Some("Widget".to_owned()),
            ..CloneRequest::default()
        };
        let source = service
            .clone_source(&request)
            .await
            .map_err(|err| anyhow::anyhow!("{err:?}"))?;
        assert_eq!(source.url, "git@example.com:Octo/Widget.git");
        assert_eq!(
            source.https_url.as_deref(),
            Some("https://example.com/Octo/Widget.git")
        );
        assert_eq!(source.forge, Some(ForgeKind::GitLab));
        let started = service
            .clone_repository(request)
            .await
            .map_err(|err| anyhow::anyhow!("{err:?}"))?;
        let CloneStart::Started { destination, .. } = started else {
            anyhow::bail!("expected a started clone: {started:?}");
        };
        assert_eq!(
            destination,
            root.join("octo").join("Widget").to_string_lossy()
        );
        // A choice the forge does not list is NOT_FOUND, not a guess.
        let missing = service
            .clone_source(&CloneRequest {
                kind: Some(ForgeKind::GitLab),
                owner: Some("octo".to_owned()),
                name: Some("nope".to_owned()),
                ..CloneRequest::default()
            })
            .await;
        assert!(missing.is_err());
        Ok(())
    }
}
