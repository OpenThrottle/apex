//! The tool surface, one module per area.

mod activity;
mod chat_changes;
mod chats;
mod delegate;
mod delegate_loops;
mod events;
mod issues;
mod machine;
mod messages;
mod notes;
mod output;
mod plans;
mod project_context;
mod project_folders;
mod projects;
mod repositories;
mod runs;
mod scheduling;
mod search;
mod sessions;
mod skill_usage;
mod system;
mod task_outcomes;
mod tasks;
mod terminals;
mod threads;
mod visuals;

pub(crate) use visuals::render_html_to_stdout;

use crate::support::ToolDef;
use crate::toolsets::Toolsets;

/// Every core tool, and those of the opt-in `toolsets` that are on, in no particular order.
pub(crate) fn all(toolsets: Toolsets) -> Vec<ToolDef> {
    [
        if toolsets.scheduling {
            scheduling::tools()
        } else {
            Vec::new()
        },
        activity::tools(),
        chat_changes::tools(),
        chats::tools(),
        delegate::tools(),
        delegate_loops::tools(),
        events::tools(),
        issues::tools(),
        plans::tools(),
        project_context::tools(),
        project_folders::tools(),
        projects::tools(),
        repositories::tools(),
        tasks::tools(),
        threads::tools(),
        runs::tools(),
        sessions::tools(),
        skill_usage::tools(),
        task_outcomes::tools(),
        output::tools(),
        messages::tools(),
        notes::tools(),
        search::tools(),
        system::tools(),
        terminals::tools(),
        visuals::tools(),
    ]
    .into_iter()
    .flatten()
    .collect()
}
