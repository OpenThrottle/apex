# Automations that run a command

An automation can run a command instead of sending a prompt to an agent: any program or script, in any
language, on a timer, from a webhook, on a new issue or pull request, or by hand. Three `ot` commands work
in every script: `ot step` saves what is finished, so a run that was cut off can go on, `ot ask`
waits for a person's answer, and `ot state` remembers something for the next run. Plans `735b50a9` and
`01a2cfe3` hold the decisions behind this.

## A first example

`release.sh`, in the repository:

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

In the app, make a new automation, pick **Run a command**, enter `bash release.sh`, choose the
repository's folder and a time, and save. **Run now** tries it at once. The run's page shows its steps
and its log while it runs, and the question also shows under Needs you.

If the Mac restarts during `publish.sh`, resuming the run prints the saved date, skips the build,
takes the answer you already gave and runs `publish.sh` again from its start.

The date is a step of its own on purpose. A run resumed the next day still gets the first day's date.
Without that, the `build` step would come back with another command, which stops the run.

## The command

- It is one shell line, run by your login shell in the folder the automation names: an existing checkout,
  or a new worktree for each run. Put anything longer in a script.
- Exit code 0 completes the run. Any other code fails it.
- It has 1 hour by default and 24 hours at most, not counting time spent waiting on `ot ask`. The limit
  is checked about once a minute.
- Standard input is empty. Standard output and standard error go to the run's log, which keeps the last
  10 MB.
- Many programs hold back output that does not go to a terminal, so the log looks stuck. In Python use
  `print(…, flush=True)` or `python3 -u`.
- When the command exits, whatever it left running in its process group is stopped.
- The environment is a short list, not everything your terminal has. `PATH` is your login shell's.
  A script can load anything else it needs.
- `ot` must be a version that has `ot step`, `ot ask` and `ot state`. An older `ot` that comes first on your `PATH`
  fails with an unknown command.

**When already running** says what a fire does while a run is still going: skip it, queue it (100 at
most), or run up to a number at once, which needs a new worktree for each run.

**Run at most N automations at once** in Settings › Automations limits the runs of all automations together,
prompts too (1 to 20, off at first). `ot settings set automations.maxConcurrent 1` does the same, and
`ot settings clear automations.maxConcurrent` turns it off. A run over the limit
waits, oldest first, also when its automation is set to skip, and **Run now** ignores the limit. A run that
waits on `ot ask` gives up its place and goes on as soon as it is answered.

## The event file

`OT_EVENT_FILE` names a JSON file that says what started the run. Only you can read it, and it is
deleted 7 days after the run was made, once the run has ended.

| Field | Triggers | What it is |
| --- | --- | --- |
| `trigger` | all | `schedule` (the clock), `catchUp` (a missed fire, run late), `runNow`, `webhook`, `issue` or `pullRequest` |
| `automationId`, `automationName` | all | the automation, also as `scheduleId` and `scheduleName`, their older names |
| `runId` | all | the run, also in `OT_COMMAND_RUN_ID` |
| `dueAt` | all | when it was due, when the delivery arrived, or when the run was made for an item: ISO 8601, UTC |
| `method` | `webhook` | the request's method; `null` for `ot automation fire` |
| `headers` | `webhook` | the headers by lower-case name; credentials are blanked |
| `body` | `webhook` | the body as text, exactly as it was sent |
| `payload` | `webhook` | the body parsed; absent when it is not JSON |
| `item` | `issue`, `pullRequest` | the issue or pull request, in the shape below; also on a `runNow` of such an automation |

`item` has the same shape for every service. Its text is the original, never shortened or marked as a
prompt's is; text the service does not give is empty.

| `item` field | Items | What it is |
| --- | --- | --- |
| `key` | all | `42` on GitHub, GitLab, Azure DevOps and Forgejo, `ENG-42` on Linear and Jira |
| `title` | all | the title |
| `body` | all | the description, as written |
| `url` | all | its page |
| `author` | all | who opened it, by the name the service shows. On Azure DevOps, Linear and Jira anyone can take a name, so do not decide by it who may do what |
| `labels` | all | the names of its labels, a list |
| `tracker` | all | `github`, `gitlab`, `azureDevOps`, `forgejo`, `linear` or `jira` |
| `branch` | pull requests | the branch it asks to merge |
| `base` | pull requests | the branch it asks to merge into |
| `fromFork` | pull requests | `true` when the branch is in another repository, `null` when the service does not say: treat that as a fork |

A resumed run gets the same file. A run started over gets a copy with its own `runId`.

### Webhooks

