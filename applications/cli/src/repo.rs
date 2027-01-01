//! `ot repo add|list|clone|new|publish|owners|remote-list`: register a folder as a repository, list
//! the registered ones, clone one, start a new project, publish a local-only one to a forge, or
//! list what a forge's signed-in account can see.
//!
//! All are thin clients over the `repository.*` methods. The daemon resolves the folder (any
//! folder inside a git repository, or a linked worktree), so `add` only makes the path absolute.
//! A folder that is not a git repository is refused with its file count; `--init` asks the daemon
//! to `git init` and commit it, after a confirmation. `clone` follows the job with
//! `repository.subscribeClone`; Ctrl-C cancels it.

use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use clap::{Args as ClapArgs, Subcommand};
use ot_client::domain::{
    AddedFolder, CloneEvent, CloneStart, CloneState, CloneStatus, ForgeKind, NewProjectRemote,
    OwnerKind, PublishStep, PublishedRepository, RemoteOwner, RemoteRepository, Repository,
    ResolvedSetting, SettingKey, SettingSource,
};
use ot_client::{Client, ClientError, Conflict, OtApiClient};

use crate::daemon::{Where, connect};

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Register a folder as a repository, with the folder as its checkout. The folder may be
    /// anywhere inside a git repository. Registering one again changes nothing.
    Add(AddArgs),
    /// List the registered repositories with their checkouts.
    List(ListArgs),
    /// Clone a repository and register it, following the clone's progress. Ctrl-C cancels it.
    /// `<SOURCE>` is a Git URL or a forge's web page for a repository (cloned as given), or
    /// `owner/name` (`group/sub/name` on GitLab), cloned over SSH from the forge named by `--forge`.
    Clone(CloneArgs),
    /// Start a new project: a folder with `git init`, a README and a first commit, registered as
    /// a repository. With `--remote` it is also published to that forge.
    New(NewArgs),
    /// Publish a local-only repository: create its remote on a forge, add `origin`, push the
    /// default branch. Acts on the repository whose checkout holds the current folder (or PATH).
    Publish(PublishArgs),
    /// List where the forge's signed-in account can create repositories: its own namespace
    /// first, then organizations, groups or workspaces (Azure DevOps: `organization/project`).
    /// The first column is what `ot repo new --remote <forge> --owner` and
    /// `ot repo remote-list --owner` take.
    Owners(OwnersArgs),
    /// List the repositories the forge's signed-in account can see (at most 50, in the forge's
    /// order). The first column is the `owner/name` that `ot repo clone` takes.
    RemoteList(RemoteListArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct OwnersArgs {
    #[command(flatten)]
    at: Where,
    /// The forge (github, gitlab, bitbucket, forgejo or azureDevOps). Default: github.
    #[arg(long, value_name = "KIND", value_parser = parse_forge)]
    forge: Option<ForgeKind>,
    /// The host of a self-hosted forge.
    #[arg(long, value_name = "HOST")]
    host: Option<String>,
    /// The owners as a JSON array.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct RemoteListArgs {
    #[command(flatten)]
    at: Where,
    /// The forge (github, gitlab, bitbucket, forgejo or azureDevOps). Default: github.
    #[arg(long, value_name = "KIND", value_parser = parse_forge)]
    forge: Option<ForgeKind>,
    /// The host of a self-hosted forge.
    #[arg(long, value_name = "HOST")]
    host: Option<String>,
    /// Only this owner's repositories, as `ot repo owners` prints it. Default: what the forge
    /// lists for the signed-in account, which on GitHub is your own repositories only.
    #[arg(long, value_name = "OWNER")]
    owner: Option<String>,
    /// Only repositories whose `owner/name` holds every one of these words.
    #[arg(long, value_name = "WORDS")]
    query: Option<String>,
    /// The repositories as a JSON array.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct CloneArgs {
    #[command(flatten)]
    at: Where,
    /// A Git URL, a forge page URL, or `owner/name`.
    #[arg(value_name = "URL|OWNER/NAME")]
    source: String,
    /// The forge of an `owner/name` (github, gitlab, bitbucket, forgejo or azureDevOps).
    /// Default: github.
    #[arg(long, value_name = "KIND", value_parser = parse_forge)]
    forge: Option<ForgeKind>,
    /// The host of a self-hosted forge, with `owner/name`.
    #[arg(long, value_name = "HOST")]
    host: Option<String>,
    /// Where to clone to. Default: `<repositories folder>/<owner>/<name>`, while `ot repo new`
    /// puts a project flat at `<repositories folder>/<name>`. The repositories folder is the
    /// `repositories.location` setting, `~/.openthrottle/repositories` unless you change it.
    #[arg(long, value_name = "PATH")]
    dest: Option<PathBuf>,
    /// The repository and checkout as one JSON object, with no progress output.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct NewArgs {
    #[command(flatten)]
    at: Where,
    /// The project's name; also its folder name under the repositories folder.
    name: String,
    /// Where to make the folder. Default: `<repositories folder>/<name>`, flat, while `ot repo
    /// clone` nests a clone as `<repositories folder>/<owner>/<name>`. The repositories folder is
    /// the `repositories.location` setting, `~/.openthrottle/repositories` unless you change it.
    #[arg(long, value_name = "PATH")]
    dest: Option<PathBuf>,
    /// Also publish it to this forge (github, gitlab, bitbucket, forgejo or azureDevOps).
    #[arg(long, value_name = "FORGE", value_parser = parse_forge)]
    remote: Option<ForgeKind>,
    /// The host of a self-hosted forge.
    #[arg(long, value_name = "HOST", requires = "remote")]
    host: Option<String>,
    /// The owner (user, organisation or group) to create it under. Default: your own account.
    #[arg(long, value_name = "OWNER", requires = "remote")]
    owner: Option<String>,
    /// Make the remote public. Default: private.
    #[arg(long, requires = "remote")]
    public: bool,
    /// The result as one JSON object.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct PublishArgs {
    #[command(flatten)]
    at: Where,
    /// A folder inside the repository's checkout. Default: the current directory.
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,
    /// The forge to create the remote on (github, gitlab, bitbucket, forgejo or azureDevOps).
    /// Default: github.
    #[arg(long, value_name = "KIND", value_parser = parse_forge)]
    forge: Option<ForgeKind>,
    /// The host of a self-hosted forge.
    #[arg(long, value_name = "HOST")]
    host: Option<String>,
    /// The owner to create it under. Default: your own account.
    #[arg(long, value_name = "OWNER")]
    owner: Option<String>,
    /// The remote repository's name. Default: the repository's name.
    #[arg(long, value_name = "NAME")]
    name: Option<String>,
    /// Make the remote public. Default: private.
    #[arg(long)]
    public: bool,
    /// The result as one JSON object.
    #[arg(long)]
    json: bool,
}

/// An RPC error as its human message alone (no `ErrorObject { .. }` debug dump, no repeat under
/// "Caused by"), without the daemon's `invalid input: ` prefix. Other errors pass through.
pub(crate) fn rpc_error(err: ClientError) -> anyhow::Error {
    match err {
        ClientError::Call(call) => {
            let message = call.message();
            let message = message
                .strip_prefix("invalid input: ")
                .unwrap_or(message)
                .trim();
            if message.is_empty() {
                // Never a bare `Error: `: the code is all there is to go on.
                anyhow::anyhow!(
                    "the daemon refused the call (error {}) without saying why",
                    call.code()
                )
            } else {
                anyhow::anyhow!("{message}")
            }
        }
        other => other.into(),
    }
}

fn parse_forge(text: &str) -> Result<ForgeKind, String> {
    let lowered = text.trim().to_ascii_lowercase();
    if lowered == "azure" {
        return Ok(ForgeKind::AzureDevOps);
    }
    ForgeKind::ALL
        .into_iter()
        .find(|kind| kind.as_str().to_ascii_lowercase() == lowered)
        .ok_or_else(|| {
            format!("unknown forge {text:?}; use github, gitlab, bitbucket, forgejo or azureDevOps")
        })
}

#[derive(Debug, ClapArgs)]
pub(crate) struct AddArgs {
    #[command(flatten)]
    at: Where,
    /// The folder to register. Default: the current directory.
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,
    /// If the folder is not a git repository, run `git init` there and commit its files
    /// (respecting `.gitignore`), after a confirmation.
    #[arg(long)]
    init: bool,
    /// Skip the confirmation `--init` asks for (required when stdin is not a terminal).
    #[arg(long, requires = "init")]
    yes: bool,
    /// The repository and checkout as one JSON object.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ListArgs {
    #[command(flatten)]
    at: Where,
    /// Include archived repositories.
    #[arg(long)]
    all: bool,
    /// The repositories as a JSON array.
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        match action {
            Action::Add(args) => add(&args).await,
            Action::List(args) => list(&args).await,
            Action::Clone(args) => clone(&args).await,
            Action::New(args) => new(&args).await,
            Action::Publish(args) => publish(&args).await,
            Action::Owners(args) => owners(&args).await,
            Action::RemoteList(args) => remote_list(&args).await,
        }
    })
}

