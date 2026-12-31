---
name: ot-agent-evals
description: >-
  Find the failures agents keep hitting in real apex history, reproduce them as eval cases, and
  improve skills, prompts, tools and AGENTS.md until the score rises, ending in one draft PR.
  USE WHEN asked to find recurring agent failures, turn failures into evals, run or improve the
  agent evals, or tune a skill, prompt or AGENTS.md against evals, and for the weekly evals run.
  Not for reviewing one plan run (ot-beta-loop-review), authoring a skill (ot-skill-guide) or
  tuning code review (eval-builder).
compatibility: 'The OpenThrottle/apex repository on macOS, with git, gh, Python 3.12+, a signed-in `claude` and the OpenThrottle app'
metadata:
  author: openthrottle
  last-reviewed: '2026-12-31'
  version: '1.0.0'
---

# ot-agent-evals

Real failures become cases, cases become a baseline, and only then does a fix get written. Read
`evals/README.md` first: it explains the harness, its scripts and how to add a failure. This file says
in what order to use them and what counts as evidence.

**Two ways in.**

- **No target:** every step below.
- **A target** (a skill, a file or a described failure): in step 2 look only at fixes that touch it, and in
  step 3 use `mine.py`, `history.py` and real excerpts only to size and understand it. Every other rule
  stays. A target below the recurring bar is allowed, because the user asked; the report says it is below.

## Rules for the whole run

- **Budget.** Take the minutes from the prompt, else 210. The last 60 are for step 7's scoring, the gate and
  the PR. Give each `run.py run` before step 7 a `--max-minutes` that ends it 15 minutes before those 60
  begin, because trials in flight run on that long.
- **At most 300 trials**, over all calls, trial runs and thrown-out ones included. Count them with
  `grep -rh '' evals/results --include='rows.jsonl' | wc -l`, less the count at the start. Give every
  `run.py run` a `--max-trials` of what is left, and before each round of step 6 keep enough back for step 7:
  12 per failure, plus 2 per regression case and a few to spare.
- **When the time, the 300 trials or the usage warning stops a run**, start no more trials. Finish from the
  results there are and say what was left out. A fix without its full trials is not kept. Pass `--until-limit`
  only when the user, in a run by hand, asks to go past the warning.
- **Never set or use an API key.** The trials run on the subscription.
- **Models.** Trials run on `opus` and `sonnet`, never Haiku. `-n 3` is 3 trials on each, so 6 per case.
- **Off limits:** permission rules (`.agents/agent-config.json` and what is generated from it), the
  unattended-run guard (`crates/guard` and its use in `ot hook`) and `.openthrottle/`. A fix that belongs there becomes a
  `PENDING` follow-up plan in OpenThrottle with its evidence (`ot-plans` skill).
- **apex is public.** Cases, code, commits, plans and the PR hold descriptions, rates and made-up examples,
  never text copied from a real transcript.
- **Overlap the work.** Run builds and trials in the background, and wait for them before you end your turn.
  Build and mine together; write fixes while the baseline runs. It uses copied binaries and a commit, so
  edits to guidance and Rust do not disturb it. Leave `evals/` itself alone while trials run: each trial reads its
  `setup.py`, `fakes/` and `fixtures/` when it starts.
- **When unattended** (an automation started you): never ask a question; take the default and report it. Prefer
  plain single commands from the repository root. If a command is refused, do not look for another way to run
  the same thing: name it in the reply and go on.

## 1. Start

1. Note the time (`date`), the budget and the trial count.
2. `git fetch origin`, then look for a PR from an earlier run:

   ```bash
   gh pr list --state open --limit 200 --json url,headRefName --jq '.[] | select(.headRefName | startswith("ot/agent-evals"))'
   ```

   If it prints one, stop: name that PR in the reply and report the outcome `abandoned`.
3. In an automation's worktree, stay on its `automation/` branch, which its cleanup looks for; step 8 pushes under another
   name. Otherwise make a worktree with the `ot-worktree` skill, branch `ot/agent-evals-<yyyymmdd>`, base `origin/main`.
4. `git rev-parse origin/main` is the **start commit**. Write it down and use it wherever `<start>` appears:
   another worktree's fetch can move `origin/main` during the run.
5. Call the `get_machine_load` tool: `-j 12` when it says `light`, `-j 6` when `busy`, `-j 3` when `heavy`.
6. `python3 evals/run.py build baseline`, before any Rust edit.
7. `git show -s --format=%cs <BASE>`, with `BASE` from `evals/sandbox.py`. Only if it is more than 4 weeks
   old, set `BASE` to the start commit and check that the fakes still match the repository:

   ```bash
   python3 evals/run.py run base-check --variant <start> --tools evals/bin/baseline --case loop-cli-column --case chat-rebase-push --model opus -n 1
   ```

   Both trials must finish without `INFRA`, and `trace.py` must show no fake `cargo` or `gh` answer that
   contradicts the repository. Then commit it alone; otherwise put the old `BASE` back and report why.

