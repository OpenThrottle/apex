//! The tool surface, one module per area.

mod activity;
mod chats;
mod delegate;
mod events;
mod issues;
mod machine;
mod messages;
mod notes;
mod output;
mod plans;
mod projects;
mod repositories;
mod runs;
mod scheduling;
mod search;
mod sessions;
mod system;
mod tasks;
mod threads;
mod visuals;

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
        chats::tools(),
        delegate::tools(),
        events::tools(),
        issues::tools(),
        plans::tools(),
        projects::tools(),
        repositories::tools(),
        tasks::tools(),
        threads::tools(),
        runs::tools(),
        sessions::tools(),
        output::tools(),
        messages::tools(),
        notes::tools(),
        search::tools(),
        system::tools(),
        visuals::tools(),
    ]
    .into_iter()
    .flatten()
    .collect()
}
