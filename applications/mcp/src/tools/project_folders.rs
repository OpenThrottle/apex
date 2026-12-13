//! Project folder tools (OT plan a2a61f62): add_project_folder, list_project_folders,
//! import_project_workspace and rescan_project_folders. Removing a folder is the user's to do.

use std::fmt::Write as _;
use std::sync::Arc;

use ot_client::OtApiClient;
use ot_client::domain::{DiscoveryReport, ProjectFolder, ProjectId, RefusedFolder};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolResult, id, to_json, tool};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<PathArgs, _, _>(
            "add_project_folder",
            "Add a folder on the machine otd runs on to a project. path must be absolute. A \
             folder that is itself a git repository is added as `external` (its repository is \
             registered and linked to the project); any other folder is a `root`, scanned for the \
             git repositories up to three levels down. Adding a path again returns the existing folder. \
             Fails at the project's cap of 128 folders or 128 repositories. Returns the folder \
             (id, projectId, path, kind, createdAt). Removing a folder is done in the app.",
            add_project_folder,
        ),
        tool::<ProjectArgs, _, _>(
            "list_project_folders",
            "List a project's folders, oldest first: id, projectId, path, kind (`root` is scanned \
             for repositories, `external` is one repository) and createdAt.",
            list_project_folders,
        ),
        tool::<PathArgs, _, _>(
            "import_project_workspace",
            "Import a VS Code .code-workspace file (path, absolute) into a project: each of its \
             folders is added as add_project_folder would (a git repository as external, any \
             other folder as a root). Returns added (the project's folders from the file, \
             including ones already in it) and refused (entries that are missing, not a folder, \
             already covered by a root folder, over a cap or not local, each with \
             path, reason and detail); a refusal does not fail the call. Fails when the file is \
             missing, too large or not a workspace file.",
            import_project_workspace,
        ),
        tool::<ProjectArgs, _, _>(
            "rescan_project_folders",
            "Scan a project's root folders again for new git repositories up to three levels down (and \
             their submodules), register and link what is new, and mark checkouts whose folder is \
             gone as missing or back. Nothing is ever deregistered. Returns one report per folder: \
             registered, linked, skippedOverCap, missing, recovered, unexamined, pending and \
             warnings.",
            rescan_project_folders,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProjectArgs {
    /// The project's id (a UUID).
    project_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PathArgs {
    /// The project's id (a UUID).
    project_id: String,
    /// An absolute path on the machine otd runs on.
    path: String,
}

fn project(value: &str) -> Result<ProjectId, crate::support::ToolError> {
    id("projectId", value)
}

fn folder_line(folder: &ProjectFolder) -> String {
    format!("{} ({}) {}", folder.path, folder.kind, folder.id)
}

fn refused_line(refused: &RefusedFolder) -> String {
    let reason = serde_json::to_value(refused.reason)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "failed".to_owned());
    match &refused.detail {
        Some(detail) => format!("{}: {reason} ({detail})", refused.path),
        None => format!("{}: {reason}", refused.path),
    }
}

fn report_line(report: &DiscoveryReport) -> String {
    let mut line = format!(
        "{}: {} registered, {} linked, {} missing, {} recovered",
        report.path, report.registered, report.linked, report.missing, report.recovered
    );
    if report.skipped_over_cap > 0 {
        let _ = write!(
            line,
            ", {} over the repository cap",
            report.skipped_over_cap
        );
    }
    for warning in &report.warnings {
        let _ = write!(line, "\n    warning: {warning}");
    }
    line
}

async fn add_project_folder(shared: Arc<Shared>, args: PathArgs) -> ToolResult {
    let project = project(&args.project_id)?;
    let folder = shared
        .client()
        .await?
        .project_add_folder(project, args.path)
        .await?;
    Ok(Outcome::new(
        format!("Project folder: {}", folder_line(&folder)),
        json!({ "folder": to_json(&folder)? }),
    ))
}

async fn list_project_folders(shared: Arc<Shared>, args: ProjectArgs) -> ToolResult {
    let project = project(&args.project_id)?;
    let folders = shared.client().await?.project_list_folders(project).await?;
    let text = if folders.is_empty() {
        "No folders.".to_owned()
    } else {
        format!(
            "{} folder(s):\n{}",
            folders.len(),
            folders
                .iter()
                .map(|folder| format!("- {}", folder_line(folder)))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    Ok(Outcome::new(text, json!({ "folders": to_json(&folders)? })))
}

async fn import_project_workspace(shared: Arc<Shared>, args: PathArgs) -> ToolResult {
    let project = project(&args.project_id)?;
    let import = shared
        .client()
        .await?
        .project_import_workspace(project, args.path)
        .await?;
    let mut text = format!("{} folder(s) in the project", import.added.len());
    for folder in &import.added {
        let _ = write!(text, "\n- {}", folder_line(folder));
    }
    if !import.refused.is_empty() {
        let _ = write!(text, "\n{} entry(ies) refused:", import.refused.len());
        for refused in &import.refused {
            let _ = write!(text, "\n- {}", refused_line(refused));
        }
    }
    Ok(Outcome::new(
        text,
        json!({ "added": to_json(&import.added)?, "refused": to_json(&import.refused)? }),
    ))
}

async fn rescan_project_folders(shared: Arc<Shared>, args: ProjectArgs) -> ToolResult {
    let project = project(&args.project_id)?;
    let reports = shared
        .client()
        .await?
        .project_rescan_folders(project)
        .await?;
    let text = if reports.is_empty() {
        "No folders.".to_owned()
    } else {
        reports
            .iter()
            .map(report_line)
            .collect::<Vec<_>>()
            .join("\n")
    };
    Ok(Outcome::new(text, json!({ "reports": to_json(&reports)? })))
}