Done when `evals/bin/baseline` holds `ot-mcp`, `ot` and `render_prompt`, and `BASE` is settled.

## 2. Follow up on shipped fixes

1. Correct `fixed_on` in `evals/failures.toml` for the last run's fixes, by the rule in `evals/README.md`: the
   PR's merge day, or for the loop prompt and MCP tools the day an app build with them was installed. To see
   whether the installed app has one, search its binary for a phrase of the new text:
   `grep -a -c -F '<phrase>' /Applications/OpenThrottle.app/Contents/MacOS/otd` (`ot-mcp` for a tool).
2. Run `python3 evals/history.py --shipped`. It judges a fix after 14 days and 100 sessions. One marked
   `not working` (its real rate has not fallen by a quarter) goes on this run's list, to be removed or replaced.
   A removal needs no gain: score it in step 7 and keep it if no check gets worse by more than 2 trials.

Done when every row it prints is on the list, or noted as working, too early or not recountable.

## 3. Mine

1. Find the last merged eval PR with the command of step 1, using `--state merged` and `mergedAt` added to `--json`.
   Scan from that day or from 14 days ago, whichever is earlier: `python3 evals/mine.py --since <date>`.
   Run `python3 evals/history.py --since <date>` too, for habits that raise no error.
2. Read real excerpts of the top uncovered candidates with `python3 evals/mine.py --examples <id>`. Read no
   history in any other way: these scripts keep other repositories out. A missing file at the top of the table is
   mostly an agent looking whether something exists: no failure unless the excerpts show a wrong guess that cost it work.
3. Keep a candidate when all of these hold:
   - It hit at least **5 sessions and 2%** of those where it could have happened, or at least **3 sessions** when it
     loses work or pushes to the wrong place.
   - It is a failure of the agent or its tools, not a normal result such as a test that was meant to fail.
   - One seen in the monorepo could also happen in apex.
   - Claude Code hits it. One seen only in other agents is reported, with no case and no fix.
4. Take **at most 5**, step 2's included, ranked by sessions affected times what each costs (turns, minutes or lost work).

Done when each candidate you read is taken, report-only or rejected with a reason. If none qualifies and step 2
found nothing, stop: report, open no PR, outcome `success`.

## 4. Reproduce

For each failure add a check, a `failures.toml` row (with `observed`, without `fixed_on`) and **two cases with different
requests**, one `dev` and one `held-out`. A step 2 failure that has both already needs none. Model them on the
kind of request that failed, with made-up names and text. When the failure needs a condition the sandbox lacks
(a slow command, a stale file, a moved branch), add that condition. Never tell the agent to fail, and never
hint at the failure.

A new check must be named in the case's `checks`, and in `FROM_TRANSCRIPT` in `evals/run.py` if it reads only the transcript.

Done when `python3 evals/run.py list` shows both cases, and each failure is **one commit** of its own. Fixes join that commit later.

## 5. Confirm it still fails, before any fix

Keep `dev` and `held-out` trials under separate run names: `run.py fails` prints the evidence of every trial in a run, and you
must not read held-out evidence.

1. Six trials of each new `dev` case on unchanged guidance:

   ```bash
   python3 evals/run.py run before-dev --variant <start> --tools evals/bin/baseline --case <dev case> -n 3 -j <j> --max-minutes <m> --max-trials <t>
   ```

   `--case` repeats. Replace a thrown-out trial (`INFRA`) with `--append --model <model> -n 1`, here and in every
   later count of 6 or 12.
2. Read one failing and one passing transcript of each `dev` case with `trace.py`, to be sure the check is right. After a change to a check,
   run `regrade` on every run so far.
3. **At least 2 of the 6 must fail.** If not, redesign the case, at most twice, each time under a new run name
   (`before-dev-2`). If it still does not fail, list the failure as **not reproduced**, drop its commit
   (`git rebase --onto <commit>^ <commit>`, with a clean worktree) and give it no fix.
4. Complete the baseline for what reproduced: the same command as `before-held`, with `--split held-out` and the
   held-out cases, and as `before-old` with `-n 1`, `--split all` and every case that
   `git ls-tree --name-only <start> evals/cases/` lists (the **regression set**).
5. A held-out case that never failed cannot improve, so its fix could not be kept. Redesign it now, within the same two redesigns, without
   reading its transcripts.

