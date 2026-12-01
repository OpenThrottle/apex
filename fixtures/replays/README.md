# Replay fixtures

Recorded agent CLI sessions: the spec the agent drivers (`crates/agents`) are tested against.

`claude/` was recorded with Claude Code 2.1.332 on 2026-11-30 by `cargo run -p ot-agents --example
record_agent -- all` (the scenarios and prompts are v1's, `packages/agentic-replay-testing`; the
first set was v1's own, Claude Code 2.1.319). Paths, session ids and credentials are redacted
(`<CWD>`, `<EXTRA1>`…`<EXTRA3>` for a scenario's extra directories, `<REDACTED>`, fixed sequential UUIDs, `user@example.com`); the recorder refuses to write a
recording that still leaks one. Each scenario runs in a fresh temp directory with `--model sonnet`,
and the Claude recorder pins `permissions.defaultMode` to `default` there, so a host's own setting
(`auto`, say) does not change what a default-posture scenario records. Keys inside a JSON line are
sorted, which v1's recordings did not do.

`multi-dir` and `full-access` were added for chat (ADR-24): a turn with `--add-dir`, and one with
`--permission-mode bypassPermissions`. They are apex's own, not v1's. `fork` (two turns) was added for `chat.fork`: the second turn runs
`--resume <turn 1's session> --fork-session --session-id <new>`.

Each file is NDJSON, one frame per line:

| `type` | Holds |
| --- | --- |
| `header` | backend, CLI version, model, scenario, schema version |
| `outbound` | what was sent: `channel: "argv"` with the argument vector |
| `inbound` | what came back: `channel: "stdout"` or `"stderr"`, `data` is the raw text |
| `exit` | the exit `code` and `signal` |

Never edit a recording by hand; record a new one. The recorder (sanitizer, scenario table, writer)
is `ot_agents::record`; it spends real usage, one run per turn, so record only what changed.
