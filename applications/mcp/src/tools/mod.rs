//! The tool surface, one module per area.

mod activity;
mod chats;
mod messages;
mod notes;
mod output;
mod plans;
mod projects;
mod repositories;
mod runs;
mod search;
mod sessions;
mod system;
mod tasks;
mod visuals;

use crate::support::ToolDef;

/// Every tool, in no particular order.
pub(crate) fn all() -> Vec<ToolDef> {
    [
        activity::tools(),
        chats::tools(),
        plans::tools(),
        projects::tools(),
        repositories::tools(),
        tasks::tools(),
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
