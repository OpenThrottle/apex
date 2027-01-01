# Automations that run a command

An automation can run a command instead of sending a prompt to an agent: any program or script, in any
language, on a timer, from a webhook or by hand. Two `ot` commands work in every script: `ot step`
saves what is finished, so a run that was cut off can go on, and `ot ask` waits for a person's answer.
Plan `735b50a9` holds the decisions behind this.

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

- It is one shell line, run by your login shell (on Windows [Git's `sh`](windows.md#which-shell-runs-what)) in the folder the automation names: an existing checkout,
  or a new worktree for each run. Put anything longer in a script.
- Exit code 0 completes the run. Any other code fails it.
- It has 1 hour by default and 24 hours at most, not counting time spent waiting on `ot ask`. The limit
  is checked about once a minute.
- Standard input is empty. Standard output and standard error go to the run's log, which keeps the last
  10 MB.
- Many programs hold back output that does not go to a terminal, so the log looks stuck. In Python use
  `print(…, flush=True)` or `python3 -u`.
- When the command exits, whatever it left running in its process group is stopped.
- The environment is a short list, not everything your terminal has. `PATH` is your login shell's, or on Windows your user's.
  A script can load anything else it needs.
- `ot` must be a version that has `ot step` and `ot ask`. An older `ot` that comes first on your `PATH`
  fails with an unknown command.

**When already running** says what a fire does while a run is still going: skip it, queue it (100 at
most), or run up to a number at once, which needs a new worktree for each run.

## The event file

`OT_EVENT_FILE` names a JSON file that says what started the run. Only you can read it, and it is
deleted 7 days after the run was made, once the run has ended.

| Field | Triggers | What it is |
| --- | --- | --- |
| `trigger` | all | `schedule` (the clock), `catchUp` (a missed fire, run late), `runNow` or `webhook` |
| `automationId`, `automationName` | all | the automation, also as `scheduleId` and `scheduleName`, their older names |
| `runId` | all | the run, also in `OT_COMMAND_RUN_ID` |
| `dueAt` | all | when it was due, or when the delivery arrived: ISO 8601, UTC |
| `method` | `webhook` | the request's method; `null` for `ot automation fire` |
| `headers` | `webhook` | the headers by lower-case name; credentials are blanked |
| `body` | `webhook` | the body as text, exactly as it was sent |
| `payload` | `webhook` | the body parsed; absent when it is not JSON |

A resumed run gets the same file. A run started over gets a copy with its own `runId`.

### Webhooks

Only you can set up a webhook automation, in the app. The signature is always checked. Deliveries
arrive through a relay ([relay.md](relay.md)), OpenThrottle's unless you set your own in Settings ›
Automations. To try the automation without a sender, fire it yourself with a sample body:

```bash
ot automation fire "Triage" --payload sample.json
```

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

## Agents and threads

A script starts an agent with `ot thread start` and waits for it with `ot thread wait`. `triage.py`, for
a webhook that sends new issues:

<!-- example: triage.py -->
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
`ot ask` asks in the terminal, so you can try a script by hand first. `OT_EVENT_FILE` is not set then:
point it at a sample file.

## Safety

- **The command has your full permissions.** It is not sandboxed. The limit on agents it starts prevents
  accidents; it is not a security boundary, since the script itself can do anything you can.
- **Never build a command from event data.** Anyone who can open an issue chooses its title. Do not
  pass event data to `eval`, `sh -c` or an unquoted variable. Read a value with `jq` or a JSON parser,
  quote it, and check that it looks as you expect. A value that starts with `-` can also be read as an
  option.
- **Event text in a prompt can instruct the agent.** Pass a number or an id where you can, and leave the
  agents Supervised.
- **Approval covers the command line, not the script.** An agent can propose a command automation, never a
  webhook one, and it does nothing until you approve it. Changing the command, the trigger or the folder
  asks again. Editing a script the command calls does not.
- **Output is stored unencrypted**, readable only by your user account: the log, each step's output and
  the event file. Do not print secrets. Logs, steps and questions are deleted 30 days after the run
  ended.
