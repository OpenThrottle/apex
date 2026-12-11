---
name: ot-worktree
description: Create, heal and destroy git worktrees in any repo — the portable machinery behind `worktree:new`, `worktree:heal` and `worktree:remove`. USE WHEN creating a worktree for a branch or task, provisioning or healing one, removing or tearing one down, or when `.openthrottle/worktree.json`, OPENTHROTTLE_WORKTREE_ROOT or `.worktree/` hooks are involved. Not for pruning many merged branches (github-cleanup).
compatibility: Requires git, a POSIX sh and bash; jq to read worktree.json and hook payloads; curl is optional (v1 deregistration); Node 22.18+ only to run a repo's `.ts` hook. The file's contract is in references/contract.md.
metadata:
  author: openthrottle
  last-reviewed: '2026-12-10'
  version: '1.8.0'
---

# ot-worktree

Git worktrees are how you run several branches of one repo side by side. Creating one is
`git worktree add`; making it _usable_ — dependencies, `.env`, ports, containers — is repo-specific
work git has no hook for. This skill owns the generic half; the repo says the rest in
`.openthrottle/worktree.json`, so every repo creates, heals and destroys worktrees the same way.

## Three composable actions

Each verb is usable standalone and callable from the others. All three accept `-h`/`--help`. The
script's exit is the finish line: in OpenThrottle repos report the outcome as soon as it returns
([§ In OpenThrottle repos](#in-openthrottle-repos)).

| Action      | Script               | Job                                                               |
| ----------- | -------------------- | ----------------------------------------------------------------- |
| **create**  | `scripts/create.sh`  | Create the worktree, then run `setup`                             |
| **heal**    | `scripts/heal.sh`    | Run `setup` again, or for the first time on a worktree made elsewhere |
| **destroy** | `scripts/destroy.sh` | Run `teardown`, remove the worktree, prune admin dirs             |

Shared internals: `scripts/common.sh` (logging, linked-worktree detection, name sanitization, target
validation), `scripts/root.sh` (the root ladder), `scripts/provision.sh` (what each action runs),
`scripts/worktree-json.sh` and `scripts/run-command.sh` (the file's lists), `scripts/removal-log.sh` (the removal log below) and `scripts/deregister.sh` (OpenThrottle checkout
deregistration).

## create — three invocation modes, auto-detected

1. **CLI** — name as `$1`. Never reads stdin.
2. **Hook payload** — no name arg and stdin is a pipe: the Claude Code `WorktreeCreate` JSON payload.
   The name comes from `.name // .worktree_name // .worktreeName // .worktree // .branch // .slug`,
   falling back to `wt-<first 8 of session_id>`. The raw payload is logged to `$TMPDIR`.
3. **Provision in place** — no name, no payload, run from _inside_ a linked worktree (Cursor creates
   the worktree itself, then runs a setup command with `cwd=$WORKTREE_PATH`). Provisions the current
   worktree; creates nothing.

Branch name is `<prefix><name>`. The prefix is `OPENTHROTTLE_WORKTREE_BRANCH_PREFIX` when set (empty means
none), else the apex daemon's prefix for the repo (see [§ The apex daemon](#the-apex-daemon)), else
`openthrottle/`. An existing branch is checked out rather than failing.

### What the new branch forks from

Highest rung first:

1. `--base <ref>` or `OPENTHROTTLE_WORKTREE_BASE` — explicit. `--base HEAD` forks from the primary
   checkout's current branch (to stack on your own work). A ref that does not resolve is a hard failure.
2. **The remote's default branch** — `refs/remotes/<remote>/HEAD` (remote from
   `OPENTHROTTLE_WORKTREE_REMOTE`, default `origin`); `<remote>/main` then `<remote>/master` as a local fallback.
3. `HEAD` — no remote, or no nameable default.

**No fetch happens**: rung 2 is your last-fetched ref, so create stays fast and offline-safe (the
`WorktreeCreate` hook blocks on it). The branch is created `--no-track`. `--base` is ignored, with a
warning, when the branch already exists or when provisioning in place.

### Provision options

`--own-db` sets `OPENTHROTTLE_WORKTREE_OWN_DB=1` for the repo's setup (the contract has no argv
channel); a setup that does not know it ignores it.

**Stdout contract:** `create.sh` prints _only_ the worktree's absolute path. Everything else is stderr.
Claude's `WorktreeCreate` hook depends on this. A failing setup exits 1 and leaves the worktree in
place: fix the cause, then run `heal.sh` inside it.

