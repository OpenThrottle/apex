//! `ot mcp …`: manage the MCP servers agents get in a run (OT plan c95247a4).
//!
//! Every subcommand is a call to the daemon's `mcp.*` methods. A secret's value (a static token or
//! an OAuth client secret) is read from piped stdin only, never from a flag or an argument, and is
//! never printed: the daemon answers with a masked hint and that is all this prints. OAuth tokens
//! never reach this process at all: `ot mcp login` prints the URL to open, and the daemon finishes
//! the sign-in itself.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::IsTerminal as _;

use anyhow::{Context, bail};
use clap::{Args as ClapArgs, Subcommand};
use ot_client::domain::{
    McpAuth, McpField, McpImportSource, McpInstanceId, McpName, McpOAuthStatus, McpScope,
    McpTransport, McpValue, RepositoryId, UnixMillis,
};
use ot_client::{
    McpImportCandidateState, McpImportPick, McpImportScan, McpImported, McpInstancePatch,
    McpInstanceRef, McpInstanceState, McpResolved, NewMcpInstance, OtApiClient,
};

use crate::daemon::{Where, call_timeout, connect};

#[derive(Debug, ClapArgs)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    // `install`, `uninstall`, `status` and `repair` register `ot-mcp` with Claude Code and Codex.
    #[command(flatten)]
    Register(crate::mcp_register::Action),
    /// List the built-in presets (GitHub, Linear, Postgres, …) with the runtimes this machine lacks.
    Catalog {
        /// One JSON array instead of text.
        #[arg(long)]
        json: bool,
    },
    /// List the configured servers: source, transport, where each is enabled, saved secret hints
    /// and missing runtimes. Then the set a run would get: the servers it includes and those it
    /// skips, with why. `--repo` shows that set for one repository.
    List {
        /// A repository (its id or a path inside one) to show the resolved set for. Default: the
        /// global set.
        #[arg(long, value_name = "PATH|ID")]
        repo: Option<String>,
        /// One JSON object (`servers` and `resolved`) instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Add a server from a preset (`ot mcp add github`), or a custom stdio or HTTP one with
    /// `--custom`. A secret starts empty: fill it with `ot mcp set-secret`.
    Add(AddArgs),
    /// Save a secret's value, read from piped stdin (`pbpaste | ot mcp set-secret github
    /// Authorization`). The value is never taken as an argument or flag and never printed, only
    /// its masked hint.
    SetSecret {
        /// The server's name or id.
        name: String,
        /// The env var or header holding the secret: `env:NAME`, `header:Name`, or a bare name
        /// (an env var for a stdio server, a header for an HTTP one).
        field: String,
    },
    /// Choose the tools the agent may call without asking: tool names, or `*` for all of them.
    /// The rest are denied in a headless run.
    AllowTools {
        /// The server's name or id.
        name: String,
        /// Tool names (without the `mcp__<name>__` prefix), or `*`.
        #[arg(required = true, value_name = "TOOL")]
        tools: Vec<String>,
    },
    /// Turn a server on, globally (the default) or for one repository.
    Enable {
        /// The server's name or id.
        name: String,
        #[command(flatten)]
        scope: ScopeArgs,
    },
    /// Turn a server off, globally (the default) or for one repository.
    Disable {
        /// The server's name or id.
        name: String,
        #[command(flatten)]
        scope: ScopeArgs,
    },
    /// Clear a repository's own setting for a server, so it follows the global one again.
    Reset {
        /// The server's name or id.
        name: String,
        /// The repository: its id or a path inside it.
        #[arg(long, value_name = "PATH|ID", required = true)]
        repo: String,
    },
    /// Remove a server, where it is enabled and its saved secrets. The built-in one cannot be
    /// removed: disable it.
    Remove {
        /// The server's name or id.
        name: String,
    },
    /// Sign in to an OAuth server (one added with `--oauth`, or a preset that signs in only with
    /// OAuth): prints the URL to open in a browser, then waits until the daemon has the tokens.
    Login {
        /// The server's name or id.
        name: String,
        /// Print the URL and return at once; `ot mcp list` shows when it is connected.
        #[arg(long)]
        no_wait: bool,
    },
    /// Forget an OAuth server's tokens.
    Logout {
        /// The server's name or id.
        name: String,
    },
    /// Set the OAuth client you registered with the provider, for a server without dynamic
    /// registration (Slack, Google Drive, GitHub). Its redirect URL must be
    /// http://127.0.0.1/callback. The client secret, if it has one, is read from piped stdin
    /// (`pbpaste | ot mcp oauth-client slack --client-id 123.456`).
    OauthClient {
        /// The server's name or id.
        name: String,
        /// The client ID.
        #[arg(long, required_unless_present = "clear", conflicts_with = "clear")]
        client_id: Option<String>,
        /// Forget the client, to register one dynamically again.
        #[arg(long)]
        clear: bool,
    },
    /// Import the servers a repository configures for itself in `.mcp.json`, `.cursor/mcp.json`
    /// or `.vscode/mcp.json` (its primary checkout). With no `--pick` or `--all`, list them and
    /// import nothing. Each imported server is on for that repository only. A literal secret in
    /// the file is moved into the daemon's secret store (only its masked hint is shown); a
    /// `${VAR}` reference is kept and read from the daemon's environment at run time.
    Import(ImportArgs),
}

