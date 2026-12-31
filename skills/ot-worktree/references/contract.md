# The ot-worktree repo contract

`ot-worktree` owns the generic mechanics — resolving the root, `git worktree add`/`remove`, name
sanitization, hook-payload parsing, the self-heal guard. It knows nothing about how to make _your_
repo usable. The repo says that in `.openthrottle/worktree.json`, and this file is its contract.

The file is optional. A repo with no setup needs has none, and `create`/`destroy` degrade to a plain
`git worktree add`/`git worktree remove` with a log line.

## The file

`<worktree>/.openthrottle/worktree.json`, read from the worktree's own checkout, so the commands
match the scripts beside them.

```json
{
  "setup": {
    "commands": ["cp \"$OT_REPO_PATH/.env\" .env", "npm ci"],
    "timeoutMinutes": 5
  },
  "teardown": {
    "commands": ["docker compose down"]
  }
}
```

| Key                       | Meaning                                                        |
| ------------------------- | -------------------------------------------------------------- |
| `setup.commands`          | Run by create, and again by every heal. Must be safe to repeat |
| `teardown.commands`       | Run by destroy, before the worktree is removed                 |
| `<list>.timeoutMinutes`   | Limit for each command of the list; a whole number, default 10 |

Every key is optional, blank commands are dropped, and a list with no commands counts as absent.
Unknown keys are ignored, and so is `$schema`, which gives an editor completion and checks:
`https://raw.githubusercontent.com/OpenThrottle/apex/main/schemas/worktree.schema.json`. The `create` and `remove` keys belong to `otd`, which runs them in place of
`git worktree add`/`remove`; the skill does not.

`otd` reads the same lists for the worktrees it makes (loops, chats, automations), with one difference:
it runs a list only after the user has approved its exact commands in the app. The approval covers
the command text, not the scripts it calls. The skill runs from your own shell and does not ask.

## How a command runs

| Aspect    | Value                                                                              |
| --------- | ---------------------------------------------------------------------------------- |
| shell     | `sh -c <command>`, one process per command, so a `cd` does not carry over          |
| cwd       | The worktree                                                                       |
| stdin     | Closed (`</dev/null`) — any prompt takes its default instead of hanging            |
| stdout    | Redirected to stderr, so `create.sh`'s path-only stdout contract is never violated |
| timeout   | The whole process group is killed                                                  |
| exit code | Non-zero = failure; the commands after it do not run                               |

Exported to every command and hook:

| Variable                     | Meaning                                      |
| ---------------------------- | -------------------------------------------- |
| `OT_REPO_PATH`               | Absolute path to the primary checkout        |
| `OT_WORKTREE_PATH`           | Absolute path to the worktree                |
| `OT_BRANCH`                  | The worktree's branch; empty when detached   |
| `OPENTHROTTLE_SOURCE_REPO`   | Same as `OT_REPO_PATH`; the skill only       |
| `OPENTHROTTLE_WORKTREE_PATH` | Same as `OT_WORKTREE_PATH`; the skill only   |
| `OPENTHROTTLE_WORKTREE_NAME` | The worktree's name (its directory basename) |

A command that should also work under `otd` uses only the `OT_*` names.

Optional, set only when the caller asked (`create.sh --own-db`). A setup that does not support it
ignores it:

