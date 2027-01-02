//! `ot project context list|show|add|rm|refresh` and `ot plan context` (OT plan 3ec070a7): the
//! specs, designs and threads a project feeds into its plans, from a shell or script.
//!
//! Thin clients over `project.context.*` and `plan.context.*`. A project is named by its id or
//! by its exact name.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use clap::{ArgGroup, Args as ClapArgs, Subcommand};
use ot_client::domain::{
    ContextItem, ContextItemId, ContextKind, ContextOverrideMode, ContextOwner, ContextSource,
    NewContextItem, NewContextSource, PlanId, ProjectId, RepositoryId, check_context_image,
    is_visual_record_id,
};
use ot_client::{
    Base64Bytes, Client, ContextItemSummary, ContextSourceSummary, OtApiClient, PlanContext,
};

use crate::daemon::{Where, connect};
use crate::project::resolve;
use crate::repo::rpc_error;
use crate::thread::chat_id;

// Parsed once per run, so its size does not matter (a path is larger on Windows).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand)]
pub(crate) enum ContextAction {
    /// List a project's context items in order, without their text.
    List(ListArgs),
    /// Show one context item with its text.
    Show(ShowArgs),
    /// Add a spec, design or thread after the project's last item.
    Add(AddArgs),
    /// Delete a context item, with the plans' overrides of it.
    Rm(RmArgs),
    /// Fetch a URL item again, or have an agent summarize a thread item again.
    Refresh(RefreshArgs),
}

