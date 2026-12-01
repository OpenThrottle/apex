//! Repository tools: list_repositories.

use std::collections::HashMap;
use std::sync::Arc;

use ot_client::OtApiClient;
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolResult, pretty, to_json, tool};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![tool::<List, _, _>(
        "list_repositories",
        "List registered repositories by name. Archived ones are hidden unless includeArchived is \
         true. Each has id, name, remoteUrl, defaultBranch, archivedAt (null when active) and \
         checkouts (the folders it is checked out in: id, path, branch, kind, displayName, busy). \
         Use a repository id as runConfigJson.workspace.repositoryId or to see which repositories \
         a project links.",
        list_repositories,
    )]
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