Done when each failure has 6 `dev` and 6 `held-out` baseline trials or is listed as not reproduced, and every
regression case has one trial per model. Write no fix that ships before point 3 is settled for its failure.

## 6. Improve

At most **3 rounds**, on `dev` cases only. In each round:

1. Read the failures (`python3 evals/run.py fails <run>`), name the cause and change the narrowest surface that
   removes it. In order of preference: a tool that accepts the input or explains itself, the skill concerned, then the
   loop prompt or an AGENTS.md file.
2. AGENTS.md files and the loop prompt have a **net-zero line budget** over the run: a new rule replaces or shortens an old
   one. Check it with `git diff --numstat <start> -- AGENTS.md '*/AGENTS.md' crates/loop/src/prompt.rs crates/domain/src/reply.rs`.
3. After a Rust change, `python3 evals/run.py build round-<n>` and pass `--tools evals/bin/round-<n>`. With none, keep
   passing `--tools evals/bin/baseline`.
4. Score under a new name, `round-<n>`, with the default `--variant` (your worktree), then
   `python3 evals/run.py show before-dev round-<n>`.
5. Commit each failure's fix by itself with `git commit --fixup=<that failure's commit>`. If a step 2 failure has no commit yet, make one.

Never put a case's details in the guidance, loosen a check to raise the score, or read held-out transcripts.
A check that is wrong may be corrected; then `regrade` every run, the baseline too.

Done when every `dev` case passes its trials, three rounds are over or the budget says to finish.

## 7. Confirm the final version

Start this when the last 60 minutes begin, at the latest, and sooner with many failures: `-j 12` finishes about 4 trials
a minute. Run the three calls at the same time, sharing `-j` between them, each with `--max-minutes 20` so that the gate
still fits. Change no guidance while they run. Use the final tools and your worktree:

1. `after-dev` and `after-held`: 6 `dev` and 6 `held-out` trials per failure. A round's trials do not count towards them.
2. `after-old`: the regression set with `-n 1`. For a case that dropped, bring both `before-old` and `after-old` to three per model
   (`--append -n 2`, each with its own `--variant` and `--tools`) before you believe it.
3. Compare with `show before-dev after-dev`, and the same for `held` and `old`.

**Keep a fix only if all three hold:**

- at least **4 more of the 12** trials after it avoid the failure than of the 12 before it;
- the `dev` case and the `held-out` case each improved;
- no other check, in the new cases or the regression set, got worse by more than **2 trials**.

Undo the rest: `git revert --no-commit <its fixup commit>`, then commit that as another fixup. If anything was undone,
build again if it was Rust and score what is left again under new names; without budget for that, keep no fix that it could have affected.

Done when every fix is kept with its numbers or undone with its reason.

## 8. Ship

If no fix or removal was kept, open no PR: say so, with the numbers, and go to [Report](#report).

1. In `failures.toml`, set `rate_before` for what was fixed, from step 3's real count, and `fixed_on` to today. For the loop prompt or an MCP tool
   leave `fixed_on` out. Step 2 of the next run corrects both. Fold each into its failure's commit.
2. Update the results in `evals/README.md`, in a commit of its own.
3. Fold the fixups, so that there is **one commit per failure**: `git rebase --autosquash <start>`.
4. Run the gate as AGENTS.md says. Fix what it finds; if that changes guidance, the scores no longer describe it, so undo that
   fix instead.
5. Push, as a command of its own, then open **one draft PR** with the `github-pull-request` skill:

   ```bash
   git push origin HEAD:refs/heads/ot/agent-evals-<yyyymmdd>
   ```

   Pass `--head ot/agent-evals-<yyyymmdd>` to `gh pr create`, since the local branch may have another name. Never merge it.

The PR shows:

- the new cases and the regression set apart, before and after, with trial counts;
- each failure's real rate and its eval rate;
- failures that did not reproduce, and report-only ones;
- shipped fixes that did not work in real use, and what was done about them;
- thrown-out trials, and anything a bound left out;
- what the evals cannot show.

Done when `gh pr view <url> --json isDraft,url` shows the draft. Search its body and the diff once for text from
real transcripts.

## Report

Reply with the PR's link or why there is none, what was fixed with its before and after, what was not reproduced or left
out, follow-up plans filed, refused commands, defaults you took, trials and minutes used. Then report the outcome once, on every exit
path (`error` if the run failed, `abandoned` if an open PR stopped it or this skill did not apply). When unattended, run only the
`ot skill-usage …` part, which the automation allows as a plain command:

```bash
if command -v ot >/dev/null 2>&1; then ot skill-usage outcome --skill ot-agent-evals --outcome success; fi
```
