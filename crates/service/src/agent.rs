//! What an agent's tool server (`ot-mcp`, connected on [`ot_api::AGENT_PATH`]) may call, by tier
//! (OT plan 01a23a7f).
//!
//! The agent's methods are an allowlist: the client calls `applications/mcp` makes, split into
//! three tiers that each include the one before (read only, launch, full). A method nobody
//! classified here is not reachable by an agent, and a test fails until a new method is put in a
//! tier list or [`AGENT_DENIED`], so adding a method forces the decision.

use ot_api::domain::{AgentTier, DeviceScope, DeviceScopes};

/// What a read-only agent may call: reads, and nothing that changes anything. Every tier gets
/// these.
pub(crate) const AGENT_READ: &[&str] = &[
    "system.ping",
    // A report about OpenThrottle, at any tier: it only adds a pending row, which the user files or
    // declines (plan 01a2d21b).
    "agentFeedback.submit",
    // Which machines are linked (no secret): plan 01a2a1cb, R11.
    "machines.list",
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
    // The machine's load, for `get_machine_load`; the runs' folders are withheld from agents.
    "host.stats",
    "chat.count",
    "chat.counts",
    "chat.get",
    "chat.remoteChildren",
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
    // Where a setting's value comes from (plan 01a2bf4f): an agent may read it, and change none.
    "settings.inspect",
    "automation.list",
    "automation.get",
    // The pull requests toolset's reads (plan 01a2a1b0): search, one in full, what the forge can do.
    "pullRequests.search",
    "pullRequests.get",
    "pullRequests.files",
    "pullRequests.capabilities",
    "pullRequests.access",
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
    // Every call shows the turn's grant, which a thread has only with devices on (plan 01a2a1bd).
    "devices.agent.act",
    "devices.agent.list",
    // Shows the turn's grant too: an agent asks its own user for a secret (plan 01a2c5bb).
    "chat.secrets.request",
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
    // The themes otd publishes (plan 01a2c5ba, decision 11): any agent reads them.
    "themes.image",
    "themes.list",
    "themes.read",
];

/// What the launch tier adds to [`AGENT_READ`]: create and update plans, tasks, notes and
/// projects, record runs and sessions, and start or message chats.
pub(crate) const AGENT_LAUNCH: &[&str] = &[
    // Connecting to a linked machine for `delegate_chat` and `?machine=`: the token comes with it.
    "machines.credentials",
    "machines.seen",
    "chat.recordRemoteChild",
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
    // Pinning and archiving hide or reorder a project; neither stops or removes anything.
    "project.pin",
    "project.unpin",
    "project.archive",
    "project.unarchive",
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
    // The pull requests toolset (plan 01a2a1b0): opening a thread's pull request, and the writes
    // an agent may make. A merge asks the user below full access inside the method itself.
    "chat.openPullRequest",
    "pullRequests.agentWrite",
    // A running loop's agent delegates child loops and chains (OT plan 01a25266, decisions
    // 8-11), from its own loop only; stopping, deleting and the rest stay the user's.
    "loop.delegate",
    "chain.delegate",
];

