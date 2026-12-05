//! What an agent's tool server (`ot-mcp`, connected on [`ot_api::AGENT_PATH`]) may call.
//!
//! The agent's methods are an allowlist: exactly the client calls `applications/mcp` makes. A
//! method nobody classified here is not reachable by an agent, and a test fails until a new
//! method is put in one of the two lists, so adding a method forces the decision.

/// Every method an agent may call: what `ot-mcp` calls. Anything that changes the machine or the
/// daemon's reach (pairing, phone access, wake, worktree cleanup, approving a schedule, MCP
/// servers, settings) is not here.
pub(crate) const AGENT_ALLOWED: &[&str] = &[
    "system.ping",
    "plan.create",
    "plan.createMany",
    "plan.get",
    "plan.tags",
    "plan.list",
    "plan.page",
    "plan.update",
    "task.create",
    "task.createMany",
    "task.get",
    "task.listByPlan",
    "task.update",
    "plan.delete",
    "task.delete",
    "task.reorder",
    "run.register",
    "run.setCheckout",
    "run.heartbeat",
    "run.settle",
    "run.list",
    "session.beginTask",
    "session.end",
    "session.list",
    "output.append",
    "output.list",
    "output.delete",
    "message.post",
    "message.claim",
    "note.create",
    "note.get",
    "note.list",
    "note.update",
    "note.delete",
    "repository.list",
    "fs.listDirectories",
    "repository.addFolder",
    "repository.clone",
    "repository.cloneStatus",
    "repository.create",
    "project.create",
    "project.get",
    "project.list",
    "project.update",
    "checkout.list",
    "checkout.resolve",
    "ledger.recordArtifact",
    "search.query",
    "issues.create",
    "issues.get",
    "activity.byDate",
    "activity.last",
    "chat.count",
    "chat.get",
    "chat.groups",
    "chat.list",
    "chat.turns",
    "chat.delegate",
    "chat.send",
    // Project folders and per-repo changes (OT plan a2a61f62): `ot-mcp` reads a chat's changes and
    // its rewind preview, and adds, lists, rescans and imports project folders. Removing a
    // folder, rewinding, committing, pushing and the worktree commands stay the user's.
    "chat.changes",
    "chat.rewindPreview",
    "project.addFolder",
    "project.listFolders",
    "project.importWorkspace",
    "project.rescanFolders",
    "events.list",
    "scheduling.list",
    "scheduling.get",
    "scheduling.create",
    "scheduling.update",
    "scheduling.delete",
    "scheduling.runNow",
];

