# Usage fixtures

Small hand-written transcripts in the shapes Claude Code (`claude/`, like `~/.claude/projects`) and
Codex (`codex/`, like `~/.codex/sessions`) write, for `ot-usage`'s scanner tests. Every id, path and
text field is made up; only the usage fields matter. Never copy a real transcript here.

- `claude/project-a/1111….jsonl`: one call streamed as two lines (same message id), a second call on
  another model, and a `<synthetic>` line that costs nothing.
- `claude/project-a/2222….jsonl`: a resumed session that repeats the first call of `1111…` and adds
  one more.
- `codex/2026/11/30/rollout-…-3333….jsonl`: a turn context naming the model, then two calls as
  `token_usage_record`s, one also as a `token_count` event, and a rate-limit-only event.