/// What the full tier adds to [`AGENT_LAUNCH`]: deletes and automations. Anything that changes the
/// machine or the daemon's reach (pairing, phone access, wake, worktree cleanup, approving an
/// automation, MCP servers, settings, agent clients) is in no tier.
pub(crate) const AGENT_FULL: &[&str] = &[
    "plan.delete",
    "task.delete",
    "output.delete",
    "note.delete",
    "automation.create",
    "automation.update",
    "automation.delete",
    "automation.runNow",
    // Rewinding a chat discards the work since a turn (OT plan a2a61f62); `ot-mcp` asks for the
    // token of a fresh preview first.
    "chat.rewind",
    // Publishing a theme and making it the machine's default restyle the user's apps (plan
    // 01a2c5ba, decision 11). A theme's own CSS still waits for the user on each device.
    "themes.clearDefault",
    "themes.publish",
    "themes.remove",
    "themes.setDefault",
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
    // Agents' reports are the user's to read and answer (plan 01a2d21b).
    "agentFeedback.approve",
    "agentFeedback.decline",
    "agentFeedback.list",
    // otd's log, failures, traces and history, and where traces go (plan 01a2d21b): the user's.
    "diagnostics.exportState",
    "diagnostics.exportTest",
    "diagnostics.failures",
    "diagnostics.history",
    "diagnostics.logs",
    "diagnostics.processes",
    "diagnostics.stopProcess",
    "diagnostics.subscribeLogs",
    "diagnostics.traces",
    "diagnostics.unsubscribeLogs",
    // Simulators, emulators and phones (plan 01a2a1bd): the user's. An agent has `devices.agent.list`
    // and `act`, which check its turn's grant; whether it may, and who has control, is the user's.
    "chat.setDevices",
    "devices.agent.handBack",
    "devices.agent.takeControl",
    "devices.attach",
    "devices.button",
    "devices.change",
    "devices.controls",
    "devices.fold",
    "devices.input",
    "devices.inspect",
    "devices.list",
    "devices.resize",
    "devices.rotate",
    "devices.screenshot",
    "devices.sources.add",
    "devices.sources.list",
    "devices.sources.remove",
    "devices.sources.test",
    "devices.start",
    "devices.status",
    "devices.stop",
    "devices.stream",
    "devices.tabs.close",
    "devices.tabs.open",
    "devices.tabs.select",
    "devices.tabs.subscribe",
    "devices.tabs.unsubscribe",
    "devices.unstream",
    "devices.versions.check",
    "devices.versions.update",
    // The environment's name and a device's name are the user's (plan 01a2a1cb, R10).
    "environment.get",
    "environment.rename",
    "device.rename",
    // Changing what a paired device may do is the user's (plan 01a2a1cb, R5), and so is making a
    // token and the offers of linked machines to a device (R3).
    "device.setScopes",
    "device.mint",
    "host.stopRun",
    "host.subscribe",
    "host.subscribeNotices",
    "host.unsubscribe",
    "host.unsubscribeNotices",
    "machines.offers",
    "machines.acceptOffers",
    "machines.declineOffers",
    // Unlinking a pull request from a thread is the user's choice, and it outlasts the agent.
    "chat.unlinkPullRequest",
    // The per-thread switch for waking on a watched pull request is the user's.
    "chat.wakeOnPr",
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
    // Only the user approves what a repository's file would run.
    "actions.approveShared",
    "actions.create",
    "actions.delete",
    "actions.get",
    "actions.list",
    "actions.reorder",
    "actions.revokeShared",
    "actions.run",
    "actions.setSharedHidden",
    "actions.setSharedShortcut",
    "actions.suggest",
    "projectConfig.get",
    "actions.update",
    "activity.byRange",
    "agentClient.issue",
    "agentClient.list",
    "agentClient.renew",
    "agentClient.revoke",
    "agentClient.setTier",
    "agents.list",
    "agents.refresh",
    "agents.update",
    // Chat images are the user's composer's (plan b8f7f54e).
    "attachment.get",
    "attachment.read",
    "attachment.upload",
    "attachment.uploadBegin",
    "attachment.uploadCancel",
    "attachment.uploadChunk",
    "attachment.uploadFinish",
    "storage.reclaim",
    "storage.retentionPreview",
    "storage.summary",
    "storage.usage",
    "updates.apply",
    "updates.check",
    "updates.status",
    "updates.subscribe",
    "updates.unsubscribe",
    // The apps follow the published themes; an agent lists them.
    "themes.subscribe",
    "themes.unsubscribe",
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
    // The defaults of new threads are the user's settings, like `settings.*`.
    "chat.accessDefaults",
    "chat.agentDefaults",
    "chat.agentsOff",
    // Only for a message the user is typing.
    "chat.worktree.prepare",
    "chat.threadModeDefaults",
    "chat.commit",
    "chat.compact",
    "chat.create",
    "chat.delete",
    "chat.forPlan",
    "chat.fork",
    // Moving a thread to another machine is the user's (plan 01a2a1cb, R13).
    "chat.continueOn",
    "chat.continueTargets",
    "chat.receiveCheck",
    "chat.continuation",
    "chat.receiveBegin",
    "chat.receiveCancel",
    "chat.receiveChunk",
    "chat.receiveFinish",
    "chat.groupCreate",
    "chat.groupDelete",
    "chat.groupRename",
    "chat.groupReorder",
    "chat.issueLinks",
    "chat.removedCaptures",
    "chat.linkIssue",
    "chat.markRead",
    "chat.markUnread",
    // The repository choice is the user's own grant too.
    "chat.permission.pushHooks",
    "chat.permission.repositoryOffer",
    "chat.permission.respond",
    "chat.permission.automationOffer",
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
    // A secret the user gave a thread is theirs to give and to take back (plan 01a2c5bb).
    "chat.secrets.add",
    "chat.secrets.answer",
    "chat.startWithSecrets",
    "chat.secrets.remove",
    "chat.session",
    "chat.setAutoSettle",
    // The user's switch for waking a thread on its pull request's activity.
    "chat.setWakeOnPr",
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
    "endpoints.get",
    "entity.subscribeChanges",
    "entity.unsubscribeChanges",
    "files.search",
    "feedback.file",
    "triage.prepare",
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
    "keepAwake.get",
    "keepAwake.set",
    "power.get",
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
    "mcp.findDuplicates",
    "mcp.import",
    "mcp.importScan",
    "mcp.list",
    "mcp.mergeDuplicates",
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
    "machines.addSsh",
    "machines.sshLogin",
    "machines.testSsh",
    "machines.sshAliases",
    "machines.cancelLink",
    "machines.link",
    "machines.pending",
    "machines.requestLink",
    "machines.rename",
    "machines.unlink",
    "pairing.approve",
    "pairing.begin",
    "pairing.complete",
    "pairing.deny",
    "pairing.poll",
    "pairing.request",
    "pairing.requests",
    "pairing.subscribeRequests",
    "pairing.unsubscribeRequests",
    "path.get",
    "path.set",
    "phoneAccess.get",
    "phoneAccess.set",
    "relay.get",
    "relay.set",
    "webhookRelay.dismiss",
    "webhookRelay.get",
    "webhookRelay.set",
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
    // A pull moves the user's own checkout (plan 01a2bf4f), and only the app shows how it went.
    "repository.pullNow",
    "repository.pullStatus",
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
    // A command run's steps, questions, subject and tags are its own script's, through `ot`, and
    // only a person answers one (plan 735b50a9, C12).
    "commandRuns.answer",
    "commandRuns.ask",
    "commandRuns.chats",
    "commandRuns.openQuestions",
    "commandRuns.endStep",
    "commandRuns.setSubject",
    "commandRuns.startStep",
    "commandRuns.tag",
    // What a script keeps between runs is its automation's (plan 01a2cfe3, B4).
    "automation.state.clear",
    "automation.state.delete",
    "automation.state.get",
    "automation.state.list",
    "automation.state.set",
    // What a run printed is the user's: it may hold anything their own shell can read.
    "commandRuns.event",
    "commandRuns.get",
    "commandRuns.log",
    "commandRuns.stepOutput",
    "commandRuns.subscribeLog",
    "commandRuns.unsubscribeLog",
    // A webhook trigger is the user's to make, read and rotate (plan 01a2a1b8, W8): an agent could
    // otherwise point an outside sender at its own prompt.
    "automation.createWebhook",
    "automation.deliveries",
    "automation.fireWebhook",
    "automation.rotateWebhookSecret",
    "automation.rotateWebhookToken",
    "automation.subscribeDeliveries",
    "automation.testDelivery",
    "automation.itemSource",
    "automation.testItem",
    "automation.unsubscribeDeliveries",
    "automation.updateWebhook",
    "automation.webhook",
    "automation.addAllowedCommand",
    "automation.allowedCommandForms",
    "automation.approve",
    "automation.cancelRun",
    "automation.resumeRun",
    "automation.startRunOver",
    "automation.duplicate",
    "automation.preview",
    "automation.pruneBranches",
    "automation.removeCleanWorktrees",
    "automation.removeWorktrees",
    "automation.runTags",
    "automation.runs",
    "automation.setEnabled",
    "automation.subscribeList",
    "automation.unsubscribeList",
    "automation.worktreeSizes",
    "automation.worktrees",
    // How otd signs in to 1Password (plan 01a2c5bb): the user's alone.
    "secrets.check",
    "secrets.refresh",
    "secrets.set",
    "secrets.status",
    "settings.clear",
    "settings.clearOverrides",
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
    "terminals.openUrl",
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
    // Whether an agent's usage is read at all is the user's answer (plan 01a2d21c).
    "usage.consent.get",
    "usage.consent.set",
    // What is left of the user's subscriptions, with their accounts' emails (plan 01a2d21c).
    "usage.limits.get",
    "usage.limits.refresh",
    "usage.sources.list",
    "usage.sources.remove",
    "usage.sources.set",
    "usage.sources.test",
    // What a model costs, and which model it counts as, is the user's to say (plan 01a2d21c).
    "usage.mappings.remove",
    "usage.mappings.set",
    "usage.prices.list",
    "usage.prices.remove",
    "usage.prices.set",
    "usage.refresh",
    // One skill's calls for the app's skill page (plan 01a256a6): sessions, repositories and
    // the chats and runs behind them, which is more than the names `usage.skills` gives an agent.
    "usage.skill",
    "usage.skillCalls",
    // The same figures by day.
    "usage.days",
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
    // The Pull requests page's own state and writes (plan 01a2a1b0) are the user's: an agent
    // writes through `pullRequests.agentWrite`, which asks before a merge.
    "pullRequests.write",
    "pullRequests.revert",
    "pullRequests.ci",
    "pullRequests.stack",
    "pullRequests.mergeStack",
    "pullRequests.rebaseStack",
    "pullRequests.submitReview",
    "pullRequests.views",
    "pullRequests.saveView",
    "pullRequests.deleteView",
    "pullRequests.reorderViews",
    "pullRequests.drafts",
    "pullRequests.addDraft",
    "pullRequests.editDraft",
    "pullRequests.deleteDraft",
    "pullRequests.viewed",
    "pullRequests.markViewed",
    "pullRequests.unmarkViewed",
    "pullRequests.guide",
    "pullRequests.generateGuide",
];

