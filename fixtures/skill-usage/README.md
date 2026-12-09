# Skill usage fixtures

Small hand-written transcripts in the shapes Claude Code (`claude/`) and Codex (`codex/`) write,
for `ot-usage`'s skill usage tests (plan 01a25698). Every id, path and text field is made up; the
`redacted` text must never reach the store. They carry no token usage.

- `claude/project-a/aaaa….jsonl`: a built-in `/clear` (not a skill), a typed `/github-commit`
  reporting `success` through `ot skill-usage outcome`, `ot-plans` through the `Skill` tool
  reporting `error` through v1's `skill-usage-outcome.cjs`, `grilling` with no outcome, and
  `ot-plans` again with no outcome.
- `claude/project-a/aaaa…/subagents/agent-a1.jsonl`: a subagent of that session calling
  `ot-worktree` and reporting `abandoned`.
- `codex/…/rollout-…-cccc….jsonl`: a `$ot-plans` the user typed (an injected `<skill>` message,
  whose `SKILL.md` the agent then reads in the same turn: one call), then `github-squash` read in a
  later turn and reported `success`. Its `session_meta` names the remote and branch.
- `codex/…/rollout-…-dddd….jsonl`: a subagent of `cccc…` reading `ot-worktree`'s `SKILL.md`.
