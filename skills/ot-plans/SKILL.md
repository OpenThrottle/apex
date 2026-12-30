---
name: ot-plans
description: >-
  OpenThrottle plans and tasks via the OT MCP server (openthrottle-apex). USE WHEN
  creating, reading or updating plans/tasks, asking what was worked on or what
  is pending, putting Plan-Id/Task-Id in a commit, recording a merged squash on
  the work ledger, or the user mentions OT, a plan or task UUID, or git–OT
  traceability. Not for executing a plan (ot-loop-apex).
metadata:
  author: openthrottle
  last-reviewed: '2026-12-29'
  version: '1.5.0'
---

# OpenThrottle plans and MCP traceability

The OT MCP server's instructions block and AGENTS.md are already in context before you read this,
free and with perfect recall. **This file carries only what neither says.** "Plans live in OT only",
the atomic batch create, `update_task` takes a UUID, GitHub-username author, the `Plan-Id:` /
`Task-Id:` footers — all injected already; restating them bills every session for nothing.

Answer OT plan content from retrieved chunks, never memory. If nothing relevant comes back, say so.

**Which server.** Use `openthrottle-apex` (apex's `ot-mcp`, holding the imported v1 data), not v1's
`openthrottle-mcp`. Some tools below exist only in v1 (the `admin` toolset, `promote_task`,
`list_sources`, `get_document`): when apex lacks one, say so and report the gap rather than falling
back to v1.

## The plan remembers the workspace it was created in

On stdio, `create_plan` / `create_plans` send your working folder as `workspacePath` automatically,
in **any** registered checkout. **You do not pass it.** Chain: folder → your registered checkouts →
`runConfigJson.workspace.repositoryId`. Precedence: a workspace already in `runConfigJson` →
explicit `workspacePath` (`""` opts out) → captured cwd → nothing. Resolved server-side; never fails
plan creation.

**The free-text `project` field is a label and does NOT link a plan to a repository** — the trap
worth knowing, because setting it looks like it should.
[Detail](https://github.com/openthrottle/monorepo/blob/main/docs/openthrottle/authoring-plans-via-mcp.md#the-plan-remembers-the-workspace-it-was-created-in).

**Filing a plan under a project by name:** `list_projects({ name })` (case-insensitive substring)
gives the id; pass it as `projectId` to `create_plan`, or use `add_plan_to_project` for an existing
plan. No match means ask before creating one (`create_project`, admin toolset) — names are not unique.

Leave `author` out: it comes from `GITHUB_USER`, else from the newest plan. The tools that read a
plan also take the short id people and branch names use (`01a2b7d4`); the ones that write need the whole one.

## Task sortOrder (execution order)

Canonical execution and list order within a plan, `UNIQUE (plan_id, sort_order)`. Plan runs, prompt
injection and every list tool sort by `sortOrder ASC, createdAt ASC`.

- **Append:** omit it — `create_tasks` assigns `MAX+1000`, `MAX+2000`, … in array order, so a batch
  keeps the order you wrote.
- **Insert mid-list:** `update_task` takes `sortOrder`; the 1000-wide gaps exist so you can land
  between two tasks without renumbering.
- **Renumber:** `reorder_plan_tasks` assigns `1000, 2000, …` in the task-id order you give.
- Schema: [`databases/openthrottle/README.md`](https://github.com/openthrottle/monorepo/blob/main/databases/openthrottle/README.md) § Task sort_order.

## Tasks a loop can do

A loop runs a plan's tasks one by one with nobody there: it can read, edit, build, test and write a
draft. It cannot commit, push, open, merge or approve a pull request, publish a release, post anything,
sign in, buy, measure something that only exists after a merge, or ask a person to decide. One such task
blocks the run and every task after it. So before you create the tasks:

- Settle a decision now, by asking the user, or write the default into the task and say it is one.
- Turn a step only a person can take into its preparation ("write the release notes draft"), and put the
  step itself in the plan's description under `## For you, after the loop`, never as a task.
- Do not write "open the PR" or "wait for CI" as a task: the runner opens the PR after the last one.

## Task requirements

For a plan a headless loop will run, do not write "`cargo xtask validate-task` passes" or
"`cargo xtask ci` passes" as a task requirement: the loop runs the repository's validation after
each task and the final list on the last, so the agent need not (and, told to, wastes minutes
running them itself).

When a task must be checked in the running app (a screen, a layout, anything a test or rendered
HTML cannot prove), add the exact item `screenshot` to its `requirements`. The loop then tells the
agent to record one with `record_artifact` (type `screenshot`), keeps a copy, shows it on the task in
the app, and lists the task as not verified in the PR if none was recorded. Only that item counts:
the loop never guesses a screenshot from the task's text, so "check it in the app" in a description
asks for nothing.

A repository that can run its own app declares how in `.openthrottle/ot-loop.json`:
`"verify": { "commands": ["cargo xtask verify-app"], "about": "…" }` (each command a prefix the
agent may run with more arguments; `about` goes into the prompt as written). Once the user approves
it in the app (changing either field asks again), a `screenshot` task is told to run one, and every
image it leaves in `$OT_SCREENSHOT_DIR` is recorded on the task with no `record_artifact` call.
Without a `verify` block, write the task so the agent can reach the app some other way.

## Task wave (concurrency layer) — set it while you author

`wave` is a nullable integer, `>= 1`, that groups a contiguous `sortOrder` run as the plan's claim
that those tasks **may** be worked concurrently. It is not a dependency graph, it does not reorder
anything, and nothing executes tasks in parallel from it today — see
[docs/openthrottle/task-wave-encoding.md](https://github.com/openthrottle/monorepo/blob/main/docs/openthrottle/task-wave-encoding.md).

- **Set it in the same `create_tasks` call, or it will likely never get set.** `create_tasks` is one
  atomic batch — the tasks in it have no ids yet, so there is no cheap second pass. Decide grouping
  in the same breath you decide `sortOrder`, per item in the array.
- **Same wave number = may run together.** Give independent tasks (disjoint files, no shared
  invariant) the same `wave`; give a task that must run alone its own `wave` or leave it `null`.
- **Omit it when you don't know, or when the plan is genuinely sequential.** `null` (the default) is
  always safe: it means "runs alone, in `sortOrder` position" — the same behavior every plan had
  before this field existed.
- **Never `0`.** Waves number densely from `1`.
- **Hook tasks are never waved.** Leave `wave` unset on a lifecycle hook task (created from the UI or the `addHook` GraphQL mutation; there is no MCP tool for it).
- **Update later with `update_task`** if you didn't decide at creation time — passing `null` clears it
  back to unassigned.

## Gotchas

- **Only known tags attach.** `create_plan` / `create_plans` `tags` accept system tags (`follow-up`) and tags already in the caller's skill-tag vocabulary. Anything else is dropped and reported in `tagFailures` (`Unknown tag "skills": not in the caller's skill-tag vocabulary`) while the plan is still created. Adding a vocabulary tag needs the MCP `admin` toolset. Read `tagFailures` after every create.
- **Give `semantic_search` a small `limit` (3-5).** Each chunk carries its full content: `limit: 12` has returned about 80,000 characters and overflowed the tool result.
- **"What did I work on yesterday / last 7 days"** → `get_activity_by_date`, taking either `date`
  (`YYYY-MM-DD`) for one day or `daysBack` (1–365) for a window.
- **"The backlog" means `PENDING`** — default `list_plans_by_status` to it when no status is named.
- **`PROMOTED` is written by `promote_task`, never by hand** — "not finished here; the work continued as its own plan". It is resolved and terminal but not complete, so do not count it as delivered work. [Semantics](https://github.com/openthrottle/monorepo/blob/main/docs/openthrottle/authoring-plans-via-mcp.md#what-promoted-means).

## Authoring vs running

Infer `author` and `category` from context when absent, and confirm a provided `category` actually
fits. Report created ids so the user can act on them.

**Report the outcome in the same step** (`ot` only checks the line, and otd's usage scan reads it from this transcript): once the write lands or the question is answered,
send `success`; `error` if the MCP refused or failed it; `abandoned` if the request turned out not
to be OT work. Once per request, not per tool call.

```bash
if command -v ot >/dev/null 2>&1; then ot skill-usage outcome --skill ot-plans --outcome success; fi
```

**Never start executing a plan or task unless explicitly told to** — authoring and running are
separate requests. The per-task discipline, when you are told to run one, is canonical in
the `ot-loop-apex` skill § The loop; do not restate it here.

## Follow-ups and session kickoff

AGENTS.md states the rule (follow-ups are `PENDING` plans tagged `follow-up`; a kickoff brief is `/ot-loop-apex <planUuid>`). What it omits:

- **Evidence goes in the description.** Name the originating plan id (if any) and what motivated the follow-up — the file and line, the failing output, the review comment. A follow-up with no evidence is a hunch, and the next session cannot check it.
- **`follow-up` is a platform system tag**, accepted from any caller without being in your skill-tag vocabulary — do not `add_skill_tag` it (an agent token lacks `settings:write`). `add_plan_tag(planId, 'follow-up')` after the fact needs the MCP `admin` toolset. Best-effort: a tag that fails comes back in `tagFailures` and never blocks filing.
- **Filing is not starting:** [§ Authoring vs running](#authoring-vs-running) still holds.

**When to do it here instead.** If the follow-up acts directly on what this session just found and
nothing else is in flight here (no unfinished change, no open PR for other work), doing it in this
session is cheaper than a new one rediscovering it. It still gets a plan first — append tasks to
the current plan with `create_tasks` when it belongs there, otherwise file a new one — so its
commits carry `Plan-Id:` / `Task-Id:`.

## Work ledger

This section owns the work-ledger text; `ot-loop-apex` points here.

- **On COMPLETED:** pass `headSha` and `prNumber` to `settle_plan_run` when the PR opens. The server resolves `owner/repo` from the run's checkout and writes the `git_commit` and `pull_request` artifacts itself.
- **The artifact lands `unverified`.** After merge a verifier maps the branch sha to the landed squash commit and promotes it to `landed`/`verified`; the activity tools align with **landed** commits. A fresh artifact not yet landed is the expected intermediate state, not a reason to re-record it.
- **Backstop:** an hourly harvest adopts work from `Plan-Id:` footers on each default branch, covering a run that died before opening a PR.
- **Manual fallback only:** `attach_session_subject` (planId, optional taskId), then `record_artifact` (`git_commit`, `{repo, sha}`) under an open session — one artifact per merged commit.
- **Merge queue:** `gh pr merge --auto` only enqueues. Do not call a PR merged until `gh pr view <n> --json mergedAt,mergeCommit` shows `mergedAt`. With the manual fallback, record the landed squash sha, never the pushed branch head.

## Cross-links

- **Commits:** `github-commit` · **Execution:** `ot-loop-apex`
