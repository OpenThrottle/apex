//! `ot project folders list|add|remove|rescan|import` (OT plan a2a61f62): a project's folders from a
//! shell or script. `ot project context` is in `context.rs`.
//!
//! Thin clients over `project.*Folder(s)`, `project.rescanFolders` and `project.importWorkspace`.
//! A relative path is made absolute against the current folder before it is sent. A project is
//! named by its id or by its exact name.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use clap::{Args as ClapArgs, Subcommand};
use ot_client::OtApiClient;
use ot_client::domain::{
    DiscoveryReport, ProjectFolder, ProjectFolderId, ProjectId, RefusedFolder, WorkspaceImport,
};
use serde_json::json;

use crate::context::{self, ContextAction};
use crate::daemon::{Where, connect};

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// A project's folders: a folder that is a git repository is added as itself, any other is
    /// scanned for the repositories inside it.
    Folders {
        #[command(subcommand)]
        action: FolderAction,
    },
    /// A project's context items (OT plan 3ec070a7): the specs, designs and threads fed into the
    /// prompts of its plans.
    Context {
        #[command(subcommand)]
        action: ContextAction,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum FolderAction {
    /// List a project's folders, oldest first.
    List(ListArgs),
    /// Add a folder to a project. A relative path is resolved against the current folder.
    Add(AddArgs),
    /// Remove a folder from a project and unlink the repositories only it held. The folder on
    /// disk is untouched.
    Remove(RemoveArgs),
    /// Scan the project's folders again for new repositories, and check that known checkouts are
    /// still on disk.
    Rescan(RescanArgs),
    /// Import a `.code-workspace` file: each of its folders that is a git repository is added.
    /// Entries that cannot be added are listed with the reason on stderr (and under `refused` with
    /// `--json`); that does not make the command fail.
    Import(ImportArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ListArgs {
    #[command(flatten)]
    at: Where,
    /// The project's id or exact name.
    project: String,
    /// The folders as a JSON array.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct AddArgs {
    #[command(flatten)]
    at: Where,
    /// The project's id or exact name.
    project: String,
    /// The folder to add.
    path: PathBuf,
    /// The folder as one JSON object.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct RemoveArgs {
    #[command(flatten)]
    at: Where,
    /// The project's id or exact name.
    project: String,
    /// The folder's id, as `ot project folders list` shows it.
    folder: ProjectFolderId,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct RescanArgs {
    #[command(flatten)]
    at: Where,
    /// The project's id or exact name.
    project: String,
    /// The reports as a JSON array.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ImportArgs {
    #[command(flatten)]
    at: Where,
    /// The project's id or exact name.
    project: String,
    /// The `.code-workspace` file. A relative path is resolved against the current folder.
    file: PathBuf,
    /// The result as one JSON object with `added` and `refused`.
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    match action {
        Action::Folders { action } => folders(action),
        Action::Context { action } => context::run(action),
    }
}

fn folders(action: FolderAction) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        match action {
            FolderAction::List(args) => list(&args).await,
            FolderAction::Add(args) => add(&args).await,
            FolderAction::Remove(args) => remove(&args).await,
            FolderAction::Rescan(args) => rescan(&args).await,
            FolderAction::Import(args) => import(&args).await,
        }
    })
}

/// `path` as an absolute string, a relative one resolved against `cwd`.
fn absolute_from(cwd: &Path, path: &Path) -> anyhow::Result<String> {
    let absolute = std::path::absolute(cwd.join(path))
        .with_context(|| format!("making {} absolute", path.display()))?;
    Ok(absolute.to_string_lossy().into_owned())
}

/// `path` as an absolute string, resolved against the current folder.
fn absolute(path: &Path) -> anyhow::Result<String> {
    absolute_from(
        &std::env::current_dir().context("reading the current directory")?,
        path,
    )
}

/// The project named by `arg`: an id, else the one project with exactly that name (ignoring case).
pub(crate) async fn resolve(client: &ot_client::Client, arg: &str) -> anyhow::Result<ProjectId> {
    let arg = arg.trim();
    if let Ok(id) = arg.parse::<ProjectId>() {
        return Ok(id);
    }
    let projects = client.project_list(Some(true)).await?;
    let named: Vec<_> = projects
        .iter()
        .filter(|summary| summary.project.name.eq_ignore_ascii_case(arg))
        .collect();
    match named.as_slice() {
        [one] => Ok(one.project.id),
        [] => bail!("no project is called {arg:?}; pass its id"),
        many => bail!(
            "{} projects are called {arg:?}; pass the id of one: {}",
            many.len(),
            many.iter()
                .map(|summary| summary.project.id.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn folder_line(folder: &ProjectFolder) -> String {
    format!("{}  {:<8}  {}", folder.id, folder.kind, folder.path)
}

/// One report as lines: what changed, then each warning.
fn report_lines(report: &DiscoveryReport) -> Vec<String> {
    let mut out = vec![format!(
        "{}: {} registered, {} linked, {} missing, {} recovered",
        report.path, report.registered, report.linked, report.missing, report.recovered
    )];
    for (count, what) in [
        (
            report.skipped_over_cap,
            "over the repository cap, not linked",
        ),
        (report.unexamined, "not examined (too many folders)"),
        (report.pending, "look like a clone in progress"),
    ] {
        if count > 0 {
            out.push(format!("  {count} {what}"));
        }
    }
    out.extend(
        report
            .warnings
            .iter()
            .map(|warning| format!("  warning: {warning}")),
    );
    out
}

/// One refused entry as a line: `path: reason (detail)`.
fn refused_line(refused: &RefusedFolder) -> String {
    let reason = match serde_json::to_value(refused.reason) {
        Ok(serde_json::Value::String(reason)) => reason,
        _ => "failed".to_owned(),
    };
    match &refused.detail {
        Some(detail) => format!("{}: {reason} ({detail})", refused.path),
        None => format!("{}: {reason}", refused.path),
    }
}

/// An import as (stdout, stderr) text: the folders now in the project, and the refused entries.
fn render_import(import: &WorkspaceImport) -> (String, String) {
    let mut out = format!("{} folder(s) in the project\n", import.added.len());
    for folder in &import.added {
        out.push_str(&folder_line(folder));
        out.push('\n');
    }
    let mut err = String::new();
    if !import.refused.is_empty() {
        err.push_str(&format!("{} entry(ies) refused:\n", import.refused.len()));
        for refused in &import.refused {
            err.push_str(&format!("  {}\n", refused_line(refused)));
        }
    }
    (out, err)
}

async fn list(args: &ListArgs) -> anyhow::Result<()> {
    let client = connect(&args.at.socket()?).await?;
    let project = resolve(&client, &args.project).await?;
    let folders = client.project_list_folders(project).await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&folders)?);
    } else if folders.is_empty() {
        println!("No folders.");
    } else {
        for folder in &folders {
            println!("{}", folder_line(folder));
        }
    }
    Ok(())
}

async fn add(args: &AddArgs) -> anyhow::Result<()> {
    let path = absolute(&args.path)?;
    let client = connect(&args.at.socket()?).await?;
    let project = resolve(&client, &args.project).await?;
    let folder = client.project_add_folder(project, path).await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&folder)?);
    } else {
        println!("{}", folder_line(&folder));
    }
    Ok(())
}

