//! The tool surface, one module per area.

mod activity;
mod automations;
mod chat_changes;
mod chats;
mod delegate;
mod delegate_loops;
mod events;
mod feedback;
mod issues;
mod load;
mod machine;
mod messages;
mod notes;
mod output;
mod plans;
mod project_context;
mod project_folders;
mod projects;
mod pull_requests;
mod repositories;
mod runs;
mod search;
mod secrets;
mod sessions;
mod skill_usage;
mod system;
mod task_outcomes;
mod tasks;
mod terminals;
mod themes;
mod threads;
mod visuals;

pub(crate) use feedback::{NAME as FEEDBACK_TOOL, listed as feedback_listed};
pub(crate) use visuals::render_html_to_stdout;

use crate::support::ToolDef;
use crate::toolsets::{Toolset, Toolsets};

/// One module's tools.
type Module = fn() -> Vec<ToolDef>;

/// Each module's tools and the optional toolset they belong to; `None` is the core, always on.
const MODULES: &[(Option<Toolset>, Module)] = &[
    // Core: what a worker on a plan calls.
    (None, plans::tools),
    (None, tasks::tools),
    (None, output::tools),
    (None, messages::tools),
    (None, runs::tools),
    (None, sessions::tools),
    (None, project_context::tools),
    (None, search::tools),
    (None, system::tools),
    (None, load::tools),
    (None, secrets::tools),
    (None, feedback::tools),
    (None, visuals::tools),
    (Some(Toolset::Issues), issues::tools),
    (Some(Toolset::Projects), projects::tools),
    (Some(Toolset::Projects), project_folders::tools),
    (Some(Toolset::Projects), repositories::tools),
    (Some(Toolset::Chats), chats::tools),
    (Some(Toolset::Chats), chat_changes::tools),
    (Some(Toolset::Chats), threads::tools),
    (Some(Toolset::Delegation), delegate::tools),
    (Some(Toolset::Delegation), delegate_loops::tools),
    (Some(Toolset::Automations), automations::tools),
    (Some(Toolset::Notes), notes::tools),
    (Some(Toolset::Terminals), terminals::tools),
    (Some(Toolset::Activity), activity::tools),
    (Some(Toolset::Activity), events::tools),
    (Some(Toolset::Activity), task_outcomes::tools),
    (Some(Toolset::Activity), skill_usage::tools),
    (Some(Toolset::PullRequests), pull_requests::tools),
    (Some(Toolset::Themes), themes::tools),
];

/// Every core tool, and those of the optional `toolsets` that are on, in no particular order.
pub(crate) fn all(toolsets: Toolsets) -> Vec<ToolDef> {
    MODULES
        .iter()
        .filter(|(set, _)| set.is_none_or(|set| toolsets.has(set)))
        .flat_map(|(_, tools)| tools())
        .collect()
}

/// What a tool renamed by plan 73054dd5 is called now, for an agent whose prompt still names it.
pub(crate) fn renamed(former: &str) -> Option<&'static str> {
    Some(match former {
        "create_scheduled_job" => "create_automation",
        "list_scheduled_jobs" => "list_automations",
        "update_scheduled_job" => "update_automation",
        "delete_scheduled_job" => "delete_automation",
        "run_scheduled_job_now" => "run_automation_now",
        _ => return None,
    })
}
