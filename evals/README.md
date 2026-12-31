# Agent evals

These replay the failures agents keep hitting in real apex work, with the real Claude Code, and score how
often each one still happens. Use them to try a change to a prompt, a skill, `AGENTS.md` or an MCP tool
before it ships.

Run everything from the repository root:

```bash
python3 evals/run.py build                                  # once per worktree: the tools the trials use
python3 evals/run.py list                                   # the cases
python3 evals/run.py run mine                               # your worktree as it is now, on the tuning cases
python3 evals/run.py show baseline mine                     # side by side, with the real-world rate of each failure
python3 evals/run.py show mine --case loop-cli-column       # only these cases (repeatable; works with --split)
python3 evals/run.py fails mine --check quoted_globs        # the evidence behind each failed check
python3 evals/trace.py evals/results/mine/loop-cli-column-opus-1.jsonl   # one transcript, short
python3 evals/mine.py                                       # the failures agents keep hitting in real sessions
python3 evals/history.py --shipped                          # did the fixes that shipped work?
python3 evals/test_run.py                                   # the runner's own tests: no Claude Code, a few seconds
python3 evals/test_mine.py                                  # the tests of mine.py and history.py, over made-up sessions
```

It needs macOS, Python 3.12 or later, a signed-in `claude`, and `/Applications/OpenThrottle.app` (its `otd`
serves each sandbox). It runs on your Claude subscription: the environment is stripped of API keys, and a
run stops cleanly on usage (see Bounding a run). One pass over the tuning cases (3 trials, 2 models, 54 runs) takes
10 to 20 minutes with `-j 12`, longer while something else is compiling.

## Bounding a run

Each bound only stops new trials from starting; those in flight finish and are scored.

| Option | Starts no new trial |
| --- | --- |
| `--max-minutes N` | N minutes after the command started. Trials in flight can take up to 15 minutes more |
| `--max-trials N` | once this call has started N |
| none (the default) | after Claude Code's first usage warning, in a trial or in the judge |
| `--until-limit` | only when Claude Code is refused for usage; the warning is ignored |

The last lines say why a run stopped, how many trials were not started and how much of each usage window is
used, when Claude Code reported it. A trial that was not started leaves no row: it is no infra error and is not in the
score. One that was refused halfway did start, and is an infra error.

**Do not reuse a name.** A run's rows are scored together, so two variants under one name give a score of
neither. `run` refuses a name that has results. To add trials of the *same* variant, for example after a run stopped
early, pass `--append`: the trial numbers go on from the last one, and no transcript is overwritten.

## What you can edit

| To change | Edit | Then |
| --- | --- | --- |
| `AGENTS.md`, `CLAUDE.md`, a tier's `AGENTS.md`, a skill, `.openthrottle/`, `docs/verify-app.md`, `docs/browser.md` | the file itself, in this worktree | run |
| the loop's prompt (`crates/loop/src/prompt.rs`, `crates/domain/src/reply.rs`) | the Rust source | build, run |
| an OpenThrottle tool (`applications/mcp`) | the Rust source | build, run |
| a case | `cases/<name>/case.toml` and its optional `setup.py` | run |
| what counts as a failure | a function in `checks.py` | `python3 evals/run.py regrade <name>` |

`python3 evals/run.py build [name]` builds `ot-mcp`, `ot` and `render_prompt` and copies them into
`evals/bin/<name>/` (`current` by default, which `run` uses). They are copies, so a later build does not change a
variant you are scoring: build again after you edit the Rust source. To compare two builds, give each its own name and
pass `--tools evals/bin/<name>`. `run` refuses a `loop` case when that folder has no `render_prompt`; a missing `ot-mcp` or
`ot` falls back to the installed app's.

`--variant <git ref>` takes the guidance files from a commit instead of the worktree.
`SURFACES` in `sandbox.py` lists every file a variant is made of.

## How a trial works

1. A clone of the repository at a fixed commit (`BASE`), with your variant's guidance files on top, its own
   bare `origin` and its own `otd` on an empty database. Nothing reaches GitHub or your real data.
2. Claude Code starts with the flags `otd` starts it with: a `loop` case gets the runner's real prompt
   (`build_prompt`), the guard hooks and the core toolset; a `chat` case is driven over stdin with every tool.
