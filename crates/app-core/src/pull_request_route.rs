//! Pull request sharing across machines (plan 01a2a1b0): when this machine holds no sign-in for a
//! pull request's forge, its reads and review actions go through a linked machine that does, over
//! the same paired connection the composer's `@` menu uses (`ot_client::machines`).
//!
//! A repository is the same one on both machines when its normalized remote is. A machine counts
//! when it has that repository and `pullRequests.access` says it is signed in. The page names the
//! machine it went through.

use ot_client::domain::{
    ForgeAccess, PullRequestCapabilities, PullRequestDetail, PullRequestFilesPage, PullRequestPart,
    PullRequestWrite, RepositoryId,
};
use ot_client::{Client, machines};

use crate::client::{AppClient, ClientFailure, Fallible};

/// A pull request read through a linked machine.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkedPullRequest {
    /// The machine that answered.
    pub machine: String,
    pub detail: PullRequestDetail,
    pub capabilities: Option<PullRequestCapabilities>,
}

/// The sentence for "nobody can reach this forge": how to sign in here, or on a linked machine.
#[must_use]
pub fn sign_in_hint(forge_hint: Option<&str>) -> String {
    let why = forge_hint.unwrap_or("This Mac has no sign-in for this repository's forge.");
    format!(
        "{why} Sign in here (Settings › Forges, or `gh auth login` / `glab auth login`), or link a \
         machine that is signed in (`ot phone-access on` there, then `ot pair`): its sign-in is \
         used for reviews."
    )
}

/// Every machine `local` is linked to (or only `only`), connected. A machine that does not answer
/// is left out.
pub async fn connect(local: &Client, only: Option<&str>) -> Vec<(String, Client)> {
    let Ok(names) = machines::list(local).await else {
        return Vec::new();
    };
    let mut linked = Vec::new();
    for listed in names {
        let name = listed.name;
        if only.is_some_and(|only| only != name) {
            continue;
        }
        let Ok(machine) = machines::load(local, &name).await else {
            continue;
        };
        let connecting = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            machines::connect(local, &machine),
        );
        if let Ok(Ok(client)) = connecting.await {
            linked.push((name, client));
        }
    }
    linked
}

/// The repository on `client` whose remote is `remote_url`.
async fn repository_of<C: AppClient>(client: &C, remote_url: &str) -> Option<RepositoryId> {
    client
        .repository_list(false)
        .await
        .ok()?
        .into_iter()
        .find(|repository| repository.remote_url.as_deref() == Some(remote_url))
        .map(|repository| repository.id)
}

/// The repository on `client` and whether its forge is signed in there.
async fn signed_in_repository<C: AppClient>(client: &C, remote_url: &str) -> Option<RepositoryId> {
    let id = repository_of(client, remote_url).await?;
    let access: ForgeAccess = client.pull_request_access(id).await.ok()?;
    access.signed_in.then_some(id)
}

/// Read pull request `number` of the repository with `remote_url` through the first of `machines`
/// that holds a sign-in for it. `Ok(None)` when none does.
pub async fn read_through<C: AppClient>(
    remote_url: &str,
    number: u64,
    machines: &[(String, C)],
) -> Fallible<Option<LinkedPullRequest>> {
    for (machine, client) in machines {
        let Some(id) = signed_in_repository(client, remote_url).await else {
            continue;
        };
        let detail = client
            .pull_request_detail(id, number)
            .await
            .map_err(|failure| through(machine, failure))?;
        let capabilities = client.pull_request_capabilities(id).await.ok();
        return Ok(Some(LinkedPullRequest {
            machine: machine.clone(),
            detail,
            capabilities,
        }));
    }
    Ok(None)
}

/// Read one page of the files of pull request `number` through `machine`.
pub async fn files_through<C: AppClient>(
    remote_url: &str,
    number: u64,
    cursor: Option<String>,
    machine: &(String, C),
) -> Fallible<PullRequestFilesPage> {
    let (name, client) = machine;
    let Some(id) = signed_in_repository(client, remote_url).await else {
        return Err(no_longer_signed_in(name));
    };
    client
        .pull_request_files(id, number, cursor)
        .await
        .map_err(|failure| through(name, failure))
}

/// The files of a pull request that was read whole, as the one page they make.
///
/// # Errors
/// Why they could not be read, when the answer says so.
pub fn files_of(whole: PullRequestDetail) -> Fallible<PullRequestFilesPage> {
    if let Some(why) = whole.missing_reason(PullRequestPart::Files) {
        return Err(ClientFailure::new(
            crate::client::FailureKind::Invalid,
            why.to_owned(),
        ));
    }
    Ok(PullRequestFilesPage {
        diff_missing: whole.diff_missing().map(str::to_owned),
        files: whole.files,
        next: None,
        total: whole.changed_files,
        head_sha: whole.head.and_then(|head| head.sha),
        restarted: false,
        incomplete: whole.files_left_out,
    })
}

fn no_longer_signed_in(machine: &str) -> ClientFailure {
    ClientFailure::new(
        crate::client::FailureKind::Invalid,
        format!("{machine} is no longer signed in to this repository's forge"),
    )
}

/// Do a review action on pull request `number` through `machine`.
pub async fn write_through<C: AppClient>(
    remote_url: &str,
    number: u64,
    write: PullRequestWrite,
    machine: &(String, C),
) -> Fallible<()> {
    let (name, client) = machine;
    let Some(id) = signed_in_repository(client, remote_url).await else {
        return Err(no_longer_signed_in(name));
    };
    client
        .pull_request_write(id, number, write)
        .await
        .map_err(|failure| through(name, failure))
}

/// The review actions a linked machine may do for us; the rest need this machine's own sign-in.
#[must_use]
pub fn is_review_action(write: &PullRequestWrite) -> bool {
    matches!(
        write,
        PullRequestWrite::Comment { .. }
            | PullRequestWrite::ReplyToThread { .. }
            | PullRequestWrite::ResolveThread { .. }
            | PullRequestWrite::UnresolveThread { .. }
            | PullRequestWrite::Review(_)
    )
}

/// What a page may not do while it goes through `machine`: everything but reviewing.
#[must_use]
pub fn limit_to_reviews(
    mut capabilities: PullRequestCapabilities,
    machine: &str,
) -> PullRequestCapabilities {
    use ot_client::domain::Capability::Unsupported;
    let why = || {
        Unsupported(format!(
            "Only reviews go through {machine}: sign in to this repository's forge on this Mac to do this"
        ))
    };
    capabilities.merge = why();
    capabilities.auto_merge = why();
    capabilities.close = why();
    capabilities.reopen = why();
    capabilities.revert = why();
    capabilities.approve_runs = why();
    capabilities
}

fn through(machine: &str, mut failure: ClientFailure) -> ClientFailure {
    failure.message = format!("{machine}: {}", failure.message);
    failure
}
