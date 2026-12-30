# ot-mcp

The MCP server for agents (ADR-03): Rust, `rmcp`, over stdio. It is a thin client of `otd`: every tool is a
call (or a few) on the daemon's JSON-RPC API through `ot-client`, and it never opens the database. It
serves v1 `openthrottle-mcp`'s core-loop tools (ADR-06) under v1's names, argument shapes and result keys
(`{plan}`, `{tasks}`, `{run}`, `{claim: {messages}}`, ...), so the `ot-plans` and `ot-loop-apex` skills keep working.

## Finding the daemon

`ot-mcp` connects to `otd`'s Unix socket, in this order:

1. `--socket <path>`
2. `$OTD_SOCKET` (the variable `otd` and `ot hook` read too)
3. `~/.openthrottle/apex/otd.sock`, where `otd` listens when it is started without `--socket` (ADR-13)

It connects on the first tool call and again after a lost connection, so it starts, and lists its tools,
before the daemon is up; a tool then fails with `could not reach otd at <path>`. A Unix socket path must be
shorter than `SUN_LEN` (104 bytes on macOS): a deep scratch directory cannot hold one.

## Registering it

With the macOS app installed, run:

```bash
ot mcp install                 # Claude Code and Codex, whichever are installed
ot mcp install --client claude # one client
ot mcp status [--json]         # connected, stale, customised, not connected or client missing
ot mcp repair                  # re-point a stale entry at this app (the app runs it at every launch)
ot mcp uninstall
```

This registers `openthrottle-apex` at user scope (`claude mcp add --scope user`, `codex mcp add`) with the
canonical path of the app's own `ot-mcp`, never a symlink to it. `install` replaces an entry with another
command. `repair` only re-registers an entry that points at an `OpenThrottle.app/Contents/MacOS/ot-mcp`
which is no longer this app's, never creates one and never touches a customised one. A client that is not
installed is skipped. The clients are looked up on the daemon's PATH (`ot path show`) first, then on the
process's, and `OT_CLAUDE_BIN` / `OT_CODEX_BIN` override the lookup.

To register by hand, for example a build you made yourself (`cargo build --release -p ot-mcp`), use the
absolute path.

**Claude Code** (verified: `claude mcp list` shows it connected):

```bash
claude mcp add --scope user openthrottle-apex -- /abs/path/to/ot-mcp
# a daemon on a non-default socket:
claude mcp add --scope user openthrottle-apex -e OTD_SOCKET=/path/to/otd.sock -- /abs/path/to/ot-mcp
```

Put the name before `-e`: `-e` takes several values and would swallow it. `--scope project` writes
`.mcp.json` instead, and Claude Code asks for approval before it starts a project server. The equivalent
stanza:

```json
{ "mcpServers": { "openthrottle-apex": {
  "type": "stdio", "command": "/abs/path/to/ot-mcp", "args": [],
  "env": { "OTD_SOCKET": "/path/to/otd.sock" } } } }
```

In this repo `.mcp.json` is generated from `.agents/agent-config.json` (`cargo xtask agent-config`); add
the server there rather than editing the file, once `ot-mcp` is installed at a stable path.

**Gemini** (verified: `gemini mcp list` shows it connected): `gemini mcp add --scope user openthrottle-apex
-e OTD_SOCKET=/path/to/otd.sock /abs/path/to/ot-mcp`.

**Codex** (registration verified, not a live connection): `codex mcp add openthrottle-apex --env
OTD_SOCKET=/path/to/otd.sock -- /abs/path/to/ot-mcp`, which writes `[mcp_servers.openthrottle-apex]` in
`~/.codex/config.toml`.

The agent driver for `register_plan_run` is detected from the launching harness (`CLAUDECODE`, `CODEX_*`,
`GEMINI_CLI`); a driver passed explicitly is used only when detection finds nothing.

## Tools

