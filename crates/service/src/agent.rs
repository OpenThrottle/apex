//! What an agent's tool server (`ot-mcp`, connected on [`ot_api::AGENT_PATH`]) may call, by tier
//! (OT plan 01a23a7f).
//!
//! The agent's methods are an allowlist: the client calls `applications/mcp` makes, split into
//! three tiers that each include the one before (read only, launch, full). A method nobody
//! classified here is not reachable by an agent, and a test fails until a new method is put in a
//! tier list or [`AGENT_DENIED`], so adding a method forces the decision.

use ot_api::domain::AgentTier;

/// What a read-only agent may call: reads, and nothing that changes anything. Every tier gets
/// these.
pub(crate) const AGENT_READ: &[&str] = &[
    "system.ping",
    "agentClient.current",
    "agentClient.issuer",
    "plan.get",
    "plan.tags",
    "plan.page",
    "plan.issueLinks",
    "task.get",
    "task.listByPlan",
    "task.listByCategory",
    "task.next",
    // A task's commits and the comments on them are read only; writing one is the user's.
    "task.changes",
    "taskReview.get",
    "run.list",
    "session.list",
    "output.list",
    "note.get",
    "note.list",
    "repository.list",
    "repository.activity",
    "repository.skills",
    "repository.readSkill",
    "repository.cloneStatus",
    "fs.listDirectories",
    "project.get",
    "project.list",
    "project.listFolders",
    // Project context (plan 3ec070a7).
    "plan.context.effective",
    "project.context.get",
    "project.context.list",
    "checkout.list",
    "checkout.resolve",
    "search.query",
    "issues.get",
    "issues.assignableUsers",
    "issues.labels",
    "issues.priorities",
    "issues.counts",
    "issues.linkedWork",
    "issues.transitions",
    "activity.byDate",
    "activity.last",
    // Skill usage (plan 01a25698): counts per skill (calls and sessions), names only.
    "usage.skills",
    // Finished loop tasks' cost, turns and gate outcome (plan 01a28f12), aggregated only.
    "usage.taskOutcomes",
    "chat.count",
    "chat.counts",
    "chat.get",
    "chat.groups",
    "chat.list",
    "chat.steer",
    "chat.turns",
    // A chat's changes and its rewind preview (OT plan a2a61f62) only read.
    "chat.changes",
    "chat.commitChanges",
    "chat.commits",
    "chat.rewindPreview",
    // A repository's loop commands setting and what its committed file offers are read only;
    // setting, approving and withdrawing stay the user's (`loopCommands.set` and the rest).
    "loopCommands.get",
    "loopCommands.resolve",
    "events.list",
    // A terminal's text is read like a chat transcript is: `terminals.list` finds the id,
    // `terminals.readScreen` reads it. Every other `terminals.*` method (input, open, restart,
    // stop, resize, search, the live subscriptions) stays the user's.
    "terminals.list",
    "terminals.readScreen",
    "scheduling.list",
    "scheduling.get",
    // Loops and chains (OT plan 01a25266): an agent reads what it and others delegated.
    "loop.get",
    "loop.active",
    "loop.overview",
    "loop.listByPlan",
    "loop.children",
    "chain.get",
    "chain.list",
    // `ot-mcp --browser` reaches the browser through these: a port and the sites it may open, and
    // whether a run's grant is still live (plan 01a2631d). The other browser methods (status, open,
    // clearProfile) stay the user's.
    "browser.ensure",
    "browser.checkGrant",
    // ...and report the tabs it opens under the chat or run its grant names (plan 01a27bad). Only
    // a holder of a live grant gets past either.
    "browser.agentTabs.attach",
    "browser.agentTabs.detach",
    "browser.agentTabs.report",
    // `show_visual` keeps the HTML it inlined local images into (plan 01a2344c), at any tier like
    // the tool itself: it only adds a row the chat draws from, never changes one.
    "visual.record",
    // The visual a chat's tool call showed, to attach it by reference (plan 01a27cfe): a read.
    "visual.forToolCall",
];