#[derive(Debug, ClapArgs)]
struct ImportArgs {
    /// The repository: its id or a path inside it.
    #[arg(long, value_name = "PATH|ID", required = true)]
    repo: String,
    /// A server to import, by its key in the file or its proposed name; repeat for several. Write
    /// `<file>:<key>` (`.cursor/mcp.json:github`) when two files have the same key.
    #[arg(long, value_name = "NAME", conflicts_with = "all")]
    pick: Vec<String>,
    /// Import every server found.
    #[arg(long)]
    all: bool,
    /// Import a server under another name, `OLD=NEW` (OLD is its key or proposed name). Without
    /// it, a name already taken gets a `-2`, `-3`… suffix.
    #[arg(long, value_name = "OLD=NEW", value_parser = key_value)]
    rename: Vec<(String, String)>,
    /// JSON instead of text: the scan, or what was imported.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
struct ScopeArgs {
    /// Apply everywhere (the default).
    #[arg(long, conflicts_with = "repo")]
    global: bool,
    /// Apply to one repository only: its id or a path inside it.
    #[arg(long, value_name = "PATH|ID")]
    repo: Option<String>,
}

#[derive(Debug, ClapArgs)]
struct AddArgs {
    /// The preset's key (see `ot mcp catalog`).
    #[arg(required_unless_present = "custom", conflicts_with = "custom")]
    preset: Option<String>,
    /// The server's name. Default: the preset's key. Required with `--custom`.
    #[arg(long)]
    name: Option<String>,
    /// Add a server that is not in the catalog: give `--command` (stdio) or `--url` (HTTP).
    #[arg(long, requires = "name")]
    custom: bool,
    /// Turn it on globally as it is added.
    #[arg(long)]
    enable: bool,
    /// Sign in with OAuth (`ot mcp login`) rather than a static token.
    #[arg(long)]
    oauth: bool,
    /// Custom stdio: the program to run.
    #[arg(long, requires = "custom", conflicts_with = "url")]
    command: Option<String>,
    /// Custom stdio: an argument for the program; repeat for several.
    #[arg(long = "arg", requires = "command", allow_hyphen_values = true)]
    args: Vec<String>,
    /// Custom stdio: a plain env var, `KEY=VALUE`; repeat for several.
    #[arg(long, requires = "command", value_name = "KEY=VALUE", value_parser = key_value)]
    env: Vec<(String, String)>,
    /// Custom stdio: an env var whose value is a secret, saved later with `set-secret`.
    #[arg(long, requires = "command", value_name = "KEY")]
    secret_env: Vec<String>,
    /// Custom HTTP: the server's URL.
    #[arg(long, requires = "custom")]
    url: Option<String>,
    /// Custom HTTP: a plain header, `'Name: value'`; repeat for several.
    #[arg(long, requires = "url", value_name = "NAME: VALUE", value_parser = header_pair)]
    header: Vec<(String, String)>,
    /// Custom HTTP: a header whose value is a secret, saved later with `set-secret`.
    #[arg(long, requires = "url", value_name = "NAME")]
    secret_header: Vec<String>,
}

fn key_value(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .ok_or_else(|| "expected KEY=VALUE".to_owned())
}

fn header_pair(s: &str) -> Result<(String, String), String> {
    s.split_once(':')
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .ok_or_else(|| "expected 'Name: value'".to_owned())
}

pub(crate) fn run(args: Args) -> anyhow::Result<()> {
    if let Action::Register(action) = args.action {
        return crate::mcp_register::run(action, &args.at);
    }
    let socket = args.at.socket()?;
    // The secret is read before connecting, so a missing pipe fails without touching the daemon.
    let secret = match &args.action {
        // A public client has no secret: read one only when something is piped in.
        // An empty pipe is a public client too.
        Action::OauthClient { clear: false, .. } if !std::io::stdin().is_terminal() => {
            read_secret(std::io::stdin()).ok()
        }
        Action::SetSecret { .. } => {
            let stdin = std::io::stdin();
            if stdin.is_terminal() {
                bail!(
                    "the secret is read from stdin and never from an argument: pipe it in, e.g. \
                     `pbpaste | ot mcp set-secret <name> <field>`"
                );
            }
            Some(read_secret(stdin)?)
        }
        _ => None,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        if let Action::Login { name, no_wait } = args.action {
            return login(&socket, &name, no_wait).await;
        }
        tokio::time::timeout(call_timeout(), async {
            let client = connect(&socket).await?;
            let out = execute(&client, args.action, secret).await?;
            print!("{out}");
            anyhow::Ok(())
        })
        .await
        .context("timed out asking the daemon")?
    })
}