// ── What a paired device may call, by scope (OT plan 01a2a1cb, R5) ───────────────────────────────
//
// A device's methods are the union of the lists of the scopes it holds. Every method is in exactly
// one list, and a test fails on one in none, so adding a method forces the decision. A method that
// is open to a Full device but refuses a remote caller itself (`local_only`) is listed under
// `admin`.

/// `read`: list and read everything. Every device has it.
pub(crate) const DEVICE_READ: &[&str] = &[
    // The themes otd publishes (plan 01a2c5ba): writing them needs `admin`.
    "themes.image",
    "themes.list",
    "themes.read",
    "themes.subscribe",
    "themes.unsubscribe",
    // This machine's simulators, emulators and phones (plan 01a2a1bd).
    "devices.attach",
    "devices.controls",
    "devices.inspect",
    "devices.list",
    "devices.screenshot",
    "devices.sources.list",
    "devices.status",
    "devices.stream",
    "devices.tabs.subscribe",
    "devices.tabs.unsubscribe",
    "devices.unstream",
    "devices.versions.check",
    "host.stats",
    "host.subscribe",
    "host.subscribeNotices",
    "host.unsubscribe",
    "host.unsubscribeNotices",
    "pullRequests.access",
    "pullRequests.capabilities",
    "pullRequests.drafts",
    "pullRequests.files",
    "pullRequests.get",
    "pullRequests.guide",
    "pullRequests.search",
    "pullRequests.stack",
    "pullRequests.viewed",
    "pullRequests.views",
    "machines.list",
    // Linked machines offered to a device, and its answer (plan 01a2a1cb, R3).
    "machines.offers",
    "machines.acceptOffers",
    "machines.declineOffers",
    "environment.get",
    // A device may rename itself; renaming another is checked in the method (needs `admin`).
    "device.rename",
    // Ending a subscription is allowed to whoever may open it.
    "browser.agentTabs.detach",
    "browser.agentTabs.unstream",
    "browser.agentTabs.unsubscribe",
    "browser.tabs.unstream",
    "browser.tabs.unsubscribe",
    "chat.unsubscribe",
    "chat.unsubscribeList",
    "entity.unsubscribeChanges",
    "model.unsubscribeFetch",
    "repository.unsubscribeClone",
    "automation.unsubscribeList",
    "storage.summary",
    "storage.usage",
    "task.unsubscribeStatus",
    "actions.get",
    "actions.list",
    "actions.suggest",
    "projectConfig.get",
    "activity.byDate",
    "activity.byRange",
    "activity.last",
    "agentModels.list",
    "agents.list",
    "attachment.get",
    "attachment.read",
    "browser.agentTabs.attach",
    "browser.agentTabs.list",
    "browser.agentTabs.stream",
    "browser.agentTabs.subscribe",
    "browser.checkGrant",
    "browser.sites",
    "browser.status",
    "browser.tabs.capture",
    "browser.tabs.list",
    "browser.tabs.stream",
    "browser.tabs.subscribe",
    "chain.get",
    "chain.list",
    "chat.accessDefaults",
    "chat.agentDefaults",
    "chat.agentsOff",
    "chat.threadModeDefaults",
    "chat.app.resolve",
    "chat.app.resolveMany",
    "chat.capabilities",
    "chat.changes",
    "chat.children",
    "chat.remoteChildren",
    "chat.continuation",
    "chat.commitChanges",
    "chat.commits",
    "chat.count",
    "chat.counts",
    "chat.files.bytes",
    "chat.files.list",
    "chat.files.read",
    "chat.find",
    "chat.forPlan",
    "chat.get",
    "chat.groups",
    "chat.issueLinks",
    "chat.removedCaptures",
    "chat.list",
    "chat.permission.pushHooks",
    "chat.permission.repositoryOffer",
    "chat.permission.automationOffer",
    "chat.rewindPreview",
    "chat.rules.list",
    "chat.session",
    "chat.subscribe",
    "chat.subscribeList",
    "chat.turns",
    "checkout.list",
    "checkout.listFiles",
    "checkout.resolve",
    "commands.available",
    "composer.draft.get",
    "composer.prompts.recent",
    "composer.stash.list",
    "device.list",
    "device.revoke",
    "endpoints.get",
    "entity.subscribeChanges",
    "events.list",
    "files.search",
    "id.resolve",
    "issues.assignableUsers",
    "issues.counts",
    "issues.get",
    "issues.jiraProjects",
    "issues.labels",
    "issues.linearTeams",
    "issues.linkedWork",
    "issues.list",
    "issues.milestones",
    "issues.priorities",
    "issues.status",
    "issues.transitions",
    "issues.types",
    "item.resolve",
    "keepAwake.get",
    "power.get",
    "ledger.list",
    "ledger.listForTask",
    "ledger.screenshot",
    "localModels.get",
    "loop.active",
    "loop.children",
    "loop.get",
    "loop.listByPlan",
    "loop.overview",
    "loopCommands.get",
    "loopCommands.resolve",
    "mcp.catalog",
    "mcp.list",
    "mcp.resolve",
    "message.list",
    "model.status",
    "model.subscribeFetch",
    "note.get",
    "note.list",
    "output.list",
    "path.get",
    "permissions.get",
    "plan.context.effective",
    "plan.get",
    "plan.issueLinks",
    "plan.page",
    "plan.runTarget",
    "plan.tags",
    "project.avatar",
    "project.context.get",
    "project.context.image",
    "project.context.list",
    "project.get",
    "project.list",
    "project.listFolders",
    "pullRequests.list",
    "repository.activity",
    "repository.cloneStatus",
    "repository.get",
    "repository.list",
    "repository.pullStatus",
    "repository.readSkill",
    "repository.rules.list",
    "repository.skills",
    "repository.subscribeClone",
    "run.get",
    "run.list",
    "commandRuns.chats",
    "commandRuns.event",
    "commandRuns.get",
    "commandRuns.log",
    "commandRuns.openQuestions",
    "commandRuns.stepOutput",
    "commandRuns.subscribeLog",
    "commandRuns.unsubscribeLog",
    "automation.allowedCommandForms",
    "automation.get",
    "automation.list",
    "automation.preview",
    "automation.runTags",
    "automation.runs",
    "automation.state.get",
    "automation.state.list",
    "automation.subscribeList",
    "automation.worktreeSizes",
    "automation.worktrees",
    "search.query",
    "session.list",
    "settings.get",
    "settings.inspect",
    "settings.overrides",
    "settings.resolve",
    "settings.worktrees.get",
    "skills.available",
    "skills.catalog",
    "skills.compareCopies",
    "skills.list",
    "skills.read",
    "sourceControl.listOwners",
    "sourceControl.listRemoteRepositories",
    "sourceControl.status",
    "system.info",
    "system.ping",
    "task.changes",
    "task.get",
    "task.listByCategory",
    "task.listByPlan",
    "task.next",
    "task.subscribeStatus",
    "taskReview.get",
    "textgen.get",
    "updates.status",
    "updates.subscribe",
    "updates.unsubscribe",
    "usage.consent.get",
    "usage.days",
    "usage.limits.get",
    "usage.prices.list",
    "usage.sources.list",
    "usage.skill",
    "usage.skillCalls",
    "usage.skills",
    "usage.summary",
    "usage.taskOutcomes",
    "visual.forToolCall",
    "visual.get",
    "wake.get",
    "worktree.commands",
    "worktrees.cleanupLog",
    "worktrees.cleanupPreview",
];

