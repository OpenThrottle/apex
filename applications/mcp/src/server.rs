//! The MCP `ServerHandler`: lists the tools and dispatches `tools/call` to them.

use std::collections::BTreeMap;
use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ListToolsResult, PaginatedRequestParams,
    ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};

use crate::state::Shared;
use crate::support::ToolDef;
use crate::tools;
use crate::toolsets::Toolsets;

/// The tool server: a registry of tools and the state they share.
#[derive(Debug, Clone)]
pub(crate) struct Server {
    shared: Arc<Shared>,
    tools: Arc<BTreeMap<&'static str, ToolDef>>,
    instructions: Arc<str>,
}

impl Server {
    pub(crate) fn new(shared: Arc<Shared>, toolsets: Toolsets) -> Self {
        let tools = tools::all(toolsets)
            .into_iter()
            .map(|def| (def.name, def))
            .collect();
        let mut instructions = INSTRUCTIONS.to_owned();
        if toolsets.scheduling {
            instructions.push('\n');
            instructions.push_str(SCHEDULING_INSTRUCTIONS);
        }
        Self {
            shared,
            tools: Arc::new(tools),
            instructions: instructions.into(),
        }
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions(self.instructions.to_string())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(
            self.tools.values().map(ToolDef::to_tool).collect(),
        ))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let Some(def) = self.tools.get(request.name.as_ref()) else {
            return Err(ErrorData::invalid_params(
                format!("unknown tool: {}", request.name),
                None,
            ));
        };
        let result = def
            .call(
                Arc::clone(&self.shared),
                request.arguments.unwrap_or_default(),
            )
            .await;
        Ok(result.into())
    }
}

const INSTRUCTIONS: &str = "\
OpenThrottle (OT) is the single source of truth for plans and tasks. These tools talk to the local \
OpenThrottle daemon (otd).

Hard rules:
- OT only. Never create or update a plan/task as a Markdown file under docs/ or anywhere else. If \
these tools are unavailable, fail loudly and report the error; do NOT fall back to writing plans \
as files.
- create_plan / create_plans / create_task / create_tasks record plans and tasks. create_tasks (one \
plan, many tasks) and create_plans (many plans) commit as a whole or not at all; prefer them over \
looping single creates. Prefer reorder_plan_tasks to re-sequence; do not delete-and-recreate to \
reorder.
- update_task takes the task id (UUID), not the title. Move a task through its lifecycle by \
updating status (e.g. IN_PROGRESS -> COMPLETED), not by recreating.
- Work ledger: settle_plan_run(COMPLETED, headSha, prNumber) records it. Manual fallback: \
attach_session_subject then record_artifact ('git_commit', {repo, sha}), one per merged commit, \
never per work commit (those carry Plan-Id: / Task-Id: footers).
- Author/assignee fields expect the GitHub username, not a display name.
- Use append_plan_output / get_plan_output for progress narration on a running plan; \
delete_plan_output removes a single chunk (chunkId) or clears a plan's output (optionally scoped \
to taskId).
- Use semantic_search to read the knowledge base before searching ad hoc.";

/// Added when the `scheduling` toolset is on.
const SCHEDULING_INSTRUCTIONS: &str = "\
- Scheduling: create_scheduled_job needs an idempotencyKey (reuse it when retrying). What you \
create stays disabled and \"pending\" until the user approves it in the OpenThrottle app; you \
cannot approve, enable or run it before. You may change, delete or run now only schedules you \
created (createdVia \"mcp\"), and a change needs approval again.";
