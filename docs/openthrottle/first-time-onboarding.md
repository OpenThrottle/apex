# First-time onboarding

## Bring your history with you

Two importers fill a new apex database from tools you used before. Both are commands you run
yourself: nothing is imported automatically, and both are safe to run again.

### Vibe Kanban export

Vibe Kanban's hosted board closed on 2026-04-10 and left an export-only screen. Download the export
(`vibe-kanban-export-<date>.zip`) and run:

```bash
ot import vibe-kanban path/to/vibe-kanban-export.zip     # or a folder with issues.csv and projects.csv
```

- Each VK project becomes an apex project and one plan of the same name, tagged `vibe-kanban`.
- Each issue becomes a task. Backlog is `BACKLOG`, To do `PENDING`, In progress and In review
  `IN_PROGRESS`, Done `COMPLETED`, Cancelled `CANCELED`. An unknown status becomes `PENDING` and is
  reported as a warning. A parent issue becomes the parent task.
- The export has no issue relations, so `blocking` links are not imported. Attachments are not
  imported either.
- The command prints counts for projects, plans, tasks by status, parent links and skipped issues.
- A project whose plan already exists is skipped, so a second run adds nothing.

### Agent session history

Past Claude Code, Codex and Pi sessions become chats that are searchable with the rest of your
knowledge base and can be resumed in their own agent. The command asks the running `otd`, which reads
the agents' folders (`~/.claude`, `~/.codex`, `~/.pi`):

```bash
ot import sessions --dry-run                  # the rows the picker would show; imports nothing
ot import sessions                            # the pre-selected repositories (3+ sessions in 30 days)
ot import sessions --source codex             # only one source (repeatable)
ot import sessions --folder ~/code/my-repo    # a row by path (repeatable)
ot import sessions --all                      # every row except folders no longer on this Mac
```

- The session files are only read, never written.
- Each session becomes one Settled chat, titled by the session's name or its first prompt. When its
  folder is a Git checkout it resumes there, in the repository's default permission mode (its own,
  else its project's, else the global one, lowered to what the agent offers; Supervised when none is
  set). Otherwise it is history only, Supervised, with the reason.
- Tool calls and their results are kept (results cut at 8000 characters). Thinking, hooks and
  sub-agent transcripts are not.
- The sessions OpenThrottle's own plan runs made are skipped, and the picker does not count them.
- Safe to re-run: new turns are appended to a session not continued in apex, and the rest is skipped.

The v1 and Vibe Kanban commands take `--db PATH` to write a different apex SQLite file; `--help` prints the rules.