async fn add(args: &AddArgs) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let path = match &args.path {
        Some(path) => path.clone(),
        None => std::env::current_dir().context("reading the current directory")?,
    };
    let path = std::path::absolute(&path)
        .with_context(|| format!("making {} absolute", path.display()))?
        .to_string_lossy()
        .into_owned();
    let client = connect(&socket).await?;
    let added = match client.repository_add_folder(path.clone(), None).await {
        Ok(added) => added,
        Err(ClientError::Call(call)) => match Conflict::from_error(&call) {
            Some(Conflict::NotARepository { path, file_count }) => {
                let files = count_of(file_count);
                if !args.init {
                    bail!(
                        "{path} is not a git repository ({files}); re-run with --init to `git init` \
                         it and commit its contents"
                    );
                }
                if !args.yes {
                    confirm_init(&path, &files)?;
                }
                client
                    .repository_add_folder(path, Some(true))
                    .await
                    .map_err(rpc_error)?
            }
            _ => return Err(rpc_error(ClientError::Call(call))),
        },
        Err(err) => return Err(rpc_error(err)),
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&added)?);
    } else {
        if !same_folder(&added.checkout.path, &path) {
            println!(
                "Registered the repository at {} (contains {path})",
                added.checkout.path
            );
        }
        print_added(&added);
    }
    Ok(())
}

