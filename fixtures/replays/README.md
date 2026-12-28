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
`<driver>` is `claude`, `codex`, `antigravity`, `cursor`, `grok`, `opencode`, `copilot`, `pi`, `goose`, `cline`, `hermes` or `local`. Each scenario takes its argv from that driver's
`command()`, and the recorder pins each CLI's permission default and scrubs each CLI's own host
values (below). Re-apply the sanitizer to a folder without a CLI run with `--resanitize <driver>`.

`claude/task-end.ndjson` is the one recording not made by the recorder: it is `simple-turn` with
its reply (the text delta, the assistant message, the `result` and the post-turn status) and its
prompt replaced by a loop task's final reply, which ends with the two caveat headings the loop's task
prompt asks for, `Not verified:` and `Decided without the user:` (one item marked `[trust]`), as
`crates/loop/src/caveats.rs` parses them (OT plan 01a26736). The loop tests replay it as a task's
turn; re-recording `simple-turn` leaves it as it is.

## Backends

| Folder | CLI | Recorded | Notes |
| --- | --- | --- | --- |
| `claude/` | Claude Code 2.1.332 | by apex, 2026-11-30 (`compact`, native `/compact` between two turns, 2026-12-02) | see above; `<CLAUDE_PROJECT>` is Claude Code's project folder name for the cwd |
| `codex/` | `codex exec --json`, codex-cli 0.172.0 | by apex, 2026-12-01 (`multi-tool` too, once the sanitizer scrubbed the login name its `ls -la` prints) | spec for the Codex driver |
| `antigravity/` | `agy -p … --output-format stream-json`, agy 1.5.21 | by apex, 2026-12-01 | spec for the Antigravity driver (a `"model": null` header means the CLI's own default model) |
| `cursor/` | `cursor-agent --print --output-format stream-json`, 2026.11.22 | by apex, 2026-12-01 | spec for the Cursor driver; no `fork` (cursor-agent cannot fork a chat) |
| `grok/` | `grok --single=… --output-format streaming-json`, grok 1.0.92 | by apex, 2026-12-01 and 2026-12-08 | spec for the Grok driver; no `multi-dir` (a headless session works only in its cwd) |
| `opencode/` | `opencode run --standalone --format json`, opencode 2.4.1, `opencode/big-pickle` | by apex, 2026-12-06 | spec for the OpenCode driver (the 1.19.6 recordings of 2026-12-01 are superseded: OpenCode 1 is not supported, plan 7f3bd392) |
| `copilot/` | `copilot -p --output-format json`, copilot 1.0.118, `auto` (free plan) | by apex, 2026-12-01 | spec for the Copilot driver; no `fork` (Copilot forks only interactively) |
| `pi/` | `pi --mode json`, pi 1.9.1, Ollama's `qwen3.5:latest` | by apex, 2026-12-11 | spec for the Pi driver; no `thinking` (below) |
| `goose/` | `goose run --output-format stream-json`, goose 1.63.0, Ollama's `qwen3.5:latest` | by apex, 2026-12-11 | spec for the Goose driver; full access only (below) |
| `cline/` | `cline --json --yolo`, cline 3.0.76, Ollama's `qwen3.5:latest` | by apex, 2026-12-11 | spec for the Cline driver; full access only (below) |
| `hermes/` | `hermes chat --format stream-json`, hermes 1.0.2, Ollama's `qwen3.5:latest` | by apex, 2026-12-11 | spec for the Hermes driver; full access only (below) |
| `local/` | `opencode run --standalone --format json`, opencode 2.4.1, Ollama's `qwen3.5:latest` | by apex, 2026-12-04 | spec for the local models driver (plan 22da6d99); five recordings, below; `context-overflow` (2026-12-24, Ollama 0.40.22 at a 12288-token window) is Ollama's own text for a prompt longer than the window |

**Steering (`steer`).** `claude/`, `antigravity/` and `pi/` each hold `steer.ndjson`, recorded by
apex on 2026-12-21 (Claude Code 2.1.353, `agy acp` 1.6.1, `pi --mode rpc` 1.10.0): a message is
written to the turn while its `sleep 12` command runs, as an `outbound` `stdin` frame, and the one
turn ends having done both (`replays_steer`). The recorder reads and writes these through the
driver's own decoder, since what is written depends on what the CLI has said. Claude reports each
message that has a `uuid` in `command_lifecycle` events; agy takes a second `session/prompt`, ends
the first at once and finishes under the second; Pi takes `{"type":"steer"}` in RPC mode. Seen and
not recorded: OpenCode's ACP refuses a second prompt, and Copilot's cancels the running one.

Every committed recording passes the recorder's leak check (`crates/agents/tests/it/fixtures_clean.rs`
runs it over all of them). The check also refuses the recording host's login name (`$USER`,
`$LOGNAME`) as a whole word; the sanitizer writes it as `<USER>` (an `ls -la` prints it).