/// `operate`: send messages, answer approvals and questions, start and stop runs, settle threads.
pub(crate) const DEVICE_OPERATE: &[&str] = &[
    "devices.agent.handBack",
    "devices.agent.takeControl",
    "devices.button",
    "devices.change",
    "devices.fold",
    "devices.input",
    "devices.resize",
    "devices.rotate",
    "devices.tabs.close",
    "devices.tabs.open",
    "devices.tabs.select",
    "chat.setWakeOnPr",
    "chat.wakeOnPr",
    "pullRequests.addDraft",
    "pullRequests.deleteDraft",
    "pullRequests.deleteView",
    "pullRequests.editDraft",
    "pullRequests.generateGuide",
    "pullRequests.markViewed",
    "pullRequests.reorderViews",
    "pullRequests.saveView",
    "pullRequests.unmarkViewed",
    "pullRequests.write",
    "agents.refresh",
    "attachment.upload",
    "attachment.uploadBegin",
    "attachment.uploadCancel",
    "attachment.uploadChunk",
    "attachment.uploadFinish",
    "browser.agentTabs.handBack",
    "browser.agentTabs.input",
    "browser.agentTabs.report",
    "browser.agentTabs.resize",
    "browser.agentTabs.takeControl",
    "browser.ensure",
    "browser.pages.create",
    "browser.pages.remove",
    "browser.tabs.back",
    "browser.tabs.close",
    "browser.tabs.find",
    "browser.tabs.forward",
    "browser.tabs.input",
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
    "chain.add",
    "chain.addUnder",
    "chain.clearFinished",
    "chain.create",
    "chain.delegate",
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
    "chat.app.callTool",
    "chat.archive",
    "chat.bulk",
    "chat.cancel",
    "chat.cancelResume",
    "chat.changes.mark",
    "chat.changes.unmark",
    "chat.clear",
    "chat.commit",
    "chat.compact",
    "chat.create",
    "chat.delegate",
    "chat.delete",
    "chat.editFrom",
    "chat.files.write",
    "chat.fork",
    "chat.continueOn",
    "chat.continueTargets",
    "chat.receiveCheck",
    "chat.receiveBegin",
    "chat.receiveCancel",
    "chat.receiveChunk",
    "chat.receiveFinish",
    "chat.goal.control",
    "chat.groupCreate",
    "chat.groupDelete",
    "chat.groupPin",
    "chat.groupRename",
    "chat.groupReorder",
    "chat.linkIssue",
    "chat.markRead",
    "chat.markUnread",
    "chat.openPullRequest",
    // A command's question (plan 735b50a9, C17), as a chat's.
    "commandRuns.answer",
    "chat.permission.respond",
    "chat.pin",
    "chat.pinReorder",
    "chat.push",
    "chat.question.answer",
    "chat.queue.edit",
    "chat.queue.remove",
    "chat.queue.sendNow",
    "chat.regenerateTitle",
    "chat.removePendingRepository",
    "chat.rename",
    "chat.restart",
    "chat.restore",
    "chat.resumeAtReset",
    "chat.rewind",
    "chat.secrets.add",
    "chat.secrets.answer",
    "chat.startWithSecrets",
    "chat.secrets.remove",
    "chat.send",
    "chat.setAutoSettle",
    "chat.setBrowser",
    "chat.setDevices",
    "chat.setBrowserProfile",
    "chat.setGroup",
    "chat.settle",
    "chat.shipAll",
    "chat.snooze",
    "chat.steer",
    "chat.unarchive",
    "chat.undoEdit",
    "chat.unlinkIssue",
    "chat.unsettle",
    "chat.wake",
    "chat.worktree.prepare",
    "composer.draft.save",
    "composer.sent.save",
    "composer.stash.add",
    "composer.stash.delete",
    "composer.stash.take",
    "composer.suggest",
    "issues.comment",
    "issues.create",
    "issues.delete",
    "issues.deleteComment",
    "issues.hideComment",
    "issues.pin",
    "issues.setAssignees",
    "issues.setLabels",
    "issues.setMilestone",
    "issues.setPriority",
    "issues.setType",
    "issues.transition",
    "issues.unhideComment",
    "issues.unpin",
    "issues.update",
    "issues.updateComment",
    "loop.delegate",
    "loop.delete",
    "loop.resume",
    "loop.start",
    "loop.startMany",
    "loop.stop",
    "loop.updateSettings",
    "message.claim",
    "message.post",
    "note.create",
    "note.delete",
    "note.update",
    "output.append",
    "output.delete",
    "plan.context.clearOverride",
    "plan.context.promote",
    "plan.context.setOverride",
    "plan.create",
    "plan.createMany",
    "plan.delete",
    "plan.linkIssue",
    "plan.unlinkIssue",
    "plan.update",
    "project.archive",
    "project.clearAvatar",
    "project.context.cancelRefresh",
    "project.context.clearImage",
    "project.context.create",
    "project.context.createWithImage",
    "project.context.delete",
    "project.context.refresh",
    "project.context.reorder",
    "project.context.setImage",
    "project.context.update",
    "project.create",
    "project.pin",
    "project.setAvatar",
    "project.unarchive",
    "project.unpin",
    "project.update",
    "run.requestCancel",
    "run.start",
    "task.create",
    "task.createMany",
    "task.delete",
    "task.reorder",
    "task.update",
    "taskReview.addComment",
    "taskReview.approve",
    "taskReview.deleteComment",
    "taskReview.send",
    "taskReview.updateComment",
    "usage.limits.refresh",
    "usage.refresh",
    "visual.record",
];