/// `ot mcp login`: start the sign-in, print the URL, and wait for the daemon to finish it.
async fn login(socket: &std::path::Path, name: &str, no_wait: bool) -> anyhow::Result<()> {
    use std::io::Write as _;
    let instance = reference(name)?;
    let (client, before, started) = tokio::time::timeout(
        // Starting discovers the server's metadata over the network: allow more than one call.
        call_timeout() * 20,
        async {
            let client = connect(socket).await?;
            let before = find(&client, &instance).await?.instance.updated_at;
            let started = client.mcp_oauth_start(instance.clone()).await?;
            anyhow::Ok((client, before, started))
        },
    )
    .await
    .context("timed out asking the daemon")??;
    println!(
        "Open this URL in a browser to sign in to {name}:\n\n  {}\n",
        started.authorize_url
    );
    if no_wait {
        println!("Then check with `ot mcp list`.");
        return Ok(());
    }
    println!(
        "Waiting for the browser to come back to {} …",
        started.redirect_uri
    );
    std::io::stdout().flush()?;
    loop {
        let state = find(&client, &instance).await?;
        if state.instance.updated_at.0 > before.0
            && let Some(oauth) = state.instance.auth.oauth()
        {
            match &oauth.status {
                McpOAuthStatus::Connected { .. } => {
                    println!("Signed in to {name}.");
                    return Ok(());
                }
                McpOAuthStatus::NeedsSignIn { reason } => bail!("{reason}"),
                McpOAuthStatus::SignedOut => {}
            }
        }
        if UnixMillis::now().0 > started.expires_at.0 {
            bail!("the sign-in timed out: run `ot mcp login {name}` again");
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

async fn find(
    client: &impl OtApiClient,
    instance: &McpInstanceRef,
) -> anyhow::Result<McpInstanceState> {
    client
        .mcp_list()
        .await?
        .into_iter()
        .find(|state| match instance {
            McpInstanceRef::Id(id) => state.instance.id == *id,
            McpInstanceRef::Name(name) => state.instance.name == *name,
        })
        .context("no MCP server matches that name or id")
}

/// Read a secret's value from stdin, which must be a pipe or a file: there is no hidden prompt
/// (it would need terminal echo control, which this build has no crate for).
fn read_secret(mut stdin: impl std::io::Read) -> anyhow::Result<String> {
    let mut raw = String::new();
    stdin
        .read_to_string(&mut raw)
        .context("reading the secret from stdin")?;
    // One trailing newline is the pipe's, not the secret's.
    let value = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(&raw);
    if value.is_empty() {
        bail!("stdin held no secret value");
    }
    Ok(value.to_owned())
}

async fn execute(
    client: &impl OtApiClient,
    action: Action,
    secret: Option<String>,
) -> anyhow::Result<String> {
    match action {
        Action::Catalog { json } => {
            let catalog = client.mcp_catalog().await?;
            if json {
                return Ok(format!("{}\n", serde_json::to_string_pretty(&catalog)?));
            }
            let mut rows = vec![row(["KEY", "NAME", "TRANSPORT", "NEEDS", "DESCRIPTION"])];
            for entry in &catalog {
                let preset = &entry.preset;
                rows.push(vec![
                    preset.key.clone(),
                    preset.name.clone(),
                    transport_summary(&preset.transport),
                    runtimes(&entry.missing_runtimes),
                    preset.description.clone(),
                ]);
            }
            Ok(table(&rows))
        }
        Action::List { repo, json } => {
            let servers = client.mcp_list().await?;
            let resolved = match &repo {
                Some(repo) => match repo.parse::<RepositoryId>() {
                    Ok(id) => client.mcp_resolve(None, Some(id)).await?,
                    Err(_) => client.mcp_resolve(Some(absolute(repo)), None).await?,
                },
                None => client.mcp_resolve(None, None).await?,
            };
            if json {
                let both = serde_json::json!({ "servers": servers, "resolved": resolved });
                return Ok(format!("{}\n", serde_json::to_string_pretty(&both)?));
            }
            Ok(list_report(&servers, &resolved, repo.is_some()))
        }
        Action::Add(add) => {
            let state = client.mcp_add(new_instance(add)?).await?;
            let mut out = format!("Added {}.\n", describe(&state));
            if let Some(oauth) = state.instance.auth.oauth() {
                if oauth.can_sign_in() {
                    writeln!(
                        out,
                        "Next: sign in with `ot mcp login {}`.",
                        state.instance.name
                    )?;
                } else {
                    writeln!(
                        out,
                        "Next: register an OAuth client with the provider (redirect URL \
                         http://127.0.0.1/callback), save it with `ot mcp oauth-client {0} \
                         --client-id <id>` (the secret piped in), then `ot mcp login {0}`.",
                        state.instance.name
                    )?;
                }
            }
            let unset: Vec<String> = secret_fields(&state)
                .into_iter()
                .filter(|(_, hint)| hint.is_none())
                .map(|(field, _)| field.to_string())
                .collect();
            for field in unset {
                writeln!(
                    out,
                    "Next: pipe its value in with `ot mcp set-secret {} {field}`.",
                    state.instance.name
                )?;
            }
            Ok(out)
        }
        Action::SetSecret { name, field } => {
            let value = secret.context("no secret was read")?;
            let instance = reference(&name)?;
            let field = resolve_field(client, &instance, &field).await?;
            let saved = client
                .mcp_set_secret(instance.clone(), field, value)
                .await?;
            Ok(format!(
                "Saved {} for {name}: {}\n",
                saved.field, saved.hint
            ))
        }
        Action::AllowTools { name, tools } => {
            let tools = if tools.iter().any(|tool| tool == "*") {
                vec!["*".to_owned()]
            } else {
                tools
            };
            let state = client
                .mcp_update(
                    reference(&name)?,
                    McpInstancePatch {
                        allowed_tools: Some(tools),
                        ..McpInstancePatch::default()
                    },
                )
                .await?;
            Ok(format!(
                "{} may call without asking: {}\n",
                state.instance.name,
                state.instance.allowed_tools.join(", ")
            ))
        }
        Action::Enable { name, scope } => set_enabled(client, &name, &scope, Some(true)).await,
        Action::Disable { name, scope } => set_enabled(client, &name, &scope, Some(false)).await,
        Action::Reset { name, repo } => {
            let id = repository_id(client, &repo).await?;
            let state = client
                .mcp_set_enabled(reference(&name)?, McpScope::Repository(id), None)
                .await?;
            Ok(format!(
                "{} now follows the global setting for repository {id} ({}).\n",
                state.instance.name,
                on_off(state.enabled_globally)
            ))
        }
        Action::Remove { name } => {
            client.mcp_remove(reference(&name)?).await?;
            Ok(format!("Removed {name}.\n"))
        }
        Action::Logout { name } => {
            client.mcp_oauth_sign_out(reference(&name)?).await?;
            Ok(format!("Signed out of {name}.\n"))
        }
        Action::OauthClient {
            name,
            client_id,
            clear: _,
        } => {
            let state = client
                .mcp_oauth_client(reference(&name)?, client_id, secret)
                .await?;
            let own = state
                .instance
                .auth
                .oauth()
                .and_then(|o| o.own_client.as_ref());
            Ok(match own {
                Some(own) => format!(
                    "{name} signs in as client {}{}. Sign in with `ot mcp login {name}`.\n",
                    own.client_id,
                    own.secret_hint
                        .as_deref()
                        .map(|hint| format!(" (secret {hint})"))
                        .unwrap_or_default()
                ),
                None => format!("{name} has no client of its own now.\n"),
            })
        }
        Action::Import(import) => import_servers(client, import).await,
        Action::Login { .. } => bail!("login runs on its own"),
        Action::Register(_) => bail!("registration runs on its own"),
    }
}

/// `ot mcp import`: list a repository's importable servers, or import the picked ones.
async fn import_servers(client: &impl OtApiClient, args: ImportArgs) -> anyhow::Result<String> {
    let id = repository_id(client, &args.repo).await?;
    let scan = client.mcp_import_scan(id).await?;
    if args.pick.is_empty() && !args.all {
        if !args.rename.is_empty() {
            bail!("--rename needs --pick or --all");
        }
        if args.json {
            return Ok(format!("{}\n", serde_json::to_string_pretty(&scan)?));
        }
        return Ok(scan_report(&scan));
    }
    let wanted: Vec<&McpImportCandidateState> = if args.all {
        scan.candidates.iter().collect()
    } else {
        args.pick
            .iter()
            .map(|pick| find_candidate(&scan, pick))
            .collect::<anyhow::Result<_>>()?
    };
    if wanted.is_empty() {
        bail!("the repository has no MCP servers to import");
    }
    let mut picks: Vec<McpImportPick> = wanted
        .iter()
        .map(|state| McpImportPick {
            source: state.candidate.source,
            key: state.candidate.key.clone(),
            name: None,
        })
        .collect();
    for (old, new) in &args.rename {
        let target = find_candidate(&scan, old)?;
        let name: McpName = new
            .parse()
            .with_context(|| format!("--rename {old}={new}: {new:?} is not a valid server name"))?;
        let Some(pick) = picks
            .iter_mut()
            .find(|p| p.source == target.candidate.source && p.key == target.candidate.key)
        else {
            bail!("--rename {old}: that server is not picked");
        };
        pick.name = Some(name);
    }
    let imported = client.mcp_import(id, picks).await?;
    if args.json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&imported)?));
    }
    Ok(import_report(&imported))
}

