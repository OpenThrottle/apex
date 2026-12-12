//! Repository tools: list_repositories, list_host_directories, add_repository_folder,
//! clone_repository and create_repository.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ot_client::OtApiClient;
use ot_client::domain::{CloneStart, CloneState, ForgeKind};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, non_blank, pretty, to_json, tool};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<List, _, _>(
            "list_repositories",
            "List registered repositories by name. Archived ones are hidden unless \
             includeArchived is true. Each has id, name, remoteUrl, defaultBranch, archivedAt \
             (null when active) and checkouts (the folders it is checked out in: id, path, \
             branch, kind, displayName, busy). Use a repository id as \
             runConfigJson.workspace.repositoryId or to see which repositories a project links.",
            list_repositories,
        ),
        tool::<Browse, _, _>(
            "list_host_directories",
            "List the child folders (never files) of a folder on the machine otd runs on, to find \
             where a repository lives. Omit path for the home folder; otherwise it must be \
             absolute. Returns path, parent, truncated (more than 1000 folders) and entries, \
             sorted by name, each with name, path, hidden, isGitRepository, isSymlink, \
             registeredRepositoryId (a registered checkout is there) and error (a folder otd \
             could not look into). Read-only.",
            list_host_directories,
        ),
        tool::<AddFolder, _, _>(
            "add_repository_folder",
            "Register a folder on the machine otd runs on as a repository, with the folder as \
             its checkout. path must be absolute and may be any folder inside a git repository \
             (it resolves to the top level) or a linked worktree (it resolves to the main \
             checkout). Registering a folder again returns the existing rows. A folder that is \
             not a git repository is refused with its file count; only with the user's consent \
             call again with initialise true, which runs git init and commits the folder's \
             files (respecting .gitignore). Returns repository (id, name, remoteUrl, \
             defaultBranch) and checkout (id, path, branch).",
            add_repository_folder,
        ),
        tool::<Clone, _, _>(
            "clone_repository",
            "Clone a repository onto the machine otd runs on and register it, waiting until the \
             clone finishes. Name it by url (a Git URL, cloned exactly as given; a forge web \
             page URL such as github.com/o/r/tree/main/x or gitlab.com/g/p/-/tree/main becomes \
             the repository's clone URL) or by kind (github, gitlab, bitbucket, forgejo, \
             azureDevOps) + owner + name (+ host for a self-hosted forge), which clones over SSH \
             through that forge's signed-in CLI. destination is an absolute folder that does not \
             exist or is empty; it defaults to <repositories folder>/<owner lowercased>/<name>. \
             A repository that is registered with its folder on disk is not cloned again unless \
             destination names another folder: the result says outcome \"already\" with its \
             path. Another destination makes a second clone, registered as a clone checkout of \
             the same repository. An SSH clone refused for want of \
             access is retried once over HTTPS and the output says so. Waits up to \
             timeoutSeconds (default 300, at most 3600); a clone still running then keeps going \
             in otd and the result says outcome \"running\" with its jobId. Returns outcome \
             (cloned, already or running), repository (id, name, remoteUrl, defaultBranch) and \
             checkout (id, path, branch).",
            clone_repository,
        ),
        tool::<Create, _, _>(
            "create_repository",
            "Start a new project on the machine otd runs on: make a folder, git init it, write a \
             README.md holding \"# <name>\", make the first commit (\"Initial commit\") and \
             register it. destination is an absolute folder that does not exist or is empty; it \
             defaults to <repositories folder>/<name>. There is no remote: publishing a new \
             project to a forge is the user's to do. Fails when git has no identity to commit \
             as, or the folder is not empty. Returns repository (id, name, remoteUrl, \
             defaultBranch), checkout (id, path, branch) and path.",
            create_repository,
        ),
    ]
}

/// How often a running clone is looked at.
const POLL_EVERY: Duration = Duration::from_millis(500);

