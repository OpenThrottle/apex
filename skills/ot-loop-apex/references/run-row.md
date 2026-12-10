# Your run row

Loaded from `ot-loop-apex` § Setup and § Your run row. Read it once before the first task.

## Registering

`register_plan_run({ planId, model, branch })`:

- **Declare the `model` you are actually running as.** If you can't tell, pass null: a wrong value
  in a provenance column is worse than a missing one, because nothing downstream can tell it is
  wrong.
- **Don't declare `driver`.** `ot-mcp` detects it from the harness that launched it. Pass one only
  if the tool says detection found nothing.
- **Carry the returned run id** for the rest of the run.
- **Best-effort:** if register fails, say so and keep working. Never block real work on telemetry.

Then `register_plan_run_worktree_checkout({ planRunId, filesystemPath })` with the path create
printed, so the run links to its worktree ("open in editor" works, and the worktree reads as busy).
A no-files run, or one the disk check stopped, has no worktree and skips it.

**Liveness is automatic.** `ot-mcp` heartbeats the run in the background from register until settle.
If the session dies and the heartbeat stops, `otd`'s sweep settles the run `STALE` ("no heartbeat
for 900s") after 15 minutes. That is the only backstop: it can't tell completed from failed, so
settling is still yours on every exit.

## Cancel poll

At each task boundary, call `get_plan_runs(planId)` and check your run's `cancelRequestedAt`. If it
is set, stop where you are and settle `CANCELLED`. The server can't stop an interactive run (it has
no loop to interrupt), so the poll is how a Kill reaches you. A missed poll only delays a cancel.

## Inbox claims at a boundary

Once the cancel poll is clear, call `claim_plan_messages({ planId, planRunId, taskId })` for the task
`get_next_task` just returned, before its step 1. Do it once per boundary: claiming is delivery.

- A `STEER` can redirect the run, not just the task: "skip the UI task" means `SKIPPED` plus a note;
  "stop after this one" means finishing the current task and settling `CANCELLED`.
- A `QUEUE` for a later task becomes a `create_tasks` entry or a note on that task.
- Acknowledge each message in `append_plan_output` with the task's `taskId`: what changed, or why
  you could not do it.

An empty result is the common case. A failed claim only delays delivery: log it and keep going.

## Mid-task claims

A boundary claim delivers a mid-task `STEER` only after the task commits. So step 2 also claims,
with the **in-flight** `taskId`, right before:

- deleting files or directories (`rm`, `git rm`, `git clean`, a worktree destroy);
- a migration or a write to a shared database (`~/.openthrottle`'s SQLite included);
- a history rewrite (`reset --hard`, `rebase`, `--amend`, `branch -D`, a squash) or a push;
- handing step 2 to a subagent, and again after its result, before keeping it.

Ordinary edits are not claim points. Subagents never claim; the parent claims around them.

A mid-task `STEER` leaves the task `IN_PROGRESS`. It can **pause** (skip the step, re-plan, carry
on: the default), **redirect** (change how this task is done; a `STEER` about another task becomes a
note or a `create_tasks` entry), or **abort** (set the task `BLOCKED` with the `STEER` in `summary`,
then continue or settle `CANCELLED`). Acknowledge it in `append_plan_output`.