/// A candidate by `<file>:<key>`, its key or its proposed name; refused when two match.
fn find_candidate<'a>(
    scan: &'a McpImportScan,
    wanted: &str,
) -> anyhow::Result<&'a McpImportCandidateState> {
    let (source, key) = match wanted.rsplit_once(':') {
        Some((path, key)) => match McpImportSource::from_path(path) {
            Some(source) => (Some(source), key),
            None => (None, wanted),
        },
        None => (None, wanted),
    };
    let matches: Vec<&McpImportCandidateState> = scan
        .candidates
        .iter()
        .filter(|state| source.is_none_or(|source| state.candidate.source == source))
        .filter(|state| state.candidate.key == key || state.candidate.name.as_str() == key)
        .collect();
    match matches.as_slice() {
        [one] => Ok(one),
        [] => bail!(
            "no server {wanted:?} in the repository's MCP files: list them with `ot mcp import --repo …`"
        ),
        several => bail!(
            "{wanted:?} is in more than one file ({}): write <file>:<key>",
            several
                .iter()
                .map(|state| state.candidate.source.path())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn yes_no(yes: bool) -> &'static str {
    if yes { "yes" } else { "no" }
}

fn scan_report(scan: &McpImportScan) -> String {
    let mut out = String::new();
    if scan.candidates.is_empty() {
        out.push_str("No MCP servers to import.\n");
    } else {
        let mut rows = vec![row([
            "FILE",
            "KEY",
            "NAME",
            "TRANSPORT",
            "SECRETS",
            "EXISTS",
            "CHANGED",
        ])];
        for state in &scan.candidates {
            let candidate = &state.candidate;
            let changed = scan
                .files
                .iter()
                .any(|f| f.source == candidate.source && f.changed_since_import);
            let secrets: Vec<String> = candidate
                .transport
                .fields()
                .into_iter()
                .filter_map(|(field, value)| match value {
                    McpValue::Secret { hint, .. } => Some(format!(
                        "{field}={}",
                        hint.as_deref().unwrap_or("(set after import)")
                    )),
                    McpValue::Plain { .. } => None,
                })
                .collect();
            rows.push(vec![
                candidate.source.path().to_owned(),
                candidate.key.clone(),
                candidate.name.to_string(),
                transport_summary(&candidate.transport),
                if secrets.is_empty() {
                    "-".to_owned()
                } else {
                    secrets.join(", ")
                },
                state
                    .existing
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), ToString::to_string),
                yes_no(changed).to_owned(),
            ]);
        }
        out.push_str(&table(&rows));
    }
    for file in &scan.files {
        if let Some(error) = &file.error {
            let _ = writeln!(out, "{}: {error}", file.source);
        }
        for problem in &file.problems {
            let _ = writeln!(
                out,
                "{}: {} is skipped: {}",
                file.source, problem.key, problem.reason
            );
        }
    }
    for state in &scan.candidates {
        for warning in &state.candidate.warnings {
            let _ = writeln!(
                out,
                "{}: {}: {warning}",
                state.candidate.source, state.candidate.key
            );
        }
    }
    if !scan.candidates.is_empty() {
        out.push_str("\nImport with `--pick <name>` (repeatable) or `--all`.\n");
    }
    out
}