Stdin is read only when it is a pipe or file, line by line with a 2s idle timeout, so an open pipe
that never closes cannot hang create.

## Where worktrees live

A **root** holding every repo's worktrees, with `<org>/<repo>` always organized beneath it:

```
~/.openthrottle/worktrees/acme/monorepo/feature-x
└──────── root ─────────┘└─ org/repo ─┘└─ worktree ─┘
```

The root, highest rung wins: `OPENTHROTTLE_WORKTREE_ROOT` in the environment; the same variable in
the target repo's `.env`; the apex daemon's location for the repo; default `~/.openthrottle/worktrees`.
The skill has no settings file of its own.

### The apex daemon

When `ot` is on `PATH` and `otd` answers, create asks it for the repo's effective worktree settings
(`ot worktree-settings --path <repo> --field location|prefix`, OT plan 4ae66d2c), so a worktree the skill makes
lands where the daemon's would, with the same prefix (apex's default is `ot/`). The environment
variables still win, and an unreachable daemon falls back silently to the defaults above.
`OPENTHROTTLE_WORKTREE_ASK_OTD=0` skips the call. The daemon's cleanup never removes a worktree the
skill made: it only touches worktrees it created itself.

destroy asks the daemon too, through `ot worktree-deregister --path <worktree>` (OT plan f2995bf7):
with `--check` before removing anything, where `SKIPPED_ACTIVE_RUN` means a run that has not
settled works there and refuses the removal; and without it once the folder is gone, to drop the
daemon's checkout record (`PRUNED`, `NOT_FOUND`, `SKIPPED_PRIMARY`). The v1 server is still asked
afterwards, as below, until cutover: a run registered in either one holds the worktree.
`OPENTHROTTLE_WORKTREE_ASK_OTD=0` leaves the daemon out here as well.

The org comes from the repo's **git remote**, not its directory name (no remote: just `<repo>`).
Segments are sanitized to `[A-Za-z0-9._-]` and `.`/`..` are refused. A leading `~` is expanded,
trailing slashes stripped, and a non-absolute root is **rejected**. Worktrees created at an older
location are still found: every action reads `git worktree list`.

## The repo's file: `.openthrottle/worktree.json`

Committed to the repo; `otd` reads the same file for the worktrees it makes. Every key is optional.

```json
{
  "setup": { "commands": ["npm ci"], "timeoutMinutes": 5 },
  "teardown": { "commands": ["docker compose down"], "timeoutMinutes": 5 }
}
```

- **create** runs `setup`, **heal** runs it again (so it must be safe to repeat), **destroy** runs
  `teardown`. There is no heal list.
- Each command runs as `sh -c` with cwd = the worktree, stdin closed, stdout sent to stderr, and
  `OT_REPO_PATH`, `OT_WORKTREE_PATH` and `OT_BRANCH` exported. `timeoutMinutes` (default 10) limits
  each command.
- A failing or timed-out command stops the list: `setup` fails create and heal, `teardown` keeps the
  worktree. So does a file that cannot be parsed, or a list with no `jq` to read it.
- **Order, per action:** the environment override (`OPENTHROTTLE_WORKTREE_PROVISION`, `_HEAL`,
  `_TEARDOWN`), then the file's list, then the old hooks for repos not yet migrated:
  `.worktree/{provision,heal,teardown}.sh`, `scripts/setup_worktree.{ts,sh}`,
  `scripts/heal_worktree.ts`.
- Nothing found: a plain git worktree.

Read [references/contract.md](references/contract.md) when writing or debugging the file or a hook.

## destroy — safety defaults