/// Whether the registered checkout is the folder that was given (symlinks resolved).
fn same_folder(checkout: &str, given: &str) -> bool {
    let real = |p: &str| ot_platform::files::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
    real(checkout) == real(given)
}

/// The URL `origin` really points at in a checkout, as `git` reports it.
fn origin_of(path: &str) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["config", "--get", "remote.origin.url"])
        .output()
        .ok()?;
    let url = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !url.is_empty()).then_some(url)
}

/// The y/N question before `git init`; refuses when nobody can answer it.
fn confirm_init(path: &str, files: &str) -> anyhow::Result<()> {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        bail!(
            "{path} is not a git repository ({files}); pass --yes with --init to `git init` it \
             and commit its contents without asking"
        );
    }
    eprint!("{path} is not a git repository ({files}). Run `git init` and commit them? [y/N] ");
    std::io::stderr().flush().ok();
    let mut answer = String::new();
    stdin
        .lock()
        .read_line(&mut answer)
        .context("reading the answer")?;
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        bail!("not initialised: {path} left as it was")
    }
}

fn count_of(file_count: u32) -> String {
    if file_count == 1 {
        "1 file".to_owned()
    } else {
        format!("{file_count} files")
    }
}

fn remote_of(repository: &Repository) -> &str {
    repository.remote_url.as_deref().unwrap_or("no remote")
}

