---
name: ot-command-automation
description: >-
  Write a script that an OpenThrottle automation runs, with resumable steps (`ot step`), questions to
  a person (`ot ask`) and state kept between runs (`ot state`), and propose the automation for approval. USE
  WHEN asked to run a script or command on a schedule or timer, automate a recurring job, write a workflow
  with approval steps, make an automation's script resumable or remember its last run, or handle a
  webhook, a new issue or a new pull request with a script. Not for plans and tasks
  (ot-plans) or executing a plan (ot-loop-apex).
compatibility: 'OpenThrottle with an `ot` that has `ot step`, `ot ask` and `ot state`; its MCP server to propose the automation'
metadata:
  author: openthrottle
  last-reviewed: '2027-01-01'
  version: '1.2.0'
---

# ot-command-automation

An automation can run one shell line instead of prompting an agent. Put the work in a script in the
user's repository, in the language that repository already uses, and make an automation of the line that calls it.

When the job needs judgement on every run and no fixed order, an automation with a prompt fits better:
say so instead of writing a script.

## 1. Write the script

<!-- example: release.sh -->
```bash
#!/usr/bin/env bash
set -euo pipefail

day=$(ot step day -- date +%F)
ot step build -- ./build.sh "$day"

answer=$(ot ask publish "Publish the $day build?" --choices yes,no --timeout 2d)
if [ "$answer" = yes ]; then
  ot step publish -- ./publish.sh "$day"
fi
```

A resumed run starts the script **again from the top**. Finished steps print their saved output and
answered questions return their answer. Everything else runs again. So:

- **Wrap in a step whatever must not happen twice** (publish, send, create). Leave cheap reads outside.
- **Make each such step safe to repeat.** One that was cut off midway runs again from its start.
- **Take a value that changes from a step** (a date, a commit, a new id), as `day` is above. A finished
  step that comes back with another command line stops the run for good.
- **Use each step name once.** In a loop, put the item in the name: `ot step "test-$name" -- …`.
- `ot step` takes a command and its arguments. For a pipe, use a script or `sh -c '…'` with no data
  from outside in the string.
- `ot step` passes on the command's exit code and nothing retries it: handle a failure or let it end
  the script.
- `ot ask` exits 0 for any answer, `no` included, so compare the text. 124 means nobody answered in
  time, 125 that it failed, 130 that the run is being stopped. Never answer a question yourself: only
  a person may.
- Flush output as you go (`print(…, flush=True)` in Python), or the live log stays empty.
- Do not print secrets or save them with `ot state`: logs, step output and state are stored unencrypted.

To make a run easy to find, a script may say what it is about with `ot run subject <issue key or URL>` and
label it with `ot run tag <tag>…`. Only the script may: both refuse in an agent's shell, and do nothing outside
a run.

### Remember something for the next run

A step is saved for one run. What the next run has to know (a cursor, the last result) goes in `ot state`, as
a file in a worktree made for one run is lost:

<!-- example: new-commits.sh -->
```bash
#!/usr/bin/env bash
set -euo pipefail

head=$(ot step head -- git rev-parse HEAD)
since=$(ot step since -- ot state get cursor --default "")
if [ "$since" = "$head" ]; then
  echo "Nothing new since $since"
  exit 0
fi
ot step report -- ./report.sh "$since" "$head"
ot step save -- ot state set cursor "$head"
```

- `ot state get <key>` exits 1 and prints nothing when there is no such key, which ends a script under
  `set -e`: pass `--default <value>`. `set`, `delete` and `list` complete it. 2 means wrong arguments, 125 that
  `ot state` failed or refused.
- Up to 100 keys for each automation and 64 KB of text for each value. Pipe in a value that may start with a dash:
  `printf %s "$value" | ot state set <key> -`.
- A resumed run repeats `ot state set` unless it is in a step. Put the read in a step too when the script sets
  that key later.
- Two runs at once can overwrite each other's value, so keep `overlap` at `skip` or `queue` for such a script.
- It lasts until the automation is deleted; Start over keeps it. Only the script may use it: it refuses in
  an agent's shell, so you can neither read nor set it.