/// How long `clone_repository` waits unless told otherwise, and the most it may be told.
const WAIT_DEFAULT_SECONDS: u64 = 300;
const WAIT_MAX_SECONDS: u64 = 3600;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Clone {
    /// A Git URL or a forge web page URL. Give this, or kind + owner + name.
    #[serde(default)]
    url: Option<String>,
    /// The forge of a picked repository: github, gitlab, bitbucket, forgejo or azureDevOps.
    #[serde(default)]
    kind: Option<String>,
    /// The forge's host when it is self-hosted (default: the forge's public host).
    #[serde(default)]
    host: Option<String>,
    /// The picked repository's owner (a user, organization, group or workspace).
    #[serde(default)]
    owner: Option<String>,
    /// The picked repository's name.
    #[serde(default)]
    name: Option<String>,
    /// Absolute folder to clone into (default: the repositories folder's owner/name).
    #[serde(default)]
    destination: Option<String>,
    /// How long to wait for the clone, in seconds (default 300, at most 3600).
    #[serde(default)]
    timeout_seconds: Option<u64>,
}

async fn clone_repository(shared: Arc<Shared>, args: Clone) -> ToolResult {
    let kind = non_blank(args.kind)
        .map(|kind| {
            kind.parse::<ForgeKind>().map_err(|_| {
                ToolError::new(format!(
                    "unknown kind {kind:?}: use github, gitlab, bitbucket, forgejo or azureDevOps"
                ))
            })
        })
        .transpose()?;
    let client = shared.client().await?;
    let started = client
        .repository_clone(
            non_blank(args.url),
            kind,
            non_blank(args.host),
            non_blank(args.owner),
            non_blank(args.name),
            non_blank(args.destination),
        )
        .await?;
    let (job_id, destination) = match started {
        CloneStart::Already { result, path } => {
            return Ok(Outcome::new(
                format!(
                    "{} ({}) is already at {path}: nothing cloned.",
                    result.repository.name, result.repository.id
                ),
                json!({
                    "outcome": "already",
                    "repository": to_json(&result.repository)?,
                    "checkout": to_json(&result.checkout)?,
                }),
            ));
        }
        CloneStart::Started {
            job_id,
            destination,
        } => (job_id, destination),
    };
    let wait = Duration::from_secs(
        args.timeout_seconds
            .unwrap_or(WAIT_DEFAULT_SECONDS)
            .min(WAIT_MAX_SECONDS),
    );
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let status = client.repository_clone_status(job_id).await?;
        match status.state {
            CloneState::Completed => {
                let Some(result) = status.result else {
                    return Err(ToolError::new("the clone finished without a result"));
                };
                let note = if status.output.is_empty() {
                    String::new()
                } else {
                    format!("\n{}", status.output.join("\n"))
                };
                return Ok(Outcome::new(
                    format!(
                        "Cloned {} ({}) into {}.{note}",
                        result.repository.name, result.repository.id, result.checkout.path
                    ),
                    json!({
                        "outcome": "cloned",
                        "jobId": job_id,
                        "output": status.output,
                        "repository": to_json(&result.repository)?,
                        "checkout": to_json(&result.checkout)?,
                    }),
                ));
            }
            CloneState::Failed => {
                return Err(ToolError::new(format!(
                    "clone failed: {}",
                    status.error.unwrap_or_default()
                )));
            }
            CloneState::Cancelled => return Err(ToolError::new("the clone was cancelled")),
            CloneState::Queued | CloneState::Running => {}
        }
        if tokio::time::Instant::now() >= deadline {
            let progress = match (&status.phase, status.percent) {
                (Some(phase), Some(percent)) => format!(" ({phase}: {percent}%)"),
                (Some(phase), None) => format!(" ({phase})"),
                _ => String::new(),
            };
            return Ok(Outcome::new(
                format!(
                    "Still cloning into {destination}{progress} after {}s; it keeps going. \
                     Look for the repository with list_repositories.",
                    wait.as_secs()
                ),
                json!({
                    "outcome": "running",
                    "jobId": job_id,
                    "destination": destination,
                    "phase": status.phase,
                    "percent": status.percent,
                }),
            ));
        }
        tokio::time::sleep(POLL_EVERY).await;
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AddFolder {
    /// Absolute path of the folder to register.
    path: String,
    /// When the folder is not a git repository: run git init and make an initial commit
    /// (default false). Ask the user first.
    #[serde(default)]
    initialise: Option<bool>,
}

async fn add_repository_folder(shared: Arc<Shared>, args: AddFolder) -> ToolResult {
    let added = shared
        .client()
        .await?
        .repository_add_folder(args.path, args.initialise)
        .await?;
    let remote = added
        .repository
        .remote_url
        .as_deref()
        .unwrap_or("no remote");
    Ok(Outcome::new(
        format!(
            "Registered {} ({}) at {} ({remote}).",
            added.repository.name, added.repository.id, added.checkout.path
        ),
        json!({
            "repository": to_json(&added.repository)?,
            "checkout": to_json(&added.checkout)?,
        }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Browse {
    /// Absolute folder to list (default: the home folder).
    #[serde(default)]
    path: Option<String>,
}

async fn list_host_directories(shared: Arc<Shared>, args: Browse) -> ToolResult {
    let listing = shared
        .client()
        .await?
        .fs_list_directories(args.path)
        .await?;
    let mut lines = Vec::with_capacity(listing.entries.len());
    for entry in &listing.entries {
        let mut notes = Vec::new();
        if entry.is_git_repository {
            notes.push("git".to_owned());
        }
        if entry.is_symlink {
            notes.push("symlink".to_owned());
        }
        if let Some(id) = entry.registered_repository_id {
            notes.push(format!("registered {id}"));
        }
        if let Some(error) = &entry.error {
            notes.push(format!("unreadable: {error}"));
        }
        let suffix = if notes.is_empty() {
            String::new()
        } else {
            format!(" ({})", notes.join(", "))
        };
        lines.push(format!("{}/{suffix}", entry.name));
    }
    let more = if listing.truncated {
        "\n(truncated: more folders than listed)"
    } else {
        ""
    };
    let text = if lines.is_empty() {
        format!("{}: no folders.", listing.path)
    } else {
        format!("{}:\n{}{more}", listing.path, lines.join("\n"))
    };
    Ok(Outcome::new(
        text,
        json!({
            "path": listing.path,
            "parent": listing.parent,
            "truncated": listing.truncated,
            "entries": to_json(&listing.entries)?,
        }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct List {
    /// Include archived repositories (default false).
    #[serde(default)]
    include_archived: Option<bool>,
}

async fn list_repositories(shared: Arc<Shared>, args: List) -> ToolResult {
    let client = shared.client().await?;
    let include_archived = args.include_archived.unwrap_or(false);
    let repositories = client.repository_list(Some(include_archived)).await?;
    let mut checkouts = HashMap::new();
    for checkout in client.checkout_list(None).await? {
        checkouts
            .entry(checkout.repository_id)
            .or_insert_with(Vec::new)
            .push(checkout);
    }
    let mut listed = Vec::with_capacity(repositories.len());
    for repository in &repositories {
        let own = checkouts.remove(&repository.id).unwrap_or_default();
        let own = own
            .iter()
            .map(|checkout| {
                json!({
                    "id": checkout.id,
                    "path": checkout.path,
                    "branch": checkout.branch,
                    "kind": checkout.kind,
                    "displayName": checkout.display_name,
                    "busy": checkout.busy,
                })
            })
            .collect::<Vec<_>>();
        listed.push(json!({
            "id": repository.id,
            "name": repository.name,
            "remoteUrl": repository.remote_url,
            "defaultBranch": repository.default_branch,
            "archivedAt": to_json(&repository.archived_at)?,
            "checkouts": own,
        }));
    }
    let text = if listed.is_empty() {
        "No repositories.".to_owned()
    } else {
        format!("Repositories ({}):\n{}", listed.len(), pretty(&listed))
    };
    Ok(Outcome::new(text, json!({ "repositories": listed })))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Create {
    /// The project's name: the folder's name by default, and the README's title.
    name: String,
    /// Absolute folder to create it in (default: the repositories folder's <name>).
    #[serde(default)]
    destination: Option<String>,
}

async fn create_repository(shared: Arc<Shared>, args: Create) -> ToolResult {
    let created = shared
        .client()
        .await?
        .repository_create(args.name, non_blank(args.destination), None)
        .await?;
    Ok(Outcome::new(
        format!(
            "Created {} ({}) at {}.",
            created.repository.name, created.repository.id, created.path
        ),
        json!({
            "repository": to_json(&created.repository)?,
            "checkout": to_json(&created.checkout)?,
            "path": created.path,
        }),
    ))
}
