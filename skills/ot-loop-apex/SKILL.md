---
name: ot-loop-apex
description: >-
  Drive one OpenThrottle plan in the apex repo to a PR, a task at a time in an
  isolated worktree, through apex's own MCP server. USE WHEN the user runs
  /ot-loop-apex <planId> or /ot-loop <planId> in apex, says "loop over plan <id>",
  or wants an apex plan executed autonomously. Not for authoring plans (ot-plans)
  or the headless OT Loop job (crates/loop).
# Claude Code reads argument-hint and arguments for slash-command argument substitution (`$planId` in the body).
argument-hint: <planId>
# Same reason: declares the $planId argument for Claude Code's substitution.
arguments:
  planId: string
metadata:
  author: openthrottle
  last-reviewed: '2026-12-19'
  version: '1.3.0'
---

`$planId` is the only argument. If it is not an OpenThrottle plan or task id, stop and say so.

Work OpenThrottle plan **`$planId`** in apex with the built-in **`/loop`**: one task at a time, OT
status kept in sync, progress narrated to the plan's output, and one PR when the plan is done. Every
OT call goes to apex's MCP server (`openthrottle-apex`), never v1's.

This is apex's version of the monorepo's `ot-loop`. The OT discipline is the same; the build,
validation and teardown steps are apex's.

## Setup (once, before the loop)

1. **Read the plan and tasks:** `get_plan(planId)` and `get_tasks_by_plan_id(planId)`. The list is
   for reading (step 2's decision, the order: fix a wrong one with `reorder_plan_tasks`, never by
   deleting and recreating). It is not the work queue: the loop asks for each task.