fn print_added(added: &AddedFolder) {
    println!(
        "Repository: {} ({})",
        added.repository.name, added.repository.id
    );
    println!("Checkout:   {}", added.checkout.path);
    println!("Remote:     {}", remote_of(&added.repository));
    if let Some(origin) = &added.local_origin {
        println!("            (origin {origin} is a local path, not a remote)");
    }
}

/// [`print_added`] for a fresh clone, naming the checkout's actual `origin` (the repository's own
/// remote is the normalized web form).
fn print_cloned(added: &AddedFolder) {
    let origin = origin_of(&added.checkout.path);
    println!(
        "Repository: {} ({})",
        added.repository.name, added.repository.id
    );
    println!("Checkout:   {}", added.checkout.path);
    println!(
        "Remote:     {}",
        origin
            .as_deref()
            .unwrap_or_else(|| remote_of(&added.repository))
    );
}

async fn owners(args: &OwnersArgs) -> anyhow::Result<()> {
    let kind = args.forge.unwrap_or(ForgeKind::GitHub);
    let client = connect(&args.at.socket()?).await?;
    let owners = client
        .source_control_list_owners(kind, args.host.clone())
        .await
        .map_err(rpc_error)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&owners)?);
        return Ok(());
    }
    if owners.is_empty() {
        println!("No owners on {}.", kind.as_str());
        return Ok(());
    }
    let width = owners.iter().map(|o| o.id.len()).max().unwrap_or(0);
    for owner in &owners {
        println!("{}", owner_line(owner, width));
    }
    Ok(())
}

/// One owner: its id, padded, then whose it is and its display name when that differs.
fn owner_line(owner: &RemoteOwner, width: usize) -> String {
    let kind = match owner.kind {
        OwnerKind::Personal => "personal",
        OwnerKind::Org => "org",
    };
    let line = format!("{:<width$}  {kind:<8}", owner.id);
    if owner.display == owner.id {
        line.trim_end().to_owned()
    } else {
        format!("{line}  {}", owner.display)
    }
}

async fn remote_list(args: &RemoteListArgs) -> anyhow::Result<()> {
    let kind = args.forge.unwrap_or(ForgeKind::GitHub);
    let client = connect(&args.at.socket()?).await?;
    let repositories = client
        .source_control_list_remote_repositories(
            kind,
            args.host.clone(),
            args.owner.clone(),
            args.query.clone(),
        )
        .await
        .map_err(rpc_error)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&repositories)?);
        return Ok(());
    }
    if repositories.is_empty() {
        println!("No repositories match on {}.", kind.as_str());
        return Ok(());
    }
    let width = repositories
        .iter()
        .map(|r| full_name(r).len())
        .max()
        .unwrap_or(0);
    for repository in &repositories {
        println!("{}", remote_line(repository, width));
    }
    Ok(())
}

fn full_name(repository: &RemoteRepository) -> String {
    format!("{}/{}", repository.owner, repository.name)
}

/// One repository: `owner/name`, padded, its visibility and its web page.
fn remote_line(repository: &RemoteRepository, width: usize) -> String {
    let visibility = if repository.private {
        "private"
    } else {
        "public"
    };
    format!(
        "{:<width$}  {visibility:<7}  {}",
        full_name(repository),
        repository.web_url
    )
}

async fn list(args: &ListArgs) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let client = connect(&socket).await?;
    let repositories = client
        .repository_list(Some(args.all))
        .await
        .map_err(rpc_error)?;
    let checkouts = client.checkout_list(None).await.map_err(rpc_error)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&repositories)?);
        return Ok(());
    }
    if repositories.is_empty() {
        println!("No repositories. Register one with `ot repo add <folder>`.");
        return Ok(());
    }
    for repository in &repositories {
        let archived = if repository.archived_at.is_some() {
            " (archived)"
        } else {
            ""
        };
        println!(
            "{} ({}){archived}  {}",
            repository.name,
            repository.id,
            remote_of(repository)
        );
        for checkout in checkouts
            .iter()
            .filter(|c| c.repository_id == repository.id)
        {
            println!("  {}", checkout.path);
        }
    }
    Ok(())
}