async fn remove(args: &RemoveArgs) -> anyhow::Result<()> {
    let client = connect(&args.at.socket()?).await?;
    let project = resolve(&client, &args.project).await?;
    client.project_remove_folder(project, args.folder).await?;
    println!("removed folder {}", args.folder);
    Ok(())
}

async fn rescan(args: &RescanArgs) -> anyhow::Result<()> {
    let client = connect(&args.at.socket()?).await?;
    let project = resolve(&client, &args.project).await?;
    let reports = client.project_rescan_folders(project).await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&reports)?);
    } else if reports.is_empty() {
        println!("No folders.");
    } else {
        for line in reports.iter().flat_map(report_lines) {
            println!("{line}");
        }
    }
    Ok(())
}

async fn import(args: &ImportArgs) -> anyhow::Result<()> {
    let path = absolute(&args.file)?;
    let client = connect(&args.at.socket()?).await?;
    let project = resolve(&client, &args.project).await?;
    let import = client.project_import_workspace(project, path).await?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "added": import.added,
                "refused": import.refused,
            }))?
        );
    } else {
        let (out, err) = render_import(&import);
        print!("{out}");
        eprint!("{err}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use ot_client::domain::RefusedFolderReason;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(subcommand)]
        action: Action,
    }

    const PROJECT: &str = "01a2344c-9c46-7d8e-8b63-3a266532109f";

    fn parse(args: &[&str]) -> Result<FolderAction, clap::Error> {
        let mut argv = vec!["ot", "folders"];
        argv.extend_from_slice(args);
        Cli::try_parse_from(argv).map(|cli| {
            let Action::Folders { action } = cli.action else {
                panic!("not a folders command");
            };
            action
        })
    }

    #[test]
    fn the_subcommands_parse() -> anyhow::Result<()> {
        assert!(matches!(
            parse(&["list", "Apex"])?,
            FolderAction::List(args) if args.project == "Apex"
        ));
        assert!(matches!(
            parse(&["add", "Apex", "../repo"])?,
            FolderAction::Add(args) if args.path == Path::new("../repo")
        ));
        assert!(matches!(
            parse(&["import", PROJECT, "a.code-workspace", "--json"])?,
            FolderAction::Import(args) if args.json
        ));
        assert!(matches!(
            parse(&["rescan", "Apex"])?,
            FolderAction::Rescan(_)
        ));
        assert!(parse(&["remove", "Apex", "not-an-id"]).is_err());
        assert!(parse(&["remove", "Apex", PROJECT])?.is_remove());
        assert!(parse(&["add", "Apex"]).is_err());
        Ok(())
    }

    impl FolderAction {
        fn is_remove(&self) -> bool {
            matches!(self, Self::Remove(_))
        }
    }

    #[test]
    fn a_relative_path_resolves_against_the_current_folder() -> anyhow::Result<()> {
        let root = if cfg!(windows) { "C:" } else { "" };
        let (cwd, abs) = (format!("{root}/work/here"), format!("{root}/abs/repo"));
        for (path, full) in [
            ("repo", format!("{cwd}/repo")),
            ("./repo", format!("{cwd}/repo")),
            (abs.as_str(), abs.clone()),
        ] {
            let found = absolute_from(Path::new(&cwd), Path::new(path))?;
            assert_eq!(Path::new(&found), Path::new(&full));
        }
        Ok(())
    }

    fn folder(path: &str) -> anyhow::Result<ProjectFolder> {
        Ok(serde_json::from_value(json!({
            "id": "01a2344c-9c46-7d8e-8b63-3a266532109f",
            "projectId": PROJECT,
            "path": path,
            "kind": "external",
            "createdAt": 1,
        }))?)
    }

    #[test]
    fn an_import_prints_refusals_apart_from_the_added_folders() -> anyhow::Result<()> {
        let import = WorkspaceImport {
            added: vec![folder("/work/api")?],
            refused: vec![
                RefusedFolder {
                    path: "/work/docs".to_owned(),
                    reason: RefusedFolderReason::NotAFolder,
                    detail: None,
                },
                RefusedFolder {
                    path: "vscode-remote://x".to_owned(),
                    reason: RefusedFolderReason::Unsupported,
                    detail: Some("not a local folder".to_owned()),
                },
            ],
        };
        let (out, err) = render_import(&import);
        assert!(out.contains("1 folder(s) in the project"), "{out}");
        assert!(
            out.contains("/work/api") && out.contains("external"),
            "{out}"
        );
        assert!(!out.contains("/work/docs"), "{out}");
        assert!(err.contains("2 entry(ies) refused"), "{err}");
        assert!(err.contains("/work/docs: notAFolder"), "{err}");
        assert!(
            err.contains("vscode-remote://x: unsupported (not a local folder)"),
            "{err}"
        );
        let (_, none) = render_import(&WorkspaceImport::default());
        assert!(none.is_empty());
        Ok(())
    }

    #[test]
    fn a_covered_entry_is_refused_with_its_reason() {
        let import = WorkspaceImport {
            added: Vec::new(),
            refused: vec![RefusedFolder {
                path: "/ws/api".to_owned(),
                reason: RefusedFolderReason::CoveredByRoot,
                detail: None,
            }],
        };
        let (_, err) = render_import(&import);
        assert!(err.contains("/ws/api: coveredByRoot"), "{err}");
    }

    #[test]
    fn a_rescan_prints_each_warning_under_its_folder() {
        let reports = [
            DiscoveryReport {
                path: "/one".to_owned(),
                warnings: vec!["/one/x: refused".to_owned()],
                ..DiscoveryReport::default()
            },
            DiscoveryReport {
                path: "/two".to_owned(),
                ..DiscoveryReport::default()
            },
        ];
        let lines: Vec<String> = reports.iter().flat_map(report_lines).collect();
        assert!(lines[0].starts_with("/one:"), "{lines:?}");
        assert_eq!(lines[1], "  warning: /one/x: refused");
        assert!(lines[2].starts_with("/two:"), "{lines:?}");
    }

    #[test]
    fn a_report_names_what_changed_and_each_warning() {
        let report = DiscoveryReport {
            path: "/work".to_owned(),
            registered: 2,
            linked: 2,
            skipped_over_cap: 1,
            warnings: vec!["a: timed out".to_owned()],
            ..DiscoveryReport::default()
        };
        let lines = report_lines(&report);
        assert_eq!(
            lines[0],
            "/work: 2 registered, 2 linked, 0 missing, 0 recovered"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("1 over the repository cap"))
        );
        assert!(lines.iter().any(|l| l == "  warning: a: timed out"));
    }
}