/// `terminal`: project actions and terminals.
pub(crate) const DEVICE_TERMINAL: &[&str] = &[
    "terminals.unsubscribe",
    "terminals.unsubscribeOutput",
    "actions.create",
    "actions.delete",
    "actions.reorder",
    "actions.run",
    "actions.update",
    "terminals.clear",
    "terminals.dismiss",
    "terminals.foreground",
    "terminals.input",
    "terminals.list",
    "terminals.open",
    "terminals.openUrl",
    "terminals.readScreen",
    "terminals.resize",
    "terminals.restart",
    "terminals.search",
    "terminals.stop",
    "terminals.subscribe",
    "terminals.subscribeOutput",
];

/// `admin`: settings, automations and their approvals, pairing, devices, machines, folders, secrets.
pub(crate) const DEVICE_ADMIN: &[&str] = &[
    "agentFeedback.approve",
    "agentFeedback.decline",
    "agentFeedback.list",
    "agentFeedback.submit",
    "diagnostics.exportState",
    "diagnostics.exportTest",
    "diagnostics.failures",
    "diagnostics.history",
    "diagnostics.logs",
    "diagnostics.processes",
    "diagnostics.stopProcess",
    "diagnostics.subscribeLogs",
    "diagnostics.traces",
    "diagnostics.unsubscribeLogs",
    "themes.clearDefault",
    "themes.publish",
    "themes.remove",
    "themes.setDefault",
    // An agent's, or the user's own shell: refused to a phone in any case.
    "chat.secrets.request",
    "devices.agent.act",
    "devices.agent.list",
    "devices.sources.add",
    "devices.sources.remove",
    "devices.sources.test",
    "devices.start",
    "devices.stop",
    "devices.versions.update",
    "chat.unlinkPullRequest",
    "pullRequests.agentWrite",
    "pullRequests.ci",
    "pullRequests.mergeStack",
    "pullRequests.rebaseStack",
    "pullRequests.revert",
    "pullRequests.submitReview",
    "environment.rename",
    "agentClient.current",
    "agentClient.issue",
    "agentClient.issuer",
    "agentClient.list",
    "agentClient.renew",
    "agentClient.revoke",
    "agentClient.setTier",
    "agentModels.remove",
    "agentModels.save",
    "browser.approveSites",
    "browser.clearProfile",
    "browser.importCookies",
    "browser.importSites",
    "browser.importSources",
    "browser.open",
    "browser.revokeSites",
    "browserProfiles.create",
    "browserProfiles.delete",
    "browserProfiles.list",
    "browserProfiles.rename",
    "browserProfiles.setDefault",
    "chat.rules.revoke",
    "checkout.deregister",
    "checkout.makePrimary",
    "checkout.register",
    "device.mint",
    "device.setScopes",
    "feedback.file",
    "triage.prepare",
    "forge.clearCredential",
    "forge.setCredential",
    "fs.listDirectories",
    "issues.clearCredential",
    "issues.setCredential",
    "keepAwake.set",
    // Reading an agent's usage is allowed from a linked machine too (plan 01a2d21c).
    "usage.consent.set",
    "usage.mappings.remove",
    "usage.mappings.set",
    "usage.prices.remove",
    "usage.prices.set",
    "usage.sources.remove",
    "usage.sources.set",
    "usage.sources.test",
    "ledger.harvest",
    "ledger.recordArtifact",
    "localModels.set",
    "localModels.test",
    "loopCommands.approve",
    "loopCommands.approveVerify",
    "loopCommands.set",
    "loopCommands.withdraw",
    "loopCommands.withdrawVerify",
    "mcp.add",
    "mcp.findDuplicates",
    "mcp.import",
    "mcp.importScan",
    "mcp.mergeDuplicates",
    "mcp.oauthClient",
    "mcp.oauthSignOut",
    "mcp.oauthStart",
    "mcp.remove",
    "mcp.setEnabled",
    "mcp.setRepositoryTransport",
    "mcp.setSecret",
    "mcp.update",
    "model.fetch",
    "model.fetchCancel",
    "machines.credentials",
    "machines.seen",
    "chat.recordRemoteChild",
    "machines.addSsh",
    "machines.sshLogin",
    "machines.testSsh",
    "machines.sshAliases",
    "machines.cancelLink",
    "machines.link",
    "machines.pending",
    "machines.requestLink",
    "machines.rename",
    "machines.unlink",
    "pairing.approve",
    "pairing.begin",
    "pairing.complete",
    "pairing.deny",
    "pairing.poll",
    "pairing.request",
    "pairing.requests",
    "pairing.subscribeRequests",
    "pairing.unsubscribeRequests",
    "path.set",
    "permissions.request",
    "phoneAccess.get",
    "phoneAccess.set",
    "relay.get",
    "relay.set",
    "webhookRelay.dismiss",
    "webhookRelay.get",
    "webhookRelay.set",
    "project.addFolder",
    "project.delete",
    "project.importWorkspace",
    "project.linkRepository",
    "project.removeFolder",
    "project.rescanFolders",
    "project.unlinkRepository",
    "repository.addFolder",
    "repository.archive",
    "repository.clone",
    "repository.cloneCancel",
    "repository.create",
    "repository.delete",
    "repository.publish",
    "repository.pullNow",
    "repository.register",
    "repository.rules.revoke",
    "repository.unarchive",
    "repository.update",
    "run.heartbeat",
    "run.hookEvent",
    "run.mcpServers",
    "run.recordSkills",
    "run.register",
    "run.setCheckout",
    "run.settle",
    "run.skills",
    "commandRuns.ask",
    "commandRuns.endStep",
    "commandRuns.setSubject",
    "commandRuns.startStep",
    "commandRuns.tag",
    "automation.state.clear",
    "automation.state.delete",
    "automation.state.set",
    "automation.createWebhook",
    "automation.deliveries",
    "automation.fireWebhook",
    "automation.rotateWebhookSecret",
    "automation.rotateWebhookToken",
    "automation.subscribeDeliveries",
    "automation.testDelivery",
    "automation.itemSource",
    "automation.testItem",
    "automation.unsubscribeDeliveries",
    "automation.updateWebhook",
    "automation.webhook",
    "automation.addAllowedCommand",
    "automation.approve",
    "automation.cancelRun",
    "automation.resumeRun",
    "automation.startRunOver",
    "automation.create",
    "automation.delete",
    "automation.duplicate",
    "automation.pruneBranches",
    "automation.removeCleanWorktrees",
    "automation.removeWorktrees",
    "automation.runNow",
    "automation.setEnabled",
    "automation.update",
    "session.beginTask",
    "session.end",
    "sessionImport.cancel",
    "sessionImport.dismissCard",
    "sessionImport.progress",
    "sessionImport.scan",
    "sessionImport.start",
    "secrets.check",
    "secrets.refresh",
    "secrets.set",
    "secrets.status",
    "settings.clear",
    "settings.clearOverrides",
    "settings.set",
    "settings.worktrees.reset",
    "settings.worktrees.set",
    "skills.setHidden",
    "agents.update",
    "host.stopRun",
    "storage.reclaim",
    "storage.retentionPreview",
    "system.shutdown",
    "textgen.draftIssue",
    "textgen.set",
    "textgen.test",
    "updates.apply",
    "updates.check",
    "wake.set",
    "actions.approveShared",
    "actions.revokeShared",
    "actions.setSharedHidden",
    "actions.setSharedShortcut",
    "worktree.approveCommand",
    "worktree.revokeCommand",
    "worktrees.cleanupNow",
];