fn import_report(imported: &[McpImported]) -> String {
    let mut out = String::new();
    for entry in imported {
        let name = &entry.instance.name;
        let _ = writeln!(
            out,
            "Imported {name} from {} ({}), on for this repository.",
            entry.source,
            transport_summary(&entry.instance.transport)
        );
        for (field, value) in entry.instance.transport.fields() {
            if let McpValue::Secret { hint, .. } = value {
                match hint {
                    Some(hint) => {
                        let _ = writeln!(out, "  {field} moved to the secret store: {hint}");
                    }
                    None => {
                        let _ = writeln!(
                            out,
                            "  Next: pipe {field}'s value in with `ot mcp set-secret {name} {field}`."
                        );
                    }
                }
            }
        }
        if !entry.env_refs.is_empty() {
            let _ = writeln!(
                out,
                "  Reads from the daemon's environment: {}",
                entry.env_refs.join(", ")
            );
        }
    }
    out
}

/// How an instance signs in, for `ot mcp list`.
fn auth_summary(auth: &McpAuth) -> String {
    let Some(oauth) = auth.oauth() else {
        return "static".to_owned();
    };
    match &oauth.status {
        McpOAuthStatus::Connected { .. } => "oauth: connected".to_owned(),
        McpOAuthStatus::NeedsSignIn { .. } => "oauth: needs sign-in".to_owned(),
        McpOAuthStatus::SignedOut if !oauth.can_sign_in() => "oauth: needs a client".to_owned(),
        McpOAuthStatus::SignedOut => "oauth: signed out".to_owned(),
    }
}

