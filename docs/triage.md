# Triage an issue

An agent can investigate a problem with OpenThrottle itself (plan `01a2c5bb`). Start it with **Triage an issue** in
⌘K, or with **Have an agent investigate** on the Report a bug sheet, which carries over what you typed.

Either opens a new thread. Nothing runs until you have said what went wrong, picked an agent and pressed send. The thread
starts supervised, and you can change its agent and access first like any other thread's.

## What the agent gets

The thread works in a folder of its own, `triage/<seconds>/` in otd's data folder, and in no repository:

- `report.md`: the version, `ot doctor` and the last 150 lines of otd's log. Home paths, and anything that looks like
  a key, token or password, are masked ([secrets.md](secrets.md)). Read it before you send: it is attached to the message, and goes to the agent's
  model provider. Names of repositories, plans and accounts are not masked.
- `playbook.md`: how to go about it. It tells the agent to ask before it changes or posts anything, to leave
  OpenThrottle's database alone, and to say so when it does not find the cause. This is guidance; what the agent can
  do without asking is set by the thread's access.
- `source/`: OpenThrottle's public source at the installed version's tag. A development build, or a version with no tag,
  gets `main`. With no network there is none, or `main` as it was last fetched. The report says which.

The shared clone is `triage/source.git`. Each thread has its own checkout of it, so an edit in one does not reach another.

## When the app will not start

`ot triage --agent claude` (or `codex`, or `antigravity`) makes the same folder and starts that agent's own command-line
tool in it, in your terminal, with the playbook as its first message:

```bash
ot triage "the app quits when I open it" --agent claude --model opus
```

- It works with otd stopped, crashed or missing. The report then says that otd is not running, and has its last log.
- `--agent` with no name takes the only one of the three that is installed, or lists those it found. The problem goes
  before `--agent`, in quotes. Without it, the agent asks.
- The agent starts in the mode that asks: `--permission-mode manual` for Claude Code, a read-only sandbox with
  `on-request` approval for Codex, and the default mode with no allow rules for Antigravity. Commands that your own Claude
  Code or Codex rules already allow still run without asking.
- `ot` is replaced by the agent, so Ctrl+C and the exit status are the agent's.
- `--out` chooses another folder, which must not have a `source` in it yet.

Without `--agent`, `ot triage` collects the report and drafts an issue for you to review.

## Cleaning up

otd deletes a triage folder a week after it was made, unless a thread still uses it: delete the thread to let it go. An
archived thread keeps its folder. **Reclaim** in Settings › Storage does the same at once.

`triage.prepare` is for the app on this computer: a paired phone or an agent cannot call it.
