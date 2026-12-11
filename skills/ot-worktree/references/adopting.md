# Adopting ot-worktree in another repo

1. Sync the skills (`./skills/ot-skill-sync/scripts/sync.sh`, or the `ot-skill-sync` skill).
2. Optionally commit `.openthrottle/worktree.json` with whatever makes a fresh checkout usable. Skip
   it entirely if `git worktree add` is already enough.
   ```json
   {
     "setup": { "commands": ["npm ci"], "timeoutMinutes": 5 },
     "teardown": { "commands": ["docker compose down"] }
   }
   ```
   Put anything longer than a line in a script the repo keeps, and call it from a command. Setup must
   be safe to repeat. See [contract.md](contract.md) for the variables and failure rules.
3. In the OpenThrottle app, approve the two lists in the repository's worktree settings, so `otd` runs
   them for its own worktrees too. A changed command needs approving again.
4. Optionally add the human entrypoints to `package.json`. Copy these verbatim — they resolve the
   skill wherever it lives, so there is nothing to adjust per repo:
   ```json
   "worktree:new": "sh -c 'd=skills/ot-worktree/scripts; [ -x \"$d/create.sh\" ] || d=.agents/skills/ot-worktree/scripts; exec \"$d/create.sh\" \"$@\"' --",
   "worktree:heal": "sh -c 'd=skills/ot-worktree/scripts; [ -x \"$d/heal.sh\" ] || d=.agents/skills/ot-worktree/scripts; exec \"$d/heal.sh\" \"$@\"' --",
   "worktree:remove": "sh -c 'd=skills/ot-worktree/scripts; [ -x \"$d/destroy.sh\" ] || d=.agents/skills/ot-worktree/scripts; exec \"$d/destroy.sh\" \"$@\"' --"
   ```
   **Why a ladder and not a path.** The skill lives at `skills/` in the repo that _authors_ it
   and at `.agents/skills/` in a repo that _installed_ it with `npx skills`. Neither path is right
   everywhere, so the ladder prefers the authoring path, falls back to the installed one, and `exec`s,
   so no extra process sits between the caller and the script's stdout (the `WorktreeCreate` hook
   reads `create.sh`'s stdout as the worktree path).
5. Optionally wire the Claude `WorktreeCreate` hook in `.claude/settings.json` and Cursor's
   `.cursor/worktrees.json` provision-in-place command at the same scripts, using the same ladder.

## Moving from the old hooks

A repo with `.worktree/` or `scripts/setup_worktree.ts` hooks keeps working unchanged. To move it,
so that `otd` runs the same steps:

- Put what `provision.sh` and `heal.sh` do into `setup`, and what `teardown.sh` does into
  `teardown`, then delete the hooks. There is no separate heal step.
- In those scripts, replace `OPENTHROTTLE_SOURCE_REPO` with `OT_REPO_PATH` and
  `OPENTHROTTLE_WORKTREE_PATH` with `OT_WORKTREE_PATH`: `otd` sets only the `OT_*` names.
