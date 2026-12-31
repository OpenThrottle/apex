# The weekly run

The values for running this skill every week with nobody watching. They go into the automation that already exists,
`Nightly slow tool call audit` (`01a2c5ac-f265-7575-bae1-040a6e580039`), in the app's automation editor. An agent cannot
make this change: the automation has Auto access, which only the user can give.

## Before you enable it

1. **The skill must be on `main`.** Every run starts from `origin/main`, so without it there the run has no skill.
2. **Know what Auto means.** The run can execute code as you, on this Mac, with nobody watching. It needs that:
   on a lower mode ordinary pipes and scripts wait for an approval nobody is awake to give. That is how the
   compute audit lost its 240 minutes, five seconds in. Such a request is now refused after 10 minutes, but
   the work is still not done.

## Values

| Field | Value |
| --- | --- |
| Name | `Weekly tool call audit` |
| When | Saturday, 01:00, time zone `America/Los_Angeles` |
| Each run | A new chat (the app calls it a new thread) |
| Repository | apex |
| Workspace | A new worktree per run, base branch `origin/main` |
| Keep worktrees | 1 |
| Agent, model, effort | Claude Code, Opus, medium |
| Access | Auto (already set) |
| If a run is missed | Skip |
| When already running | Skip |
| Timeout | 240 minutes |

- **Weekly**, because a day of history is too little to size a win, and each run is hours of heavy builds.
- **A new worktree**, because on an existing checkout the run would switch branches under you. The old automation used
  the main checkout, and was skipped there because the compute audit held it.

### Prompt

```text
Use the ot-tool-call-audit skill for a full run. This is the unattended weekly run: follow its unattended rules. You have 210 minutes; keep the last 60 for the gates and the draft PRs. Open at most 3 draft PRs, biggest win first, at most one of them high risk, and never merge one. Reply with the hours spent waiting and on what, the PRs ranked by size of win and risk, how earlier wins held up, what is my call, and any command you were refused.
```

### Allowed commands

One per line, 18 of the 20 an automation may have. Each is literal words with an optional last `*`.

```text
git fetch origin
git switch *
git add *
git commit *
git push -u origin *
git status *
git diff *
git log *
git branch --show-current
cd *
gh pr list *
gh pr view *
gh pr create *
cargo xtask *
python3 skills/ot-tool-call-audit/scripts/scan.py *
skills/ot-worktree/scripts/create.sh *
skills/ot-worktree/scripts/destroy.sh *
ot skill-usage outcome *
```

Two kinds of command cannot be on the list, so Auto decides them:

- `bash <script>` and `/usr/bin/time <command>`: the editor refuses shells and launchers. That is why the skill calls
  the worktree scripts by their path.
- A command with `$(…)` or a redirection to a file, which never matches an entry.

## After you enable it

Press **Run now** once while you are around. Read its reply's "Refused or skipped" part and the run's own list of
refused commands. Both should be empty. Add a refused command to the list only when the skill really needs it.

The first run finds or creates the OpenThrottle note `Tool call audit: candidates`. Mark an entry `go` or `no` there to
decide it for the next run.

## Starting from nothing

When the automation above is gone, an agent whose `ot-mcp` has the `automations` toolset can propose the same values with
`create_automation`. It proposes at most `autoAcceptEdits`, and the automation stays off until you approve it. When you
approve it, switch the access to Auto and set Keep worktrees to 1, which the tool has no field for.
