---
name: ot-tool-call-audit
description: Measure how long agents waited on tool calls in the apex repository, find the causes, and open draft PRs for proven speed-ups, ranked by size of win and risk. USE WHEN the user runs /ot-tool-call-audit, asks which tool calls or commands are slow, how much time agents spend waiting, what can be sped up 10x, or for "tool call wins", for one slow command too, or when an automation starts the audit. Not for reviewing one plan run (ot-beta-loop-review).
compatibility: The apex repository on macOS, with Python 3.11+, `gh` signed in, and the OpenThrottle app running with its MCP server (openthrottle-apex)
metadata:
  author: openthrottle
  last-reviewed: '2026-12-31'
  version: '1.0.0'
---

# ot-tool-call-audit

The request this skill answers, in the user's words:

> Audit my history using agents in this codebase and find places where tool calls were slow. How much time
> is spent waiting on things? What things can we speed up by 10x? Open PRs for all the wins you find, and
> rank them by size of win and level of risk (high, medium and low).

Steps 2, 4 and 6 answer its three parts, and step 7 reports them. Run every command from the repository
root, unless a step says otherwise.

## Which kind of run

| | Unattended (the prompt says so, or an automation started it) | By hand (everything else) |
| --- | --- | --- |
| New PRs | at most 3 | no limit |
| High-risk PRs | at most 1 | no limit |
| TOOL CALL WINS PRs already open | top up to 3 open; at 3 or more, only steps 1, 2, 3 and 7 | no limit |
| Questions | never ask: take the default and report it | allowed |

Everything else on this page holds for both, the limit of one wording PR included.

**By hand with a target** (a command or a tool): skip the ranking. In step 2 also run the scanner with
`--group` on the target, in step 3 check only earlier wins on it, and in step 4 look only at it.

**Unattended:** write plain single commands, with no pipe, `&&` or variable where one command will do. When
a command is refused, do not look for another way to run it: note it for the reply and go on with what does
not need it. The weekly automation's values, for the user who sets it up, are in
[references/weekly-run.md](references/weekly-run.md).

## Rules for every win

**Size** is hours saved per 28 days: calls per 28 days × (time before − time after).

| Size | Hours saved per 28 days | | Risk | The change |
| --- | --- | --- | --- | --- |
| High | 8 or more | | High | changes shipped product code, or how a check decides |
| Medium | 2 to 8 | | Medium | keeps state between runs, or changes shared build settings |
| Low | 1 to 2 | | Low | anything else |
| no PR | under 1 | | | |

- Rank by hours saved. 10x is a goal, not a minimum: show the speed-up beside the hours.
- Dropping, skipping or weakening a test or a check is never a win.
- A fix must help whichever agent runs the command. A Claude Code hook or flag alone is not a fix.
- **You may edit** xtask, build and test settings, scripts, skills, `AGENTS.md`, product code and
  `.openthrottle/scripts/`.
- **Off limits:** the JSON files in `.openthrottle/`, `.agents/agent-config.json` and the files generated
  from it (`.claude/settings.json`, `.mcp.json`), and the unattended-run guard (`crates/guard` and the code
  that applies it). A win that needs one goes in the note as `needs a protected file`.
- **NEVER put text from a transcript in a PR, commit, plan or the note.** apex is public and the transcripts
  are not. Use only command names, counts and timings, and never commit the scanner's output.
- Never pause, stop or slow the user's other work to get a quiet machine.

**A wording change** (a line in `AGENTS.md` or a skill about an agent habit, such as sleeping too long or
running a check twice) cannot be timed. It states an upper limit on the hours instead of a proof, and says so.
At most one PR a run may be only wording. `AGENTS.md` may not grow: replace or shorten an old rule, and
compare `wc -c AGENTS.md` before and after. Telling agents to run a check less counts only when something else
already covers what it checks; name that in the PR.

## The note

One OpenThrottle note is the memory between runs. Its first line is `# Tool call audit: candidates` and its
tag is `tool-call-audit`. Find it with `list_notes` and that tag. One entry per candidate:

```markdown
## <short name>
- Status: new
- Cause and fix: <one line each>
- Hours per 28 days: <n> · speed-up: <n>x · size: <grade> · risk: <grade>
- Evidence: <calls, p50, p90, timing pairs; file:line of the cause>
- Date: <YYYY-MM-DD>
```

| Status | Meaning, and what a run does with it |
| --- | --- |
| `new` | Waiting for the user. Already proposed: leave it alone |
| `go` | The user wants it. Take it in step 4, before anything new |
| `no` | The user does not want it. Never propose it again |
| `unproven` | The timing pairs disagreed. Already proposed: leave it alone |
| `needs a protected file` | The user has to make this change |
| `PR #n` | A PR was opened. When it is closed without merging, change this to `no` |

