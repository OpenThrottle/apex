# Model routing details

Loaded from `ot-loop-apex` § Model routing. The lookup is in SKILL.md; the policy is
[model-routing.json](./model-routing.json) (its `guardrails` block is the normative copy, and
`READ_COST_CORRECTLY` explains the cost axis). CLAUDE.md owns what each model is.

Most tasks land on `default`, by design. What you pass as the Agent tool's `model` and what you
declare to `begin_task_session` name the same tier.

**Check the run's settings first.** A plan whose run config pins a `model` runs every task on that
model, and routing does not apply. Leave the model out of the run config when you want tasks routed.

## The delegation prompt must stand alone

A subagent inherits none of your context. Build the prompt from the task row alone:

```
<task title>

<task description, verbatim: real rows carry file paths and line numbers>

Acceptance criteria (from the task's requirements):
- <requirementsJson[0]>
- <requirementsJson[1]>
...

You are working in the apex worktree at <path>. Read AGENTS.md and the AGENTS.md of the folder you
change before editing. UI is Dioxus only (crates/ui, applications/app); never touch native/apple.
No unwrap() outside tests; SQL goes through sqlx::query!; every padding, gap and line height is a
token. Check your work with the tests of the crates you changed only, as
`cargo nextest run --workspace -E 'package(<crate>)'` (never `-p`, which compiles a second copy of
their dependencies). Do not run the per-task list or the final list: the caller validates.

End your reply with these four headings, each on its own line, with `-` bullets or `None`:

Changed: each file and what changed in it, a few lines.
Not done: anything in the acceptance criteria left undone, and why.
Not verified: what you did not check.
Obstacles: workarounds, commands that needed a special flag, environment problems.

Do NOT change any OpenThrottle plan or task status, and do NOT commit: the caller owns both.
```

A well-formed task already carries what a worker needs: `description` says what and where,
`requirementsJson` is the acceptance criteria. If the row is too thin to delegate from, do the task
in the parent turn and say so, rather than pasting your own context in.

## Cost guardrails

- **At most 1 non-default-tier agent at a time.** The loop runs one task at a time and delegates at
  most one subagent per task, so the loop's shape enforces it.
- **Automatic routing never selects the most expensive model.** No category maps to the `review`
  tier, so the lookup has no path to fable. This is the guardrail that matters most.
- **Escalation is per task, never per plan.** There is no "this plan is hard, run it all on opus".
- **Split mixed batches by difficulty.** Never route a whole batch at its hardest item's tier.
- **Finish a short mechanical tail in the parent turn** rather than spawning for it.

## Other drivers

A tier's top-level `agentModel` / `recordAs` are Claude's, and this skill reads only those. A tier's
`drivers.<id>` block (`codex`, `antigravity`, `cursor`, `grok`) gives the same tier to the headless
OT Loop job when it drives another CLI. That job compiles this file in
(`crates/loop/src/routing.rs`), and its tests check every model and effort against what each driver
lists. Change a model id here and run the `ot-loop` crate's tests.