In scope, all implemented: `create_plan`, `create_plans`, `get_plan`, `list_plans_by_status`, `update_plan`,
`delete_plan`, `create_task`, `create_tasks`, `get_task`, `get_tasks_by_plan_id`,
`get_remaining_tasks_for_plan`, `get_next_task`, `list_tasks_by_category`, `update_task`, `delete_task`,
`reorder_plan_tasks`, `register_plan_run`, `settle_plan_run`, `register_plan_run_worktree_checkout`,
`get_plan_runs`, `get_loop_commands` (`planId`, optional `worktreePath`: the resolved setup, validation and final lists with source, approval and `timeoutMinutes`, read-only, defaulting to the worktree of the plan's latest unsettled run, with `{taskStartSha}` left for the caller), `get_activity_by_date`, `get_last_activity`, `begin_task_session`,
`attach_session_subject`, `end_session`, `get_work_sessions`, `record_artifact`, `append_plan_output`, `get_plan_output`, `delete_plan_output`, `post_plan_message`,
`claim_plan_messages`, `create_note`, `get_note`, `list_notes`, `update_note`, `delete_note`,
`semantic_search`, `get_skill_usage` (optional `daysBack`, 1-365, default 30, and `agent`, `claude` or `codex`: per skill, calls, outcomes including `none`, and how each was called, with the calls and outcomes of each agent, read from the agents' transcripts, plan 01a25698), `get_task_outcomes` (optional `daysBack`, 1-365, default 30, and `repositoryId`: finished loop tasks overall, per model and per category, with task count, total and median cost, median turns, median wall time and the share whose first pass passed its gate first time, after a fix, or failed; a cost, turn count or token count the driver did not report is left out of totals and medians, never counted as zero, plan 01a28f12), `list_chats`, `get_chat`, `delegate_chat`, `delegate_task`, `delegate_plan`, `delegate_chain`, `send_chat_message`, `wait_for_chat`, `get_events`, `health`, `auth_status`, and the projects tools (ADR-25): `list_projects`, `get_project`,
`create_project`, `update_project`, `add_plan_to_project`, `remove_plan_from_project`, `get_project_plans`,
`list_repositories`, `list_host_directories`, `add_repository_folder` (`path`, optional `initialise` to `git init` a folder that is not a repository), `clone_repository` (`url`, or `kind` + `owner` + `name` with optional `host`; optional `destination` and `timeoutSeconds`: clones, waits and registers it, or answers `already` for a repository whose folder exists), `create_repository` (`name`, optional `destination`: makes the folder, `git init`, a README and the first commit, and registers it; never publishes, that is the user's). `create_plan`, `create_plans`, `update_plan` and `list_plans_by_status` take `projectId`.
Project folders and per-repository changes (OT plan a2a61f62): `add_project_folder`, `import_project_workspace` (`projectId`, absolute `path`), `list_project_folders`, `rescan_project_folders` (`projectId`), `get_chat_changes` (`chatId`, optional `base` `mergeBase`|`head`, `includeHunks`, `maxLines`: hunks are off by default and capped, with `truncated` saying when lines were cut) `rewind_chat_preview` (`chatId`, `turnId`; returns a `rewindToken`) and `rewind_chat` (`chatId`, `turnId`, `rewindToken`, optional `dropPushedCommits`, `primaryCheckouts`; it runs only when a fresh preview still matches the token, and needs the full agent tier). There is no tool for removing a folder, committing, pushing, opening a pull request or the worktree commands: `otd` refuses an agent those (`AGENT_DENIED` in `crates/service/src/agent.rs`), and the user does them from the app or `ot project folders remove`.
Project context (OT plan 3ec070a7): `list_project_context` (`projectId`), `get_project_context_item` (`id`: the item with its text), `add_project_context_item` (`projectId`, `kind` `spec`|`design`|`thread`, `title`, exactly one of `body`, `repoFile` (with `repositoryId` when the project has several), `url` or `chat`; the item starts with `feedsPlans` off, and only the user switches it on) and `get_plan_context` (`planId`: the items the plan's prompts get, and its overrides). Adding needs the launch tier. Editing, deleting, refreshing and a plan's overrides stay the user's, in the app or with `ot project context` / `ot plan context`.
Avatars are a UI job and stay out of MCP.

Out of scope (ADR-06): the admin toolset (tags, skill availability, tag-action rules), agents and blog
toolsets, `reorder_project_plans` and project favorites (ADR-25 leaves them out; the task tools
still accept and ignore `project` / `projectId`), `get_document` and `list_sources` (apex indexes
whole entities, not addressable chunks), `code_search`, `draft_git_text` and `promote_task`.

## Driving chats from outside (plan 01a23a7f)

An outside agent (Claude Code, Codex, a script through `ot thread`) can do with a chat what a person in
the app does, short of answering its prompts:

- **`list_chats` / `get_chat`** find and read chats; **`delegate_chat`** starts a new one for free-form
  work, and **`delegate_task`** (`taskId` required) starts one bound to an OT task, which goes
  `IN_PROGRESS` as it starts and `COMPLETED` when its turn finishes cleanly.
- **`delegate_plan`** (`planId`) and **`delegate_chain`** (`name`, then `planIds` for a line or
  `tree` for a tree, each plan with the `parentPlanId` it stacks on; optional `stack`,
  `onFailure`) start a child loop or chain from the loop the agent runs in (`OT_LOOP_ID`, or
  `parentLoopId`). The parent never waits for them; depth is limited to 2 and a loop has at most 5
  children (plan 01a25266).
- **`send_chat_message`** (`chat`: id or `openthrottle://chat/<uuid>` link, `prompt`, optional `machine`, `model`,
  `effort`, `wait`, `timeoutSeconds`) messages an existing chat. It runs now when the chat is idle and
  queues behind the running turn otherwise (`queued`). `otd` refuses an agent's send that names no chat or
  sets the driver, access, targets, worktree, plan or subject: an agent cannot lift a chat above the access
  the user gave it, or point it at another checkout.
- **`wait_for_chat`** (`chat`, optional `machine`, `turnId`, `timeoutSeconds`: default 600, at most 7200, 0 looks
  once) returns `state`: `settled` (with `status`, `outcome` and `reply`), `awaitingInput` (a running turn
  waits on a tool approval or a question: `input`, `requestId` and the `request` itself; the user answers it
  in the app) or `timedOut`. Without `turnId` it waits on the chat's newest turn. `machine` (on these tools and `get_chat`) names a linked machine, or the chat
  link ends `?machine=<name>`: the chat is there, and a chat `delegate_chat` started there is also listed by the parent's `get_chat`.
- **`get_events`** (optional `machine`, `since`, `kinds`, `chat`, `planId`, `limit`) reads `otd`'s durable feed,
  oldest first: `turnSettled`, `inputRequested` (`approval` or `question`), `prOpened` and `runSettled`.
  Call it once without `since` for a cursor, then pass each answer's `next` back: nothing is repeated or
  skipped, for as long as the log keeps events (30 days). A plan's chats count as the plan's.

The feed is also the resource **`openthrottle://events`**. A client that subscribes to it
(`subscriptions/listen`, or the legacy `resources/subscribe`) gets `notifications/resources/updated` when
new events land, then reads the resource (the newest 50 since this server first looked, with `next`) or
calls `get_events`. `otd` has no push for the feed, so a subscription polls it every two seconds.

## Reading terminals (plan 01a2445b)

**`list_terminals`** and **`read_terminal`** (`terminalId`, optional `scrollbackLines`) let an agent read what
one of the user's terminals shows, as plain text, through `terminals.list` and `terminals.readScreen`. Both
are in `AGENT_READ` for every tier, like a chat transcript. Every other `terminals.*` method (input, open,
restart, stop, resize, search, the live subscriptions) stays out of `otd`'s agent surface, so an agent never
types into a terminal.

## The browser server (plan 01a25310)

`ot-mcp --browser` serves only the browser tools over stdio, with none of the OT tools: `open`, `read_text`,
`screenshot`, `click`, `type`, `list_tabs`, `switch_tab`, `close_tab`. `otd` offers it to agents as the `browser`
instance (`mcp__browser__<tool>`; `McpContext::browser_instance`). It asks `otd` for the browser (`browser.ensure`,
which starts it on the dedicated profile) and drives it over DevTools; each process opens, lists and closes only its own
tabs. Page text and images are untrusted: text results are wrapped in `<page-content url="...">` with a reminder that
follows. It opens only `http` and `https` and has no file, shell or download tool.

The server is in a thread's tools when the user turned the Browser switch on for that thread (`chat.browser`,
off by default, never set by an agent), and in a loop run's when the user approved the repository's
`.openthrottle/browser.json`; a run's server is also held to that list (`--run-grant`). The global
`browser.allowedSites` setting (empty: no further limit) limits both: each
session reads the list from `browser.ensure` when it connects. `open` refuses a host outside it, naming the host;
a tab's top-level navigations after that (a clicked link, a redirect) are paused with `Fetch.enable` and failed
with `BlockedByClient` when the host is not on the list, while subframes and allowed hosts go on. The next result for
that tab says which host was refused. With an empty list no `Fetch` is enabled. A site entry allows the host and its
subdomains.

## The devices server (plan 01a2a1bd)

`ot-mcp --devices` serves only the device tools: `device_list`, `device_open`, `device_screenshot`, `device_inspect`,
`device_tap`, `device_swipe`, `device_type`, `device_press`, `device_rotate`, `device_install`, `device_launch` and
`device_close`. Each is one call of `otd`'s `devices.agent.list` or `devices.agent.act`; it never runs `simctl` or `adb`. What a
device shows is wrapped as untrusted, with a reminder that follows. `otd` offers it as the `devices` instance, with the turn's grant in
`OT_DEVICES_GRANT`, while Settings › Devices › Agents can use devices and the thread's Devices switch are both on. A loop
run never has it. `ot device` is the same for agents that take no MCP servers ([docs/devices.md](../../docs/devices.md)).

## Toolsets

The tools are grouped into a core that is always on and ten optional toolsets (plan 01a28f12). Every
optional set is on by default, so a client that starts `ot-mcp` with no `--toolsets` sees every tool. The
value of `--toolsets` (or `OPENTHROTTLE_MCP_TOOLSETS`) is a comma-separated list applied to the defaults,
left to right: a name or `all` turns a toolset on, `-name` turns it off, `none` turns every optional set off
and leaves the core (`none,issues` is the core and the issue tools). An unknown name fails the start and
lists the valid ones. When a set is off, the server's instructions name it and say how to turn it on.

| Toolset | Tools |
| --- | --- |
| core (always on, 42) | plans: `create_plan`, `create_plans`, `get_plan`, `update_plan`, `delete_plan`, `list_plans_by_status`, `link_plan_issue`; tasks: `create_task`, `create_tasks`, `get_task`, `update_task`, `delete_task`, `get_tasks_by_plan_id`, `get_remaining_tasks_for_plan`, `get_next_task`, `list_tasks_by_category`, `reorder_plan_tasks`; plan output and messages: `append_plan_output`, `get_plan_output`, `delete_plan_output`, `post_plan_message`, `claim_plan_messages`; plan runs: `register_plan_run`, `register_plan_run_worktree_checkout`, `settle_plan_run`, `get_plan_runs`, `get_loop_commands`; the work ledger: `begin_task_session`, `attach_session_subject`, `end_session`, `get_work_sessions`, `record_artifact`; context: `get_plan_context`, `list_project_context`, `get_project_context_item`, `add_project_context_item`, `promote_plan_context_item`; `semantic_search`, `health`, `auth_status`, `show_visual`, `check_visual` |
| `issues` (12) | `create_issue`, `get_issue`, `update_issue`, `set_issue_labels`, `set_issue_assignees`, `list_issue_labels`, `list_issue_assignees`, `list_issue_transitions`, `transition_issue`, `close_issue`, `reopen_issue`, `comment_on_issue` |
| `projects` (16) | `list_projects`, `get_project`, `create_project`, `update_project`, `add_plan_to_project`, `remove_plan_from_project`, `get_project_plans`, `add_project_folder`, `list_project_folders`, `import_project_workspace`, `rescan_project_folders`, `list_repositories`, `list_host_directories`, `add_repository_folder`, `clone_repository`, `create_repository` |
| `chats` (7) | `list_chats`, `get_chat`, `get_chat_changes`, `rewind_chat_preview`, `rewind_chat`, `send_chat_message`, `wait_for_chat` |
| `delegation` (4) | `delegate_chat`, `delegate_task`, `delegate_plan`, `delegate_chain` |
| `scheduling` (5) | `create_scheduled_job`, `list_scheduled_jobs`, `update_scheduled_job`, `delete_scheduled_job`, `run_scheduled_job_now` |
| `notes` (5) | `create_note`, `get_note`, `list_notes`, `update_note`, `delete_note` |
| `terminals` (2) | `list_terminals`, `read_terminal` |
| `activity` (5) | `get_activity_by_date`, `get_last_activity`, `get_events`, `get_task_outcomes`, `get_skill_usage` |
| `pullrequests` (8) | `list_pull_requests`, `get_pull_request`, `get_pull_request_diff`, `get_pull_request_threads`, `open_pull_request`, `comment_on_pull_request`, `review_pull_request`, `merge_pull_request` |
| `themes` (4) | `list_themes`, `get_theme`, `publish_theme`, `set_theme` |

The groups are `MODULES` in `src/tools/mod.rs`; `tests/it/toolsets.rs` pins each one's tools. The sets and
their grammar are `McpToolsets` in `ot-domain`, which otd reads too.

What otd passes to the built-in server (always as `--toolsets`, since it never hands a server an
`OPENTHROTTLE_` variable): nothing for a thread or a scheduled run's chat, so every set; `none` for a loop run,
widened by the plan's `run.mcpToolsets` (`"issues,activity"`, applied after `none`); and `none` for a
delegated chat, widened by the `toolsets` argument of `delegate_chat` / `delegate_task`, which may only name
sets the parent has. A loop run's output says which it got (`[mcp] OpenThrottle tools: …`).

An interactive session is not started by otd: its registration (`openthrottle-apex` at user scope) passes no
`--toolsets`, so it keeps every tool. Add `"args": ["--toolsets", "-issues,-terminals"]` (or any list above)
to that registration to show it fewer.

**`themes`** (plan 01a2c5ba): the colour themes `otd` publishes to the apps ([docs/themes.md](../../docs/themes.md)).
`list_themes` and `get_theme` are every tier's. `publish_theme` (`theme`, an object in the short or the full form; optional
`imagePath`) and `set_theme` (`id`) need the full tier and, in a
thread (`OT_CHAT_ID`), the thread at Full access; with less the tool says why. A theme's CSS waits for the user on
each device. Clearing the default and removing a theme are `ot theme clear` and `ot theme remove`.

**`pullrequests`** (plan 01a2a1b0): list and read pull requests, their diffs and review threads, open a
thread's pull request, comment, submit a review with line comments, and merge, on every forge `ot-issues`
drives (GitHub, GitLab, Forgejo/Gitea, Azure DevOps). Name it in `--toolsets` to turn it on, `-pullrequests` to
turn it off (`none,pullrequests` for a loop run via `run.mcpToolsets`). Every call goes through `otd`, which
acts with the forge sign-in it holds: the agent never sees a token.

- Reads are `pullRequests.search`, `get` and `capabilities` (`AGENT_READ`, every tier). `get_pull_request`
  leaves out patches and threads; `get_pull_request_diff` and `get_pull_request_threads` return them.
  `repositoryId` comes from `list_pull_requests` or `list_repositories`.
- `list_pull_requests` answers a page at a time: `limit` rows (50 by default, 100 at most) and, when there
  are more, a `next` to pass as `cursor` with the same filters.
- `open_pull_request` is `chat.openPullRequest` on the agent's own thread (`OT_CHAT_ID`, or `chatId`), at the
  launch tier. A push that would run Git hooks below full access is not made; the result names them.
- Comments, replies, resolving a thread and reviews are `pullRequests.agentWrite` (launch tier), which accepts
  only those and a merge. Close, reopen, auto-merge, stacks, saved views and drafts stay the user's
  (`AGENT_DENIED`).
- **`merge_pull_request` respects the thread's access level.** At full access it merges. Below it, `otd` puts a
  permission card (`merge_pull_request`, with the pull request, method and commit message) in the thread's
  running turn and waits for the user's answer; a decline, no answer in 30 minutes, no running turn to ask in,
  or no thread at all merges nothing, and the tool says `merged: false` and why. It works the same for every
  driver, since the card is `otd`'s, not the agent CLI's.

`tests/it/pull_requests.rs` runs every tool against `otd --forge fake`.

**`scheduling`** (plan 9be2c046): `create_scheduled_job`, `list_scheduled_jobs`, `update_scheduled_job`,
`delete_scheduled_job`, `run_scheduled_job_now`, each a call on `scheduling.*`. The guardrails are `otd`'s, not
this binary's: `ot-mcp` connects on the daemon's agent path (`/agent` on the Unix socket), and `otd` then

- requires an `idempotencyKey` on create (a retry returns the first schedule);
- holds what an agent creates **disabled** with `approvalState: pending` (`createdVia: mcp`) until the user
  approves it in an app; a pending schedule cannot be enabled or run, "run now" included, and an agent's edit
  takes an approved one back to pending;
- serves an agent only the methods `ot-mcp` calls (an allowlist, `crates/service/src/agent.rs`), so pairing,
  phone access, wake, worktree cleanup and the like are not reachable from it;
- lets "run now" start only an approved schedule an agent created, never one of the user's own;
- refuses full access, and caps agent-made schedules at 10 live ones;
- lets an agent change, delete or run only schedules it created; `scheduling.approve`, `setEnabled`,
  `duplicate` and `cancelRun` are not in its method set. There is no approve tool.

The socket's file mode is still the only authentication, so this limits what the MCP can send; it is not a
sandbox against a process that opens the socket itself and skips the agent path.

## Where apex differs from v1

- **Heartbeat.** v1's interactive runs never went stale. In apex `otd` settles an interactive run `STALE`
  after 15 minutes without a heartbeat, so `ot-mcp` heartbeats a registered run in the background until it
  settles. An agent that dies stops beating and its run goes `STALE` by itself.
- **Batches.** `create_plans` / `create_tasks` validate every item first, then call the daemon's
  `plan.createMany` / `task.createMany`, which create them in one transaction: a failing item leaves nothing behind.
- **Sessions.** v1 kept the open work session in the MCP process, and so does `ot-mcp`: `end_session` and
  `record_artifact` take no session id. Apex sessions are per task, so `attach_session_subject` with a
  `taskId` opens one.
- **Artifacts.** `record_artifact` records `git_commit` and `pull_request` (the ledger's kinds);
  `{repo: "owner/repo"}` is matched against registered repositories' remotes.
- **Activity.** `get_activity_by_date` / `get_last_activity` keep v1's arguments and `{activity}` /
  `{result}` keys; days are UTC, `daysBack` is clamped to 1-365, and `limit` (at most 500) / `offset` page the
  rows of every kind together. Differences: times are Unix milliseconds, not ISO strings; output chunk ids
  are numbers; a commit's `createdAt` is when the ledger recorded it (apex stores no commit time) and its
  `message` is always `null` (apex stores no messages); `repo` is `owner/repo` from the repository's
  remote, else its name; only `git_commit` artifacts count as commits, not pull requests. The result also
  carries `plansUpdated`, `sessions` and `runs` (v1 has none), so `totalCount` and paging include them;
  a run counts when it settles, or when it starts while open. `get_last_activity` with a `taskId` scopes
  the commit and the output chunk to that task too (v1 scoped only the commit), and only considers tasks
  of the given plan.
- **Plan tags.** `create_plan` / `create_plans` attach `tags` in the same transaction as the plan (a
  plan row and its `plan_tags` rows commit together). A tag is a kebab-case slug as in v1
  (`^[a-z0-9]+(-[a-z0-9]+)*$`); apex has no tag vocabulary, so any such slug attaches (dimension
  `domain`, source `agent`) and only a malformed one comes back in `tagFailures` (for `create_plans`,
  `{plan: <index>, tag, reason}`; the plan is still created). `get_plan` returns `plan.tags` as
  `[{tag, dimension, source}]`, as v1 does; an idempotent replay of an existing `id` attaches nothing.
  Not kept: the tag admin tools, task tags, tag-action rules and tags in `list_plans_by_status`.
- **Not kept.** `FEEDBACK` messages, message
  `author` / `taskId`, moving a task to another plan, and a session `summary` (`end_session` keeps it as a
  plan output line).

## Tests

`tests/it/session.rs` starts a real `otd` on a temporary data directory (Unix socket, no model, no network),
spawns this binary over stdio with an `rmcp` client, lists the tools and calls every one, checking each
result's shape. It runs under `cargo nextest run --workspace`.