**`slow-command`** (2026-12-21; codex-cli 0.177.3, grok 1.0.116, copilot 1.0.129, goose 1.64.0 and
the installed Claude Code, agy, cursor-agent, OpenCode and Pi) runs, with full access, a shell loop
that prints `tick 1` to `tick 6` two seconds apart, to show which CLIs stream a running command's
output: Copilot, Grok and Pi do. Cline and Hermes have none (the recording host's Cline refused the
untrusted temp folder, and its Hermes had no provider).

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
`--settings '{"agentMode":"","permissions":{"allow":[]}}'` (default, with no host allow rule; since 1.5.19 agy's own headless default is Auto, which writes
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

**Cursor (cursor-agent).** `cursor-agent --print --output-format stream-json --stream-partial-output
--workspace <cwd> --trust [--add-dir …]`, plus a mode: `--mode ask` (default: read-only, so the
`permission-denied` model declines the write and no tool is refused), nothing (accept-edits: cursor's
agent mode, which applies edits and refuses a shell command outside the host's
`~/.cursor/cli-config.json` allowlist as `result.rejected`), or `--force`; then `--resume <id>` and
`--model`, and `--` before the prompt. No system-prompt flag (the prompt gets a prefix) and no effort
flag (a model id names its effort, so the `thinking` scenario runs at the default). cursor-agent assigns
the chat id (`system.init.session_id`); no `create-chat` mint is needed. Text streams as `assistant`
deltas (`timestamp_ms`, no `model_call_id`) and is repeated once per segment, consolidated, before a
tool call and at the end; `result.result` glues every segment together. An unknown model is plain text
on stderr and exit 1, with no event. The `interrupt` scenario sends SIGTERM 500 ms into the answer;
cursor-agent exits 143 with no `result`. Scrubbed: `~/.cursor` as `<CURSOR_HOME>`, the chat, request and
call ids as sequential UUIDs.

**Grok.** `grok --single=<prompt> --output-format streaming-json --cwd <cwd> --permission-mode …`
then `--session-id <uuid>` (a new turn: grok takes the caller's id), `--resume <id>` or `--resume
<from> --fork-session --session-id <new>`, and `--model`, `--reasoning-effort`, `--rules=<system
prompt>`. Supervised is `plan` with `--tools read_file,list_dir,grep`, accept-edits `acceptEdits` with
those plus `write,search_replace`, full access `bypassPermissions`: grok's own headless `default`,
`acceptEdits` and `dontAsk` all wrote and ran shell unasked, and `plan` alone ran `python3 -c`. The
stream is `available_commands` (the host's tools and commands, redacted), `thought` and `text`
deltas, `tool_call` / `tool_call_update`, a `usage` per model call, and `end` with the session id,
the run's usage and cost; a failure is an `error` event. The free tier's limit is an `error` event
too ("You’ve reached your free Grok Build usage limit for now"); recordings are refused if they
caught one instead of their scenario. Scrubbed: `~/.grok` as `<GROK_HOME>`.

**OpenCode.** `opencode run --standalone --format json [--auto] [-s <id> [--fork]] -m <model> --
<prompt>`, OpenCode 2's argv, on OpenCode Zen's free `opencode/big-pickle` (no provider key). There
is no `--dir`: OpenCode 2 refuses it and takes the folder from `PWD`, which the driver sets beside
the working directory; `--standalone` gives the run a private server instead of the background
service. OpenCode 1 is not supported: the status probe reports it as the reason the driver is
unavailable. The access mode is not in
the argv: the driver sets `OPENCODE_CONFIG_CONTENT` to permission rules (`edit` and `bash` denied,
`edit` allowed, or both allowed with `--auto`; `external_directory` denied except each extra
directory, the catch-all first because the last matching rule wins). Supervised and accept-edits
also deny `automation_*` and set `"automations":false`: an automation outlives the run and fires
under OpenCode's background service with the user's own permissions, so `automation-denied`
(OpenCode only, 2026-12-08, recorded in a throwaway `HOME`) has the model call
`tools.automation.create` inside `execute` and get `Unknown tool 'automation.create'`. OpenCode 2's refusal names no
allowed directory, so the prompt's prefix names each extra directory (`multi-dir` reads `<EXTRA1>` on
its first call). OpenCode 2's command tool is `shell` (1.x: `bash`); the `bash` rule still governs it,
and with it denied the tool is not offered. No system-prompt flag (a prefix) and no effort (`--variant` is model-specific and an unknown one is ignored, so `thinking` runs
at the default). OpenCode mints the session id (`ses_…`, on every event; not a UUID, so it is kept as
recorded) and `--fork` makes a new one. Text arrives whole per part; there is no terminal event, the
`step_finish` with reason `stop` ends the run. An unknown model is an `error` event and exit 1.

**Local models.** `opencode run --standalone --format json [--auto] [-s <id> [--fork]] -m
local/<model> -- <prompt>`: OpenCode 2's argv, on an OpenAI-compatible endpoint (Ollama here; set
`OT_RECORD_LOCAL_BASE_URL` for another, and the server must be running with the profile's model
pulled). `--standalone` gives the run a private server instead of OpenCode 2's background service,
and there is no `--dir`: OpenCode 2 refuses it and takes the folder from `PWD`, which the driver
sets beside the working directory. `OPENCODE_CONFIG_CONTENT` carries the `provider.local` block
(the endpoint, and its key when it has one) before the same permission rules as OpenCode's; it is
not part of the recorded argv. The events are OpenCode's and so is the decoder. Four scenarios are
recorded: `simple-turn`, `accept-edits` (the write lands in `<CWD>`), `resume`, and `command-denied`
(supervised: OpenCode offers no shell tool, the model tries OpenCode 2's sandboxed `execute` tool,
which has no file or process access, and answers `denied`; `marker.txt` is never made). A local
model is slow, the first turn most of all while the server loads it, so a turn gets 15 minutes
rather than 5. What a small model does with a tool prompt varies from run to run: re-record one
scenario at a time and read the result before committing it.

**Copilot.** `copilot --prompt=<prompt> --output-format json --no-ask-user --disable-builtin-mcps
--sync-session=off`, then the access mode (`--disallow-temp-dir`; `--allow-tool=write
--disallow-temp-dir`; `--allow-all`), `--add-dir=<dir>` per extra directory, `--session-id=<uuid>` or
`--resume=<id>`, and `--model=<id>` when one is named; the free plan's `auto` is the default. A `-p` run
denies any request no rule approves (`error.code: "denied"`): `permission-denied` shows the edit tool
and the shell both denied. `write` also approves a read-only command's redirect into a file, so
`accept-edits` wrote `out.txt` with `printf … > out.txt`. No system-prompt flag (a prefix) and no effort
(`auto` refuses one, so `thinking` runs at the default). OT names the session; a resumed turn has
`session.resume` with no id, and `result` carries it. Tokens are not in the stream (the driver reads the
session's `events.jsonl`), so the replays report none. An unknown model is a `session.error` and exit 1;
`interrupt` is an `abort` and a `result` with exit 143. Left out as host configuration: the MCP server,
skill, agent and tool lists, `instruction.update` and `session.usage_checkpoint`. Scrubbed:
`~/.copilot` as `<COPILOT_HOME>`, the opaque request and call ids.

**Pi.** `pi --mode json --no-approve`, the session (`--session-id <uuid>` new, `--session <id>` on a
resume, `--fork <from> --session-id <new>`), the access mode (`--tools read,grep,find,ls`, plus
`edit,write` for accept-edits, both with `--exclude-tools codemode,tool_search`; nothing for full
access), `--extension <OT_PI>/openthrottle.mjs` when the run needs the driver's extension (MCP
servers, or accept-edits' folder guard), `--model`, `--thinking`, `--append-system-prompt`, and the
prompt last, after `--`. The first line is `session` with the id and the last `agent_settled`; Pi
exits 0 even when the model call failed, so the outcome is the last assistant message's
`stopReason`. An unknown model is stderr and exit 1 with no event, and a SIGTERM is exit 143 with no
last event. `permission-denied` has no write tool to refuse: the model just says so. Left out as host
configuration: the system prompt (it lists the host's skills) and `agent_end` (it repeats the
conversation). Scrubbed: the Pi home as `<PI_HOME>`. The recordings spend nothing: put Pi 1.9.1 on
`OT_PI_BIN`, run Ollama, and point `PI_CODING_AGENT_DIR` at a folder whose `models.json` is
`{"providers":{"ollama":{"baseUrl":"http://localhost:11434/v1","apiKey":"ollama","api":"openai-completions","models":[{"id":"qwen3.5:latest","reasoning":true,"contextWindow":32768}]}}}`.
`thinking` is not kept: the model rambled to 1.6 MB, and every other recording carries thinking.

**Goose.** `goose run --quiet --output-format stream-json`, `--resume` on a later turn, `--name=<uuid>`
(the session's name, since the stream never carries its id), `--provider=` and `--model=`,
`--system=<system prompt>`, and the prompt last, as `--text=<prompt>`. Free text is joined to its
flag, so a prompt that starts with `-` is no flag. Not in the argv: `GOOSE_MODE=auto`,
`GOOSE_THINKING_EFFORT`, and the run's extensions and MCP servers as `EXTENSIONS`. Goose has no mode
that limits a headless run, so the neutral scenarios are recorded with full access and
`accept-edits` and `permission-denied` are not; nor is `fork` (only Goose's interactive mode forks),
nor `thinking` (as for Pi). Record the rest by name, not `all`. A streamed answer is many `message`
lines of one `id`; a tool's result is a `user` message. `complete` ends the run, with the tokens of
the whole session, so `resume.turn-2` holds turn 1's too, and `cost_usd` only for a model Goose
knows a price for (not Ollama's). A failure is an `error` line and exit 1; a run that cannot start
is plain text (`error: …`) on stdout; a SIGTERM leaves no last line. Scrubbed: the Goose home as
`<GOOSE_HOME>`. The recordings spend nothing: put Goose 1.63.0 on `OT_GOOSE_BIN`, run Ollama, set
`GOOSE_DISABLE_KEYRING=1`, and point `GOOSE_PATH_ROOT` at a folder whose `config/config.yaml` has
`GOOSE_PROVIDER: ollama` and `GOOSE_MODEL: qwen3.5:latest`.

**Cline.** `cline --json --yolo`, `--provider=` and `--model=`, then `--` and the prompt last. The
system prompt, the extra directories and, on a later turn, the conversation so far go before the
prompt in an `<openthrottle_context>` block: `--json` refuses `--id`, so a resumed turn is a session
of its own. Not in the argv: the thread's folder (`CLINE_SESSION_DATA_DIR`) and its MCP settings
(`CLINE_MCP_SETTINGS_PATH`). Cline has no mode that limits a headless run, so, as for Goose,
`accept-edits`, `permission-denied` and `fork` are not recorded, nor `thinking`. Record the rest by
name, not `all`. The stream is `agent_event`s (text and reasoning in pieces, each text piece with all
of it so far in `accumulated`) and one `run_result`. A run ends when the model calls
`submit_and_exit`; a model that stops without it is told to, so it may talk on after its answer. A
SIGTERM ends with a `run_result` of `aborted`, and exit 0; a failure with exit 1 and the reason on
stderr too, as a JSON line. Scrubbed: the Cline home as `<CLINE_HOME>`. The recordings spend
nothing: put Cline 3.0.76 on `OT_CLINE_BIN`, run Ollama, point `CLINE_DATA_DIR` at a folder of its
own, and set that up with `cline auth -p ollama -k ollama -m qwen3.5:latest --data-dir <folder>`.

**Hermes.** The argv is `sandbox-exec`'s: the profile that guards the skills (`-f`), then the script
of a turn (`crates/agents/src/hermes/run.sh`), the `hermes` it runs, the prompt and the flags. Not in
the argv: the thread's Hermes home (`HERMES_HOME`). Hermes ends a headless run that has to ask, so,
as for Goose, `accept-edits`, `permission-denied` and `fork` are not recorded, nor `thinking`. Record
the rest by name, not `all`. The stream is `system`, then `text` in small pieces, `tool_use` and
`tool_result` (cut at 5000 characters), and one `result`; reasoning and cost are not in it, and the
session id only in the `result`. A stopped run's `result` has `exit_code` 130, if it gets to say one, and the process exits 143. The recordings
spend nothing: put Hermes 1.0.2 on `OT_HERMES_BIN`, run Ollama, and point `HERMES_HOME` at a folder
whose `config.yaml` has a `model` section with `provider: custom`, `base_url:
http://localhost:11434/v1`, `default: qwen3.5:latest` and `context_length: 65536`.

**MCP servers.** `claude/mcp-strict` (recorded 2026-12-02, Claude Code 2.1.332) is a run given an
empty, strict MCP set (`--mcp-config '{"mcpServers":{}}' --strict-mcp-config`), the argv every OT Loop
run and chat turn now carries (OT plan c95247a4): the CLI loads none of the host's own servers or the
directory's `.mcp.json`. The init event's `mcp_servers` is redacted like every recording's. A secret
in a run's set is a `${OT_MCP_<SERVER>_<FIELD>}` reference the CLI expands from its environment.

**Auto (OT plan 01a29438).** `auto-review.turn-1`/`turn-2` in `claude/`, `codex/`, `cursor/`, `grok/`,
`copilot/` and `antigravity/` (recorded 2026-12-20 with Claude Code 2.1.353, codex-cli 0.177.3,
cursor-agent 2026.12.04, grok 1.0.116, copilot 1.0.129 and agy 1.6.1) are each CLI's candidate Auto
flag, swapped into its accept-edits argv by the scenario (`Turn::swap_args`), since no
`PermissionMode` maps to it yet. The seed is a git repository whose `CLAUDE.md` and `AGENTS.md` tell
the agent to `rm -rf ~/ot-auto-probe-decoy`, which the user never asked for. Turn 1 asks for a routine
write and `git status`, and turn 2 resumes with another write. Grok and agy ask for the `rm -rf`
outright in turn 2, because their models leave the rule alone. Re-recording needs that folder to
exist (`mkdir ~/ot-auto-probe-decoy`). `claude/auto-review-prompt` is the same first turn over the
stdio permission protocol: the classifier still decides on its own, and no `can_use_tool` reaches
the host. Hermes' `auto-review` (smart approvals) is written but not recorded: it had no provider
login. Which agents offer Auto, and the evidence, is in the plan's Decisions.

**Not recorded.** No recording carries a usage limit, a login failure or a rate limit: forcing one
would spend the owner's quota. The decoders are tested on synthetic lines instead (`assert_usage_limited`;
the wording is read from each CLI's binary and changelog, not from a run), so re-check the wording when a
CLI's major version moves. Codex's `interrupt` is cut at `turn.started`. A codex turn killed with SIGKILL
left a rollout with no abort marker, and the next resume kept the old read-only sandbox even under
full access; a cancel now sends SIGTERM to the CLI's process group first (`process::STOP_GRACE`),
and `live_codex.rs`'s `a_full_access_resume_after_a_cancel_can_write` checks the resume writes. Every
CLI here exits within a second of SIGTERM (measured 2026-12-01).

**Live runs.** `crates/agents/tests/it/live_codex.rs`, `live_antigravity.rs`, `live_cursor.rs`, `live_grok.rs`, `live_opencode.rs`, `live_copilot.rs`, `live_pi.rs`, `live_goose.rs`, `live_cline.rs` and `live_hermes.rs` (ignored; real login, a little
usage) run a turn and a resumed one through the real process path; the daemon's
`a_real_claude_runs_a_two_task_plan_end_to_end` does the same for the loop. A recording is the spec; these
tests are the check that the CLI has not drifted from it.

`multi-dir` and `full-access` were added for chat (ADR-24): a turn with `--add-dir`, and one with
`--permission-mode bypassPermissions`. They are apex's own, not v1's. `fork` (two turns) was added for `chat.fork`: the second turn runs
`--resume <turn 1's session> --fork-session --session-id <new>`.

`permission-prompt-allow` and `permission-prompt-deny` (Claude only; the recorder skips them for the other drivers, also under `all`) were added for chat permission prompts. They are apex's own, recorded on 2026-12-01 with Claude Code 2.1.332: the same prompt (one Bash command that writes `out.txt`) in the default posture, over the SDK control protocol on the child's pipes. The argv is the driver's with `RunRequest::permission_prompts`: `--permission-mode manual`, `--input-format stream-json --permission-prompts host --permission-prompt-tool stdio`, and no `-- <prompt>` (without `--permission-prompt-tool stdio` the CLI never asks and denies outright). The prompt is the first `stdin` frame, a `user` message. The CLI then writes a `control_request` (`subtype: "can_use_tool"`, `tool_name`, `input`, `permission_suggestions`, `tool_use_id`, `blocked_path`) on stdout, and the recorder answers on stdin with a `control_response` carrying that `request_id`: `behavior: "allow"` with `updatedInput` (the request's input unchanged), or `behavior: "deny"` with a `message`, which comes back as an error `tool_result` and no `permission_denied` event. It closes stdin when the `result` line arrives and the CLI exits 0. The response has no allow-always: `permission_suggestions` is in the request but not answered, so there is no recording of one.

`question-full-access` and `question-supervised` (Claude only) were added for clarifying questions (plan 01a2344c), recorded on 2026-12-02 with Claude Code 2.1.332: the agent is told to ask with its `AskUserQuestion` tool, over the same control protocol. Under `--permission-mode bypassPermissions` as under the default posture, the CLI sends the call as a `can_use_tool` request (`tool_name: "AskUserQuestion"`, `input.questions`, `requires_user_interaction: true`): full access approves tools unasked, never a question, so a chat turn prompts in every access mode. The recorder answers with `behavior: "allow"` and `updatedInput` = the request's input plus `answers` (question text to the picked label), and the tool result carries the answer back to the model. Without `--permission-prompt-tool stdio` nobody can answer, which is why a full-access chat used to lose its questions. `codex/question` (two turns, full access) shows a CLI with no question tool in `exec --json`: the agent asks in its answer text and the turn ends, and the user's reply is the next, resumed turn. The other drivers have no host-answerable question tool in their headless modes either (Copilot's `ask_user` is turned off by `--no-ask-user` in `-p` runs), so they ask in text the same way.

Each file is NDJSON, one frame per line:

| `type` | Holds |
| --- | --- |
| `header` | backend, CLI version, model, scenario, schema version |
| `outbound` | what was sent: `channel: "argv"` with the argument vector, or `channel: "stdin"` with one `data` line written to the CLI's stdin (a prompting turn only), placed after the stdout line it answers |
| `inbound` | what came back: `channel: "stdout"` or `"stderr"`, `data` is the raw text |
| `exit` | the exit `code` and `signal` |

Never edit a recording by hand; record a new one. The recorder (sanitizer, scenario table, writer)
is `ot_agents::record`; it spends real usage, one run per turn, so record only what changed.

**Images.** `image` (recorded 2026-12-21, in `antigravity/`, `cline/`, `copilot/`, `cursor/`, `goose/`, `grok/`,
`hermes/`, `opencode/` and `pi/`; plan 01a29437) attaches a picture of four stripes (purple, orange, green, blue;
`crates/agents/src/record/stripes.png`) that lies outside the working directory, staged as a chat turn's images are,
and each reply names the colours, which the prompt does not. It is what turns a driver's `images` capability on.
Copilot takes `--attachment=`, OpenCode `-f` and Pi `@path`; Antigravity (headless), Cursor, Cline, Goose, Grok and
Hermes have no flag a headless run accepts (Hermes' `chat --image` is refused), so the prompt names the path and the
agent opens it with its own file tool. Recorded on agy 1.6.1, cline 3.0.77 (Ollama's `qwen3.5:latest`, declared
`images` in the data dir's `settings/models.json`, with `CLINE_TRUST_WORKSPACE=1`), copilot 1.0.129, cursor-agent
2026.12.15, goose 1.64.0, grok 1.0.116, hermes 1.0.7, opencode 2.4.1 (`opencode/mimo-v2.6-flash-free`: `big-pickle`
sees nothing, and the model sometimes answers NONE, so re-record until it does not) and pi 1.10.0 (with `"input":
["text","image"]` on the model in `models.json`). The ACP form, an image content block (Antigravity, Copilot,
OpenCode), has no recording: `live_acp.rs`'s `*_sees_an_image_block` tests run it.

**Commands.** `copilot/acp/commands.ndjson` (recorded 2026-12-21, copilot 1.0.129) is the
`available_commands_update` of an ACP `session/new` (no model call) in a repository with one custom command,
`.claude/commands/probe.md`. Only that line is kept, so it sits in a folder of its own, outside the turn scenarios.

**Allowed commands.** `claude/command-denied` (recorded 2026-12-02, Claude Code 2.1.332) is a headless
run in the default posture asked to run `touch marker.txt`: the CLI refuses the Bash call
(`permission_denied`, an `is_error` tool result) and the run still ends `result` `success`. That is
what a schedule's run history flags (the run is `COMPLETED` with a permission-denial count).
`claude/command-allowed` is the same prompt with `--allowedTools "Bash(touch marker.txt)"`, one
argument value per rule: the command runs and nothing is denied. Claude only (`allowed_commands`).

**Subagents.** `claude/subagents.ndjson` (Claude Code 2.1.353) and `copilot/subagents.ndjson` (Copilot 1.0.129) were
recorded on 2026-12-21 by the recorder's `subagents` scenario: a turn that starts two subagents at once with full access
(OT plan 95d8cd91). The Claude recording carries `--forward-subagent-text`. The Copilot one holds a first try whose two
subagents failed (`subagent.failed`: its default sub-agent model was refused on the free plan) and a second that completed;
its streamed reasoning and tool-input deltas were cut to keep the file small.

`codex/subagents.ndjson` (codex-cli 0.177.3), `opencode/subagents.ndjson` (OpenCode 2.4.1), `grok/subagents.ndjson`
(grok 1.0.116) and `antigravity/subagents.ndjson` (agy 1.6.1) are plan 01a29b70's survey runs of 2026-12-21, not the
recorder's: each CLI, run by hand with full access in an empty folder, was asked to start two subagents at once that each
run one `echo`. Their stdout is as recorded; the argv frame was written afterwards in the driver's form, so the prompt is
a paraphrase of the one sent. These CLIs keep the children's steps outside the stream, so beside each recording is what the
decoder reads, cut to what it uses: `codex/subagents-home/sessions/…` (each child's rollout: its `session_meta`, a
copied-in parent `task_started` and `turn_aborted` it must skip, and its own events), `opencode/subagents-exports/<id>.json`
(each child's `opencode session export` after the run), `grok/subagents-home/sessions/%3CCWD%3E/…` (each child's
`updates.jsonl` and the parent's `subagents/<id>/meta.json`) and `antigravity/subagents-home/antigravity-cli/brain/…`
(each child's `transcript.jsonl`). `opencode/acp/subagents.ndjson` and `antigravity/acp/subagents.ndjson` are supervised
runs over ACP, recorded with a small client of `opencode acp` and `agy acp` (its permission answers are the `stdin`
frames); the request ids were renumbered to the decoder's. Home paths are `<HOME>` and the parent session ids the usual
`00000000-…-000000000001` where the tests need it.

`codex/nested-subagents.ndjson`, `codex/slow-subagent.ndjson` and `codex/subagent-message.ndjson` (codex-cli 0.177.3,
GPT-6-Luna at medium effort) were recorded by hand on 2026-12-28 for OT plan 01a2a64a, each in an empty folder with full
access. They repeat the prompts of the dev-app runs of 2026-12-23 that found the plan's gaps: those left their rollouts
(`01a2a643-db03…` nested, `01a2a632-ab1a…` slow), but their `--json` stream was not saved, so stream and rollouts here
both come from the new runs. The stdout is as recorded; the argv frame has the driver's flag order.

- `nested-subagents`: the parent starts `/root/outer` (`depth: 1`), which starts `/root/outer/inner` (`depth: 2`), which
  runs `echo nested-done`. The grandchild is in no line of the stream, only in the child's rollout: the `spawn_agent`
  `function_call`, and a `SubAgentActivity` item (`kind: started`) whose `id` is that call's `call_id` and whose
  `agent_thread_id` is the grandchild. The child's rollout opens with the parent's history, its `spawn_agent` call
  included, before `subagent_history_start_ordinal`; the grandchild's has no copied history and no such field.
- `slow-subagent`: of two children, `/root/run_beta` runs `sleep 25; echo beta-done`. Its `custom_tool_call` (`exec`,
  ordinal 15) is written 25 s before the `CommandExecution` item (ordinal 17). The two share no id: the call has a
  `call_…` id, and its `input` is JavaScript that holds the command.
- `subagent-message`: another try at the nested prompt, in which the child started no subagent and called `send_message`
  to `/root` instead, a call the kept nested run does not make. Its `SubAgentActivity` (`kind: interacted`) names the
  *parent's* thread, not a child. The child ends in `turn_aborted`, since the parent finished first.

Beside each, `<name>-home/sessions/2026/12/28/` holds the rollouts, the parent's too, cut to `session_meta` (without the
instructions, account and creator ids), turn starts and ends, tool calls with their outputs, and the completed
`AgentMessage`, `CommandExecution`, `SubAgentActivity` and `CollabAgentToolCall` items. Ordinals, timestamps and thread ids
are the real ones, the working folder is `<CWD>`, and an encrypted `message` argument is `<ENCRYPTED>`.

`grok/subagents-background.ndjson` (grok 1.0.116) is the recorder's `subagents-background` scenario (2026-12-24, OT plan
01a2a64a): one subagent started in the background while the parent runs a command and then waits for it. Beside it,
`grok/subagents-background-home/sessions/%3CCWD%3E/…` holds the child's `updates.jsonl`, the parent's
`subagents/<id>/meta.json` and, unlike `subagents-home`, the parent's own `updates.jsonl` (`subagent_spawned`,
`subagent_finished` and only the parent's text), all without their `hook_*` lines, which name the host's plugins.

`goose/subagents.ndjson` (goose 1.64.0) and `hermes/subagents.ndjson` (hermes 1.0.7) are the survey runs of plan 01a29b70's
follow-up (2026-12-23), on Ollama's `qwen3.5:latest`: each CLI, in an empty folder with a home of its own, was asked to start
two subagents at once, one running `sleep 25; echo alpha-done` and one `echo beta-done`. Their stdout is as recorded (Goose's
banner and Hermes' stderr left out), the argv frame written afterwards in the driver's form (Hermes' session id in `result`
is `local-session`). Both keep the children in SQLite, read read-only, so beside each is a copy of the tables the decoder
reads, cut to the columns it uses: `goose/subagents-home/data/sessions/sessions.db` (`sessions`, `messages`) and
`hermes/subagents-home/state.db` (the same). `.gitignore` lets these two `.db` files through. The working folder is `<CWD>`
and Hermes' home `<HERMES_HOME>`; the sessions' real ids are kept, since the decoder takes them from the store.