/// Whether `source` names a Git URL (or a local path) rather than an `owner/name` pick.
fn is_url(source: &str) -> bool {
    source.contains("://")
        || source.starts_with("git@")
        || source.ends_with(".git")
        || ot_client::domain::is_absolute_path(source)
}

/// `owner/name` (or `group/sub/name`) as the picker's `(owner, name)`.
fn split_pick(source: &str) -> anyhow::Result<(String, String)> {
    let segments: Vec<&str> = source.split('/').collect();
    if segments.len() < 2
        || segments
            .iter()
            .any(|s| s.is_empty() || s.contains(char::is_whitespace))
    {
        bail!("{source:?} is neither a Git URL nor an owner/name");
    }
    let (name, owner) = segments.split_last().context("empty source")?;
    Ok((owner.join("/"), (*name).to_owned()))
}

/// A destination as the daemon wants it: absolute, with a leading `~` left for it to expand.
fn destination_of(dest: Option<&Path>) -> anyhow::Result<Option<String>> {
    let Some(dest) = dest else { return Ok(None) };
    if dest.starts_with("~") {
        return Ok(Some(dest.to_string_lossy().into_owned()));
    }
    let absolute =
        std::path::absolute(dest).with_context(|| format!("making {} absolute", dest.display()))?;
    Ok(Some(absolute.to_string_lossy().into_owned()))
}

/// The repositories folder a default destination comes from, where that value came from, and how
/// to change it. A plain line for a person; `--json` never prints it.
fn repositories_folder_line(resolved: &ResolvedSetting) -> String {
    let folder = resolved.value.as_str().unwrap_or("(unreadable)");
    let whence = match resolved.source {
        SettingSource::Default => "the default",
        SettingSource::ProjectFile => "from the repository's project.json",
        SettingSource::Global | SettingSource::Project | SettingSource::Repository => {
            "from your settings"
        }
    };
    format!(
        "Repositories folder: {folder} ({whence}; change it with `ot settings set {} <dir>`)",
        SettingKey::RepositoriesLocation.as_str()
    )
}

/// Say which repositories folder a default destination lands in, before anything is made. Only
/// for a person (not `--json`) and only when `--dest` did not choose the place. Best-effort: a
/// daemon that cannot answer leaves the clone or create to report the path itself.
async fn announce_repositories_folder(client: &Client, quiet: bool) -> Option<String> {
    if quiet {
        return None;
    }
    let resolved = client
        .settings_resolve(SettingKey::RepositoriesLocation, None, None)
        .await
        .ok()?;
    eprintln!("{}", repositories_folder_line(&resolved));
    resolved.value.as_str().map(str::to_owned)
}

async fn clone(args: &CloneArgs) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let destination = destination_of(args.dest.as_deref())?;
    let start = if is_url(&args.source) {
        if args.forge.is_some() || args.host.is_some() {
            bail!("--forge and --host go with an owner/name; a URL says where it is");
        }
        let client = connect(&socket).await?;
        announce_repositories_folder(&client, args.json || destination.is_some()).await;
        client
            .repository_clone(
                Some(args.source.clone()),
                None,
                None,
                None,
                None,
                destination,
            )
            .await
            .map(|start| (client, start))
            .map_err(rpc_error)
    } else {
        let (owner, name) = split_pick(&args.source)?;
        let client = connect(&socket).await?;
        announce_repositories_folder(&client, args.json || destination.is_some()).await;
        client
            .repository_clone(
                None,
                Some(args.forge.unwrap_or(ForgeKind::GitHub)),
                args.host.clone(),
                Some(owner),
                Some(name),
                destination,
            )
            .await
            .map(|start| (client, start))
            .map_err(rpc_error)
    };
    let (client, start) = start?;
    let added = match start {
        CloneStart::Already { result, path } => {
            if !args.json {
                println!("Already cloned at {path}");
            }
            result
        }
        CloneStart::Started {
            job_id,
            destination,
        } => {
            if !args.json {
                eprintln!("Cloning into {destination}");
            }
            follow_clone(&client, job_id, !args.json).await?
        }
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&added)?);
    } else {
        print_cloned(&added);
    }
    Ok(())
}