- **Only the user, or an agent the user told to, sets `go` or `no`.** The closed PR is the one exception.
- Leave the hours and date of a `no` entry as they were. When its cost has at least doubled since, mention it
  in the reply and open no PR.
- A `go` lifts only "already proposed". Proof, limits and off-limits files still apply.

## Steps

### 1. Start

1. Run `date` and write down the start time and the budget: the prompt's, else 210 minutes. The last 60 are for
   gates and PRs.
2. Run `git fetch origin`.
3. List earlier wins, open, merged and closed. The search also finds PRs that only mention the label, so the
   filter keeps those whose body starts with it:

   ```bash
   gh pr list --state all --limit 100 --search '"TOOL CALL WINS" in:body' --json number,state,mergedAt,title,body --jq '.[] | select(.body | startswith("**TOOL CALL WINS")) | [.number, .state, .mergedAt, .title] | @tsv'
   gh pr list --state all --limit 100 --search '"COMPUTE WINS" in:body' --json number,state,mergedAt,title,body --jq '.[] | select(.body | startswith("**COMPUTE WINS")) | [.number, .state, .mergedAt, .title] | @tsv'
   ```

4. Find unfinished plans on the same subject with `semantic_search` (sources `plan` and `task`) for "slow tool
   calls", then for each command you later consider. `get_plan` shows a plan's status. A decision against a fix
   stands unless you have a measurement it did not: then the candidate names that plan and is the user's call.
5. Read the note. If there is none, create it with `create_note`. If the note tools are missing, go on, put the
   entries in the reply and say so.

Everything found here counts as already proposed, except entries marked `go`.

**Done when** you have the start time, the number of TOOL CALL WINS PRs open, how many PRs this run may open,
and the list of what is already proposed.

### 2. Measure

Run the scanner for 28 days, then from the date the last TOOL CALL WINS or COMPUTE WINS PR merged:

```bash
python3 skills/ot-tool-call-audit/scripts/scan.py --days 28
python3 skills/ot-tool-call-audit/scripts/scan.py --since <YYYY-MM-DD>
```

The 28 days give the size. The second window shows what is slow now: a group that is fast there is already
fixed. When it is 7 days or longer, take calls per 28 days from it (calls × 28 ÷ its days); when shorter, take
them from the 28 days.

How to read it:
- A chained command (`a && b`) counts whole in every group it names, so a group's real hours lie between the
  `alone` and `hours` columns. Never add groups together, and never quote `hours` alone as a group's cost.
- Background commands are apart, because the agent may have been working meanwhile. They are not waiting.
- An hour in a loop counts the same as an hour in a chat.

**Done when** you can write: hours waiting, their share of session time, the groups they went on, the split
between loops, automations and chats, and the agents without timings.

### 3. Check earlier wins

For each merged TOOL CALL WINS PR, run this on the group its command is in, with the date it merged:

```bash
python3 skills/ot-tool-call-audit/scripts/scan.py --group "cargo xtask sqlx-prepare" --split 2026-12-29
```

It answers `held up`, `no improvement` or `too early` (under 14 days or 20 uses after the date). When it warns
that too few calls ran alone, look at `--examples 5` before you believe the answer.

A win with `no improvement` goes to the front of step 4. Never revert it yourself: propose a fix or its removal
as one of this run's PRs.

**Done when** every merged TOOL CALL WINS PR has one of the three answers.

### 4. Find causes

Take candidates in this order: wins from step 3 that did not last, entries marked `go`, then the groups with the
most hours that are not already proposed. For each:

1. Read real calls: `python3 skills/ot-tool-call-audit/scripts/scan.py --group "<name>" --examples 5`. They are the
   longest, not the typical ones. When a group has few calls in the second `calls` column (`alone`), time the command
   once by itself before you believe its hours: `cargo fmt` stood second with 47 hours and takes 5 seconds, because it
   is nearly always chained to a build.
2. Read the code that runs, until you can name the file and line that costs the time. Look for work done twice,
   work nothing needs, waiting on a lock, a fixed sleep, a cold build that could be warm, and output the agent
   had to fetch again.
3. Write one line: cause, fix, hours saved per 28 days, speed-up, risk. The hours are an estimate until step 5.

Write down what cannot be sped up, and why.

**Done when** each of the ten largest groups by hours (with a target: the target) has a candidate line, a reason
it cannot be sped up, or "already proposed".

### 5. Prove one win

Work on one win at a time, in the order of step 4 and by hours saved within it. Before each, check:

- **Time:** with 60 minutes or less of the budget left, start nothing new. Finish what is proven and go to step 7.
- **Disk:** `get_machine_load` gives `diskFreeBytes`. Below 80 GB (80,000,000,000), start nothing new and go to
  step 7.
- **Limits:** when the run's PRs are used up, go to step 7. When the one High-risk PR is used up, put every other
  High-risk win in the note as `new`, for "Your call", and take the next candidate.

Then:

1. Make its worktree. The command prints the path; work there, and use a new worktree for every win:

   ```bash
   skills/ot-worktree/scripts/create.sh tool-call-<short-name> --base origin/main
   ```

2. Make the change and commit it with the `github-commit` skill, so that before and after are two commits:
   `git switch --detach origin/main` is before, `git switch <branch>` is after. `git branch --show-current`
   gives the branch's name; note it before the first switch.
3. Call `get_machine_load` and write down `load1`. On a busy machine, time anyway: alternating is what makes the
   pairs fair.
4. Time at least two pairs, alternating: before, after, before, after. `real` is wall time; `user` + `sys` is
   processor time:

   ```bash
   /usr/bin/time -p <command>
   ```

   Both sides start in the same state. For a warm time, run the command once untimed after every switch, because
   switching commits makes cargo rebuild. For a cold time, clear the same things before every run. Run no gate or
   build of your own while timing.
5. Show the result is unchanged: the same files written, the same tests run, and the same exit code on an input
   that should fail.

- **Every pair must be at least 30% faster in wall time.** When one is not, the win is unproven: put it in the
  note as `unproven` with its timings, and open no PR.
- Work out the hours again from the measured times. Under 1 hour saved per 28 days, drop it.

A wording change skips 2 to 5: make it, commit it and write down its upper limit.

**Done when** the win has its table of pairs, its load, its hours and its grades, or is in the note or dropped.
When it is not going to be a PR, delete its worktree (step 6, item 4) and take the next one.

### 6. Ship it

1. In the win's worktree, on its branch and not the detached commit, run the branch gate from `AGENTS.md`. One gate at a time.
2. Push the branch and open a draft PR with the `github-pull-request` skill. Starting this audit is the user's
   confirmation to push these new branches, so do not ask. Never merge a PR or mark it ready.
3. The PR body starts with this line, with its own grades, above the template's `# Summary`:

   ```markdown
   **TOOL CALL WINS** · size of win: **high** · risk: **low**
   ```

   The summary then has: what was slow and why, the before and after table (every pair, wall and processor time),
   the load during timing, the hours saved per 28 days and how they were worked out, and what could go wrong.
   PR #352 is the example: `gh pr view 352`.
4. Once the PR is open, delete the worktree from the repository root. The branch stays:

   ```bash
   skills/ot-worktree/scripts/destroy.sh tool-call-<short-name>
   ```

**A PR without its proof or without a passing gate is not opened.** When the gate fails and you cannot fix it in
the time left, put the win in the note as `new`, with the failing step and the branch name as evidence.

**Done when** the PR's URL is printed and the worktree is gone. Go back to step 5.

### 7. Report

1. Read the note again with `get_note` right before writing it, because `update_note` replaces the whole text and
   the user may have just added a `go` or `no`. Keep every status the user set. Add this run's PRs, unproven wins,
   protected-file wins and every win not taken.
2. Report the outcome: `success` also when nothing was worth a PR, `error` when the audit could not be done,
   `abandoned` when it was called off or the skill did not apply:

   ```bash
   if command -v ot >/dev/null 2>&1; then ot skill-usage outcome --skill ot-tool-call-audit --outcome success; fi
   ```

3. Reply with these, in this order. When nothing was worth a PR, say so in the first line.
   - **Waiting:** the hours, their share of session time, on what, and the split between loops and chats.
   - **PRs:** a table ranked by size, then risk with the lowest first: link, hours saved, speed-up, size, risk. Say which reach 10x.
   - **Earlier wins:** each with its answer from step 3.
   - **Your call:** the High-risk wins and other wins not taken that are new in this run, ranked the same way, and
     any `no` whose cost doubled. Say that marking an entry `go` or `no` in the note decides it for the next run.
   - **Cannot be sped up:** each with its reason.
   - **Refused or skipped:** every refused command, default taken, and candidate skipped for time, disk or limits.

**Done when** the note is updated and the reply has all six parts, "none" where one is empty.

## Gotchas

- The scanner's `--split` needs `--group`, with a name exactly as the table prints it. An unknown name exits 1.
- `gh pr list --state closed` lists merged PRs too. A PR closed without merging has the state `CLOSED`.
- After changing `scan.py`, run `python3 skills/ot-tool-call-audit/scripts/scan.test.py`: no gate runs it.