async fn set_enabled(
    client: &impl OtApiClient,
    name: &str,
    scope: &ScopeArgs,
    enabled: Option<bool>,
) -> anyhow::Result<String> {
    let (scope, place) = match &scope.repo {
        Some(repo) => {
            let id = repository_id(client, repo).await?;
            (McpScope::Repository(id), format!("repository {id}"))
        }
        None => (McpScope::Global, "all repositories".to_owned()),
    };
    let state = client
        .mcp_set_enabled(reference(name)?, scope, enabled)
        .await?;
    Ok(format!(
        "{} is now {} for {place}.\n",
        state.instance.name,
        on_off(enabled.unwrap_or_default())
    ))
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// An instance by id when the argument is one, else by name.
fn reference(arg: &str) -> anyhow::Result<McpInstanceRef> {
    if let Ok(id) = arg.parse::<McpInstanceId>() {
        return Ok(id.into());
    }
    let name: McpName = arg
        .parse()
        .with_context(|| format!("{arg:?} is not a server name or id"))?;
    Ok(name.into())
}

fn absolute(path: &str) -> String {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.into());
    path.to_string_lossy().into_owned()
}

/// A repository by id, or by resolving a path inside one of its checkouts.
pub(crate) async fn repository_id(
    client: &impl OtApiClient,
    repo: &str,
) -> anyhow::Result<RepositoryId> {
    if let Ok(id) = repo.parse::<RepositoryId>() {
        return Ok(id);
    }
    match client.checkout_resolve(absolute(repo)).await? {
        Some(resolved) => Ok(resolved.repository.id),
        None => bail!("{repo} is not in a registered repository"),
    }
}

