# Intra-task fan-out

Loaded from `ot-loop-apex` § Model routing. Step 2, and only step 2, may be worked by several agents
in parallel. Exactly one task stays `IN_PROGRESS`, and the parent still owns every status flip,
validation and the single commit with its one `Task-Id:` footer.

## Eligibility

A task can be fanned out only when its work splits into units with **disjoint file sets** (no two
units write the same file) and no shared invariant couples them. Disjoint files are not enough on
their own: a shared type, an RPC contract, a view model that both sides read, or generated output
(`native/generated/`, `.sqlx/`) is coupling even when the file sets don't overlap.

- **Eligible:** rewording copy across ten unrelated Dioxus screens, one file per unit.
- **Not eligible:** a new `api` type and the `app-core` view model that consumes it. The files
  differ, but the type couples them.

When a task doesn't clearly pass, the parent does step 2 itself.

## What a fan-out agent may not do

- Change OT in any way (`update_task`, `update_plan`, `begin_task_session`, any OT write).
- Commit or push.
- Build or test. Every agent in the worktree shares one build directory and its lock, so parallel
  build commands queue behind each other, and a build one agent starts rebuilds what another just changed.
  Fan-out agents write files; the parent validates once they all report back.

## What a fan-out agent reports

Each agent ends its reply with the four-part report from the delegation prompt in
[model-routing.md](./model-routing.md): `Changed:`, `Not done:`, `Not verified:` and `Obstacles:`.
The parent reads every report before validating and merges the obstacles.

## Concurrency

- **Default-tier fan-out agents: at most 4 at once**
  (`guardrails.maxConcurrentFanOutDefaultTierAgents`).
- **Non-default-tier agents: at most 1**, the loop-wide cap, fan-out or not.
