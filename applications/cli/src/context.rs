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
    ContextItem, ContextItemId, ContextKind, ContextOverrideMode, ContextSource, NewContextItem,
    NewContextSource, PlanId, ProjectId, RepositoryId,
};
use ot_client::{Client, ContextItemSummary, ContextSourceSummary, OtApiClient, PlanContext};

use crate::daemon::{Where, connect};
use crate::project::resolve;
use crate::repo::rpc_error;
use crate::thread::chat_id;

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
#[command(group = ArgGroup::new("source").required(true).args(["body_file", "repo_file", "url", "chat"]))]
pub(crate) struct AddArgs {
    #[command(flatten)]
    at: Where,
    /// The project's id or exact name.
    project: String,
    /// What the item is. A thread needs `--chat`; a spec or design takes any other source.
    #[arg(long, value_name = "spec|design|thread")]
    kind: ContextKind,
    /// The item's title.
    #[arg(long)]
    title: String,
    /// Copy the markdown in this file (`-` for stdin) into OT.
    #[arg(long, value_name = "FILE")]
    body_file: Option<PathBuf>,
    /// Refer to a file by its path in the repository; each run reads it from its own worktree.
    #[arg(long, value_name = "PATH")]
    repo_file: Option<String>,
    /// Which of the project's repositories `--repo-file` is in, by id or exact name. Needed only
    /// when the project has several.
    #[arg(long, value_name = "REPOSITORY", conflicts_with_all = ["body_file", "url", "chat"])]
    repo: Option<String>,
    /// Snapshot the text of this web page.
    #[arg(long)]
    url: Option<String>,
    /// Summarize this chat, given by its id or its openthrottle://chat/<id> link.
    #[arg(long)]
    chat: Option<String>,
    /// Leave it out of the project's plans, except those that include it.
    #[arg(long)]
    no_feed: bool,
    /// The item as one JSON object.
    #[arg(long)]
    json: bool,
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
    #[command(flatten)]
    at: Where,
    /// The plan's id.
    plan: PlanId,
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
    block_on(plan_context(&args))
}

/// Where an item's content comes from and what state it is in.
fn source_text(source: &ContextSourceSummary) -> String {
    match source {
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
        ContextSource::RepoFile { .. } => None,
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

async fn add(args: AddArgs) -> anyhow::Result<()> {
    // Local arguments fail before the daemon is asked anything.
    let body = args.body_file.as_deref().map(read_body).transpose()?;
    let chat = args.chat.as_deref().map(chat_id).transpose()?;
    let client = connect(&args.at.socket()?).await?;
    let project = resolve(&client, &args.project).await?;
    let source = match (body, args.repo_file, args.url, chat) {
        (Some(body), ..) => NewContextSource::Authored { body },
        (_, Some(path), ..) => NewContextSource::RepoFile {
            repository_id: repository(&client, project, args.repo.as_deref()).await?,
            path,
        },
        (_, _, Some(url), _) => NewContextSource::Url { url },
        (.., Some(chat_id)) => NewContextSource::Thread { chat_id },
        _ => bail!("pass one of --body-file, --repo-file, --url or --chat"),
    };
    let item = client
        .project_context_create(
            NewContextItem {
                project_id: project,
                kind: args.kind,
                title: args.title,
                source,
                feeds_plans: !args.no_feed,
            },
            None,
        )
        .await
        .map_err(rpc_error)?;
    warn_if_unread(&item);
    if args.json {
        print_json(&item)?;
    } else {
        println!("{}", one_line(&item));
    }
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
                .plan_context_set_override(args.plan, *item, mode)
                .await
                .map_err(rpc_error)
                .with_context(|| format!("could not {mode} {item}"))?;
        }
    }
    for item in &args.clear {
        client
            .plan_context_clear_override(args.plan, *item)
            .await
            .map_err(rpc_error)
            .with_context(|| format!("could not clear {item}"))?;
    }
    let context = client
        .plan_context_effective(args.plan)
        .await
        .map_err(rpc_error)?;
    if args.json {
        return print_json(&context);
    }
    let project = client
        .plan_get(args.plan)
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
        ] {
            let args = format!("add Apex --kind spec --title T {good}");
            assert!(parse(&args).is_ok(), "{good}");
        }
        for bad in [
            "add Apex --kind spec --title T",
            "add Apex --kind spec --title T --url u --chat c",
            "add Apex --kind spec --title T --url u --repo x",
            "add Apex --kind note --title T --url u",
            "add Apex --title T --url u",
            "add Apex --kind spec --url u",
            "show nope",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    fn line(title: &str, source: serde_json::Value) -> anyhow::Result<String> {
        let item: ContextItemSummary = serde_json::from_value(json!({
            "id": ID, "projectId": ID, "kind": "thread", "title": title, "source": source,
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