| Variable                       | Meaning                                                                |
| ------------------------------ | ---------------------------------------------------------------------- |
| `OPENTHROTTLE_WORKTREE_OWN_DB` | `1` — provision the worktree with its own database (not the primary's) |

## Failure semantics

- A failing **setup** command fails worktree creation, and fails a heal. Better to fail loudly than
  hand back a half-built tree that fails in a confusing way an hour later. The worktree stays; fix the
  cause and run `heal.sh` inside it.
- A failing **teardown** command **aborts the removal** — the worktree is left in place. Teardown is
  where a repo stops a container, releases a port lease, or drops a scratch database; removing the
  directory anyway would leak all of it.
- A file that is not valid JSON, a list of the wrong shape, or a list with no `jq` installed to read
  it is a failure too. A list is never skipped silently.

## What each action runs

First hit wins: the environment override, then `worktree.json`, then the old hooks, which stay for
repos that have not moved to the file.

| #   | create                             | heal                          | destroy                          |
| --- | ---------------------------------- | ----------------------------- | -------------------------------- |
| 1   | `$OPENTHROTTLE_WORKTREE_PROVISION` | `$OPENTHROTTLE_WORKTREE_HEAL` | `$OPENTHROTTLE_WORKTREE_TEARDOWN` |
| 2   | `setup`                            | `setup`                       | `teardown`                       |
| 3   | `.worktree/provision.sh`           | `.worktree/heal.sh`           | `.worktree/teardown.sh`          |
| 4   | `scripts/setup_worktree.ts`        | `scripts/heal_worktree.ts`    |                                  |
| 5   | `scripts/setup_worktree.sh`        |                               |                                  |

The fallback is per action: a file with `setup` but no `teardown` still runs
`.worktree/teardown.sh`.

The heal column applies to an **already-provisioned** linked worktree; an unprovisioned one runs the
create column once. Unlike `setup`, a failing heal **hook** (rows 1, 3 and 4) is logged and ignored:
it only backfills state onto worktrees an older provisioner built.

An override or hook is a script path (an override is absolute, or relative to the worktree root). It
must be a **regular, readable file**. An executable one is exec'd, so its shebang picks the
interpreter; otherwise `node` runs `.ts`/`.mts`/`.js`/`.mjs` (Node 22.18+ strips types natively) and
`sh` runs anything else. Hooks get the same cwd, streams and variables as commands, with no timeout.

## Node

Before setup or a hook runs, create and heal put the checkout's Node first on `PATH` and export it, so
it and everything it spawns run on it: `$OT_NODE` (an explicit binary), else the checkout's exact
`.nvmrc` version under `$NVM_DIR` (the primary checkout's when a worktree has none), else the newest
nvm install that satisfies `package.json` `engines.node`, else the caller's `node` if it fits
([`scripts/resolve-node.sh`](../scripts/resolve-node.sh)). A checkout with no `engines.node` keeps
the caller's `PATH`. When `engines.node` is declared and nothing installed fits, create fails before
`git worktree add`. Set `OPENTHROTTLE_WORKTREE_NODE=0` to skip this.

## Skipping setup

Set either to `0` to create or heal a worktree without running setup or any provision or heal hook:

- `OPENTHROTTLE_WORKTREE_SETUP=0` — the tool-agnostic name.
- `CLAUDE_WORKTREE_SETUP=0` — the pre-existing name, still honored.

Neither skips teardown.

## The provisioned marker (how `heal` decides)

`heal.sh` must know whether a worktree has already been provisioned, without hardcoding any repo's
marker files. The scheme:

1. **Skill-written marker (authoritative).** After a successful provision, `create.sh` and `heal.sh`
   write `<worktree git admin dir>/ot-worktree-provisioned` — i.e. inside `.git/worktrees/<name>/`,
   which is per-worktree, never in the work tree, and disappears with the worktree itself. If it
   exists, `heal` takes the already-provisioned column above.
2. **Repo-declared markers (back-compat).** Otherwise the skill checks
   `OPENTHROTTLE_WORKTREE_PROVISIONED_MARKERS` — a space-separated list of worktree-relative paths, defaulting
   to `.env`. If **all** of them exist, the worktree is treated as already provisioned and the marker
   from (1) is written so subsequent checks take the fast path. This is what keeps worktrees created
   before this skill existed from being needlessly re-provisioned.
3. Otherwise the worktree is unprovisioned: `heal` runs the create column, then writes the marker.

`heal` is a no-op outside a linked worktree, so the primary checkout pays only a couple of
`git rev-parse` calls.

## Environment variables, all together

| Variable                                    | Used by      | Default                                        |
| ------------------------------------------- | ------------ | ---------------------------------------------- |
| `OPENTHROTTLE_WORKTREE_ROOT`                | all          | otd's location, else `~/.openthrottle/worktrees` (+ `<org>/<repo>`) |
| `OPENTHROTTLE_WORKTREE_BRANCH_PREFIX`       | create       | otd's prefix, else `openthrottle/`             |
| `OPENTHROTTLE_WORKTREE_ASK_OTD`             | create, destroy | `1` (`0` skips `ot worktree-settings` and `ot worktree-deregister`) |
| `OPENTHROTTLE_WORKTREE_BASE`                | create       | the remote's default branch                    |
| `OPENTHROTTLE_WORKTREE_REMOTE`              | create       | `origin`                                       |
| `OPENTHROTTLE_WORKTREE_PROVISION`           | create, heal | `setup`, else a hook                           |
| `OPENTHROTTLE_WORKTREE_HEAL`                | heal         | `setup`, else a hook                           |
| `OPENTHROTTLE_WORKTREE_TEARDOWN`            | destroy      | `teardown`, else a hook                        |
| `OPENTHROTTLE_WORKTREE_ACTIVE_RUN_GUARD`    | destroy      | `1` (`0` skips the unsettled-plan-run check, otd and v1) |
| `OPENTHROTTLE_WORKTREE_DEREGISTER`          | destroy      | `1` (`0` keeps the checkout records, otd and v1) |
| `OPENTHROTTLE_WORKTREE_PROVISIONED_MARKERS` | create, heal | `.env`                                         |
| `OPENTHROTTLE_WORKTREE_OWN_DB`              | create       | unset (`--own-db` sets `1`)                    |
| `OPENTHROTTLE_WORKTREE_SETUP`               | create, heal | `1`                                            |
| `CLAUDE_WORKTREE_SETUP`                     | create, heal | `1`                                            |