/// Every other method: refused to an agent by not being registered for it. Each is listed so a
/// new method cannot join the surface unclassified (a test checks that every method is in one
/// list or the other).
#[cfg(test)]
pub(crate) const AGENT_DENIED: &[&str] = &[
    "actions.create",
    "actions.delete",
    "actions.get",
    "actions.list",
    "actions.reorder",
    "actions.run",
    "actions.update",
    "activity.byRange",
    "agents.list",
    "agents.refresh",
    "chat.addRepositories",
    "chat.app.callTool",
    "chat.app.resolve",
    "chat.archive",
    "chat.cancel",
    "chat.capabilities",
    "chat.children",
    "chat.clear",
    "chat.commit",
    "chat.compact",
    "chat.create",
    "chat.delete",
    "chat.forPlan",
    "chat.fork",
    "chat.groupCreate",
    "chat.groupDelete",
    "chat.groupRename",
    "chat.groupReorder",
    "chat.issueLinks",
    "chat.linkIssue",
    "chat.markRead",
    "chat.markUnread",
    "chat.openPullRequest",
    "chat.permission.respond",
    "chat.pin",
    "chat.push",
    "chat.question.answer",
    "chat.queue.edit",
    "chat.queue.remove",
    "chat.queue.sendNow",
    "chat.removePendingRepository",
    "chat.rename",
    "chat.restart",
    "chat.restore",
    "chat.rewind",
    "chat.session",
    "chat.setGroup",
    "chat.shipAll",
    "chat.subscribe",
    "chat.subscribeList",
    "chat.unarchive",
    "chat.unlinkIssue",
    "chat.unsubscribe",
    "chat.unsubscribeList",
    "checkout.deregister",
    "checkout.register",
    "device.list",
    "device.revoke",
    "entity.subscribeChanges",
    "entity.unsubscribeChanges",
    "files.search",
    "forge.clearCredential",
    "forge.setCredential",
    "id.resolve",
    "issues.clearCredential",
    "issues.comment",
    "issues.jiraProjects",
    "issues.linearTeams",
    "issues.list",
    "issues.setCredential",
    "issues.status",
    "issues.transition",
    "issues.transitions",
    "item.resolve",
    "ledger.harvest",
    "ledger.list",
    "ledger.listForTask",
    "localModels.get",
    "localModels.set",
    "localModels.test",
    "mcp.add",
    "mcp.catalog",
    "mcp.import",
    "mcp.importScan",
    "mcp.list",
    "mcp.oauthClient",
    "mcp.oauthSignOut",
    "mcp.oauthStart",
    "mcp.remove",
    "mcp.resolve",
    "mcp.setEnabled",
    "mcp.setSecret",
    "mcp.update",
    "message.list",
    "pairing.begin",
    "pairing.complete",
    "path.get",
    "path.set",
    "phoneAccess.get",
    "phoneAccess.set",
    "plan.runTarget",
    "project.avatar",
    "project.clearAvatar",
    "project.delete",
    "project.linkRepository",
    "project.removeFolder",
    "project.setAvatar",
    "project.unlinkRepository",
    "repository.archive",
    "repository.cloneCancel",
    "repository.delete",
    "repository.get",
    "repository.publish",
    "repository.register",
    "repository.subscribeClone",
    "repository.unarchive",
    "repository.unsubscribeClone",
    "repository.update",
    "run.get",
    "run.hookEvent",
    "run.mcpServers",
    "run.recordSkills",
    "run.requestCancel",
    "run.skills",
    "run.start",
    "scheduling.approve",
    "scheduling.cancelRun",
    "scheduling.duplicate",
    "scheduling.preview",
    "scheduling.pruneBranches",
    "scheduling.removeCleanWorktrees",
    "scheduling.removeWorktrees",
    "scheduling.runs",
    "scheduling.setEnabled",
    "scheduling.subscribeList",
    "scheduling.unsubscribeList",
    "scheduling.worktreeSizes",
    "scheduling.worktrees",
    "settings.clear",
    "settings.get",
    "settings.resolve",
    "settings.set",
    "settings.worktrees.get",
    "settings.worktrees.reset",
    "settings.worktrees.set",
    "sourceControl.listOwners",
    "sourceControl.listRemoteRepositories",
    "sourceControl.status",
    "system.info",
    "system.shutdown",
    "task.subscribeStatus",
    "task.unsubscribeStatus",
    "terminals.dismiss",
    "terminals.input",
    "terminals.list",
    "terminals.open",
    "terminals.restart",
    "terminals.resize",
    "terminals.stop",
    "terminals.subscribe",
    "terminals.subscribeOutput",
    "terminals.unsubscribe",
    "terminals.unsubscribeOutput",
    "textgen.draftIssue",
    "textgen.get",
    "textgen.set",
    "textgen.test",
    "usage.refresh",
    "usage.summary",
    "wake.get",
    "wake.set",
    "worktree.approveCommand",
    "worktree.commands",
    "worktree.revokeCommand",
    "worktrees.cleanupLog",
    "worktrees.cleanupNow",
    "worktrees.cleanupPreview",
];

/// The methods of `module` an agent may call.
pub(crate) fn agent_methods(
    mut module: jsonrpsee::RpcModule<crate::Service>,
) -> jsonrpsee::Methods {
    let others: Vec<&'static str> = module
        .method_names()
        .filter(|name| !AGENT_ALLOWED.contains(name))
        .collect();
    for name in others {
        module.remove_method(name);
    }
    module.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Caller, Config, Service};

    async fn service() -> anyhow::Result<(tempfile::TempDir, Service)> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        Ok((dir, service))
    }

    #[tokio::test]
    async fn every_method_is_classified_for_agents() -> anyhow::Result<()> {
        let (_dir, service) = service().await?;
        let local = service.methods_for(Caller::Local)?;
        let mut unclassified = Vec::new();
        for name in local.method_names() {
            let allowed = AGENT_ALLOWED.contains(&name);
            let denied = AGENT_DENIED.contains(&name);
            anyhow::ensure!(!(allowed && denied), "{name} is both allowed and denied");
            if !allowed && !denied {
                unclassified.push(name);
            }
        }
        unclassified.sort_unstable();
        anyhow::ensure!(
            unclassified.is_empty(),
            "classify these methods in AGENT_ALLOWED or AGENT_DENIED: {unclassified:?}"
        );
        // And neither list names a method that no longer exists.
        let names: Vec<&str> = local.method_names().collect();
        for name in AGENT_ALLOWED.iter().chain(AGENT_DENIED) {
            anyhow::ensure!(names.contains(name), "{name} is not a method");
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_agent_gets_exactly_the_allowlist() -> anyhow::Result<()> {
        let (_dir, service) = service().await?;
        let agent = service.methods_for(Caller::Agent)?;
        let mut got: Vec<&str> = agent.method_names().collect();
        let mut want: Vec<&str> = AGENT_ALLOWED.to_vec();
        got.sort_unstable();
        want.sort_unstable();
        anyhow::ensure!(got == want, "agent methods differ from the allowlist");
        for denied in [
            "pairing.begin",
            "phoneAccess.set",
            "wake.set",
            "scheduling.approve",
            "scheduling.removeWorktrees",
            "scheduling.pruneBranches",
            "chat.rewind",
            "project.removeFolder",
            "worktree.approveCommand",
            "worktree.revokeCommand",
            "worktree.commands",
        ] {
            anyhow::ensure!(!got.contains(&denied), "{denied} reachable by an agent");
        }
        Ok(())
    }
}