#[derive(Debug, Subcommand)]
pub(crate) enum PlanAction {
    /// Show the context a plan's prompts get: its project's default items, minus those the plan
    /// excludes, plus those it includes. The flags change that first; each may be repeated.
    #[command(args_conflicts_with_subcommands = true)]
    Context(PlanContextArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ListArgs {
    #[command(flatten)]
    at: Where,
    /// The project's id or exact name.
    project: String,
    /// The items as a JSON array.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ShowArgs {
    #[command(flatten)]
    at: Where,
    /// The item's id, as `ot project context list` shows it.
    item: ContextItemId,
    /// The item as one JSON object.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
#[command(group = ArgGroup::new("source").required(true).args(["body_file", "repo_file", "url", "chat", "visual", "image"]))]
pub(crate) struct AddArgs {
    #[command(flatten)]
    at: Where,
    /// The project's id or exact name.
    project: String,
    #[command(flatten)]
    item: ItemArgs,
    /// Leave it out of the project's plans, except those that include it.
    #[arg(long)]
    no_feed: bool,
    /// The item as one JSON object.
    #[arg(long)]
    json: bool,
}

/// What an item is and where its content comes from: shared by a project's and a plan's add.
#[derive(Debug, ClapArgs)]
pub(crate) struct ItemArgs {
    /// What the item is. A thread needs `--chat`; a spec or design takes any other source. A
    /// `--visual` or `--image` is a design, so it may be left out.
    #[arg(long, value_name = "spec|design|thread")]
    kind: Option<ContextKind>,
    /// The item's title. May be left out for a `--visual`: it takes the visual's own.
    #[arg(long, default_value = "")]
    title: String,
    /// Copy the markdown in this file (`-` for stdin) into OT.
    #[arg(long, value_name = "FILE")]
    body_file: Option<PathBuf>,
    /// Refer to a file by its path in the repository; each run reads it from its own worktree.
    #[arg(long, value_name = "PATH")]
    repo_file: Option<String>,
    /// Which of the project's repositories `--repo-file` is in, by id or exact name. Needed only
    /// when the project has several.
    #[arg(long, value_name = "REPOSITORY", conflicts_with_all = ["body_file", "url", "chat", "visual", "image"])]
    repo: Option<String>,
    /// Snapshot the text of this web page.
    #[arg(long)]
    url: Option<String>,
    /// Summarize this chat, given by its id or its openthrottle://chat/<id> link.
    #[arg(long)]
    chat: Option<String>,
    /// A kept visual: `ot-visual:<id>` as `show_visual` names it, or `<chat>#<tool call id>`
    /// (the chat's id or openthrottle://chat/ link) for the call that showed it.
    #[arg(long, value_name = "REF")]
    visual: Option<String>,
    /// A PNG, JPEG or WebP file of at most 2 MB, as a design's image.
    #[arg(long, value_name = "FILE")]
    image: Option<PathBuf>,
}

#[derive(Debug, ClapArgs)]
#[command(group = ArgGroup::new("source").required(true).args(["body_file", "repo_file", "url", "chat", "visual", "image"]))]
pub(crate) struct PlanAddArgs {
    /// The plan's id. (Its own name: the parent's `plan` would be taken for it.)
    #[arg(value_name = "PLAN")]
    plan_id: PlanId,
    #[command(flatten)]
    item: ItemArgs,
    /// The item as one JSON object.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct PromoteArgs {
    /// The plan's id.
    #[arg(value_name = "PLAN")]
    plan_id: PlanId,
    /// The plan's own item, as `ot plan context <plan>` shows it.
    item: ContextItemId,
    /// The plan's context afterwards as one JSON object.
    #[arg(long)]
    json: bool,
}

// Parsed once per run, so its size does not matter (a path is larger on Windows).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand)]
pub(crate) enum PlanContextCommand {
    /// Add a spec, design or thread that belongs to this plan alone: it always reaches the plan,
    /// stays out of the project's context and goes with the plan.
    Add(PlanAddArgs),
    /// Move one of the plan's own items to its project; the plan keeps it.
    Promote(PromoteArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct RmArgs {
    #[command(flatten)]
    at: Where,
    /// The item's id, as `ot project context list` shows it.
    item: ContextItemId,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct RefreshArgs {
    #[command(flatten)]
    at: Where,
    /// The item's id, as `ot project context list` shows it.
    item: ContextItemId,
    /// The item as one JSON object.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct PlanContextArgs {
    #[command(subcommand)]
    command: Option<PlanContextCommand>,
    #[command(flatten)]
    at: Where,
    /// The plan's id.
    plan: Option<PlanId>,
    /// Leave this item out of the plan.
    #[arg(long, value_name = "ITEM")]
    exclude: Vec<ContextItemId>,
    /// Give the plan this item, though it is not a default.
    #[arg(long, value_name = "ITEM")]
    include: Vec<ContextItemId>,
    /// Drop the plan's override of this item: the project's default applies again.
    #[arg(long, value_name = "ITEM")]
    clear: Vec<ContextItemId>,
    /// The result as one JSON object with `items` and `overrides`.
    #[arg(long)]
    json: bool,
}

fn print_json(value: &impl serde::Serialize) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn block_on(work: impl Future<Output = anyhow::Result<()>>) -> anyhow::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(work)
}

pub(crate) fn run(action: ContextAction) -> anyhow::Result<()> {
    block_on(async {
        match action {
            ContextAction::List(args) => list(&args).await,
            ContextAction::Show(args) => show(&args).await,
            ContextAction::Add(args) => add(args).await,
            ContextAction::Rm(args) => rm(&args).await,
            ContextAction::Refresh(args) => refresh(&args).await,
        }
    })
}

pub(crate) fn run_plan(action: PlanAction) -> anyhow::Result<()> {
    let PlanAction::Context(args) = action;
    block_on(async {
        match args.command {
            Some(PlanContextCommand::Add(add_args)) => plan_add(&args.at, add_args).await,
            Some(PlanContextCommand::Promote(promote_args)) => {
                promote(&args.at, &promote_args).await
            }
            None => plan_context(&args).await,
        }
    })
}

/// Where an item's content comes from and what state it is in.
fn source_text(source: &ContextSourceSummary) -> String {
    match source {
        ContextSourceSummary::Visual { visual_id } => format!("visual ot-visual:{visual_id}"),
        ContextSourceSummary::Authored {
            body_bytes,
            has_image,
        } => {
            let image = if *has_image { ", image" } else { "" };
            format!("markdown, {body_bytes} bytes{image}")
        }
        ContextSourceSummary::RepoFile {
            repository_id,
            path,
        } => {
            let gone = if repository_id.is_none() {
                ", repository deleted"
            } else {
                ""
            };
            format!("file {path}{gone}")
        }
        ContextSourceSummary::Url {
            url,
            snapshot_bytes,
            fetch_error,
            ..
        } => {
            let mut text = match snapshot_bytes {
                Some(bytes) => format!("{url}, {bytes} bytes"),
                None => format!("{url}, not fetched"),
            };
            if let Some(error) = fetch_error {
                text.push_str(&format!(", fetch failed: {error}"));
            }
            text
        }
        ContextSourceSummary::Thread {
            chat_id,
            summary_bytes,
            stale,
            source_deleted,
            summarizing,
            summary_error,
            ..
        } => {
            let mut text = match summary_bytes {
                Some(bytes) => format!("chat {chat_id}, {bytes} bytes"),
                None => format!("chat {chat_id}, no summary"),
            };
            for (on, what) in [
                (*stale, ", stale"),
                (*source_deleted, ", chat deleted"),
                (*summarizing, ", summarizing"),
            ] {
                if on {
                    text.push_str(what);
                }
            }
            if let Some(error) = summary_error {
                text.push_str(&format!(", failed: {error}"));
            }
            text
        }
    }
}

fn item_line(item: &ContextItemSummary) -> String {
    let feeds = if item.feeds_plans { "feeds" } else { "off" };
    printable(&format!(
        "{}  {:<6}  {feeds:<5}  {}  ({})",
        item.id,
        item.kind.as_str(),
        item.title,
        source_text(&item.source)
    ))
}

fn one_line(item: &ContextItem) -> String {
    item_line(&item.clone().into())
}

/// `text` without control characters other than line breaks and tabs: a web page's text must not
/// drive the terminal.
fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// An item as its line, then its text after a blank line.
fn item_text(item: &ContextItem) -> String {
    let text = match &item.source {
        ContextSource::Authored { body, .. } => Some(body.as_str()),
        ContextSource::Url { snapshot, .. } => snapshot.as_deref(),
        ContextSource::Thread { summary, .. } => summary.as_deref(),
        ContextSource::RepoFile { .. } | ContextSource::Visual { .. } => None,
    };
    let mut out = one_line(item);
    out.push('\n');
    if let Some(text) = text.map(str::trim_end).filter(|text| !text.is_empty()) {
        out.push('\n');
        out.push_str(&printable(text));
        out.push('\n');
    }
    out
}

/// A plan's context: what its prompts get, then each override. `library` is every item of the
/// plan's project, for the titles of those the plan excludes.
fn plan_text(context: &PlanContext, library: &[ContextItemSummary]) -> String {
    let mut out = String::new();
    if context.items.is_empty() {
        out.push_str("No context.\n");
    }
    for item in &context.items {
        out.push_str(&item_line(item));
        out.push('\n');
    }
    if !context.overrides.is_empty() {
        out.push_str("\nOverrides:\n");
        for change in &context.overrides {
            let title = library
                .iter()
                .find(|item| item.id == change.item_id)
                .map_or_else(String::new, |item| format!("  {}", item.title));
            let line = format!("  {:<7}  {}{title}", change.mode.as_str(), change.item_id);
            out.push_str(&printable(&line));
            out.push('\n');
        }
    }
    out
}

async fn list(args: &ListArgs) -> anyhow::Result<()> {
    let client = connect(&args.at.socket()?).await?;
    let project = resolve(&client, &args.project).await?;
    let items = client
        .project_context_list(project)
        .await
        .map_err(rpc_error)?;
    if args.json {
        print_json(&items)?;
    } else if items.is_empty() {
        println!("No context items.");
    } else {
        for item in &items {
            println!("{}", item_line(item));
        }
    }
    Ok(())
}

async fn show(args: &ShowArgs) -> anyhow::Result<()> {
    let client = connect(&args.at.socket()?).await?;
    let item = client
        .project_context_get(args.item)
        .await
        .map_err(rpc_error)?
        .with_context(|| format!("no context item has the id {}", args.item))?;
    if args.json {
        print_json(&item)?;
    } else {
        print!("{}", item_text(&item));
    }
    Ok(())
}

fn read_body(path: &Path) -> anyhow::Result<String> {
    if path == Path::new("-") {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .context("reading the body from stdin")?;
        Ok(text)
    } else {
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
    }
}

/// The project's repository `named` by id or exact name (ignoring case), else its only one.
async fn repository(
    client: &Client,
    project: ProjectId,
    named: Option<&str>,
) -> anyhow::Result<RepositoryId> {
    if let Some(Ok(id)) = named.map(|name| name.trim().parse::<RepositoryId>()) {
        return Ok(id);
    }
    let linked = client
        .project_get(project)
        .await
        .map_err(rpc_error)?
        .context("there is no such project")?
        .repository_ids;
    if let (None, [only]) = (named, linked.as_slice()) {
        return Ok(*only);
    }
    let mut repositories = client
        .repository_list(Some(true))
        .await
        .map_err(rpc_error)?;
    repositories.retain(|repository| linked.contains(&repository.id));
    let names = repositories
        .iter()
        .map(|repository| format!("{} ({})", repository.name, repository.id))
        .collect::<Vec<_>>()
        .join(", ");
    let Some(named) = named else {
        if names.is_empty() {
            bail!("the project has no repositories, so it has no repository file to add");
        }
        bail!("the project has several repositories; pass --repo with one of: {names}");
    };
    let matching: Vec<_> = repositories
        .iter()
        .filter(|repository| repository.name.eq_ignore_ascii_case(named.trim()))
        .collect();
    match matching.as_slice() {
        [one] => Ok(one.id),
        [] => bail!("the project has no repository called {named:?}; it has: {names}"),
        _ => {
            bail!("several of the project's repositories are called {named:?}; pass an id: {names}")
        }
    }
}

/// Say so, and why, when the page of the item just added could not be read: it was added all
/// the same.
fn warn_if_unread(item: &ContextItem) {
    if let ContextSource::Url {
        snapshot: None,
        fetch_error,
        ..
    } = &item.source
    {
        let why = fetch_error
            .as_deref()
            .map_or_else(String::new, |why| format!(" ({})", printable(why)));
        eprintln!(
            "warning: the page could not be read{why}; `ot project context refresh {}` tries \
             again",
            item.id
        );
    }
}

/// The kept visual `reference` names: `ot-visual:<id>`, or `<chat>#<tool call id>`.
async fn resolve_visual(client: &Client, reference: &str) -> anyhow::Result<String> {
    let trimmed = reference.trim();
    if let Some((chat, call)) = trimmed.split_once('#') {
        let chat = chat_id(chat).with_context(|| format!("--visual {reference:?}"))?;
        let found = client
            .visual_for_tool_call(chat.to_string(), call.trim().to_owned())
            .await
            .map_err(rpc_error)?;
        return found.map(|visual| visual.id).with_context(|| {
            format!(
                "--visual {reference:?}: chat {chat} has no successful show_visual call {:?}",
                call.trim()
            )
        });
    }
    let bare = trimmed
        .get(.."ot-visual:".len())
        .filter(|prefix| prefix.eq_ignore_ascii_case("ot-visual:"))
        .map_or(trimmed, |_| &trimmed["ot-visual:".len()..])
        .to_ascii_lowercase();
    if !is_visual_record_id(&bare) {
        bail!(
            "--visual {reference:?} is neither ot-visual:<64 hex digits> nor <chat>#<tool call id>"
        );
    }
    client.visual_get(bare.clone()).await.map_err(|_| {
        anyhow::anyhow!("--visual {reference:?}: no visual is kept as ot-visual:{bare}")
    })?;
    Ok(bare)
}

/// The image in `path`, checked as a design's image before the daemon is asked anything.
fn read_image(path: &Path) -> anyhow::Result<Vec<u8>> {
    let bytes =
        std::fs::read(path).with_context(|| format!("reading --image {}", path.display()))?;
    check_context_image(&bytes).map_err(|err| {
        anyhow::anyhow!(
            "--image {} is not a usable design image: {err} (a PNG, JPEG or WebP of at most 2 MB)",
            path.display()
        )
    })?;
    Ok(bytes)
}

/// Create the item `args` describes for `owner`; `project` is where a repository file lives.
async fn create_item(
    client: &Client,
    owner: ContextOwner,
    project: Option<ProjectId>,
    args: ItemArgs,
    feeds_plans: bool,
) -> anyhow::Result<ContextItem> {
    let is_media = args.visual.is_some() || args.image.is_some();
    let kind = match args.kind {
        Some(kind) => kind,
        None if is_media => ContextKind::Design,
        None => bail!("pass --kind spec, design or thread"),
    };
    let body = args.body_file.as_deref().map(read_body).transpose()?;
    let chat = args.chat.as_deref().map(chat_id).transpose()?;
    let image = args.image.as_deref().map(read_image).transpose()?;
    if image.is_some() && kind != ContextKind::Design {
        bail!("--image is a design's image: use --kind design");
    }
    let source = match (body, args.repo_file, args.url, chat, args.visual, &image) {
        (Some(body), ..) => NewContextSource::Authored { body },
        (_, Some(path), ..) => {
            let project = project.context("the plan has no project, so it has no --repo-file")?;
            NewContextSource::RepoFile {
                repository_id: repository(client, project, args.repo.as_deref()).await?,
                path,
            }
        }
        (_, _, Some(url), ..) => NewContextSource::Url { url },
        (.., Some(chat_id), _, _) => NewContextSource::Thread { chat_id },
        (.., Some(reference), _) => NewContextSource::Visual {
            visual_id: resolve_visual(client, &reference).await?,
        },
        (.., Some(_)) => NewContextSource::Authored {
            body: String::new(),
        },
        _ => bail!("pass one of --body-file, --repo-file, --url, --chat, --visual or --image"),
    };
    let new_item = NewContextItem {
        owner,
        kind,
        title: args.title,
        source,
        feeds_plans,
    };
    match image {
        Some(bytes) => {
            client
                .project_context_create_with_image(new_item, Base64Bytes(bytes), None)
                .await
        }
        None => client.project_context_create(new_item, None).await,
    }
    .map_err(rpc_error)
}

fn print_added(item: &ContextItem, json: bool) -> anyhow::Result<()> {
    warn_if_unread(item);
    if json {
        print_json(item)
    } else {
        println!("{}", one_line(item));
        Ok(())
    }
}

async fn add(args: AddArgs) -> anyhow::Result<()> {
    let client = connect(&args.at.socket()?).await?;
    let project = resolve(&client, &args.project).await?;
    let item = create_item(
        &client,
        project.into(),
        Some(project),
        args.item,
        !args.no_feed,
    )
    .await?;
    print_added(&item, args.json)
}

async fn plan_add(at: &Where, args: PlanAddArgs) -> anyhow::Result<()> {
    let client = connect(&at.socket()?).await?;
    let plan = client
        .plan_get(args.plan_id)
        .await
        .map_err(rpc_error)?
        .with_context(|| format!("no plan has the id {}", args.plan_id))?;
    let item = create_item(
        &client,
        args.plan_id.into(),
        plan.project_id,
        args.item,
        false,
    )
    .await?;
    print_added(&item, args.json)
}

async fn promote(at: &Where, args: &PromoteArgs) -> anyhow::Result<()> {
    let client = connect(&at.socket()?).await?;
    let context = client
        .plan_context_promote(args.plan_id, args.item)
        .await
        .map_err(rpc_error)
        .with_context(|| format!("could not promote {}", args.item))?;
    if args.json {
        return print_json(&context);
    }
    println!("promoted {} to the plan's project", args.item);
    print!("{}", plan_text(&context, &[]));
    Ok(())
}

async fn rm(args: &RmArgs) -> anyhow::Result<()> {
    let client = connect(&args.at.socket()?).await?;
    client
        .project_context_delete(args.item)
        .await
        .map_err(rpc_error)?;
    println!("removed context item {}", args.item);
    Ok(())
}

async fn refresh(args: &RefreshArgs) -> anyhow::Result<()> {
    let client = connect(&args.at.socket()?).await?;
    let item = client
        .project_context_refresh(args.item)
        .await
        .map_err(rpc_error)?;
    if args.json {
        print_json(&item)?;
    } else {
        println!("{}", one_line(&item));
    }
    Ok(())
}

async fn plan_context(args: &PlanContextArgs) -> anyhow::Result<()> {
    let Some(plan) = args.plan else {
        bail!("pass the plan's id, or `add` or `promote`");
    };
    let mut named: Vec<_> = [&args.exclude, &args.include, &args.clear]
        .into_iter()
        .flatten()
        .collect();
    let total = named.len();
    named.sort_unstable();
    named.dedup();
    if named.len() != total {
        bail!("name each item once among --exclude, --include and --clear");
    }
    let client = connect(&args.at.socket()?).await?;
    for (items, mode) in [
        (&args.exclude, ContextOverrideMode::Exclude),
        (&args.include, ContextOverrideMode::Include),
    ] {
        for item in items {
            client
                .plan_context_set_override(plan, *item, mode)
                .await
                .map_err(rpc_error)
                .with_context(|| format!("could not {mode} {item}"))?;
        }
    }
    for item in &args.clear {
        client
            .plan_context_clear_override(plan, *item)
            .await
            .map_err(rpc_error)
            .with_context(|| format!("could not clear {item}"))?;
    }
    let context = client
        .plan_context_effective(plan)
        .await
        .map_err(rpc_error)?;
    if args.json {
        return print_json(&context);
    }
    let project = client
        .plan_get(plan)
        .await
        .map_err(rpc_error)?
        .and_then(|plan| plan.project_id);
    let library = match project {
        Some(project) if !context.overrides.is_empty() => client
            .project_context_list(project)
            .await
            .map_err(rpc_error)?,
        _ => Vec::new(),
    };
    print!("{}", plan_text(&context, &library));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(subcommand)]
        action: ContextAction,
    }

    const ID: &str = "01a2344c-9c46-7d8e-8b63-3a266532109f";

    fn parse(args: &str) -> Result<ContextAction, clap::Error> {
        Cli::try_parse_from(std::iter::once("context").chain(args.split(' '))).map(|cli| cli.action)
    }

    #[test]
    fn add_takes_exactly_one_source() {
        for good in [
            "--body-file a.md",
            "--repo-file a.md --repo x",
            "--url u",
            "--chat c",
            "--visual ot-visual:ab",
            "--image a.png",
        ] {
            let args = format!("add Apex --kind spec --title T {good}");
            assert!(parse(&args).is_ok(), "{good}");
        }
        for bad in [
            "add Apex --kind spec --title T",
            "add Apex --kind spec --title T --url u --chat c",
            "add Apex --kind spec --title T --url u --repo x",
            "add Apex --kind note --title T --url u",
            "add Apex --kind spec --title T --visual v --image a.png",
            "add Apex --kind spec --title T --visual v --repo x",
            "show nope",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[derive(Debug, Parser)]
    struct PlanCli {
        #[command(subcommand)]
        action: PlanAction,
    }

    fn plan(args: &str) -> Result<PlanContextArgs, clap::Error> {
        PlanCli::try_parse_from(["plan", "context"].into_iter().chain(args.split(' '))).map(|cli| {
            let PlanAction::Context(args) = cli.action;
            args
        })
    }

    #[test]
    fn a_plan_adds_and_promotes_and_still_takes_its_flags() -> anyhow::Result<()> {
        let flags =
            plan(&format!("{ID} --include {ID}")).map_err(|e| anyhow::anyhow!("flags: {e}"))?;
        assert!(flags.command.is_none());
        let add = plan(&format!("add {ID} --title T --visual ot-visual:ab"))
            .map_err(|e| anyhow::anyhow!("add: {e}"))?;
        assert!(matches!(add.command, Some(PlanContextCommand::Add(_))));
        let image = plan(&format!("add {ID} --image a.png"))?;
        assert!(matches!(image.command, Some(PlanContextCommand::Add(_))));
        let promote = plan(&format!("promote {ID} {ID}"))?;
        assert!(matches!(
            promote.command,
            Some(PlanContextCommand::Promote(_))
        ));
        for bad in [
            format!("add {ID}"),
            format!("add {ID} --body-file a --visual v"),
            format!("promote {ID}"),
            format!("add {ID} --include {ID} --image a.png"),
        ] {
            assert!(plan(&bad).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn an_image_is_checked_before_the_daemon_is_asked() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let text = dir.path().join("a.txt");
        std::fs::write(&text, "no")?;
        let err = read_image(&text).err().context("refused")?.to_string();
        assert!(
            err.contains("a.txt") && err.contains("PNG, JPEG or WebP"),
            "{err}"
        );
        let err = read_image(&dir.path().join("none.png"))
            .err()
            .context("refused")?;
        assert!(err.to_string().contains("none.png"));
        let png = dir.path().join("a.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\n....")?;
        assert!(read_image(&png).is_ok());
        Ok(())
    }

    fn line(title: &str, source: serde_json::Value) -> anyhow::Result<String> {
        let item: ContextItemSummary = serde_json::from_value(json!({
            "id": ID, "owner": {"type": "project", "projectId": ID}, "kind": "thread", "title": title, "source": source,
            "feedsPlans": true, "sortOrder": 0, "createdAt": 1, "updatedAt": 1,
        }))?;
        Ok(item_line(&item))
    }

    #[test]
    fn a_line_says_what_state_an_item_is_in() -> anyhow::Result<()> {
        let thread = |bytes: Option<u64>, on: bool, error: Option<&str>| {
            json!({"type": "thread", "chatId": ID, "summaryBytes": bytes, "summarizedAt": null,
                "stale": on, "sourceDeleted": on, "summarizing": on, "summaryError": error})
        };
        assert_eq!(
            line("T", thread(Some(9), true, None))?,
            format!(
                "{ID}  thread  feeds  T  (chat {ID}, 9 bytes, stale, chat deleted, summarizing)"
            )
        );
        assert!(
            line("T", thread(None, false, Some("no CLI")))?
                .ends_with("no summary, failed: no CLI)")
        );
        assert!(
            line(
                "T",
                json!({"type": "repoFile", "repositoryId": null, "path": "a.md"})
            )?
            .ends_with("(file a.md, repository deleted)")
        );
        assert!(
            line(
                "T",
                json!({"type": "authored", "bodyBytes": 2, "hasImage": true})
            )?
            .ends_with("(markdown, 2 bytes, image)")
        );
        Ok(())
    }

    #[test]
    fn text_cannot_drive_the_terminal() {
        assert_eq!(printable("a\u{1b}[2Jb\r\n\tc\u{9b}d"), "a[2Jb\n\tcd");
    }
}
