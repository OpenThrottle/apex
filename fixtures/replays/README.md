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

Record with `cargo run -p ot-agents --example record_agent -- <driver> <scenario>|all`, where
`<driver>` is `claude`, `codex` or `antigravity`. Each scenario takes its argv from that driver's
`command()`, and the recorder pins each CLI's permission default and scrubs each CLI's own host
values (below). Re-apply the sanitizer to a folder without a CLI run with `--resanitize <driver>`.

## Backends

| Folder | CLI | Recorded | Notes |
| --- | --- | --- | --- |
| `claude/` | Claude Code 2.1.332 | by apex, 2026-11-30 | see above |
| `codex/` | `codex exec --json`, codex-cli 0.172.0 | by apex, 2026-12-01 (`multi-tool` too, once the sanitizer scrubbed the login name its `ls -la` prints) | spec for the Codex driver |
| `antigravity/` | `agy -p … --output-format stream-json`, agy 1.5.21 | by apex, 2026-12-01 | spec for the Antigravity driver (a `"model": null` header means the CLI's own default model) |

Every committed recording passes the recorder's leak check (`crates/agents/tests/fixtures_clean.rs`
runs it over all of them). The check also refuses the recording host's login name (`$USER`,
`$LOGNAME`) as a whole word; the sanitizer writes it as `<USER>` (an `ls -la` prints it).

**Codex.** `codex exec [resume <thread_id>] --json --skip-git-repo-check`, with `--sandbox read-only`
(default) or `workspace-write` (accept-edits) plus `-c approval_policy="never"`, `-c sandbox_mode="…"`
on a resume (`exec resume` rejects `--sandbox` and `--add-dir`), or
`--dangerously-bypass-approvals-and-sandbox`. No `--model` unless a scenario names one; effort is
`-c model_reasoning_effort=…`, a system prompt `-c developer_instructions="…"`, an extra directory
`--add-dir`. Codex streams whole items only (no deltas, and a reasoning item only with summaries on),
so the `interrupt` recording is cut at `turn.started`. The argv pins the sandbox, so the
recorder's directory needs no settings file. Codex assigns the thread id (`thread.started`), and the
recorder resumes by it. Scrubbed: `CODEX_HOME` (or `~/.codex`) as `<CODEX_HOME>`, thread ids as
sequential UUIDs, account, user and organization ids, and the host-only `config.toml` warning item
is dropped. Stderr carries `Reading additional input from stdin...`.

**Antigravity (agy).** `agy -p <prompt> --output-format stream-json --add-dir <cwd>`, plus a mode:
`--settings '{"agentMode":""}'` (default; since 1.5.19 agy's own headless default is Auto, which writes
files and runs sandboxed shell commands unasked, so the default posture is pinned in the argv),
`--mode accept-edits` or `--dangerously-skip-permissions`; then `--conversation <id>` on a resume and
`--model`/`--effort` when set (the `thinking` scenario's `max` is `xhigh`: the one model refuses
`max`). It has no system-prompt flag (the prompt gets a prefix) and the recorder's directory needs no
settings file. agy assigns the conversation id (`init.conversation_id`). The stream is `init`,
`step_update`s (`user_input`, `agent_response` with `text_delta`s, `tool`, `system_message`,
`error_message`) and one `result`; a refusal ends `SUCCESS` with `denied_actions` and no answer.
Its answer text arrives in a burst, so the `interrupt` scenario sends SIGTERM 200 ms after the first
`text_delta` (2 s is after the run ends); agy then writes `result` `ERROR` "interrupted" and exits 1.
Scrubbed: `~/.gemini` as `<GEMINI_HOME>`, conversation ids as sequential UUIDs, Google emails and
tokens (`ya29.`, `AIza…`), and a path split across an answer's `text_delta`s (the deltas of a step
are sanitized joined, the whole text going in the first). Stderr carries `error: …` on a failure and
`jetski: no output produced …` on a refusal.

**Not recorded.** No recording carries a usage limit, a login failure or a rate limit: forcing one
would spend the owner's quota. The decoders are tested on synthetic lines instead (`assert_usage_limited`;
the wording is read from each CLI's binary and changelog, not from a run), so re-check the wording when a
CLI's major version moves. Codex's `interrupt` is cut at `turn.started` and a killed (SIGKILL) codex turn
leaves a rollout with no abort marker; a recording of a cancel followed by a resume under a wider
sandbox has not been made (a live check found the resumed turn still read-only).

**Live runs.** `crates/agents/tests/live_codex.rs` and `live_antigravity.rs` (ignored; real login, a little
usage) run a turn and a resumed one through the real process path; the daemon's
`a_real_claude_runs_a_two_task_plan_end_to_end` does the same for the loop. A recording is the spec; these
tests are the check that the CLI has not drifted from it.

`multi-dir` and `full-access` were added for chat (ADR-24): a turn with `--add-dir`, and one with
`--permission-mode bypassPermissions`. They are apex's own, not v1's. `fork` (two turns) was added for `chat.fork`: the second turn runs
`--resume <turn 1's session> --fork-session --session-id <new>`.

`permission-prompt-allow` and `permission-prompt-deny` (Claude only; the recorder skips them for the other drivers, also under `all`) were added for chat permission prompts. They are apex's own, recorded on 2026-12-01 with Claude Code 2.1.332: the same prompt (one Bash command that writes `out.txt`) in the default posture, over the SDK control protocol on the child's pipes. The argv is the driver's with `RunRequest::permission_prompts`: `--permission-mode manual`, `--input-format stream-json --permission-prompts host --permission-prompt-tool stdio`, and no `-- <prompt>` (without `--permission-prompt-tool stdio` the CLI never asks and denies outright). The prompt is the first `stdin` frame, a `user` message. The CLI then writes a `control_request` (`subtype: "can_use_tool"`, `tool_name`, `input`, `permission_suggestions`, `tool_use_id`, `blocked_path`) on stdout, and the recorder answers on stdin with a `control_response` carrying that `request_id`: `behavior: "allow"` with `updatedInput` (the request's input unchanged), or `behavior: "deny"` with a `message`, which comes back as an error `tool_result` and no `permission_denied` event. It closes stdin when the `result` line arrives and the CLI exits 0. The response has no allow-always: `permission_suggestions` is in the request but not answered, so there is no recording of one.

Each file is NDJSON, one frame per line:

| `type` | Holds |
| --- | --- |
| `header` | backend, CLI version, model, scenario, schema version |
| `outbound` | what was sent: `channel: "argv"` with the argument vector, or `channel: "stdin"` with one `data` line written to the CLI's stdin (a prompting turn only), placed after the stdout line it answers |
| `inbound` | what came back: `channel: "stdout"` or `"stderr"`, `data` is the raw text |
| `exit` | the exit `code` and `signal` |

Never edit a recording by hand; record a new one. The recorder (sanitizer, scenario table, writer)
is `ot_agents::record`; it spends real usage, one run per turn, so record only what changed.