/// Shows a clone's progress: one updating line on a terminal, plain lines otherwise.
struct Progress {
    show: bool,
    tty: bool,
    line_open: bool,
    last_phase: Option<String>,
}

impl Progress {
    fn new(show: bool) -> Self {
        Self {
            show,
            tty: std::io::stderr().is_terminal(),
            line_open: false,
            last_phase: None,
        }
    }

    fn phase(&mut self, phase: &str, percent: Option<u8>) {
        if !self.show {
            return;
        }
        let text = match percent {
            Some(percent) => format!("{phase} {percent}%"),
            None => phase.to_owned(),
        };
        if self.tty {
            eprint!("\r\x1b[2K{text}");
            std::io::stderr().flush().ok();
            self.line_open = true;
        } else if self.last_phase.as_deref() != Some(phase) {
            eprintln!("{text}");
        }
        self.last_phase = Some(phase.to_owned());
    }

    fn output(&mut self, line: &str) {
        if !self.show {
            return;
        }
        self.close_line();
        eprintln!("{line}");
    }

    fn close_line(&mut self) {
        if self.line_open {
            eprintln!();
            self.line_open = false;
        }
    }
}

/// Follow `repository.subscribeClone` to its last event. Ctrl-C cancels the job.
async fn follow_clone(
    client: &Client,
    job_id: ot_client::domain::JobId,
    show: bool,
) -> anyhow::Result<AddedFolder> {
    let mut events = client
        .repository_subscribe_clone(job_id)
        .await
        .map_err(rpc_error)?;
    let mut progress = Progress::new(show);
    loop {
        let event = tokio::select! {
            event = events.next() => event,
            _ = tokio::signal::ctrl_c() => {
                progress.close_line();
                let cancelled = client.repository_clone_cancel(job_id).await;
                match cancelled {
                    Ok(_) => bail!("clone cancelled"),
                    Err(err) => bail!("clone interrupted, but cancelling it failed: {err}"),
                }
            }
        };
        let Some(event) = event else {
            progress.close_line();
            bail!("the daemon stopped reporting on the clone before it finished");
        };
        match event.context("reading a clone event")? {
            CloneEvent::Snapshot { status } => {
                if let Some(done) = settle(&status, &mut progress)? {
                    return Ok(done);
                }
            }
            CloneEvent::Progress { phase, percent } => progress.phase(&phase, percent),
            CloneEvent::Output { line } => progress.output(&line),
            CloneEvent::Finished { result } => {
                progress.close_line();
                return Ok(result);
            }
            CloneEvent::Failed { message } => {
                progress.close_line();
                bail!("clone failed: {message}");
            }
            CloneEvent::Cancelled => {
                progress.close_line();
                bail!("clone cancelled");
            }
        }
    }
}

/// Replay a joined job's state; the result when it is already over.
fn settle(status: &CloneStatus, progress: &mut Progress) -> anyhow::Result<Option<AddedFolder>> {
    for line in &status.output {
        progress.output(line);
    }
    if let Some(phase) = &status.phase {
        progress.phase(phase, status.percent);
    }
    if !status.state.is_finished() {
        return Ok(None);
    }
    progress.close_line();
    match (status.state, &status.result) {
        (CloneState::Completed, Some(result)) => Ok(Some(result.clone())),
        (CloneState::Cancelled, _) => bail!("clone cancelled"),
        _ => bail!(
            "clone failed: {}",
            status.error.as_deref().unwrap_or("unknown error")
        ),
    }
}