/// `env:NAME` and `header:Name` as they are; a bare name by the instance's transport.
async fn resolve_field(
    client: &impl OtApiClient,
    instance: &McpInstanceRef,
    field: &str,
) -> anyhow::Result<McpField> {
    if field.starts_with("env:") || field.starts_with("header:") {
        return Ok(field.parse()?);
    }
    let servers = client.mcp_list().await?;
    let found = servers.iter().find(|state| match instance {
        McpInstanceRef::Id(id) => state.instance.id == *id,
        McpInstanceRef::Name(name) => state.instance.name == *name,
    });
    let Some(found) = found else {
        bail!("no MCP server matches that name or id");
    };
    let prefixed = match found.instance.transport {
        McpTransport::Stdio { .. } => format!("env:{field}"),
        McpTransport::Http { .. } => format!("header:{field}"),
    };
    Ok(prefixed.parse()?)
}

fn new_instance(add: AddArgs) -> anyhow::Result<NewMcpInstance> {
    let name = add
        .name
        .map(|name| name.parse::<McpName>())
        .transpose()
        .context("--name is not a valid server name")?;
    let transport = if add.custom {
        let secrets = |names: Vec<String>| names.into_iter().map(|n| (n, McpValue::secret(None)));
        Some(match (add.command, add.url) {
            (Some(command), None) => McpTransport::Stdio {
                command,
                args: add.args,
                env: add
                    .env
                    .into_iter()
                    .map(|(key, value)| (key, McpValue::plain(value)))
                    .chain(secrets(add.secret_env))
                    .collect::<BTreeMap<_, _>>(),
            },
            (None, Some(url)) => McpTransport::Http {
                url,
                headers: add
                    .header
                    .into_iter()
                    .map(|(key, value)| (key, McpValue::plain(value)))
                    .chain(secrets(add.secret_header))
                    .collect::<BTreeMap<_, _>>(),
            },
            _ => bail!("a custom server needs --command (stdio) or --url (HTTP)"),
        })
    } else {
        None
    };
    Ok(NewMcpInstance {
        name,
        preset_key: add.preset,
        transport,
        allowed_tools: None,
        enable_globally: add.enable,
        enable_for_repository: None,
        oauth: add.oauth,
    })
}