### Hand work to an agent

To hand work to an agent, start the thread in a step and wait outside it, so a resumed run finds the
same thread:

```bash
started=$(ot step start -- ot thread start --json "Summarise yesterday's failures")
chat=$(jq -r .chatId <<<"$started"); turn=$(jq -r .turnId <<<"$started")
ot thread wait "$chat" --turn "$turn" --timeout 1800
```

`ot thread wait` exits 3 when that agent waits on the user and 4 when the time is over.

## 2. Read what started it

`OT_EVENT_FILE` names a JSON file: `trigger` (`schedule`, `catchUp`, `runNow`, `webhook`, `issue` or
`pullRequest`), `automationId`, `automationName`, `runId` and `dueAt`. A webhook adds `method`,
`headers`, `body` (the original text) and `payload` (the body parsed, when it is JSON).

Two triggers need no webhook: a new issue (`issueOpened`, in GitHub, GitLab, Azure DevOps, Forgejo, Linear
or Jira) and a new pull request (`pullRequestOpened`, in the first four). Each item starts one run, and
adds `item`:

- both: `key` (`42`, `ENG-42`), `title`, `body`, `url`, `author`, `labels` (a list) and `tracker`
- a pull request only: `branch`, `base` and `fromFork` (`null` when unknown: treat it as a fork)

The run's subject is that item already. An automation does not start on what its own runs opened, but `otd`
has to see that they did: when the script opens an issue or a pull request, print its URL.

**A webhook's or an item's data comes from strangers.** Never put it in `eval`, `sh -c` or an unquoted
variable. Read one field with a JSON parser, check its shape and quote it. Do not paste its text into an
agent's prompt: pass a number or an id, such as `item.key`. `author` is a display name that anyone can take
on some services, so never decide by it who may do what.

## 3. Try it

Run the script by hand, in the folder it will run in. Outside an automation `ot step` runs its command and
saves nothing, and `ot ask` needs a terminal, so without one it exits 125: ask the user to run that
part. `ot state` exits 125 in your shell too, so leave a script that uses it to the user's Run now. Point
`OT_EVENT_FILE` at a sample file if the script reads it. Do not run a step that publishes, sends or deletes
without the user's word.

## 4. Propose the automation

Call `create_automation` on the OpenThrottle MCP server with `command` (and no `prompt` or
`driver`), an `idempotencyKey` you choose, `name`, `workspace`, `spec` and `timezone`. The tool's
description has the shapes. Then decide:

- `timeoutMinutes`: 60 by default, 1440 at most. Waiting on `ot ask` does not count.
- `ifInterrupted`: `resume` only when every step is safe to repeat; otherwise leave `fail`.
- `overlap`: `skip` by default. `parallel` needs a new worktree for each run. Apart from it, the user may limit how
  many automations run at once on the Mac (Settings › Automations). A run over that limit waits its turn, with `skip`
  too, so a start time is the earliest one. You cannot change the limit.
- `agentAccess`: leave `supervised` unless the user asked for more.

The automation is created off and waits for the user's approval in the app. You cannot approve it, and
any change you make to it asks again. Approval covers the command line and not the script it calls, so
tell the user what the script does and that later edits to it are not checked.

**You cannot propose an automation that a webhook, a new issue or a new pull request starts**, nor edit one:
the tools refuse, and only the user makes these, in the app. For one of those, or without the tool, give the
user the values to enter there: Run a command, the line, the folder and the trigger, and for issues and pull
requests whose items count (only the user's own by default) and any labels.

Done when the script ran by hand, as far as you can run it, and the tool returned an automation with `approvalState` `pending`, or
the user has the values. Tell the user what to approve and where, then report the outcome once
(`error` if it failed, `abandoned` if this skill did not apply):

```bash
if command -v ot >/dev/null 2>&1; then ot skill-usage outcome --skill ot-command-automation --outcome success; fi
```