Only you can set up a webhook automation, in the app. The signature is always checked. Deliveries
arrive through a relay ([relay.md](relay.md)), OpenThrottle's unless you set your own in Settings ›
Automations. To try the automation without a sender, fire it yourself with a sample body:

```bash
ot automation fire "Triage" --payload sample.json
```

What is in `payload` is up to the sender. `on-webhook.py`, for a GitHub webhook that sends new issues, hands
each to an agent ([Agents and threads](#agents-and-threads) explains the `ot thread` commands). For issues
and pull requests the triggers below need no webhook.

<!-- example: on-webhook.py -->
```python
#!/usr/bin/env python3
import json
import os
import subprocess
import sys


def ot(*args):
    done = subprocess.run(["ot", *args], stdout=subprocess.PIPE, text=True)
    if done.returncode != 0:
        print(done.stdout, flush=True)
        sys.exit(done.returncode)
    return done.stdout


with open(os.environ["OT_EVENT_FILE"]) as file:
    event = json.load(file)

# A number cannot carry instructions to the agent, as the issue's title could.
issue = int(event["payload"]["issue"]["number"])
prompt = f"Read issue #{issue} of this repository and say in one paragraph what is wrong."

started = ot("step", "start", "--", "ot", "thread", "start", "--json", prompt)
thread = json.loads(started)
waited = ot(
    "thread", "wait", thread["chatId"], "--turn", thread["turnId"],
    "--timeout", "1800", "--json",
)
reply = json.loads(waited)["reply"]
print(reply, flush=True)
with open(f"triage-{issue}.md", "w") as file:
    file.write(reply + "\n")
```

### Issues and pull requests

Two triggers start a run without a webhook: **When an issue is opened** (`issueOpened`, whose runs have the
trigger `issue`) and **When a pull request is opened** (`pullRequestOpened`, `pullRequest`). Issues come from
GitHub, GitLab, Azure DevOps, Forgejo, Linear and Jira, pull requests from GitHub, GitLab, Azure DevOps and
Forgejo. An automation watches one repository, which is checked every minute, less often while checks fail.

Only you can make or change such an automation, in the app on this computer. An agent can neither propose nor
edit one, nor start one with Run now.

- **What starts a run.** An open item by one of the authors you chose, yourself alone unless you add names or
  pick anyone, with one of the labels if you named any. A label added later counts, and a draft pull request
  counts once it is ready. Nothing opened before the automation was made, or while it was off, ever counts.
- **Once per item.** An item starts one run ever, also when it is reopened or relabelled. A run that failed can
  be resumed or started over.
- **At most 20 runs an hour**, and 100 that wait. Further items wait their turn, oldest first. That is for
  **When already running** set to queue, the default here, or to several at once: with skip, an item that comes
  while a run is going is skipped for good.
- **After sleep or a restart** the items opened meanwhile are picked up. Turning the automation off
  drops the items that still wait.
- **Run now** asks which item to use. That item still gets its own run.
- **Check out the pull request** makes each run's new worktree start at the pull request's head commit, on a
  branch of its own. A pull request from a fork, or one whose service does not say, is skipped unless **Also
  from forks** is on, because the repository's worktree setup commands and your command would then run a
  stranger's code.

The title, the body, the labels and the branch names are written by whoever opened the item: read
[Safety](#safety) before you use them. An automation with a prompt gets the same fields as `{{item.title}}`,
`{{item.body}}` and so on, marked as outside text and shortened.

Two gaps are known:

- An automation does not start on what its own runs opened, as far as `otd` can tell: by the pull requests
  linked to the run's threads, the branch of its worktrees, an issue an agent filed through OpenThrottle, or
  the item's URL in what the run, a step or an agent printed. An item it opened in a way that leaves none of
  these does start a run, and only the hourly limit then bounds a loop. So print the URL of whatever your
  script opens.
- An item that is opened and closed again between two checks never starts a run, nor does one that is closed
  before its turn comes.

## `ot step`

```bash
ot step <name> -- <command> [arguments…]
```

It runs the command and passes its output and exit code on. When the command exits 0, its standard
output is saved (the first 1 MB), so `value=$(ot step … )` gives the same value when the run is resumed.
Standard error only goes to the log.

- **A failed step** saves nothing. Your script gets the exit code and decides: stop, go on or try again.
- **The name is the step's identity**, so use each once in a script. In a loop, put the item in the name:
  `ot step "test-$package" -- …`.
- **A changed step stops the run.** When a finished step's name comes back with another command, the run
  fails and can only be started over. Changes anywhere else in the script are not noticed.
- It takes a command, not a shell line. For a pipe or `&&`, use a script or `sh -c '…'`.

| Exit code | Meaning |
| --- | --- |
| the command's own | it ran (128 + n when signal n ended it) |
| 125 | `ot step` itself failed: `otd` did not answer, or a step of that name is still running |
| 126, 127 | the command could not be started, or there is none |

## `ot state`

```bash
ot state get <key> [--default <value>]
ot state set <key> <value>          # or `-` to read the value from standard input
ot state delete <key>
ot state list                       # each key, its size in bytes and when it was set
```

It keeps text from one run to the next, which a file cannot do when each run has a new worktree. Each
automation has its own state, and no other sees it.

| | `ot step` | `ot state` |
| --- | --- | --- |
| Lasts | for one run, through each Resume | across runs, until the automation is deleted |
| Start over | begins with nothing finished | keeps it |
| Use it for | work that must not happen twice in a run | what the next run has to know: a cursor, the last result |

`new-commits.sh` reports only the commits since the last run. Its cursor is the last commit it reported:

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

Reading the cursor is a step because a resumed run starts again from the top: without it, a run that was cut
off after it saved the cursor would read its own new value. The cursor is saved last, so a run that
fails before that leaves it alone and the next run tries again.

- **Limits.** Up to 100 keys for each automation, each of 1 to 100 letters, digits and `. _ - : /`, and up to
  64 KB of UTF-8 text for each value. Anything over that is refused and changes nothing.
- **Values come back exactly as they were set**, with no newline added. Pass one that may be `-` or start with
  a dash through standard input: `printf %s "$value" | ot state set <key> -`.
- **A resumed run repeats `ot state set`** and `ot state delete`, unless they are in a step.
- **Two runs at once can overwrite each other's value.** There is no lock: when both read a number, add one and
  save it, one of the two is lost. Leave **When already running** at skip or queue for a script that
  changes what it read, or give each run a key of its own.
- **Do not keep secrets in it.** It is stored unencrypted.

| Exit code | Meaning |
| --- | --- |
| 0 | done. Deleting a key that is not there is no error |
| 1 | `get`: there is no such key and no `--default`. Nothing is printed |
| 2 | wrong arguments |
| 125 | `ot state` itself failed: `otd` did not answer, or it refused the key, the value or the caller |

With `set -e`, a `get` of a missing key ends the script, so give it a `--default`.

In the app, **Saved state** on the automation's page lists the keys once there are any, and shows a value
when you open it. There you can delete a key or clear them all; a paired phone only shows them. Outside a run
name the automation: `ot state list --automation "Nightly build"`. Agents can neither read nor change it.
A duplicated automation starts with none.

## `ot ask`

```bash
answer=$(ot ask <name> "<question>" --choices yes,no --timeout 2d)
```

The run waits until a person picks a choice in the app, on a paired phone or with
`ot automation answer <name> <choice>`. The choice is printed on standard output and an optional note on
standard error. With `--json` both are in one object, with `answeredAt` and `answeredBy`. Without
`--timeout` it waits as long as it takes. Agents cannot answer.

| Exit code | Meaning |
| --- | --- |
| 0 | answered |
| 2 | wrong arguments |
| 124 | nobody answered in time |
| 125 | `ot ask` itself failed |
| 130 | the run was cancelled or is being stopped |

`no` is an answer, so it exits 0: check the text, not only the code. An answer is kept like a step's
output, and a question that is still open keeps its first deadline when the run is resumed. One that
timed out stays timed out, so only Start over asks it again. The same name with other choices stops
the run, as a changed step does.

## `ot run subject` and `ot run tag`

```bash
ot run subject ENG-42                                  # an issue of the automation's repository
ot run subject https://github.com/acme/app/pull/7      # an issue, a pull request or any page
ot run subject --thread "$chat"
ot run tag nightly flaky
ot run tag flaky --remove
```

They say what the run is about and label it, so that you find it again. A run has one subject, and
setting it replaces the one it had: an automation that an issue or a pull request starts begins with that
item. It has at most 10 tags, the automation's fixed ones included, and one too many adds none. Both are
kept when the run is resumed or started over.

- The URL of an issue or pull request of a repository in OpenThrottle becomes that item, so its key and its
  URL find the same runs. Any other http or https URL stays a URL.
- An issue's key has to be read from its tracker, so it fails when the tracker cannot be reached. Its URL
  does not: the subject then has no title.
- They fail with exit code 1, in an agent's shell too. Outside a run they do nothing and exit 0.

The other `ot run` commands are about plan runs, not automations.

`ot automation runs --subject ENG-42 --tag nightly` lists the runs of every automation about that issue
with that tag. Name an automation to see only its own.

## Agents and threads

A script starts an agent with `ot thread start` and waits for it with `ot thread wait`. `triage.py`, for
an automation that new issues start:

<!-- example: triage.py -->
```python
#!/usr/bin/env python3
import json
import os
import re
import subprocess
import sys


def ot(*args):
    done = subprocess.run(["ot", *args], stdout=subprocess.PIPE, text=True)
    if done.returncode != 0:
        print(done.stdout, flush=True)
        sys.exit(done.returncode)
    return done.stdout


with open(os.environ["OT_EVENT_FILE"]) as file:
    item = json.load(file)["item"]

# 42 or ENG-42. A key cannot carry instructions to the agent, as the issue's title could.
key = item["key"]
if not re.fullmatch(r"([A-Za-z][A-Za-z0-9_]*-)?[0-9]+", key):
    sys.exit(f"not an issue's key: {key!r}")
prompt = f"Read issue {key} of this repository and say in one paragraph what is wrong."

started = ot("step", "start", "--", "ot", "thread", "start", "--json", prompt)
thread = json.loads(started)
waited = ot(
    "thread", "wait", thread["chatId"], "--turn", thread["turnId"],
    "--timeout", "1800", "--json",
)
reply = json.loads(waited)["reply"]
print(reply, flush=True)
with open(f"triage-{key}.md", "w") as file:
    file.write(reply + "\n")
ot("run", "tag", "triaged")
```

The run is about the issue from its start, so `ot automation runs --subject 42 --tag triaged` finds it.

Starting is a step, so a resumed run waits for the thread it already has instead of starting a second
one. Waiting is not: it is safe to do again.

- `ot thread wait` exits 0 when the turn completed, 1 when it failed, 3 when the agent waits on you and 4
  when its time is over.
- The threads are listed under their run, and stay out of the thread list unless one needs you.
- Cancelling the run, or its timeout, stops them. A script that simply ends leaves them running.
- **Agents it starts may use** on the automation is the most access they get, Supervised by default. Asking
  for more is refused.

## Resume and Start over

A run that failed, was cancelled or was interrupted offers both, unless a changed step stopped it.

- **Resume** goes on with the same run in the same folder. It runs the command again **from the top**.
- **Start over** makes a new run for the same event, with nothing finished.

What happens on a resume:

| In the script | On a resume |
| --- | --- |
| a finished step | skipped: its saved output is printed again |
| an answered question | its answer comes back at once |
| a step cut off midway | runs again from its start |
| code outside a step | runs again |

So put everything that must not happen twice in a step, and make a step safe to run again if it was cut
off halfway: check whether the release exists before you create it.

A restart of the Mac or of `otd` interrupts a run. **If interrupted** on the automation says what follows:
mark the run as interrupted (the default), or resume it, at most 3 times. Nothing retries a failed run.

## From a terminal

`ot automation list`, `run`, `runs`, `show`, `log -f`, `cancel`, `resume`, `start-over`, `questions` and
`answer` manage automations and runs. Outside a run `ot step` just runs its command and saves nothing, and
`ot ask` asks in the terminal, and `ot run subject` and `ot run tag` do nothing, so you can try a script by hand first.
`ot state` needs `--automation <name>` there, and then works on that automation's real state. `OT_EVENT_FILE` is not set then:
point it at a sample file.

## Safety

- **The command has your full permissions.** It is not sandboxed. The limit on agents it starts prevents
  accidents; it is not a security boundary, since the script itself can do anything you can.
- **Never build a command from event data.** Anyone who can open an issue chooses its title. Do not
  pass event data to `eval`, `sh -c` or an unquoted variable. Read a value with `jq` or a JSON parser,
  quote it, and check that it looks as you expect. A value that starts with `-` can also be read as an
  option.
- **Event text in a prompt can instruct the agent.** Pass a number or an id where you can, and leave the
  agents Supervised. Nothing marks or shortens the text in the event file for you, as is done for an
  automation's own prompt.
- **An issue or pull request can be a stranger's.** With **Anyone** as the author, whoever can open one starts
  your command. To decide case by case, pick Anyone and a label that only you and people you trust can add:
  without Anyone, your label on a stranger's item starts nothing. With **Also from forks** the folder itself
  holds their code, and building, testing or installing there runs it.
- **Approval covers the command line, not the script.** An agent can propose a command automation on a
  clock, never one that a webhook, an issue or a pull request starts, and it does nothing until you approve
  it. Changing the command, the trigger or the folder asks again. Editing a script the command calls does
  not.
- **Output and saved state are stored unencrypted**, readable only by your user account: the log, each step's
  output, the event file and what `ot state` keeps. Do not print or save secrets. Logs, steps and questions are
  deleted 30 days after the run ended, saved state only with its automation.