async fn new(args: &NewArgs) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let destination = destination_of(args.dest.as_deref())?;
    let remote = args.remote.map(|kind| NewProjectRemote {
        kind,
        host: args.host.clone(),
        owner: args.owner.clone(),
        private: Some(!args.public),
    });
    let client = connect(&socket).await?;
    if let Some(folder) =
        announce_repositories_folder(&client, args.json || destination.is_some()).await
    {
        eprintln!(
            "Creating {}/{}",
            folder.trim_end_matches('/'),
            args.name.trim()
        );
    }
    let created = client
        .repository_create(args.name.clone(), destination, remote)
        .await;
    let created = match created {
        Ok(created) => created,
        Err(err) => return Err(publish_error(&client, err).await),
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&created)?);
        return Ok(());
    }
    let added = AddedFolder {
        repository: created.repository,
        checkout: created.checkout,
        local_origin: None,
    };
    match &created.published {
        Some(published) => print_published(published),
        None => print_added(&added),
    }
    Ok(())
}

async fn publish(args: &PublishArgs) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let folder = match &args.path {
        Some(path) => path.clone(),
        None => std::env::current_dir().context("reading the current directory")?,
    };
    let folder = ot_platform::files::canonicalize(&folder)
        .with_context(|| format!("{} is not a folder", folder.display()))?;
    let client = connect(&socket).await?;
    let repositories = client.repository_list(None).await.map_err(rpc_error)?;
    let checkouts = client.checkout_list(None).await.map_err(rpc_error)?;
    let found = checkouts
        .iter()
        .filter(|c| folder.starts_with(&c.path))
        .max_by_key(|c| c.path.len())
        .and_then(|c| repositories.iter().find(|r| r.id == c.repository_id));
    let Some(repository) = found else {
        bail!(
            "{} is not in a registered repository; register it with `ot repo add`",
            folder.display()
        );
    };
    let published = client
        .repository_publish(
            repository.id,
            args.forge.unwrap_or(ForgeKind::GitHub),
            args.host.clone(),
            args.owner.clone(),
            args.name.clone(),
            Some(!args.public),
        )
        .await;
    let published = match published {
        Ok(published) => published,
        Err(err) => return Err(publish_error(&client, err).await),
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&published)?);
    } else {
        print_published(&published);
    }
    Ok(())
}

/// A `PublishIncomplete` conflict as one failure block naming the failed step, what finished and
/// how to retry; any other error as its message alone.
async fn publish_error(client: &Client, err: ClientError) -> anyhow::Error {
    let ClientError::Call(call) = &err else {
        return rpc_error(err);
    };
    let Some(Conflict::PublishIncomplete {
        finished,
        repository_id,
        failed,
        message,
        web_url,
        remote_url,
        ..
    }) = Conflict::from_error(call)
    else {
        return rpc_error(err);
    };
    let folder = match client.checkout_list(None).await {
        Ok(checkouts) => checkouts
            .into_iter()
            .find(|c| c.repository_id == repository_id)
            .map_or_else(|| "the project folder".to_owned(), |c| c.path),
        Err(_) => "the project folder".to_owned(),
    };
    let step = match failed {
        PublishStep::CreateRemote => "creating the remote",
        PublishStep::AddOrigin => "adding origin",
        PublishStep::Push => "push",
        PublishStep::Register => "registering the repository",
    };
    let mut text = format!("Publishing failed at {step}: {}", message.trim());
    let mut done: Vec<String> = Vec::new();
    for step in &finished {
        done.push(match (step, &web_url, &remote_url) {
            (PublishStep::CreateRemote, Some(url), _) => format!("created the remote ({url})"),
            (PublishStep::CreateRemote, None, _) => "created the remote".to_owned(),
            (PublishStep::AddOrigin, _, Some(url)) => format!("added origin ({url})"),
            (PublishStep::AddOrigin, _, None) => "added origin".to_owned(),
            (PublishStep::Push, ..) => "pushed the branch".to_owned(),
            (PublishStep::Register, ..) => "registered the repository".to_owned(),
        });
    }
    if !done.is_empty() {
        text.push_str(&format!("\n  Done: {}", done.join(", ")));
    }
    text.push_str(&format!("\n  To retry, run `ot repo publish` in {folder}"));
    anyhow::anyhow!(text)
}