- **Refuses the primary checkout.** The target must be a registered _linked_ worktree of this repo.
- **Refuses a dirty tree** — prints what is dirty and requires an explicit `--force`.
- **Refuses a worktree an unsettled plan run is using** (otd or v1, see [§ The apex daemon](#the-apex-daemon) and below), even with `--force`.
- **Branch-preserving.** `--delete-branch` deletes it only if merged; `--delete-branch --force` otherwise.
- **`--dry-run`** prints exactly what would happen and removes nothing.
- Runs teardown _before_ removal, then `git worktree prune`.
- **Logs every run, refusals included,** as a JSON line (result, caller, ancestry) in
  `~/.openthrottle/logs/worktree-removals.log`: `grep <name> … | jq .` names who removed it.
  Best-effort; `OPENTHROTTLE_WORKTREE_REMOVAL_LOG=0` turns it off.

With no argument, run from inside a linked worktree, it removes itself (chdir'ing to the primary
checkout first). Exit codes: 0 success, 1 refused or failed.

## Gotchas

- The file and the hooks are read from the **worktree's** checkout, not the primary one: a worktree on a branch predating them will not run them.
- Where heal runs before every `dev`, `setup` runs that often too: keep it cheap when there is nothing to do.
- `otd` runs a list only once the user has approved its exact commands in the app; the skill, run from your own shell, does not ask.
- `create.sh` stdout must be only the path; log to stderr in the scripts.
- Removal that bypasses `destroy.sh` (`git worktree remove`, an editor's cleanup) leaves an OpenThrottle checkout record behind.

## In OpenThrottle repos

Only relevant where the OpenThrottle server and its `package.json` scripts exist.

- **Entrypoints:** `pnpm worktree:new <name>`, `pnpm worktree:heal` (also nx `monorepo:ensure-worktree`), `pnpm worktree:remove [name|path]`; the Claude `WorktreeCreate` hook and Cursor call the same scripts.
- **Old hooks:** the OpenThrottle monorepo has not moved to `worktree.json` yet: its `scripts/setup_worktree.ts` is found by the fallback and run by bare Node (native type stripping). It ships `.worktree/teardown.sh`, which stops the worktree's `worktree:serve` processes (refusing if one survives) and docker compose project before removal; `pnpm worktree:serve --orphans` finds servers that outlived theirs.
- **Agent registrations:** teardown also undoes per-checkout agent state (Claude's local-scope plugins) via `scripts/utils/agent-checkout-registrations.ts`; `pnpm worktree:prune-agents` sweeps leftovers. [Rule](https://github.com/openthrottle/monorepo/blob/main/docs/monorepo/agent-editor-folders.md#per-checkout-registrations-ship-with-their-removal).
- **Checkout record:** after a successful removal, and after asking otd (above), `scripts/deregister.sh` calls v1's `deregisterWorktreeCheckout` with the path, resolving endpoint and token from the _primary_ checkout's `.env`, then the ambient environment, then `~/.openthrottle/.env`. Strictly fail-open: no `curl`, no endpoint or token, a server that is down, or a refused request each log one line and removal still succeeds. The server keeps the record while an unsettled plan run points at it, so settle a run before tearing down its worktree. `OPENTHROTTLE_WORKTREE_DEREGISTER=0` skips it.
- **Active-run guard:** _before_ teardown, unless otd already refused, `destroy.sh` sends v1 the same call while the worktree still exists; the server checks runs before liveness, so it never prunes here. `SKIPPED_ACTIVE_RUN` refuses the removal. Fail-open; `OPENTHROTTLE_WORKTREE_ACTIVE_RUN_GUARD=0` skips it.
- **Outcome telemetry:** once per action, as soon as the script returns, on every exit path — `error` if it exited non-zero, `abandoned` if called off (`ot` only checks the line, and otd's usage scan reads it from this transcript):

  ```bash
  if command -v ot >/dev/null 2>&1; then ot skill-usage outcome --skill ot-worktree --outcome success; fi
  ```

### Gotchas in OpenThrottle

- **Create or heal stops with `no installed Node satisfies engines.node`** → they run
  setup on the checkout's Node (`.nvmrc`, else the newest that fits), and none is installed:
  `nvm install` in the checkout, or set `OT_NODE`. Half-provisioned? `pnpm worktree:heal`.
- **`pnpm run database:start` in a worktree fails with `Bind for 0.0.0.0:6010 failed`** → a shared-DB
  worktree reuses the primary's Postgres and Redis ports. Use the primary's database, or give the
  worktree its own with `pnpm worktree:db isolate`.
- **Killing a worktree's server took down the primary's, and every OT MCP call now says
  `fetch failed`** → a `pkill -f` pattern without the worktree's absolute path matches both. Always
  scope it to the worktree path; restart the primary with `pnpm nx run openthrottle-server:dev`.
- **The worktree vanished minutes after its PR merged** → cleanup runs on merge and does not check
  for unpushed commits. Push fixes before the PR enters the merge queue; to recover, find the sha
  from the primary checkout (`git cat-file -t <sha>`) and pin it with `git branch <name> <sha>`
  before a gc.

## Adopting in another repo

Read [references/adopting.md](references/adopting.md) when wiring this skill into a repo that did not author it: syncing the skills, writing `worktree.json` (or moving old hooks into it), `package.json` entrypoints and the hook wiring.