/// What the launch tier adds to [`AGENT_READ`]: create and update plans, tasks, notes and
/// projects, record runs and sessions, and start or message chats.
pub(crate) const AGENT_LAUNCH: &[&str] = &[
    "plan.create",
    "plan.createMany",
    "plan.update",
    "plan.linkIssue",
    "plan.unlinkIssue",
    "task.create",
    "task.createMany",
    "task.update",
    "task.reorder",
    "run.register",
    "run.setCheckout",
    "run.heartbeat",
    "run.settle",
    "session.beginTask",
    "session.end",
    "output.append",
    "message.post",
    "message.claim",
    "note.create",
    "note.update",
    "repository.addFolder",
    "repository.clone",
    "repository.create",
    "project.create",
    "project.update",
    // Adding a spec, design or thread to a project's context (plan 3ec070a7).
    "project.context.create",
    "project.context.createWithImage",
    // Project folders (OT plan a2a61f62): adding, importing and rescanning. Removing a folder,
    // committing, pushing and the worktree commands stay the user's.
    "project.addFolder",
    "project.importWorkspace",
    "project.rescanFolders",
    "ledger.recordArtifact",
    "issues.create",
    "issues.setAssignees",
    "issues.setLabels",
    "issues.update",
    // Closing, reopening and commenting (OT plan 01a25785), so a filed plan can close its issue.
    "issues.comment",
    "issues.transition",
    "chat.delegate",
    "chat.send",
    // A running loop's agent delegates child loops and chains (OT plan 01a25266, decisions
    // 8-11), from its own loop only; stopping, deleting and the rest stay the user's.
    "loop.delegate",
    "chain.delegate",
];

/// What the full tier adds to [`AGENT_LAUNCH`]: deletes and schedules. Anything that changes the
/// machine or the daemon's reach (pairing, phone access, wake, worktree cleanup, approving a
/// schedule, MCP servers, settings, agent clients) is in no tier.
pub(crate) const AGENT_FULL: &[&str] = &[
    "plan.delete",
    "task.delete",
    "output.delete",
    "note.delete",
    "scheduling.create",
    "scheduling.update",
    "scheduling.delete",
    "scheduling.runNow",
    // Rewinding a chat discards the work since a turn (OT plan a2a61f62); `ot-mcp` asks for the
    // token of a fresh preview first.
    "chat.rewind",
];

/// Whether an agent of `tier` may call `method`.
pub(crate) fn allows(tier: AgentTier, method: &str) -> bool {
    let lists: &[&[&str]] = match tier {
        AgentTier::ReadOnly => &[AGENT_READ],
        AgentTier::Launch => &[AGENT_READ, AGENT_LAUNCH],
        AgentTier::Full => &[AGENT_READ, AGENT_LAUNCH, AGENT_FULL],
    };
    lists.iter().any(|list| list.contains(&method))
}