fn secret_fields(state: &McpInstanceState) -> Vec<(McpField, Option<&str>)> {
    state
        .instance
        .transport
        .fields()
        .into_iter()
        .filter_map(|(field, value)| match value {
            McpValue::Secret { hint, .. } => Some((field, hint.as_deref())),
            McpValue::Plain { .. } => None,
        })
        .collect()
}

fn transport_summary(transport: &McpTransport) -> String {
    match transport {
        McpTransport::Stdio { command, args, .. } => {
            format!(
                "stdio: {}",
                [command.as_str()]
                    .into_iter()
                    .chain(args.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        }
        McpTransport::Http { url, .. } => format!("http: {url}"),
    }
}

fn runtimes(missing: &[ot_client::domain::McpRuntime]) -> String {
    if missing.is_empty() {
        "-".to_owned()
    } else {
        missing
            .iter()
            .map(|runtime| runtime.label())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn describe(state: &McpInstanceState) -> String {
    let source = state
        .instance
        .preset_key
        .as_deref()
        .map_or_else(|| "custom".to_owned(), |key| format!("preset {key}"));
    format!(
        "{} ({source}, {})",
        state.instance.name,
        transport_summary(&state.instance.transport)
    )
}

fn row<const N: usize>(cells: [&str; N]) -> Vec<String> {
    cells.iter().map(|cell| (*cell).to_owned()).collect()
}

/// Left-aligned columns, two spaces apart, no trailing spaces.
fn table(rows: &[Vec<String>]) -> String {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns)
        .map(|col| {
            rows.iter()
                .filter_map(|r| r.get(col))
                .map(|c| c.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut out = String::new();
    for cells in rows {
        let line: Vec<String> = cells
            .iter()
            .enumerate()
            .map(|(i, cell)| format!("{cell:<width$}", width = widths[i]))
            .collect();
        out.push_str(line.join("  ").trim_end());
        out.push('\n');
    }
    out
}

fn list_report(servers: &[McpInstanceState], resolved: &McpResolved, for_repo: bool) -> String {
    let mut rows = vec![row([
        "NAME",
        "SOURCE",
        "TRANSPORT",
        "GLOBAL",
        "OVERRIDES",
        "AUTH",
        "SECRETS",
        "NEEDS",
    ])];
    for state in servers {
        let secrets: Vec<String> = secret_fields(state)
            .into_iter()
            .map(|(field, hint)| format!("{field}={}", hint.unwrap_or("(not set)")))
            .collect();
        rows.push(vec![
            state.instance.name.to_string(),
            state.instance.preset_key.clone().unwrap_or_else(|| {
                if state.instance.builtin {
                    "built-in"
                } else {
                    "custom"
                }
                .to_owned()
            }),
            transport_summary(&state.instance.transport),
            on_off(state.enabled_globally).to_owned(),
            state.repository_overrides.len().to_string(),
            auth_summary(&state.instance.auth),
            if secrets.is_empty() {
                "-".to_owned()
            } else {
                secrets.join(", ")
            },
            runtimes(&state.missing_runtimes),
        ]);
    }
    let mut out = table(&rows);
    let scope = match (for_repo, resolved.repository_id) {
        (true, Some(id)) => format!("repository {id}"),
        (true, None) => "this folder (no registered repository: the global set)".to_owned(),
        (false, _) => "all repositories".to_owned(),
    };
    let _ = writeln!(out, "\nA run for {scope} gets:");
    if resolved.resolution.included.is_empty() {
        out.push_str("  included: none\n");
    } else {
        let names: Vec<String> = resolved
            .resolution
            .included
            .iter()
            .map(|spec| spec.name.to_string())
            .collect();
        let _ = writeln!(out, "  included: {}", names.join(", "));
    }
    for skipped in &resolved.resolution.skipped {
        let _ = writeln!(out, "  skipped:  {} ({})", skipped.name, skipped.reason);
    }
    out
}
