# Tear down the worktree (only after a successful PR)

Loaded from `ot-loop-apex` § Finishing, once the plan's PR is open and the run is settled.

The branch now lives on the remote, so removing the worktree frees it to be checked out in the
primary checkout for manual verification, and gives back its `target.noindex/` (13–26 GB).

1. **Confirm the PR is real.** You have its URL, and `git status` in the worktree shows the branch
   up to date with its remote and nothing uncommitted. If not, **don't tear down**: leave the
   worktree, settle the run `FAILED` (if you haven't settled it), and report, so no work is lost.
2. **Stop anything you started in the worktree:** an `ot-app` or `otd` you ran from it, a
   a build watcher, a background final list. Match processes by this worktree's path only, never by a bare
   name such as `otd`: that also kills the primary's daemon and every MCP session on it.
3. **Remove it with the `ot-worktree` skill's destroy**, never a bare `git worktree remove`. Run it
   from inside the worktree or pass its path. It refuses the primary checkout and a dirty tree,
   prunes admin dirs, deregisters the worktree's OT checkout record (best-effort), and keeps the
   branch, which both the PR and the verification checkout need. Never pass `--delete-branch`. Add
   `--force` only if it reports a dirty tree after you have confirmed everything is committed and
   pushed. `--dry-run` shows what it will do.

   `otd`'s worktree cleanup (Settings → Worktrees) removes only worktrees the daemon created, never
   one this loop made, so teardown stays the loop's job.
4. **Report** the PR link, and that the branch is free to check out in the primary
   (`git checkout <branch>`) or in a fresh worktree from `ot-worktree`'s create.