fn print_published(published: &PublishedRepository) {
    println!(
        "Repository: {} ({})",
        published.repository.name, published.repository.id
    );
    println!("Checkout:   {}", published.checkout.path);
    println!("Remote:     {}", published.remote_url);
    if let Some(url) = &published.web_url {
        println!("Web:        {url}");
    }
    println!("Branch:     {}", published.branch);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call_error(code: i32, message: &str) -> anyhow::Result<ClientError> {
        Ok(ClientError::Call(serde_json::from_value(
            serde_json::json!({ "code": code, "message": message }),
        )?))
    }

    #[test]
    fn a_daemon_error_says_something_even_when_its_message_is_empty() -> anyhow::Result<()> {
        assert_eq!(
            rpc_error(call_error(-32602, "invalid input: no such folder")?).to_string(),
            "no such folder"
        );
        for empty in ["", "  ", "invalid input: "] {
            let said = rpc_error(call_error(-32602, empty)?).to_string();
            assert_eq!(
                said, "the daemon refused the call (error -32602) without saying why",
                "{empty:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn the_repositories_folder_line_says_where_it_came_from_and_how_to_change_it() {
        let default = ResolvedSetting {
            key: SettingKey::RepositoriesLocation,
            value: serde_json::json!("~/.openthrottle/repositories"),
            source: SettingSource::Default,
            project_id: None,
        };
        assert_eq!(
            repositories_folder_line(&default),
            "Repositories folder: ~/.openthrottle/repositories (the default; change it with \
             `ot settings set repositories.location <dir>`)"
        );
        let set = ResolvedSetting {
            value: serde_json::json!("~/code"),
            source: SettingSource::Global,
            project_id: None,
            ..default
        };
        assert!(
            repositories_folder_line(&set)
                .starts_with("Repositories folder: ~/code (from your settings;")
        );
    }

    fn owner(id: &str, display: &str, kind: OwnerKind) -> RemoteOwner {
        RemoteOwner {
            id: id.to_owned(),
            display: display.to_owned(),
            kind,
        }
    }

    #[test]
    fn an_owner_line_leads_with_the_id_the_other_commands_take() {
        assert_eq!(
            owner_line(&owner("octocat", "octocat", OwnerKind::Personal), 10),
            "octocat     personal"
        );
        assert_eq!(
            owner_line(&owner("acme/web", "Acme Web", OwnerKind::Org), 10),
            "acme/web    org       Acme Web"
        );
    }

    #[test]
    fn a_remote_line_leads_with_owner_and_name() {
        let repository = RemoteRepository {
            owner: "acme".to_owned(),
            name: "api".to_owned(),
            clone_url_ssh: "git@github.com:acme/api.git".to_owned(),
            clone_url_https: "https://github.com/acme/api.git".to_owned(),
            web_url: "https://github.com/acme/api".to_owned(),
            private: true,
            default_branch: "main".to_owned(),
        };
        assert_eq!(
            remote_line(&repository, 10),
            "acme/api    private  https://github.com/acme/api"
        );
    }

    #[test]
    fn forges_parse_case_blind_with_azure_as_a_shorthand() {
        assert_eq!(parse_forge("GitHub"), Ok(ForgeKind::GitHub));
        assert_eq!(parse_forge("azure"), Ok(ForgeKind::AzureDevOps));
        assert!(parse_forge("svn").is_err());
    }
}
