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

### Claude Code session history

Past Claude Code sessions in `~/.claude/projects` become read-only chats, so their prompts and replies
are searchable with the rest of your knowledge base:

```bash
ot import claude-history                      # every project folder
ot import claude-history --project my-repo    # only folders whose name contains the text
```

- The session files are only read, never written.
- Each session becomes one chat, titled by the session's name or its first prompt. It is history, not
  a live session: it cannot be resumed.
- Tool calls and their results are kept (results cut at 8000 characters). Thinking, hooks and
  sub-agent transcripts are not.
- A session whose chat already exists is skipped.

Both commands take `--db PATH` to write a different apex SQLite file, and `--help` prints the rules.