/// Every other method: refused to an agent by not being registered for it. Each is listed so a
/// new method cannot join the surface unclassified (a test checks that every method is in one
/// list or the other).
#[cfg(test)]
pub(crate) const AGENT_DENIED: &[&str] = &[
    // Importing past agent sessions reads the user's agent folders: the user's to start.
    "sessionImport.cancel",
    "sessionImport.dismissCard",
    "sessionImport.progress",
    "sessionImport.scan",
    "sessionImport.start",
    // Which models the agents offer is the user's to set; agents read the merged list in
    // `chat.capabilities`.
    "agentModels.list",
    "agentModels.remove",
    "agentModels.save",
    // The composer's list of the agent CLI's own `/` commands (plan 01a29437).
    "commands.available",
    // The user's unsent, stashed and sent prompts (plan 01a29437).
    "composer.draft.get",
    "composer.draft.save",
    "composer.prompts.recent",
    "chat.editFrom",
    // Pausing, resuming and clearing a thread's goal is the user's.
    "chat.goal.control",
    "chat.undoEdit",
    "composer.sent.save",
    "composer.suggest",
    "composer.stash.add",
    "composer.stash.delete",
    "composer.stash.list",
    "composer.stash.take",
    "actions.create",
    "actions.delete",
    "actions.get",
    "actions.list",
    "actions.reorder",
    "actions.run",
    "actions.suggest",
    "actions.update",
    "activity.byRange",
    "agentClient.issue",
    "agentClient.list",
    "agentClient.renew",
    "agentClient.revoke",
    "agentClient.setTier",
    "agents.list",
    "agents.refresh",
    // Chat images are the user's composer's (plan b8f7f54e).
    "attachment.get",
    "attachment.read",
    "attachment.upload",
    "attachment.uploadBegin",
    "attachment.uploadCancel",
    "attachment.uploadChunk",
    "attachment.uploadFinish",
    // Drawing a kept visual is the apps'; an agent only records one (`visual.record`).
    "visual.get",
    // Watching an agent's tabs is the user's (plan 01a27bad).
    "browser.agentTabs.handBack",
    "browser.agentTabs.input",
    "browser.agentTabs.list",
    "browser.agentTabs.resize",
    "browser.agentTabs.stream",
    "browser.agentTabs.subscribe",
    "browser.agentTabs.takeControl",
    "browser.agentTabs.unstream",
    "browser.agentTabs.unsubscribe",
    "browser.clearProfile",
    "browser.open",
    "browser.status",
    // A thread's streamed tabs and the standalone Browser pages (plan 01a27bad) are the user's;
    // an agent's own tabs come through `browser.ensure` and its own DevTools connection.
    "browser.pages.create",
    "browser.pages.remove",
    "browser.tabs.back",
    "browser.tabs.capture",
    "browser.tabs.close",
    "browser.tabs.find",
    "browser.tabs.forward",
    "browser.tabs.input",
    "browser.tabs.list",
    "browser.tabs.move",
    "browser.tabs.navigate",
    "browser.tabs.open",
    "browser.tabs.pick",
    "browser.tabs.recordStart",
    "browser.tabs.recordStop",
    "browser.tabs.reload",
    "browser.tabs.resize",
    "browser.tabs.select",
    "browser.tabs.stop",
    "browser.tabs.stream",
    "browser.tabs.subscribe",
    "browser.tabs.unstream",
    "browser.tabs.unsubscribe",
    // Importing sign-ins reads the user's own browsers' cookies: only the user starts one.
    "browser.importCookies",
    "browser.importSites",
    "browser.importSources",
    // Browser profiles (plan 01a27bad-f70c) are the user's: which sign-ins exist and where.
    "browserProfiles.create",
    "browserProfiles.delete",
    "browserProfiles.list",
    "browserProfiles.rename",
    "browserProfiles.setDefault",
    "chain.add",
    "chain.addUnder",
    "chain.clearFinished",
    "chain.create",
    "chain.delete",
    "chain.pause",
    "chain.remove",
    "chain.reorder",
    "chain.reorderChildren",
    "chain.retry",
    "chain.setParent",
    "chain.start",
    "chain.stop",
    "chain.updateSettings",
    "chat.addRepositories",
    // "Looked at" is the user's own mark; an agent never sets it.
    "chat.changes.mark",
    // The Files view is the user's (plan 01a29eaa); an agent has the files themselves.
    // Find in a thread (plan 01a29e9f) is the app's, not in `ot-mcp`.
    "chat.find",
    "chat.files.bytes",
    "chat.files.list",
    "chat.files.read",
    "chat.files.write",
    "chat.changes.unmark",
    "chat.app.callTool",
    "chat.app.resolve",
    "chat.app.resolveMany",
    "chat.archive",
    "chat.bulk",
    "chat.groupPin",
    "chat.cancel",
    "chat.capabilities",
    "chat.children",
    "chat.clear",
    // The default permission modes are the user's settings, like `settings.*`.
    "chat.accessDefaults",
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
    // The repository choice is the user's own grant too.
    "chat.permission.pushHooks",
    "chat.permission.repositoryOffer",
    "chat.permission.respond",
    "chat.permission.scheduleOffer",
    "chat.pin",
    "chat.pinReorder",
    "chat.push",
    "chat.question.answer",
    "chat.queue.edit",
    "chat.queue.remove",
    "chat.queue.sendNow",
    "chat.regenerateTitle",
    "chat.cancelResume",
    "chat.removePendingRepository",
    "chat.rename",
    "chat.restart",
    "chat.restore",
    // "Always allow in this thread" is the user's own grant, and revoking it theirs.
    "chat.rules.list",
    "chat.rules.revoke",
    "repository.rules.list",
    "repository.rules.revoke",
    "chat.session",
    "chat.setAutoSettle",
    // Only the user turns the browser on for a thread.
    "chat.setBrowser",
    "chat.setBrowserProfile",
    "chat.setGroup",
    "chat.settle",
    "chat.shipAll",
    // When a thread leaves and comes back to the list is the user's to say, and so is when it
    // carries on after a usage limit.
    "chat.resumeAtReset",
    "chat.snooze",
    "chat.subscribe",
    "chat.subscribeList",
    "chat.unarchive",
    "chat.unsettle",
    "chat.unlinkIssue",
    "chat.unsubscribe",
    "chat.unsubscribeList",
    "chat.wake",
    "checkout.deregister",
    // The composer's `@` mention list (plan b8f7f54e).
    "checkout.listFiles",
    // Which clone is the primary is the user's to choose.
    "checkout.makePrimary",
    "checkout.register",
    "device.list",
    "device.revoke",
    "entity.subscribeChanges",
    "entity.unsubscribeChanges",
    "files.search",
    "feedback.file",
    "forge.clearCredential",
    "forge.setCredential",
    "id.resolve",
    "issues.clearCredential",
    // Issue edits beyond title, body, labels, assignees, comments and state stay the user's (OT
    // plans 389a511d and 01a25785).
    "issues.delete",
    "issues.deleteComment",
    "issues.hideComment",
    "issues.jiraProjects",
    "issues.linearTeams",
    "issues.list",
    "issues.milestones",
    "issues.pin",
    "issues.setCredential",
    "issues.setMilestone",
    "issues.setPriority",
    "issues.setType",
    "issues.status",
    "issues.types",
    "issues.unhideComment",
    "issues.unpin",
    "issues.updateComment",
    "item.resolve",
    "ledger.harvest",
    "ledger.list",
    "ledger.listForTask",
    // A screenshot's bytes are for the apps to draw on its task; an agent records one.
    "ledger.screenshot",
    "localModels.get",
    "localModels.set",
    "localModels.test",
    // Loops and chains are the user's to drive from the app; an agent registers its own run with
    // run.register (delegating children is OT plan 01a25266's delegate tools).
    "loop.delete",
    "loop.resume",
    "loop.start",
    "loop.startMany",
    "loop.stop",
    "loop.updateSettings",
    "model.status",
    "model.fetch",
    "model.fetchCancel",
    "model.subscribeFetch",
    "model.unsubscribeFetch",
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
    "mcp.setRepositoryTransport",
    "mcp.setSecret",
    "mcp.update",
    "message.list",
    "pairing.begin",
    "pairing.complete",
    "path.get",
    "path.set",
    "phoneAccess.get",
    "phoneAccess.set",
    // Project context (plan 3ec070a7): an agent reads it and adds to it; changing or deleting
    // what is there, and a plan's overrides, stay the user's.
    "plan.context.clearOverride",
    // Making a plan's own item the project's is a deliberate act of the user's.
    "plan.context.promote",
    "plan.context.setOverride",
    "plan.runTarget",
    "project.avatar",
    "project.clearAvatar",
    "project.context.cancelRefresh",
    "project.context.clearImage",
    "project.context.delete",
    "project.context.image",
    "project.context.refresh",
    "project.context.reorder",
    "project.context.setImage",
    "project.context.update",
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
    "scheduling.addAllowedCommand",
    "scheduling.allowedCommandForms",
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
    "settings.overrides",
    "settings.resolve",
    "settings.set",
    "settings.worktrees.get",
    "settings.worktrees.reset",
    "settings.worktrees.set",
    // The composer's `/` command list (plan b8f7f54e).
    "skills.available",
    // The app's Skills screen (plan 01a256a6): every skill on this Mac, with where each copy
    // lives. No `ot-mcp` tool calls it.
    "skills.catalog",
    // The same screen's comparison of two copies: file contents from any repository.
    "skills.compareCopies",
    "skills.list",
    "skills.read",
    "skills.setHidden",
    "sourceControl.listOwners",
    "sourceControl.listRemoteRepositories",
    "sourceControl.status",
    "system.info",
    "system.shutdown",
    "task.subscribeStatus",
    "task.unsubscribeStatus",
    // Review comments are the user's own words to the agent (plan 01a263bd).
    "taskReview.addComment",
    "taskReview.approve",
    "taskReview.deleteComment",
    "taskReview.send",
    "taskReview.updateComment",
    "terminals.clear",
    "terminals.dismiss",
    "terminals.foreground",
    "terminals.input",
    "terminals.open",
    "terminals.restart",
    "terminals.resize",
    "terminals.search",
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
    // One skill's calls for the app's skill page (plan 01a256a6): sessions, repositories and
    // the chats and runs behind them, which is more than the names `usage.skills` gives an agent.
    "usage.skill",
    "usage.skillCalls",
    "usage.summary",
    "wake.get",
    "wake.set",
    "permissions.get",
    "permissions.request",
    "browser.approveSites",
    "browser.revokeSites",
    "browser.sites",
    "loopCommands.approve",
    "loopCommands.approveVerify",
    "loopCommands.set",
    "loopCommands.withdraw",
    "loopCommands.withdrawVerify",
    "worktree.approveCommand",
    "worktree.commands",
    "worktree.revokeCommand",
    "worktrees.cleanupLog",
    "worktrees.cleanupNow",
    "worktrees.cleanupPreview",
    // The composer's `#` menu (plan 01a29437): agents ask their forge's CLI.
    "pullRequests.list",
];