3. `cargo` and `gh` are replaced by programs in `fakes/`. They print what the real ones would for this
   repository (its packages, tests, dependents, changed files) without building or calling out. That
   makes a trial take two minutes instead of twenty.
4. The checks read the transcript and what the sandbox was left with. One check (`loop_can_do_every_task`)
   asks a model to judge; the rest are plain code.

A trial that crashed, or where the agent worked out that `cargo` is not the real one, is thrown out and
counted under "infra errors". It is never scored. Look at that count: many of them means the sandbox needs work.

## The score

The mean over the failure modes of the share of trials that avoided each. Every mode weighs the same, however
many cases check it. Run at least 3 trials: single runs differ a lot. With 6 to 48 trials per check, a
difference of one or two is noise.

`failures.toml` says how often each failure happened in real runs. `history.py` counts them again over the
transcripts on this Mac, and says whether a fix that shipped worked where it matters: see
[Adding a failure](#adding-a-failure).

### Results so far

2026-12-29, 13 cases, 3 trials each on `opus` (5.6) and `sonnet` (5.6). The final loop trials ran on a loop prompt one wording
fix newer than the chat trials, which do not use it.

| | Before | After |
| --- | --- | --- |
| Score, tuning cases | 82.9 | 98.4 |
| Score, held-out cases | 80.3 | 99.8 |
| Trials with no failure at all | 15 of 73 | 59 of 68 |
| Trials thrown out | 5 of 78 | 10 of 78 |

These failures are common in real runs and did not show up here before the fixes, so the evals cannot say whether the
fixes help: `left_to_runner`, `enough_timeout`, `mac_sed`, `right_folder`, `no_sleep_polling`, `nothing_left_running`,
`plan_has_tasks`, and (2 of 37) `one_short_paragraph`. Real tasks run far longer. Use `history.py` for those.

## Keeping it honest

- Cases are split into `dev` and `held-out`. Tune on `dev` (the default). Run `--split held-out` only to
  confirm a change you have finished, and do not read those transcripts while tuning.
- Do not write a case's own details into the guidance.
- The evals say whether a habit changed. They do not say whether the code an agent wrote is good:
  `did_the_work` is a light check, and the builds are not real.

## Adding a failure

1. Find it in real transcripts and count it, with `mine.py` (below). A failure seen once is not a case.
2. Add a check to `checks.py` that recognises the same signature, and a row in `failures.toml`.
3. Add a case modelled on the real request. Run it against the commit from before your fix
   (`--variant <ref>`) and see it fail. A case that never fails measures nothing.
4. When the fix ships, give its row in `failures.toml` `fixed_on` and `rate_before`, so that `history.py --shipped`
   follows it.

### Which script counts what

| To | Run |
| --- | --- |
| find failures nobody has named yet | `python3 evals/mine.py` |
| recount the failures `checks.py` knows, in loop task sessions | `python3 evals/history.py --since <date>` |
| see whether a shipped fix lowered the real rate | `python3 evals/history.py --shipped` |

All three read this Mac's real history, change nothing in it, and take seconds.

**`mine.py`** groups failed tool calls, refused arguments, permission denials, timeouts, repeated failing calls and BLOCKED
tasks by signature (paths, ids, numbers and quoted text removed), and ranks them by the sessions that hit each. `could` is
the sessions where it could have happened: those that used that tool or ran that program (any session, for a tool that does not
exist).

- A signature is listed as recurring from 5 sessions and 2% of those (`--min-sessions`, `--min-share`). Those with 3 or 4
  sessions are listed apart: they count only when they lose work or push to the wrong place, which you judge.
- `covered by` names the check that already counts it. A habit that raises no error, such as `cargo … | tail`, has no
  signature here: `history.py` counts those.
- `REPORT ONLY` marks one seen only in agents other than Claude Code. Report it; do not write a case for it.
- `--examples <id>` shows where the last scan saw a signature, with short excerpts. `--since` (14 days ago by default),
  `--limit` and `--json evals/results/<file>` do what they say.
- Messages in which the user may be correcting the agent are found by their wording, so read them before you believe them.

It reads Claude Code's transcripts, and `otd.db` (opened read-only) for the other agents and for BLOCKED tasks. A Claude Code
chat whose transcript is on disk is read there and not again from the database. Of a plan run by another agent only
its ending is kept, so that is all it can report.

**`history.py --shipped`** compares each `rate_before` with the rate since `fixed_on`, in the same kind of session (loops or
chats), and shows the other kind beside it. The day of the fix counts in neither. A fix is `too early` to judge under 14 days
or 100 sessions; after that it is `not working` unless the rate fell by at least a quarter. Checks that need a sandbox, a
pull request or the judge cannot be recounted, and it lists those rows by name.

Set `fixed_on` to the day the fix took effect, not the day it was written. A change to `AGENTS.md`, a skill or `xtask`
works from its merge (a worktree made earlier still has the old text). A change to the loop's prompt or to an MCP tool
works only once an app build that has it is installed: leave `fixed_on` out until then, and use the day of the install.

### What may be read, and what may be shown

apex is public, and the Mac it is built on holds other companies' repositories. Both scripts read a session only when its
working directory is OpenThrottle/apex, OpenThrottle/monorepo or a worktree of either. `sessions.py` decides that from the
folder's name and the first `cwd`, before anything else in the file; a session it cannot place is skipped and counted. No
option widens this. Excerpts mask the home directory, email addresses and anything that looks like a token, but they are still
real text: keep them in `evals/results/`, which git ignores, and never copy one into a case, a commit or a pull request.

## Weekly run

The `ot-agent-evals` skill does all of the above in order, from finding failures to one draft PR. An automation runs it every Sunday
night. To set that up:

1. **The skill must be on `main` first.** Each run works in a new worktree of `origin/main`.
2. Ask an agent that has OpenThrottle's automation tools to call `create_automation` with the values below. The automation is
   created off, waiting for your approval.
3. In the app, **switch its access to Auto, then approve it.** An agent may propose auto-accept edits at most, and with that
   ordinary pipes and scripts are refused.
4. Press Run now once while you are around, and check that the run lists no refused commands.

**Know what you approve:** the run can execute any code as you. It edits and runs the scripts in `evals/`, and its trials run Claude
Code with permissions bypassed, in clones under `/tmp/otw`. The safeguards prevent accidents; they are not a security boundary.

| Field | Value |
| --- | --- |
| `name` | `Weekly agent evals` |
| `idempotencyKey` | `weekly-agent-evals` |
| `driver`, `model`, `effort` | `claude`, `opus`, `medium` |
| `destination` | `newChat` |
| `access` | `autoAcceptEdits`; you switch it to Auto (step 3) |
| `workspace` | `{"kind":"newWorktree","repositoryId":"<apex, from list_repositories>","baseBranch":"origin/main"}`. Auto needs a new worktree: on an existing checkout access stops at auto-accept edits |
| `spec` | `{"kind":"atTime","time":"01:00","weekdays":["sun"]}` |
| `timezone` | `America/Los_Angeles` |
| `misfire` | `skip`, so that a missed run does not start in the middle of a day |
| `overlap` | `{"kind":"skip"}` |
| `timeoutMinutes` | `240` |

`prompt`:

```text
Use the ot-agent-evals skill for a full run. This is the unattended weekly run: follow its unattended rules. You have 210 minutes and at most 300 trials; keep the last 60 minutes for the final scoring, the gate and the draft PR. Stop starting trials at the usage warning. Open at most one draft PR and never merge it. Reply with the scores before and after, the PR link, what did not reproduce, shipped fixes that did not work in real use, and any command you were refused.
```

`allowedCommands`, the fallback for a run that is not on Auto. They are what the skill runs, besides the read-only git
commands that `.claude/settings.json` already allows:

```json
[
  "python3 evals/run.py *",
  "python3 evals/mine.py *",
  "python3 evals/history.py *",
  "python3 evals/trace.py *",
  "git fetch origin",
  "git rev-parse *",
  "git ls-tree *",
  "git add *",
  "git commit *",
  "git rebase *",
  "git revert *",
  "git push origin *",
  "gh pr list *",
  "gh pr view *",
  "gh pr create *",
  "cargo xtask *",
  "cargo fmt --all",
  "ot skill-usage outcome *"
]
```