2. **Decide whether the plan ships code.** If no task will change a tracked file (an audit, a
   review, OT-only work), this is a **no-files run**: no worktree, no validation beyond what a task
   asks for, and of [§ Finishing](#finishing) only step 1 and a settle without `headSha` /
   `prNumber`.
3. **Check free disk space**: `bash scripts/check-disk-space.sh` from this skill's folder. A
   worktree's `target.noindex/` grows to 13–26 GB, and a run that fills the disk dies mid-task with its work
   uncommitted. On exit 1, stop before any task starts: post the script's lines with
   `append_plan_output`, `register_plan_run`, at once `settle_plan_run(planRunId, 'FAILED')`, and
   end with the same numbers. The plan keeps its status. Never lower the threshold
   (`LOOP_MIN_FREE_GB`, default 30) or build in the base checkout to get around it.
4. **Check Screen Recording**, only on macOS and only when an unresolved task from step 1 has the
   requirement `screenshot` (trimmed, any case, as `Task::needs_screenshot`): run
   `cargo xtask verify-app --check-access` from the repository root. It checks this session's own
   process, which is the one macOS asks when verify-app captures, not otd (that one only when otd
   launched you). On a non-zero exit, stop before any worktree: post its message with
   `append_plan_output`, `register_plan_run`, at once `settle_plan_run(planRunId, 'FAILED')`, and
   end by telling the user the message, which names the process and the fix. The plan keeps its
   status. Never skip the check or drop the `screenshot` requirement to get around it.
5. **Create the worktree with the `ot-worktree` skill**, never a bare `git worktree add` (that skips the
   `setup` list in `.openthrottle/worktree.json`, which links the skills the final list checks). `git fetch` first:
   create forks from `origin/main` as last fetched. Name the branch for the plan; use the path
   create prints.
6. **Set the plan `IN_PROGRESS`** with `update_plan` if it isn't already.
7. **Open a run row:** `register_plan_run({ planId, model, branch })`, then
   `register_plan_run_worktree_checkout({ planRunId, filesystemPath })`. Carry the run id: every
   exit settles it. Read [references/run-row.md](./references/run-row.md) once before registering.
8. **Fetch the loop commands:** `get_loop_commands({ planId, worktreePath })` with the worktree's
   path, after the run row is registered ([§ Validation](#validation)). Keep the three lists.
   - **A list is unapproved** (`approved: false`): stop before the first task. Post the tool's
     `refusal` with `append_plan_output`, `settle_plan_run(planRunId, 'FAILED')`, and tell the user
     which list needs approval and where: the repository's page in the app (Loop validation). The
     plan keeps its status. Never run an unapproved list, and never approve one yourself.
   - **Nothing is configured** (every `source` is `none`): say so as the first line of the plan
     output and to the user, then run without validation.
9. **Run the setup list once**, from the worktree root, in order, stopping at the first non-zero
   exit. An empty list runs nothing. Red setup: post the failing command and its output with
   `append_plan_output`, `settle_plan_run(planRunId, 'FAILED')`, and stop before any task. The plan
   keeps its status.

## The loop (one task at a time)

Each iteration works the task `get_next_task(planId)` returns, called at the start of that
iteration: tasks are added and reordered mid-run, and a run on its setup list skipped two.

> **Invariant: at most ONE task `IN_PROGRESS`, and it is committed before it is `COMPLETED`.**
> Steps 1→5 are one unit. Fully close a task (commit, then the `COMPLETED` flip) before step 1 of
> the next, and never send that flip and the next `IN_PROGRESS` flip in one parallel batch. Two tasks
> `IN_PROGRESS` means a step 5 was skipped: the most common failure of this loop. A `COMPLETED` task
> whose commit a hook refused looks finished while its work sits uncommitted, so the order is never
> reversed.

1. **Start:** `update_task(taskId, { status: 'IN_PROGRESS' })`, then
   `begin_task_session({ planId, taskId, model })` with the model that will do the work
   ([§ Model routing](#model-routing)). Omit `model` rather than guess: it cannot be corrected later.
   Record `git rev-parse HEAD` as the task's start commit: it is `{taskStartSha}` in step 3.
2. **Do the work**, following AGENTS.md and the tier files. Do it yourself or hand it to a subagent
   on the routed model. **This is the only step that may be delegated.** Claim the inbox before
   anything destructive and on both sides of a delegation ([§ Your run row](#your-run-row)).
3. **Validate the task:** run the validation list ([§ Validation](#validation)) with
   `{taskStartSha}` replaced by the start commit from step 1, in order, stopping at the first
   non-zero exit. Always the lists as `get_loop_commands` returned them at
   [§ Setup](#setup-once-before-the-loop), even when a task changed `.openthrottle/ot-loop.json`:
   an edited list never runs in the run that wrote it, it is reported in the PR (see
   [§ Finishing](#finishing)) and takes effect once merged and approved. Don't commit on red.
   - **Skip it on the last task when the gate follows.** When `get_loop_commands` returns
     `skipValidationBeforeFinal: true`, this is the plan's last open task, and the `final` list is
     approved and not empty, run nothing here: the final gate covers it. Say so in the plan output
     (`validation skipped: the final gate follows`). Otherwise validate as above.
4. **Commit** with `/github-commit`: a conventional commit with `Plan-Id:` and `Task-Id:` footers.
   Verify it landed: HEAD moved and `git log -1` carries this task's `Task-Id:`. Never judge a
   commit by output piped through `tail` or `grep`, which hides the hook's exit status.
   - **No tracked change, no commit.** Never make an empty commit to carry the footer; go to step 5.
   - **A refused commit gets one fix attempt.** Fix what the `commit-msg` hook reported and commit
     again. Refused twice: set the task `BLOCKED` with the hook output in `summary`.
   - **Push once per plan**, at the PR. Push mid-plan only to hand off or to save a worktree at
     risk.
5. **Complete:** `update_task(taskId, { status: 'COMPLETED' })`. If the task can't be finished, set
   `BLOCKED` or `SKIPPED` instead, and leave no work behind:
   `git stash push -u -m "ot-loop <taskId>"` (the same name the headless job uses), named in its
   `summary`. `git status --short` is empty before the next step 1. **On the plan's last open task,
   do step 6 first.**
6. **Add tasks when the work reveals more work** with `create_tasks`, before the last step-5 flip
   (completing the last open task closes the plan). Already closed: `update_plan` to `PENDING`,
   then `IN_PROGRESS`, then `create_tasks`. Do not write "`cargo xtask validate-task` passes" or
   "`cargo xtask ci` passes" as a requirement of a task a headless loop will run: the loop runs the
   repository's lists itself.
7. **Repeat:** confirm the task you just finished is committed (or changed nothing) and
   `COMPLETED`, poll for a cancel, call `get_next_task(planId)`, and claim the inbox for the task
   it returns. Stop when it returns no task (`task` is `null`).

**Narrate as you go** with `append_plan_output(planId, …)`, passing the `taskId` the line is about
(omit it only for plan-level notes).

**Use the wait.** While a long list runs in the background, you may read ahead for the likely
next task (the boundary's `get_next_task` decides): files only, no status change, no edits.

## Validation

The commands are not in this skill. They come from `get_loop_commands`, the same resolution otd's
own runner uses: per list the plan's run config, else the repository's setting, else its committed
`.openthrottle/ot-loop.json`, else nothing. Three lists:

- **setup**, once, at [§ Setup](#setup-once-before-the-loop) step 9;
- **validation**, per task, at loop step 3;
- **final**, once, at [§ Finishing](#finishing) step 4, on the squashed commit.

Run each from the worktree root, in order, **sequentially**: never two build commands at once, they
queue on the same lock. Start any command that may outrun about 2 minutes in the background and
wait for it. A command gets the list's `timeoutMinutes`; one that exceeds it is red. Stop a list at
the first non-zero exit. Run only approved lists.

In the file, `validation.skipBeforeFinal: true` (opt-in, not part of what an approval covers) skips the
per-task validation on the plan's last task when an approved final list runs right after it; a
validation list from the plan's run config or the repository setting never skips. The headless runner
(`crates/loop`) honours it; here, skip it only if the user asked you to.

The file's top-level `turnTimeoutMinutes` (default 300) and `maxRunCostUsd` (no default), and a
plan's lower `run.` values, bound the headless runner's agent turns and run cost; it blocks the task
that hits one. This skill has no turn clock or cost meter to apply them with: ignore them here.

apex's committed per-task list is `cargo fmt --all` alone (5 min); the build, lints and tests run
once, in the final `cargo xtask ci --base origin/main`. `cargo xtask validate-task --base <sha>` still
checks the crates one task touched, uncommitted and untracked files included, when you want that.

**A list with no commands** (`source: none`) runs nothing: nothing is invented in its place. If the
per-task list is empty, say once in the plan output that tasks are not validated.

## Model routing

The policy is data: [references/model-routing.json](./references/model-routing.json), compiled
into the headless job too (`crates/loop/src/routing.rs`). Lower-case the task's `category` and look
it up in `categories`. A hit names a tier; a miss or a blank category is `default`, the cheap tier
(never escalate because a category is unfamiliar). The tier's `agentModel` is the Agent tool's
`model` and its `recordAs` goes to `begin_task_session`; the two must agree. Read
[references/model-routing.md](./references/model-routing.md) before delegating step 2 or picking a
non-default tier, and mind `READ_COST_CORRECTLY` in the JSON: in CLAUDE.md, a higher cost number is
**cheaper**.

**Only step 2 delegates.** Status flips, the session open, validation, the commit, narration, the
cancel poll, inbox claims and settling stay in the parent turn. A subagent never touches OT status
or git history. If it fails, the parent still owns step 5. A subagent sees only its prompt: build it
from the task row ([references/model-routing.md](./references/model-routing.md)). A row too thin to
delegate from is a sign to do the task yourself. A subagent ends its reply with `Changed:`,
`Not done:`, `Not verified:` and `Obstacles:`; the parent carries its obstacles into the task's
`append_plan_output` narration.

**Fan-out:** step 2 may be split across agents only when the units write disjoint files and share no
invariant. Read [references/fan-out.md](./references/fan-out.md) first.

## Your run row

`ot-mcp` heartbeats the run row in the background while it runs. If the agent dies, `otd` settles
the run `STALE` after 15 minutes without a heartbeat. Your duties
([references/run-row.md](./references/run-row.md)):

- **At each task boundary, poll for a cancel:** `get_plan_runs(planId)`, and check your run's
  `cancelRequestedAt`. If it is set, stop and settle `CANCELLED`. This is the only way a Kill
  reaches an interactive run.
- **Then claim the inbox** for the task `get_next_task` returned:
  `claim_plan_messages({ planId, planRunId, taskId })`, once per boundary. Apply `STEER`s, then
  `QUEUE`s, and acknowledge each in `append_plan_output`.
- **Claim again mid-task** right before deleting files, a migration, a history rewrite or a push,
  and on both sides of a subagent handoff.

> **Invariant: every exit settles the run.** `settle_plan_run(planRunId, status)`: `COMPLETED`
> when the PR opens (or, on a no-files run, when the last task closes), `CANCELLED` on a deliberate
> stop, `FAILED` when you give up. A `COMPLETED` run that opened a PR also passes `headSha` and
> `prNumber`: that is what puts the work on the ledger (`ot-plans` § Work ledger). Settling twice is
> a safe no-op. The `STALE` sweep is damage control for a crash, not a substitute.

## Finishing

1. **Close the plan.** Re-fetch `get_tasks_by_plan_id(planId)` (mandatory), then:
   - **A task is `IN_PROGRESS`, `PENDING` or `QUEUED`:** resolve it first (usually a committed
     task never flipped). Don't set the plan status yet.
   - **Else a task is `BLOCKED`:** `update_plan(planId, { status: 'BLOCKED' })`. Still open the
     draft PR listing what is blocked, and settle the run `COMPLETED`.
   - **Else:** `update_plan(planId, { status: 'COMPLETED' })`. The server refuses that while any task
     is unresolved; a refusal means take the `BLOCKED` branch, not retry.
2. **Squash** with `/github-squash`: one commit, with the plan's `Task-Id:` footers taken from OT,
   rebased onto `origin/main` (`git fetch origin main` first).
3. **Confirm one commit on top of `origin/main`:** `git rev-list --count origin/main..HEAD` is `1`
   and `git rev-list --count HEAD..origin/main` is `0`.
4. **Run the final list once, on that commit:** the `final` commands from `get_loop_commands`
   (as returned at Setup, never a task's edit of it), in the background, and wait
   for it. This is the only gate run: the headless runner gates the squashed head too, so nothing
   runs before the squash and nothing reruns after a rebase.
   - **Red:** fix it in the same commit, `git commit --amend --no-edit` after staging the fix (the
     footers stay), and run the final list again. A fix that needs real work becomes a task (loop
     step 6; reopen the plan if step 1 closed it), and its commit is squashed in the same way.
   - The PR's Testing section names the final list, the commit it passed on (the head sha) and,
     for apex's scoped gate, whether it ran scoped or fell back to the whole gate. With no final
     list, say so there.
5. **Open a draft PR** with `/github-pull-request`: the plan's one push. Capture the PR number and
   the head sha.
   - **The branch changed `.openthrottle/ot-loop.json`'s commands** (`git diff origin/main --
     .openthrottle/ot-loop.json`): open the body with a "Loop commands changed" section giving
     each changed block's text before and after, and saying that after merge the user approves the
     new commands in the app (until then, loop runs on the repository are refused at start).
   - **`finalValidation` among them:** the gate that passed the PR is the old one. Add a `BLOCKED`
     task "Review the changed final validation commands", set the plan `BLOCKED`, and say in that
     section that the PR stays a draft until the user has reviewed the new gate. The headless
     runner does the same.
6. **Settle:** `settle_plan_run(planRunId, 'COMPLETED', headSha, prNumber)`.
7. **Stop the loop.** Do **not** merge or mark the PR ready.

Then tear down the worktree, **only** if the PR is open and nothing is uncommitted or unpushed:
[references/teardown.md](./references/teardown.md). Otherwise leave it, settle `FAILED`, and report.