/// The lists a device holding `scopes` may call.
fn device_lists(scopes: DeviceScopes) -> Vec<&'static [&'static str]> {
    let mut lists = vec![DEVICE_READ];
    for (scope, list) in [
        (DeviceScope::Operate, DEVICE_OPERATE),
        (DeviceScope::Terminal, DEVICE_TERMINAL),
        (DeviceScope::Admin, DEVICE_ADMIN),
    ] {
        if scopes.contains(scope) {
            lists.push(list);
        }
    }
    lists
}

/// The methods of `module` a device holding `scopes` may call. The others are not registered, so
/// a call is `method not found`.
pub(crate) fn device_methods(
    mut module: jsonrpsee::RpcModule<crate::Service>,
    scopes: DeviceScopes,
) -> jsonrpsee::Methods {
    let lists = device_lists(scopes);
    let others: Vec<&'static str> = module
        .method_names()
        .filter(|name| !lists.iter().any(|list| list.contains(name)))
        .collect();
    for name in others {
        module.remove_method(name);
    }
    module.into()
}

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

    /// The names of `methods` that do something: the former ones only say to update.
    fn working(methods: &jsonrpsee::Methods) -> Vec<&'static str> {
        methods
            .method_names()
            .filter(|name| !crate::former_methods::FORMER.contains(name))
            .collect()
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
        for name in working(&local) {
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
        let names = working(&local);
        for name in tiered().chain(AGENT_DENIED.iter().copied()) {
            anyhow::ensure!(names.contains(&name), "{name} is not a method");
        }
        Ok(())
    }

    #[test]
    fn a_read_only_agent_cannot_reach_a_linked_machine() {
        // Its token is how `send_chat_message` connects there, and what records the child.
        for method in [
            "machines.credentials",
            "machines.seen",
            "chat.recordRemoteChild",
        ] {
            assert!(!allows(AgentTier::ReadOnly, method), "{method}");
            assert!(allows(AgentTier::Launch, method), "{method}");
        }
        assert!(allows(AgentTier::ReadOnly, "chat.remoteChildren"));
    }

    fn device_lists_all() -> [(&'static str, &'static [&'static str]); 4] {
        [
            ("read", DEVICE_READ),
            ("operate", DEVICE_OPERATE),
            ("terminal", DEVICE_TERMINAL),
            ("admin", DEVICE_ADMIN),
        ]
    }

    #[tokio::test]
    async fn every_method_is_classified_for_devices() -> anyhow::Result<()> {
        let (_dir, service) = service().await?;
        let local = service.methods_for(Caller::Local)?;
        let names = working(&local);
        let mut unclassified = Vec::new();
        for name in &names {
            let scopes: Vec<&str> = device_lists_all()
                .iter()
                .filter(|(_, list)| list.contains(name))
                .map(|(scope, _)| *scope)
                .collect();
            anyhow::ensure!(
                scopes.len() <= 1,
                "{name} is in more than one scope: {scopes:?}"
            );
            if scopes.is_empty() {
                unclassified.push(*name);
            }
        }
        unclassified.sort_unstable();
        anyhow::ensure!(
            unclassified.is_empty(),
            "classify these methods for devices in DEVICE_READ, DEVICE_OPERATE, DEVICE_TERMINAL or DEVICE_ADMIN: {unclassified:?}"
        );
        for (scope, list) in device_lists_all() {
            for name in list {
                anyhow::ensure!(names.contains(name), "{name} ({scope}) is not a method");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_device_gets_exactly_its_scopes_methods() -> anyhow::Result<()> {
        use ot_api::domain::{DeviceId, DevicePreset};
        let (_dir, service) = service().await?;
        for preset in DevicePreset::ALL {
            let methods = service.methods_for_device(DeviceId::new_v7(), preset.scopes());
            let mut got = working(&methods);
            let mut want: Vec<&str> = device_lists_all()
                .iter()
                .filter(|(scope, _)| {
                    let scope = DeviceScope::ALL.into_iter().find(|s| s.as_str() == *scope);
                    scope.is_some_and(|scope| preset.scopes().contains(scope))
                })
                .flat_map(|(_, list)| list.iter().copied())
                .collect();
            got.sort_unstable();
            want.sort_unstable();
            anyhow::ensure!(
                got == want,
                "{preset:?} methods differ from its scopes' lists"
            );
        }
        // A Full device has every method a local client has.
        let full = service.methods_for_device(DeviceId::new_v7(), DevicePreset::Full.scopes());
        let local = service.methods_for(Caller::Local)?;
        anyhow::ensure!(full.method_names().count() == local.method_names().count());
        Ok(())
    }

    #[tokio::test]
    async fn a_command_runs_steps_and_state_are_not_for_a_device_to_write() -> anyhow::Result<()> {
        use ot_api::domain::{AutomationId, AutomationRunId, DeviceId, DevicePreset};
        let (_dir, service) = service().await?;
        let full = service.methods_for_device(DeviceId::new_v7(), DevicePreset::Full.scopes());
        let step = serde_json::json!({
            "runId": AutomationRunId::new_v7(), "name": "a", "command": "b", "pid": 1,
        });
        let end = serde_json::json!({"kind": "failed", "exitCode": 1});
        let of = serde_json::json!({"kind": "automation", "id": AutomationId::new_v7()});
        for (method, params) in [
            ("commandRuns.startStep", serde_json::json!({"step": step})),
            (
                "commandRuns.endStep",
                serde_json::json!({"step": step, "end": end}),
            ),
            (
                "automation.state.set",
                serde_json::json!({"of": of, "key": "k", "value": "v"}),
            ),
            (
                "automation.state.delete",
                serde_json::json!({"of": of, "key": "k"}),
            ),
            (
                "automation.state.clear",
                serde_json::json!({"id": of["id"]}),
            ),
        ] {
            let request = serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": method, "params": params,
            });
            let (reply, _) = full.raw_json_request(&request.to_string(), 1).await?;
            anyhow::ensure!(
                reply.get().contains("only a local client may"),
                "{method}: {reply}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn read_only_and_standard_devices_are_refused_what_they_may_not_do() -> anyhow::Result<()>
    {
        use ot_api::domain::{DeviceId, DevicePreset};
        let (_dir, service) = service().await?;
        let read_only =
            service.methods_for_device(DeviceId::new_v7(), DevicePreset::ReadOnly.scopes());
        let names: Vec<&str> = read_only.method_names().collect();
        for refused in [
            "chat.send",
            "chat.steer",
            "terminals.open",
            "terminals.openUrl",
            "terminals.input",
            "settings.set",
            "devices.input",
            "devices.button",
            "devices.change",
            "devices.fold",
            "devices.rotate",
            "devices.start",
            "devices.sources.add",
            "devices.sources.test",
            "devices.versions.update",
        ] {
            anyhow::ensure!(
                !names.contains(&refused),
                "a read-only device may call {refused}"
            );
        }
        for allowed in [
            "chat.list",
            "chat.get",
            "chat.subscribe",
            "system.ping",
            "devices.list",
            "devices.controls",
            "devices.inspect",
            "devices.stream",
        ] {
            anyhow::ensure!(
                names.contains(&allowed),
                "a read-only device may not call {allowed}"
            );
        }
        let standard =
            service.methods_for_device(DeviceId::new_v7(), DevicePreset::Standard.scopes());
        let names: Vec<&str> = standard.method_names().collect();
        anyhow::ensure!(names.contains(&"chat.send"));
        anyhow::ensure!(names.contains(&"chat.permission.respond"));
        for refused in [
            "terminals.open",
            "terminals.openUrl",
            "actions.run",
            "settings.set",
            "automation.create",
            "device.setScopes",
        ] {
            anyhow::ensure!(
                !names.contains(&refused),
                "a standard device may call {refused}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn only_a_device_with_the_terminal_scope_reaches_terminals_and_actions()
    -> anyhow::Result<()> {
        use ot_api::domain::{DeviceId, DevicePreset};
        const GUARDED: [&str; 14] = [
            "actions.create",
            "actions.delete",
            "actions.reorder",
            "actions.run",
            "actions.update",
            "terminals.clear",
            "terminals.dismiss",
            "terminals.foreground",
            "terminals.input",
            "terminals.open",
            "terminals.openUrl",
            "terminals.resize",
            "terminals.restart",
            "terminals.stop",
        ];
        let (_dir, service) = service().await?;
        let device =
            |preset: DevicePreset| service.methods_for_device(DeviceId::new_v7(), preset.scopes());
        let mut refused = vec![
            ("read-only", device(DevicePreset::ReadOnly)),
            ("standard", device(DevicePreset::Standard)),
            ("anonymous", service.methods_for(Caller::Anonymous)?),
        ];
        for tier in [AgentTier::ReadOnly, AgentTier::Launch, AgentTier::Full] {
            let caller = Caller::Agent { client: None, tier };
            refused.push(("agent", service.methods_for(caller)?));
        }
        let full = device(DevicePreset::Full);
        for method in GUARDED {
            anyhow::ensure!(full.method_names().any(|name| name == method), "{method}");
            for (who, methods) in &refused {
                anyhow::ensure!(
                    !methods.method_names().any(|name| name == method),
                    "{who} may call {method}"
                );
            }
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
            let mut got = working(&methods);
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
            "chat.secrets.add",
            "chat.secrets.answer",
            "chat.startWithSecrets",
            "chat.secrets.remove",
            "chat.snooze",
            "chat.wake",
            "pairing.begin",
            "phoneAccess.set",
            "relay.get",
            "relay.set",
            "webhookRelay.dismiss",
            "webhookRelay.get",
            "webhookRelay.set",
            "webhookRelay.dismiss",
            "webhookRelay.get",
            "webhookRelay.set",
            "secrets.check",
            "secrets.refresh",
            "secrets.set",
            "secrets.status",
            "wake.set",
            "keepAwake.get",
            "keepAwake.set",
            "power.get",
            "usage.consent.get",
            "usage.consent.set",
            "usage.limits.get",
            "usage.limits.refresh",
            "usage.mappings.remove",
            "usage.mappings.set",
            "usage.prices.list",
            "usage.prices.remove",
            "usage.prices.set",
            "usage.sources.list",
            "usage.sources.remove",
            "usage.sources.set",
            "usage.sources.test",
            "automation.approve",
            "automation.addAllowedCommand",
            "automation.removeWorktrees",
            "automation.pruneBranches",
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
            "actions.approveShared",
            "actions.revokeShared",
            "actions.setSharedHidden",
            "actions.setSharedShortcut",
            "actions.run",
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
            "terminals.openUrl",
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

    #[tokio::test]
    async fn only_a_local_client_reaches_the_one_password_settings() -> anyhow::Result<()> {
        use ot_api::domain::{DeviceId, DevicePreset};
        let (_dir, service) = service().await?;
        let mut refused = vec![(
            "full device",
            service.methods_for_device(DeviceId::new_v7(), DevicePreset::Full.scopes()),
        )];
        for tier in [AgentTier::ReadOnly, AgentTier::Launch, AgentTier::Full] {
            let caller = Caller::Agent { client: None, tier };
            refused.push(("agent", service.methods_for(caller)?));
        }
        // The second lock: the handler itself, had a list let an agent through.
        let agent = Service {
            caller: Caller::LEGACY_AGENT,
            ..service.clone()
        };
        refused.push((
            "agent past the list",
            ot_api::OtApiServer::into_rpc(agent).into(),
        ));
        for (method, params) in [
            ("secrets.status", serde_json::json!({})),
            (
                "secrets.set",
                serde_json::json!({"update": {"config": {"mode": "service_account"}}}),
            ),
            (
                "secrets.check",
                serde_json::json!({"reference": "op://a/b/c"}),
            ),
            ("secrets.refresh", serde_json::json!({})),
        ] {
            let request = serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": method, "params": params,
            })
            .to_string();
            for (who, methods) in &refused {
                let (reply, _) = methods.raw_json_request(&request, 1).await?;
                anyhow::ensure!(reply.get().contains("\"error\""), "{who}: {reply}");
                if *who != "agent" {
                    anyhow::ensure!(reply.get().contains("only a local client"), "{reply}");
                }
            }
        }
        anyhow::ensure!(!service.one_password.status().await?.set_up);
        Ok(())
    }

    #[tokio::test]
    async fn only_a_local_client_turns_keep_awake_on() -> anyhow::Result<()> {
        use ot_api::domain::{DeviceId, DevicePreset};
        let (_dir, service) = service().await?;
        let device =
            |preset: DevicePreset| service.methods_for_device(DeviceId::new_v7(), preset.scopes());
        let mut refused = vec![
            ("read-only device", device(DevicePreset::ReadOnly)),
            ("standard device", device(DevicePreset::Standard)),
            ("full device", device(DevicePreset::Full)),
            ("anonymous", service.methods_for(Caller::Anonymous)?),
        ];
        for tier in [AgentTier::ReadOnly, AgentTier::Launch, AgentTier::Full] {
            let caller = Caller::Agent { client: None, tier };
            refused.push(("agent", service.methods_for(caller)?));
        }
        let request = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "keepAwake.set",
            "params": {"update": {"enabled": true}},
        })
        .to_string();
        for (who, methods) in refused {
            let (reply, _) = methods.raw_json_request(&request, 1).await?;
            anyhow::ensure!(reply.get().contains("\"error\""), "{who}: {reply}");
            // It has the method, so the refusal must be the handler's own.
            if who == "full device" {
                anyhow::ensure!(reply.get().contains("only a local client"), "{reply}");
            }
        }
        anyhow::ensure!(!service.keep_awake_setting().enabled);

        // The hold during turns alone is a daemon setting an `admin` device may change.
        let turns = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "keepAwake.set",
            "params": {"update": {"duringTurns": false}},
        })
        .to_string();
        let (reply, _) = device(DevicePreset::Standard)
            .raw_json_request(&turns, 1)
            .await?;
        anyhow::ensure!(!reply.get().contains("\"result\""), "{reply}");
        anyhow::ensure!(service.keep_awake_setting().during_turns);
        let (reply, _) = device(DevicePreset::Full)
            .raw_json_request(&turns, 1)
            .await?;
        // The setting has an `error` field of its own, so look for the result.
        anyhow::ensure!(reply.get().contains("\"result\""), "{reply}");
        anyhow::ensure!(!service.keep_awake_setting().during_turns);
        Ok(())
    }

    #[tokio::test]
    async fn no_agent_allows_its_own_usage_to_be_read() -> anyhow::Result<()> {
        use ot_api::domain::{DeviceId, DevicePreset};
        let (_dir, service) = service().await?;
        let device =
            |preset: DevicePreset| service.methods_for_device(DeviceId::new_v7(), preset.scopes());
        let mut refused = vec![
            ("read-only device", device(DevicePreset::ReadOnly)),
            ("standard device", device(DevicePreset::Standard)),
            ("anonymous", service.methods_for(Caller::Anonymous)?),
        ];
        for tier in [AgentTier::ReadOnly, AgentTier::Launch, AgentTier::Full] {
            let caller = Caller::Agent { client: None, tier };
            refused.push(("agent", service.methods_for(caller)?));
        }
        // The second lock: the handler itself, had a list let an agent through.
        let agent = Service {
            caller: Caller::LEGACY_AGENT,
            ..service.clone()
        };
        refused.push((
            "agent past the list",
            ot_api::OtApiServer::into_rpc(agent).into(),
        ));
        for kind in ["history", "limits"] {
            let request = serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "usage.consent.set",
                "params": {"agent": "claude", "kind": kind, "allowed": true},
            })
            .to_string();
            for (who, methods) in &refused {
                let (reply, _) = methods.raw_json_request(&request, 1).await?;
                anyhow::ensure!(reply.get().contains("\"error\""), "{who}: {reply}");
            }
        }
        for consent in service.usage_consents().await? {
            anyhow::ensure!(!consent.history.is_allowed() && !consent.limits.is_allowed());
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
        for full in ["plan.delete", "automation.create", "automation.runNow"] {
            assert!(!allows(AgentTier::Launch, full), "{full} is launch");
            assert!(allows(AgentTier::Full, full), "{full} needs full");
        }
        assert!(allows(AgentTier::ReadOnly, "plan.get"));
    }

    #[tokio::test]
    async fn a_read_only_or_launch_agent_is_refused_a_theme() -> anyhow::Result<()> {
        let (dir, service) = service().await?;
        let theme = serde_json::json!({
            "name": "Dusk", "appearance": "dark", "canvas": "#101820", "accent": "#FFAA00",
        });
        let calls = [
            (
                "themes.publish",
                serde_json::json!({"json": theme.to_string()}),
            ),
            ("themes.setDefault", serde_json::json!({"id": "dusk"})),
        ];
        let folder = dir.path().join("themes");
        for tier in [AgentTier::ReadOnly, AgentTier::Launch, AgentTier::Full] {
            let methods = service.methods_for(Caller::Agent { client: None, tier })?;
            for (method, params) in &calls {
                let request = serde_json::json!({
                    "jsonrpc": "2.0", "id": 1, "method": method, "params": params,
                });
                let (reply, _) = methods.raw_json_request(&request.to_string(), 1).await?;
                let refused = reply.get().contains("\"error\"");
                anyhow::ensure!(
                    refused == (tier != AgentTier::Full),
                    "{method} as {tier:?}: {reply}"
                );
            }
            anyhow::ensure!(folder.join("dusk.json").exists() == (tier == AgentTier::Full));
        }
        // The second lock, were a method ever put in the wrong list.
        for tier in [AgentTier::ReadOnly, AgentTier::Launch] {
            let agent = service.as_caller(Caller::Agent { client: None, tier });
            anyhow::ensure!(agent.theme_writer("publish a theme").is_err());
        }
        Ok(())
    }

    #[test]
    fn only_a_full_access_agent_writes_a_theme() {
        for write in [
            "themes.publish",
            "themes.remove",
            "themes.setDefault",
            "themes.clearDefault",
        ] {
            assert!(!allows(AgentTier::ReadOnly, write), "{write} is read-only");
            assert!(!allows(AgentTier::Launch, write), "{write} is launch");
            assert!(allows(AgentTier::Full, write), "{write} needs full");
            assert!(DEVICE_ADMIN.contains(&write), "{write} needs admin");
        }
        for read in ["themes.list", "themes.read", "themes.image"] {
            assert!(allows(AgentTier::ReadOnly, read), "{read} is a read");
            assert!(DEVICE_READ.contains(&read), "{read} is a read");
        }
    }

    // The default permission mode and agent of new threads are settings (plans 01a29438, 01a2bf4f), as
    // are the automatic resume and continue.
    #[test]
    fn an_agent_of_any_tier_cannot_write_a_setting() {
        for tier in [AgentTier::ReadOnly, AgentTier::Launch, AgentTier::Full] {
            assert!(!allows(tier, "settings.set"));
            assert!(!allows(tier, "settings.clear"));
            assert!(!allows(tier, "settings.clearOverrides"));
            assert!(allows(tier, "settings.inspect"));
            // Every scope goes through these, so a project's is no way around a repository's.
            assert!(!allows(tier, "settings.worktrees.set"));
            assert!(!allows(tier, "settings.worktrees.reset"));
        }
    }

    #[test]
    fn an_agent_of_any_tier_reads_a_terminal_and_types_into_none() {
        for tier in [AgentTier::ReadOnly, AgentTier::Launch, AgentTier::Full] {
            assert!(allows(tier, "terminals.list"));
            assert!(allows(tier, "terminals.readScreen"));
            assert!(!allows(tier, "terminals.input"));
            assert!(!allows(tier, "terminals.clear"));
            assert!(!allows(tier, "terminals.openUrl"));
            assert!(!allows(tier, "terminals.subscribeOutput"));
        }
    }
}
