# Agent evals

These replay the failures agents keep hitting in real apex work, with the real Claude Code, and score how
often each one still happens. Use them to try a change to a prompt, a skill, `AGENTS.md` or an MCP tool
before it ships.

```bash
cd evals
python3 run.py list                                   # the cases
python3 run.py run mine                               # your worktree as it is now, on the tuning cases
python3 run.py show baseline mine                     # side by side, with the real-world rate of each failure
python3 run.py fails mine --check quoted_globs        # the evidence behind each failed check
python3 trace.py results/mine/loop-cli-column-opus-1.jsonl   # one transcript, short
```

It needs macOS, Python 3.11 or later, a signed-in `claude`, and `/Applications/OpenThrottle.app` (its `otd`
serves each sandbox). It runs on your Claude subscription: the environment is stripped of API keys, and a
run stops cleanly at the usage limit. One pass over the tuning cases (3 trials, 2 models, 54 runs) takes
10 to 20 minutes with `-j 12`, longer while something else is compiling.

## What you can edit

| To change | Edit | Then |
| --- | --- | --- |
| `AGENTS.md`, `CLAUDE.md`, a tier's `AGENTS.md`, a skill, `.openthrottle/`, `docs/verify-app.md`, `docs/browser.md` | the file itself, in this worktree | run |
| the loop's prompt (`crates/loop/src/prompt.rs`, `crates/domain/src/reply.rs`) | the Rust source | build, run |
| an OpenThrottle tool (`applications/mcp`) | the Rust source | build, run |
| a case | `cases/<name>/case.toml` and its optional `setup.py` | run |
| what counts as a failure | a function in `checks.py` | `python3 run.py regrade <name>` |

```bash
cargo build --workspace --bin ot-mcp --bin ot --example render_prompt --example shared_units
```

`bin/current` links to those builds. To compare two builds, copy each into its own folder and pass
`--tools bin/<folder>`. `--variant <git ref>` takes the guidance files from a commit instead of the worktree.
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

`failures.toml` says how often each failure happened in real runs. `python3 history.py` counts the shell ones
again over the transcripts on this Mac, with the same code that grades a trial. After a change ships,
`history.py --since <date>` says whether it worked where it matters.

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

1. Find it in real transcripts and count it. A failure seen once is not a case.
2. Add a check to `checks.py` that recognises the same signature, and a row in `failures.toml`.
3. Add a case modelled on the real request. Run it against the commit from before your fix
   (`--variant <ref>`) and see it fail. A case that never fails measures nothing.