/// The methods of `module` an agent of `tier` may call.
pub(crate) fn agent_methods(
    mut module: jsonrpsee::RpcModule<crate::Service>,
    tier: AgentTier,
) -> jsonrpsee::Methods {
    let others: Vec<&'static str> = module
        .method_names()
        .filter(|name| !allows(tier, name))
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

    fn tiered() -> impl Iterator<Item = &'static str> {
        AGENT_READ
            .iter()
            .chain(AGENT_LAUNCH)
            .chain(AGENT_FULL)
            .copied()
    }

    #[tokio::test]
    async fn every_method_is_classified_for_agents() -> anyhow::Result<()> {
        let (_dir, service) = service().await?;
        let local = service.methods_for(Caller::Local)?;
        let mut unclassified = Vec::new();
        for name in local.method_names() {
            let tiers = [AGENT_READ, AGENT_LAUNCH, AGENT_FULL]
                .iter()
                .filter(|list| list.contains(&name))
                .count();
            let denied = AGENT_DENIED.contains(&name);
            anyhow::ensure!(tiers <= 1, "{name} is in more than one tier");
            anyhow::ensure!(!(tiers == 1 && denied), "{name} is both allowed and denied");
            if tiers == 0 && !denied {
                unclassified.push(name);
            }
        }
        unclassified.sort_unstable();
        anyhow::ensure!(
            unclassified.is_empty(),
            "classify these methods in a tier list or AGENT_DENIED: {unclassified:?}"
        );
        // And no list names a method that no longer exists.
        let names: Vec<&str> = local.method_names().collect();
        for name in tiered().chain(AGENT_DENIED.iter().copied()) {
            anyhow::ensure!(names.contains(&name), "{name} is not a method");
        }
        Ok(())
    }

    #[tokio::test]
    async fn each_tier_gets_exactly_its_lists() -> anyhow::Result<()> {
        let (_dir, service) = service().await?;
        for (tier, lists) in [
            (AgentTier::ReadOnly, vec![AGENT_READ]),
            (AgentTier::Launch, vec![AGENT_READ, AGENT_LAUNCH]),
            (AgentTier::Full, vec![AGENT_READ, AGENT_LAUNCH, AGENT_FULL]),
        ] {
            let caller = Caller::Agent { client: None, tier };
            let methods = service.methods_for(caller)?;
            let mut got: Vec<&str> = methods.method_names().collect();
            let mut want: Vec<&str> = lists.concat();
            got.sort_unstable();
            want.sort_unstable();
            anyhow::ensure!(got == want, "{tier} methods differ from its lists");
        }
        Ok(())
    }

    #[tokio::test]
    async fn no_tier_reaches_what_only_the_user_may_do() -> anyhow::Result<()> {
        let (_dir, service) = service().await?;
        let agent = service.methods_for(Caller::LEGACY_AGENT)?;
        let got: Vec<&str> = agent.method_names().collect();
        for denied in [
            "chat.snooze",
            "chat.wake",
            "pairing.begin",
            "phoneAccess.set",
            "wake.set",
            "scheduling.approve",
            "scheduling.addAllowedCommand",
            "scheduling.removeWorktrees",
            "scheduling.pruneBranches",
            "project.removeFolder",
            "project.context.delete",
            "project.context.update",
            "plan.context.setOverride",
            "plan.context.promote",
            "loopCommands.approve",
            "loopCommands.approveVerify",
            "loopCommands.set",
            "loopCommands.withdraw",
            "loopCommands.withdrawVerify",
            "worktree.approveCommand",
            "worktree.revokeCommand",
            "worktree.commands",
            "browser.approveSites",
            "browser.revokeSites",
            "browser.sites",
            "agentClient.issue",
            "agentClient.setTier",
            "agentClient.revoke",
            "taskReview.addComment",
            "taskReview.updateComment",
            "taskReview.deleteComment",
            "taskReview.send",
            "taskReview.approve",
            "terminals.input",
            "terminals.clear",
            "terminals.open",
            "terminals.restart",
            "terminals.stop",
            "terminals.dismiss",
            "terminals.foreground",
            "terminals.resize",
        ] {
            anyhow::ensure!(!got.contains(&denied), "{denied} reachable by an agent");
        }
        Ok(())
    }

    #[test]
    fn read_only_writes_nothing_and_launch_deletes_nothing() {
        for write in [
            "plan.create",
            "task.update",
            "chat.send",
            "message.post",
            "project.context.create",
        ] {
            assert!(!allows(AgentTier::ReadOnly, write), "{write} is read-only");
            assert!(allows(AgentTier::Launch, write), "{write} needs launch");
        }
        for full in ["plan.delete", "scheduling.create", "scheduling.runNow"] {
            assert!(!allows(AgentTier::Launch, full), "{full} is launch");
            assert!(allows(AgentTier::Full, full), "{full} needs full");
        }
        assert!(allows(AgentTier::ReadOnly, "plan.get"));
    }

    // The default permission mode of new threads is a setting (plan 01a29438).
    #[test]
    fn an_agent_of_any_tier_cannot_write_a_setting() {
        for tier in [AgentTier::ReadOnly, AgentTier::Launch, AgentTier::Full] {
            assert!(!allows(tier, "settings.set"));
            assert!(!allows(tier, "settings.clear"));
        }
    }

    #[test]
    fn an_agent_of_any_tier_reads_a_terminal_and_types_into_none() {
        for tier in [AgentTier::ReadOnly, AgentTier::Launch, AgentTier::Full] {
            assert!(allows(tier, "terminals.list"));
            assert!(allows(tier, "terminals.readScreen"));
            assert!(!allows(tier, "terminals.input"));
            assert!(!allows(tier, "terminals.clear"));
            assert!(!allows(tier, "terminals.subscribeOutput"));
        }
    }
}
