# crates/AGENTS.md

Libraries. Keep each crate small and single-purpose: compile times are the agent loop.

New integration tests go in `tests/it/` as a module declared in `tests/it/main.rs`, never as another
top-level `tests/*.rs` file: each of those is its own test binary (`cargo xtask check-tests`).

**Backend** (`domain ← api ← {store, jobs, search, agents} ← {loop, chat, usage} ← service`):

- `domain`: plain types and rules. No I/O, no async runtime, no database. `secret_shape` knows what a key looks like:
  `known_key` names the provider, `looks_like_token` is the broad rule for masking; webhook prompts and `ot triage` mask with it.
- `triage`: what an agent needs to triage a problem with OpenThrottle, for otd (`triage.prepare`) and `ot triage`, with no daemon
  needed: the masked report, the playbook (`src/playbook.md`, which must name no agent's own tools) and the source at the
  installed version, all in `<data folder>/triage/<seconds>/`. See [docs/triage.md](../docs/triage.md).
- `api`: the JSON-RPC method traits (`jsonrpsee`) and wire types. The contract every client shares.
- `store`: SQLite through compile-checked `sqlx::query!`; migrations in `databases/openthrottle/migrations/`.
  Builds read the schema from the committed `.sqlx/`; after changing a query or a migration, run
  `cargo xtask sqlx-prepare`. It also owns the in-process event channel (task status changes).
- `jobs`: the leased `jobs` table that replaces BullMQ; jobs must survive a crash mid-run.
- `search`: FTS5 + sqlite-vec hybrid search with local embeddings.
- `file-index`: a folder's paths for `@` file mentions: `FileIndex::build` walks it in parallel with the `ignore`
  crate (`.gitignore`, `.ignore`, `.git/info/exclude` and global excludes, with or without a git repo; hidden
  entries kept, `.git/` never listed, symlinks not followed, capped at 200,000 entries) and `search` fuzzy-matches
  the relative paths with `nucleo-matcher`'s path config, basename hits first on ties. Entries can be inserted and
  removed in place: `WatchedIndex` keeps one current with a `notify` watcher (create, remove and rename applied in
  place; an ignore-file change rescans its folder; an overflow rebuilds). `IndexRegistry` holds one per canonical
  root, built lazily (concurrent first queries share one scan, a query waits about 150 ms and then answers from the
  partial index with `indexing: true`) and evicted after 15 idle minutes. `DirWatcher` is the same watcher without an index: it watches one folder one level deep
  (plus any extra folders the caller names with `set_extra`, each one level deep: discovery's intermediate folders)
  and calls back once per debounced burst of entries appearing, going away or being renamed. Sync and blocking; `service` owns one
  registry and serves `files.search` from it inside `spawn_blocking`.
- `import`: the re-runnable v1 Postgres to SQLite importer behind `ot import v1` (ADR-18): upserts by v1
  id, v1 wins for imported rows, v2-created rows are never touched; copies v1's embeddings into the
  search index. A primary checkout that is not a git work tree with the repository's origin is skipped, and a
  second valid primary for one repository becomes a worktree (one primary per repository). Retired at cutover.
- `session-import`: past sessions of the user's agents as chats (plan 01a29eb2): a `SessionSource` per agent (`id` is
  the driver id; `find` lists sessions cheaply, `read` turns one into a neutral `Session`) and one shared writer that
  names no agent. Claude Code's reader is `claude`, Codex's `codex` and Pi's `pi`; `ot import sessions` is a client of otd's `sessionImport.*`. Only ever opens the agents'
  files for reading.
- `agents`: typed agent CLI drivers (ADR-20), specified by `fixtures/replays/`: `claude`, `codex`,
  `antigravity` (`agy`), `cursor` (`cursor-agent`), `grok`, `opencode`, `copilot`, `pi`, `goose`, `cline` and `hermes`, registered in `Drivers::standard()`
  and picked by id; each CLI is found on `PATH` or by `OT_CLAUDE_BIN` / `OT_CODEX_BIN` / `OT_AGY_BIN` /
  `OT_CURSOR_BIN` / `OT_GROK_BIN` / `OT_OPENCODE_BIN` / `OT_COPILOT_BIN` / `OT_PI_BIN` / `OT_GOOSE_BIN` / `OT_CLINE_BIN` / `OT_HERMES_BIN`. A driver maps the three access modes to its CLI's
  own flags (see its module docs) and decodes the CLI's stream into `AgentEvent`s, ending a run on a
  subscription usage limit as `Outcome::UsageLimited`. `express_allowed_command` (also `Drivers::express_allowed_command`) says what an automation's
  allowed command grants on a driver (plan 01a2804e): `Exact` when it can ask the app, otherwise its
  `native_allowed_command`, a `Widened` form refused (`Unsupported`) unless it passes `check_allowed_commands`; Claude is `Exact` today; Antigravity, Copilot and OpenCode ask the app over ACP (below), so every entry is `Exact` for them (OpenCode's headless runs, a fork among them, still render entries as `bash` patterns in its inline config, leaving out one holding `?` and denying redirections); Antigravity's native `command(<words>)` allow rules, which match as a word prefix (`x` widened to `x *`), are used only by a run that cannot ask. Hermes is `Exact` too: a run with allowed commands drops `--yolo` (`OT_HERMES_GATED`), sets `approvals.mode: manual` and writes `command_allowlist` into the thread's `config.yaml`, `x *` as `[x]` and `[x] *` with the first letter as a one-letter glob class, because an entry spelled like one of Hermes' dangerous-pattern keys (`find`, `kill`, `echo`) would approve that whole pattern; Hermes gates only commands matching those patterns, refuses an unlisted one in a headless run, and an entry holding a glob character, `$`, a parenthesis, a backtick or an operator is `Unsupported` for it. Pi is `Exact`: a supervised or accept-edits run with allowed commands also gets `bash`, and the driver's extension refuses a `bash` call unless its command passes `command_matches`, ported line for line to `pi/extension.mjs` (a unit test runs both on the same cases under `node`). Copilot's native `shell(…)` rules stay unused: they also allow the command behind any `VAR=…` prefix (`GIT_EDITOR=…`), which can run any program. Grok stays `Unsupported` too: a headless run's `--allow` rules only auto-approve, so an unlisted command runs anyway in every permission mode. Cursor stays `Unsupported` as well: its `Shell(…)` rules in `.cursor/cli.json` ignore a `VAR=…` prefix, like Copilot's, and never match a redirection, so `> file` writes anywhere. Codex stays `Unsupported`: its execpolicy `prefix_rule` allow rules work under the driver's read-only sandbox, but they load only from a config layer's `rules/` folder (the user's `~/.codex`, a trusted project, or a whole other `CODEX_HOME`), so no run can be given its own; `codex app-server`'s `item/commandExecution/requestApproval` is the route for PR3. `acp` is an Agent Client Protocol client transport a driver opts into (plan 01a2804e, PR3): `DriverTraits::duplex`, `acp::prelude` as its `stdin_prelude`, an `AcpDecoder` from `run_decoder` (it opens or loads the session, sets mode and model, sends the prompt, answers every `fs/*` or `terminal/*` request with an error, and hands its requests back through `Decoder::replies`), `acp::permission_response`, and a run through `process::run_request`. `session/request_permission` becomes the same `PermissionRequested` Claude's prompts do (a shell call is `Bash` with its `command`, via `acp::host_tool`), so app-side enforcement, thread rules and the automation choice work unchanged; an allow picks `allow_once`, never `allow_always`. Antigravity, Copilot and OpenCode use it for a run that asks the app (`acp::asks_the_app`: `permission_prompts` outside full access; OpenCode also not for a fork, which ACP lacks), chosen per request by `AgentDriver::duplex_for`; their full-access runs, and runs that cannot ask, keep the headless mode and its recordings. Each other driver switches, with `permission_prompts: true`, only after its `live_acp` probe passes. `account` probes which login a run would bill
  (`agents.list`, cached for a minute, never fails: `claude auth status`, codex's `auth.json`, agy's active
  Google account, `cursor-agent status --format json`, the ids beside grok's tokens in `auth.json`, Copilot's `lastLoggedInUser` in `config.json`; OpenCode, Pi, Goose, Cline and Hermes bill per provider and are unattributed; only non-secret fields, and an API key in the environment only flips the credential kind);
  the daemon stores that account on every chat turn and task session. `secrets` is the secret store
  (plan 01a2c5bb): `OnePasswordStore` over the Keychain (or, elsewhere, a store that refuses raw values) keeps
  `op://` references in `secret-references.json` beside the database and resolves them on `get` with `op read`,
  reused from memory for 5 minutes. So `get` can take seconds: call `secrets::get` or `secrets::blocking` from async
  code, `status` to ask whether one is saved, `saved` to show it; the last two never run `op`. A value another machine or server chose must be
  checked with `is_reference` before it is saved. Tests use `testing::FakeOp`, never the real `op`. How `op` signs in is `secrets::connection`, set over
  `secrets.set` (`one-password.json`, tokens in the Keychain): the desktop app, a service account or a Connect server.
  `secrets.refresh` drops the values read so far, and `secrets.status` lists the saved references (`uses`). Show a saved
  credential with `ot_domain::secret_reference::credential_hint`: a reference whole, anything else masked. A new credential field
  in the UI is `ot-ui`'s `CredentialField`; add the `Intent` that saves it to `SettingsScreen::hold_for_check`, which checks a reference first.
  `OP_SERVICE_ACCOUNT_TOKEN`, or `OP_CONNECT_HOST` with `OP_CONNECT_TOKEN`, in otd's environment wins, and both kinds at
  once is an error. Each run gets the base keys, a proxy and its mode's own variables; `child_env` lets no `OP_*`
  variable through to an agent, not even one `OPENTHROTTLE_AGENT_ENV_PASSTHROUGH` names. `AgentDriver::before_run` reads
  what a driver needs from it before `command`. `record` is the recorder behind
  `cargo run -p ot-agents --example record_agent -- <claude|codex|antigravity|cursor|grok|opencode|copilot|pi|goose|cline|hermes> <scenario>|all`, with a
  sanitizer per driver (see `fixtures/replays/README.md`); never hand-edit a recording. The ignored live
  tests `tests/it/live_<driver>.rs` run the real CLI and spend a little usage (see *Live driver tests*
  below). A usage limit cannot be
  provoked safely, so each driver's decoder is tested with synthetic lines (`assert_usage_limited`).
  A run whose conversation no longer fits the model's context window ends as `Outcome::ContextOverflow`
  (`ChatRunOutcome::ContextOverflow`); `is_context_overflow` is the one narrow matcher, and a usage limit, an
  output-token limit or a network error never match. Each phrase was read from the CLI's installed source or binary (2026-12-21;
  no overflowing run has been recorded), and each recognised driver has a decoder test with that text and one that a usage limit
  and a network error stay errors. Most CLIs compact on their own first; what they report is the overflow they could not
  compact away. By driver:

  | Agent | Overflow |
  | --- | --- |
  | Claude Code | recognised: an error result reading "Prompt is too long" |
  | Codex | recognised: `turn.failed` or `error` with "ran out of room in the model's context window" or `context_window_exceeded` |
  | OpenCode | recognised: `ContextOverflowError`, "exceeds the context window", and the provider's text it passes on |
  | Local models | recognised, through OpenCode: llama-server's "exceeds the available context size" (`exceed_context_size_error`), Ollama's "exceeds the context length" and "maximum context length", LM Studio's "greater than the context length" (not installed to check); Ollama often truncates silently instead |
  | Copilot | compacts by itself; recognised when that gives up: `session.error` with `errorType` `context_limit`, or its texts ("still exceeds the model's context limit", …); over ACP from the prompt's JSON-RPC error text (not observed) |
  | Grok | compacts by itself; recognised: its "This conversation is too large for the model's context window" and xAI's "maximum prompt length" (which of the two reaches headless `error` was not observed); an overflow mid-reply is a `max_tokens` stop and stays an error |
  | Pi | compacts and retries once by itself; recognised: its `compaction_end` (`overflow`, `willRetry` false, an `errorMessage`), or the provider's text in pi-ai's own list |
  | Antigravity | compacts by itself; recognised: the Gemini API's "exceeds the maximum number of tokens allowed", in the result's error or an error step, and over ACP (not observed) |
  | Goose | compacts by itself; recognised: an error block of kind `contextLengthExceeded`, or "too long for the model's context window" and its compaction failures |
  | Cline | compacts and retries once by itself; recognised: an error step classed `context_window_exceeded` before `run_result`, or "exceeds the model's context window" |
  | Hermes | compresses by itself; recognised: its "has grown too long for {model}" and "is too long for {model}" copy (it emits no structured reason) |
  | Cursor | unknown: Cursor's server writes the text (`CONVERSATION_TOO_LONG`, code 43, never on stderr) and nothing installed holds it; it compacts on the server |

  An agent not recognised keeps its error as an `Outcome::Error`, and a thread on it fails until the user clears or compacts.
  The chat runner answers an overflow of a resumed session once, in a fresh session (`contextFull`) with a
  half-size handoff history, unless the run already called a tool that may change something (every tool not known to only
  read): then it starts the fresh session and fails the turn, and the user's next message runs in it. A delegated child's turns and an automation's are `chat_turn` jobs on the same runner, so they get the same retry; a cancel during the retry ends the turn cancelled. The first turn of a new chat (every delegated child's, and an automation's that starts a new thread) has no session to replace, so an overflow there fails the turn. Loop runs keep their own rules.
  A running command's output is carried as `AgentEvent::ToolOutput { id, output }`: the latest lines so far
  (`domain`'s `OutputTail`: at most 40 lines and 4 KB, colour codes dropped, a carriage return overwriting its line),
  whether the CLI sends the whole output or only what is new. It goes to `chat.subscribe` as a live `toolOutput`,
  never stored, at most once per 300 ms and call, and a client that joins mid-command gets the current tail; the
  stored `toolResult` replaces it. Which agents stream it, checked with the `slow-command` recordings on 2026-12-21:

  | Agent | While a command runs |
  | --- | --- |
  | Copilot | streams, headless (`tool.shell_output`) and over ACP (`tool_call_update` content) |
  | Grok | streams (`tool_call_update`, `in_progress`) |
  | Pi | streams (`tool_execution_update`) |
  | Codex | nothing from codex-cli 0.177.3; an `item.updated` with `aggregated_output` is read if one comes |
  | OpenCode | nothing, headless or over ACP (so also not on local models) |
  | Claude Code, Antigravity, Cursor, Goose | nothing headless; Antigravity over ACP was not checked |
  | Cline, Hermes | not checked: no `slow-command` recording |

  A step on an agent that does not stream shows only that it is running, and for how long.
  A subagent the agent starts itself (OT plan 95d8cd91, P8) is carried as `AgentEvent::SubagentStarted { id, parent,
  call_id, title, prompt }`, `AgentEvent::Subagent { id, event }` (its text, thinking, tool calls and results, never
  the run's own) and `AgentEvent::SubagentEnded { id, outcome }`. A driver reports what its CLI's stream says, or, where
  the stream only names the child, what the CLI records of it in a file or a command of its own (plan 01a29b70:
  `ot_agents::subagents`, whose `Children` starts a child once its record can be read, reports each step once, and
  polls as the stream goes on and before the run's `Finished`). Nothing is inferred from a tool's name. A child's
  tokens are never added to the run's cost. Per agent (95d8cd91 § Decisions, then plan 01a29b70's survey):
  - `claude`: reported. The `Agent` call's `task_started` and `task_notification`, and the messages with
    `parent_tool_use_id`, which carry text and thinking only with `--forward-subagent-text`; a subagent started by
    another goes under it.
  - `copilot`: reported. `subagent.started`, `.completed` and `.failed`, and every event with an `agentId`.
    Over ACP (a run that asks the app) each step a subagent makes carries `_meta."github.com/copilot".agentId`, but
    the stream never names the `task` call that started it or its end; the decoder reads both from the session's
    `$COPILOT_HOME/session-state/<id>/events.jsonl`, which Copilot writes before the subagent's first step and before
    the call returns (1.0.129, plan 01a29b70, `fixtures/replays/copilot/acp/subagents.ndjson`). Without that file the
    steps still go to their subagent's thread, under no call, and the turn's end ends it.
  - `codex`: read from the child's rollout (`codex::children`, 0.177.3). `spawn_agent` names the child thread;
    its `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-…-<id>.jsonl` holds its commands, MCP calls, text and
    `task_complete`, after the parent history it copies in. A running command shows from the rollout's
    `custom_tool_call` (`exec`, a script), since its `CommandExecution` is written only once it is done and becomes the
    call's result; the rollout is also polled while the stream is silent (`Decoder::idle`). Its own `spawn_agent`,
    `wait_agent` and `send_message` calls are steps too, without their encrypted `message`. Nested
    subagents are read from each child's rollout (its `SubAgentActivity` items of `kind: "started"`), to any depth,
    each a thread under its parent's. Its prompt is encrypted, so the thread shows the task name only
    (`codex/subagents.ndjson`, `codex/slow-subagent.ndjson`,
    `codex/nested-subagents.ndjson`, `codex/subagent-message.ndjson`).
  - `opencode`: read with `opencode session export --standalone <id>` (`opencode::children`, 2.4.1), the id from
    the `subagent` call's `metadata.sessionID` and the `background_wait` jobs; only complete messages are read, and
    `info.outcome` ends it. A run that started a background subagent ends with its output, not at a `stop`: OpenCode
    runs another call each time one reports back (before this, the run ended at the first `stop`, with the "still
    running" text as its answer). Over ACP each child step is tagged `_meta."opencode/child-session".id` and the
    call names its child in `rawOutput.metadata.sessionID`; there the prompt ended while the children ran, so they
    end with the turn (`opencode/subagents.ndjson`, `opencode/acp/subagents.ndjson`).
  - `grok`: read from `$GROK_HOME/sessions/<folder>/<child>/updates.jsonl` and the parent's
    `subagents/<child>/meta.json` (`grok::children`, 1.0.116), linked to its `spawn_subagent` call by the prompt
    while the call runs, and by `rawOutput.subagent_id` when it returns. The stream carries a running child's
    thoughts, calls, usage and tool list inline with nothing to tell them apart, so while a spawn is pending they are
    kept out of the run's timeline (before this, the children's replies ran into the run's answer). The run's cost
    is `end`'s, which counts the children in, as it always did (`grok/subagents.ndjson`). A background
    spawn (`grok/subagents-background.ndjson`) returns at once, with the child's id only in its result text, so the
    child is linked then (or by its prompt) and read while it runs, between lines and while the stream is silent
    (`Decoder::idle`). It streams inline between the parent's events until a `get_command_or_subagent_output` call
    returns with it ended. Meanwhile its tool calls are the ones its `updates.jsonl` holds (Grok can print a
    call before either record holds it, seen live, so such a call waits until one does), no usage or tool list is
    taken (nothing says whose they are), and no text is streamed live; text and thinking come whole, at the parent's
    next call or the run's end, from the parent's own `updates.jsonl`, which holds only the parent's. Gaps: the
    child's steps arrive as Grok writes its record (text and thinking once whole); if the parent's record cannot be
    read in time, the stream's text is used, the child's included; if the parent never waits, last-call usage stays
    as it was at the spawn. Not observed: a parent that never waits, two background children, a child that outlives
    the turn.
  - `antigravity`: read from `~/.gemini/antigravity-cli/brain/<conversation>/.system_generated/logs/transcript.jsonl`
    (`antigravity::children`, 1.6.1), the conversation from the `invoke_subagent` step, which is now a call in the
    run's timeline. The transcript records no end, so the turn's end ends it. Over ACP nothing is tagged: a child's
    call ids are `<conversation>:call_…`, its call is the one whose `Prompt` is the transcript's, and its text is not
    on the stream (`antigravity/subagents.ndjson`, `antigravity/acp/subagents.ndjson`).
  - `cursor`: not reported. The stream shows the task call and its completion; its per-child transcript has the
    calls but no results, which are only in an undocumented internal store.
  - `pi`: has no subagent feature.
  - `cline`: none. The driver runs it with `--yolo`, which turns its subagents and teams off.
  - `goose`: reported (plan 01a29b70's follow-up, `goose::children`, 1.64.0). Each `delegate` result carries the
    child's session id in `_meta.subagent_session_id`; the child is a `sub_agent` session in Goose's `sessions.db`
    (`$GOOSE_PATH_ROOT/data/sessions/`, else `$XDG_DATA_HOME` or `~/.local/share/goose/sessions/`), and its `messages`
    rows are written while it runs. It ends with its `final_output` call and the `{"summary": …}` text after it; a
    child that fails first stays open until the turn ends (`goose/subagents.ndjson`, `goose/subagents-home`).
  - `hermes`: reported (same plan, `hermes::children`, 1.0.7). `delegate_task` is synchronous and its stream never
    names a child, so the children are the `source = 'subagent'` sessions of the thread's own `state.db` that started
    after the run did, looked for while the call is open (`Decoder::idle`) and when its result arrives. Their
    `messages` rows are written while they run, and `ended_at` ends one (`hermes/subagents.ndjson`,
    `hermes/subagents-home`). Both open the store read-only (`ot_agents::sqlite`) and check every id first.

  `DriverCapabilities::native_subagents` is true for `claude`, `copilot`, `codex`, `opencode`, `grok`,
  `antigravity`, `goose` and `hermes`, and Settings › Agents and the composer's switch notice say so for the rest. An ACP decoder reports
  subagents only with `AcpDecoder::with_subagents` (Copilot's, OpenCode's and Antigravity's `SubagentRecords`), so
  another agent's ACP run reports none. The chat runner stores each as
  a read-only child thread (`chats.native_subagent`, `parent_chat_id` its starter) with one turn and no job: its
  events are the subagent's own, the starter's transcript
  gets a `subagentStarted` and a `subagentEnded` card event, and the thread ends with its starter's turn. otd refuses
  `chat.send`, `fork`, `clear`, `compact`, `restart`, `rewind` and `delegate` on it (`refuse_native`); the thread list,
  the counts, the unread flag, the archive guard, the settle sweeps and delegated-child lookups skip it, and archive and
  delete of the starter reach it. Its tokens are in the run's one `result` cost; the thread's turn has none.
  A driver whose models depend on the CLI's logins (`pi`, `goose`) names the command that lists them
  (`models_command`); each status probe runs it and hands the output back (`models_listed`).
  A driver whose CLI leaves something the events need out of its stream (`goose`, `cline`, `hermes`: the session id) reads it from the
  run's own arguments (`decoder_for`). `goose`, `cline` and `hermes` offer full access only. `cline` cannot resume a session
  headlessly: each turn is a new session, and its prompt carries the thread so far, read back from the
  sessions Cline saved in the thread's folder, `~/.openthrottle/cline/<id>`.
  `hermes` (macOS, Hermes 1.0 only) rewrites skills, so `hermes::guard` starts it under `sandbox-exec` with every
  skill folder read-only; its agent runs in a gateway, which `hermes/run.sh` keeps inside that sandbox and the
  run's process group, with a Hermes home per thread, `~/.openthrottle/hermes/<id>`. Never start it another way.
  `process::run` gives the CLI its own process group; a run that is dropped (a cancel, a lost lease) is
  stopped with SIGTERM to the group and SIGKILL after `STOP_GRACE`, never SIGKILL alone.
- `loop`: the OT Loop, orchestrating plan runs over `jobs` and `agents`. Two limits bound a run (plan 01a28f12),
  both top-level keys of `.openthrottle/ot-loop.json` and read without an approval, like `timeoutMinutes`:
  - `turnTimeoutMinutes` (1 to 1440, default 300) is the wall-clock limit on one agent turn: task turns, the
    validation, commit and final-gate fix turns, a rebase-conflict fix and each race candidate. Each turn gets its
    own clock, and waiting at the review gate is not part of a turn. A turn past it is stopped as a cancel is
    (the process group), recorded as `timed_out` in `task_turns`, and its task is BLOCKED with no fix turn,
    with a reason naming the limit and where it is set; the run stops as for any blocked task. There is no
    turn-count cap and no idle timeout.
  - `maxRunCostUsd` (a positive number of dollars, no default) is the run's cost ceiling, checked before each
    turn starts on the cost its drivers reported: a turn already running is never cut. Once reached, the task
    about to run is BLOCKED ("run cost ceiling $X reached …") and the run stops. A turn with no reported cost
    adds nothing and is never counted as $0: a driver that never reports cost (codex, copilot, cursor, hermes,
    acp, antigravity) gets one "cannot apply" line in the plan output, and a driver that sometimes does (grok)
    is held to the known sum, shown as "at least $Y".

  A plan's run config may set `run.turnTimeoutMinutes` and `run.maxRunCostUsd` too, but only to lower the
  repository's (or, for cost, to set one where it has none): a plan is agent-writable. The run's first lines in
  the plan output say which limits apply and where each was set (`TurnLimit::describe`,
  `CostCeiling::describe` in `config.rs`).

  When the loop's own rebase moves the branch, the worktree's approved `setup` list runs again on the rebased tree
  (`setup_after_rebase`, plan 01a2ce11): before the next task for a `/rebase` message; before the squash and the
  final gate at finish, also after a conflict an agent resolved or a move from a landed parent branch to the default
  one. Not when the branch was already on the base, the rebase was aborted, or there is nothing to ship. A list that
  is not approved, cannot be read, fails or times out gets one `[loop]` line and the run goes on, since the final
  gate decides. What it leaves uncommitted is stashed, never squashed. The loop's own `setup` does not run again.

  A red final gate gets up to two fix turns (`FINAL_FIX_ATTEMPTS`), each followed by the whole final list again.
  A turn that leaves nothing to commit counts as one too: it may have fixed the gate through gitignored files,
  so the list runs again on the same head, with no commit or squash (plan 01a2ce11). A turn that rebased, or
  whose commit or message was refused, blocks the plan without another gate run.

  Every run is guarded unless its plan's run config says `"guard": "off"` (`guard.rs`, plan 01a28f12): a tool
  call that reads a known secret or does destructive work outside the worktree is refused where the driver
  can stop it, with one `[guard] refused …` plan-output line, and the run's start line names, rule by rule,
  what its driver enforces, widens and does not enforce. It is a guardrail, not a sandbox. The rules, their
  limits and the driver-by-rule coverage are in *Guard by agent*.
  The pull request watch (`pr_watch.rs`) asks the forge once per pull request, however many threads link it,
  and records a merge on every linked thread and run. A failed check, review or conflict is recorded once per
  pull request (`pr_watch_events` subject `pr:<url>`) and wakes at most one thread: among those not deleted
  or archived with the switch on, the one linked explicitly (branch `''`, newest link first), else the most
  recently active one linked by its branch. An imported thread is never woken through a branch link. A plan
  run is only told about.
- `issues`: issue trackers (plan 01a2344c): one `IssueTracker` trait with an adapter per tracker, the
  forges' CLIs (gh, glab, az, tea) and Linear and Jira Cloud over HTTP, picked per repository by the
  `TrackerRegistry`. Logins live in the secret store, never SQLite. Used only by `service`.
  Pull requests are listed by `PullRequestSource::pull_request_page` (plan 01a2b0b6): the forge pages,
  filters and orders; what it cannot apply is in `PullRequestPage::unapplied`, and the caller narrows the
  loaded rows with `leftover`. GitHub answers for every repository of a host in one search
  (`TrackerRegistry::pull_request_scope` says which go together). A listing asks only for the rolled-up
  check state, never every check: that made GitHub answer 502.
  `pullRequests.search` (`crates/service/src/pull_request_search.rs`) merges those pages into one ordered
  list: a source per GitHub host or other repository, each one's place in the cursor (otd keeps no session),
  at most 4 forge requests at once, one retry when a forge did not answer, pages kept 30 s. Every listing of
  a repository's pull requests goes through its `read_page`.
  Linear refuses a query that scores over 10,000, and an unset page size counts as 50 times what is in it: name `first`
  on every connection (`every_read_stays_under_linears_complexity_limit` scores them).
  What the pickers offer is kept by otd (`crates/service/src/issue_candidates.rs`): people for a day, in the database too, and
  answered at once when older; the other lists for five minutes. A failed read never replaces a list, and
  `TrackerRegistry::identity` keeps one tracker's or team's people from showing for another: a new setting that decides
  the tracker belongs in it.
  `changed_since` lists every open issue opened or changed since a moment, to the last page, for the
  automations that start on new issues; `signed_in_user` is the account in the form of
  `IssueSummary::opened_by`: compare the two by `id`, never by name, which anyone may take.
  `changed_pull_requests` and `signed_in_author` are the same for pull requests. There `from_fork` is `None`
  when the forge does not say: take that for a fork before running its code.
- `chat`: chat turns (ADR-24): the `chat_turn` job over `store`, `jobs` and `agents`, a sibling of `loop`
  that never depends on it. Streams deltas live, stores complete events as `ChatAgentEvent`s. In a turn an
  automation started, a permission request or question nobody answers is refused after
  `ChatConfig::unattended_wait` (10 minutes; `PermissionResolvedBy::Unanswered`), and later ones at once until
  the user answers one. An ACP agent gets the refusal without its words: the protocol has no field for them.
- `usage`: agent usage (plan ed3dae8b): a `TranscriptReader` per agent CLI (Claude Code, Codex) over its
  local transcripts, the list-price table (`pricing.toml`), and the incremental `usage_scan` job (a
  cursor per file, deduped on provider and message id). Only usage fields are stored. A call is priced
  when its line is read; its billing details (cache-write split, speed, tier, geography) are stored
  with it. When `pricing.toml` changes, the next scan prices the stored calls that had no cost, once: from
  those details, or from the transcript for a row older than them (plans 01a2c09a, 40072653), so a new
  model needs only its entry there. An older row whose transcript is gone is estimated from its token
  counts and marked `cost_approximate`; `assumed_billing` in `pricing.rs` says what that assumes. The same scan
  reads skill usage (plan 01a25698): each reader pulls out skill calls (Claude Code's `Skill` tool, a
  typed `/command`, Codex reading a `SKILL.md` or a `$skill` it injects, and either inside a subagent,
  counted for the parent session) and the outcomes skills report with `ot skill-usage outcome` or v1's
  `skill-usage-outcome.cjs`; the store ties each outcome to the latest call of the skill in the session.
  Names only, never arguments or folders. Nothing is read of an agent until the user allows it (plan 01a2d21c):
  `usage_consent` has a row per agent and kind (`history`, `limits`), none meaning unanswered, and the scanner
  skips an agent whose history is not allowed in both passes. Refusing deletes nothing and keeps the cursors, so
  allowing again catches up. `usage.consent.set` is in no agent tier. A test or sandbox that seeds transcripts
  must allow history first (`Store::set_usage_consent`). The user's prices and model mappings
  (`usage_model_prices`, `usage_model_mappings`, `crates/store/src/usage_prices.rs`) apply only when usage is read,
  in `usage_aggregate_with_providers`: a call costs its model's custom price, else its stored cost, else the mapped
  target's custom or shipped price. Never write them to `usage_entries`: removing one must bring back the old
  figures. A sibling of `loop` and `chat`; never depends on either.
  Subscription limits are not read here: a driver names how its CLI is asked in `AgentDriver::limits_source`
  (`crates/agents/src/account/limits.rs`; Claude Code's `get_usage`, Codex's `account/rateLimits/read`, any other
  agent "does not report limits"), and `crates/service/src/usage_limits.rs` decides when: only with `limits` allowed,
  only when a client calls `usage.limits.refresh`, and at most every 5 minutes, failures included.
  `usage_limits` keeps one row per `agent_accounts` row. Claude's answer also has session ids and activity, so name
  only the fields you keep, and never log an answer or a CLI's error text. Nothing may spend a banked Codex reset.
  The apps show them through `app-core`'s `subscription_limits` (the Usage page's Limits view, and `/usage-limits` in
  `composer/limits_card.rs`), which asks every machine on its own and merges one account by agent, source endpoint and
  account id, never by email.
  The Usage page adds up this otd and the linked machines in `app-core`: `usage/machines.rs` keeps each one's own
  answer and `usage/merge.rs` adds them, a day by its date and an hour by its start. Model prices stay each otd's own:
  `usage_prices/machines.rs` stores a change on every machine shown and names those that did not take it.
  `ot usage` (`applications/cli/src/usage.rs`, [docs/usage.md](../docs/usage.md)) prints one otd's figures as JSON:
  `usage.days` gives tokens and cost by calendar day and model from the same aggregate as `usage.summary`, and
  `usage.limits.get` what is stored. It must never call `usage.limits.refresh`.
  The user's HTTP quota sources (`usage.sources.*`, `usage_sources.rs` in `service` and `store`) are read by the same
  refresh, under the same 5 minutes, in T3 Code's format. `usage_source_fetch.rs` in `service` does the asking: plain
  `http` only to loopback or private addresses, redirects only within the source's host, 10 s and 1 MiB. The token is in
  the secret store under a ref `usage_sources` names, and no draft may keep it while the URL moves to another host.
- `service`: implements the `api` traits for `otd`. Its wake timer (`snooze_wake.rs`, plan 01a29436) ends
  snoozes whose time has come: it runs `Store::wake_due_chats` at startup, so a wake time that passed while
  `otd` was stopped is honoured, then sleeps until `Store::next_wake`, at most a minute so a Mac that slept
  past one catches up soon after. `chat.snooze` and `chat.wake` nudge it (`snooze_changed`), so any new
  code that sets an earlier wake time must too. Each pass takes `now`, so tests never sleep.
  `chat.settle`, `chat.unsettle`, `chat.snooze` and `chat.wake` take an optional `ifNotActiveSince`, for an
  action done earlier than it is sent: a chat that had a turn, or changed its resting state, after that time
  is left alone (`Conflict::ChatActiveSince`), and one already as asked is returned unchanged, so a repeat
  does nothing twice (`Store::rest_chat_since`, one transaction).
  `repository_pull.rs` (plan 01a2bf4f) keeps primary checkouts on their default branch up to date (`sourceControl.autoPull`,
  off by default): a pass at start, when the switch turns on and every 15 minutes, as a `repository_pull` job on a lane
  of its own, since a fetch can be slow; two repositories at once. `repository.pullNow` returns at once with
  `running: true`; the result arrives with `repository.changed`. A failed fetch is backed off (30 minutes, doubling to
  4 hours), which Pull now ignores.
  `retention.rs` (plan 01a2bf4f) deletes otd's own log files by the date in their name (`logs.retentionDays`, 7) and the
  captures the browser and devices features save by themselves (`captures.retentionDays`, forever by default), which are only
  `chats/<chat id>/recordings/recording-*.gif`. A new feature that writes such files adds them there. A deleted capture is
  kept in `removed_captures`, so `chat.removedCaptures` lets a thread say why its link is gone.
  A thread's secrets (plan 01a2c5bb) are files in `thread-secrets/` beside the database, 0600 in 0700 folders, made only
  by `SecretFiles` in `crates/chat/src/secret_files.rs`. `chat_secret_files` has their names and times, never a value.
  `secret_files.rs` in the service sweeps them at start, when a chat changes and at least every minute: a file goes after 24 hours,
  with its thread (archived or deleted) or by `chat.secrets.remove`. `Store::live_secrets` holds the values in memory, shared
  with otd's log writer; child threads and forks inherit them, and one an agent may still know stays there until its turn ends.
  An agent asks for one with `request_secret` (an `ot-mcp` core tool): `chat.secrets.request` records it as a request of the
  turn, in `chat_permission_requests` with `secret_json` and never the value, and `chat.secrets.answer` (local clients, and
  devices with Operate; never an agent) writes the file or saves the secret in an MCP server's field, in `secret_requests.rs`. A call
  waits `Config::secret_hold` (20 s) and then says `pending`; the request ends with its turn. Who asks is the turn's grant
  (`agents::turn_grant`, `OT_TURN_GRANT` in the built-in server's environment), not the ids the agent sends. A loop run has no
  grant, and a turn with an automation behind it is unattended, so both are refused at once. Anything that treats a request
  as a tool prompt must ask `PermissionRequest::is_tool_prompt`. `ot-client` logs none of a request's text, since jsonrpsee
  logs it at trace level; never turn a request logger on for a connection that may carry a secret.
  The card (`SecretCard` in `crates/ui/src/request_card.rs`) keeps what is typed in its own signal and nowhere else: app-core
  passes it on inside `AnswerSecret` and keeps none of it, so a value never goes in a view, the cache, a draft or the offline
  queue, and a lost connection says "Not sent". Only an `op://` reference may be held, for its check. `chat.session` lists
  the thread's live files (`secrets`), which the details column and the saved line's Remove read.
  A key pasted into the composer is a chip (`crates/app-core/src/composer/pasted_keys.rs`), and its value is in app-core's memory
  alone: never in the draft, which otd saves. In a thread, securing calls `chat.secrets.add`; a new thread's chips go with
  its first message in `chat.startWithSecrets`, which makes the files once the chat exists and before its turn starts, or sends nothing.
  `/secret`, Add a secret in the + menu and ⌘K make the same chip from a sheet (`composer/secret_sheet.rs`): the app runs `/secret` itself,
  a draft is saved without its line, and what follows the name is cleared and never taken as the value. An `op://` reference is sent as it is, for otd to resolve.
  Both are for the user only. `takesSecrets` (`system.info`, `chat.session`) says a daemon has them; with an older one a key pastes as text.
  **Whatever is written or published for a thread goes through the store's scrubber**, which puts `[secret NAME]` in its place:
  events through `insert_chat_event_in`, and a new column of a thread's text through `without_secrets` or `scrubber_of`
  (`crates/store/src/chats.rs`). Saved permission rules read the request unscrubbed, and an allowed tool gets its input back
  unscrubbed. Found are the exact value, its lines, and its JSON, URL and base64 forms; not one under 8 characters.
  Plan output belongs to no thread, so `append_output` takes out every live value (`LiveSecrets::text_of_any`). A copy of a
  thread's history for another thread (a fork, `export_chat_history`) also hides where its files are (`SecretPaths`).
  `applications/daemon/tests/it/secrets_end_to_end.rs` looks for a value everywhere; add a new way in, or a new place to store text, there.
  For users: [docs/secrets.md](../docs/secrets.md).
  What settling does in the thread's checkouts (`settle_actions.rs`, plan 01a2bf50) hangs off the store, not
  off a caller: every write that takes a chat from active to settled sets `chats.settle_due_at`, so a new way
  to settle must go through `settle_in` or set it too (an import, which creates settled chats, must not).
  `Store::due_settles` lists them once no turn is in flight; the loop then stops the thread's `stopOnSettle`
  terminals and `claim_settle` queues one `settle_script` job per `runOnSettle` action and managed worktree, on
  a worker of its own. The job checks everything again under the repository lock, marks itself `started`, and a
  job claimed again with that mark is reported, never run again. Whatever removes a worktree must ask
  `Store::settle_script_open`, again once it holds that lock. A failure is a `HostNoticeKind::SettleScript`
  notice, held until its terminal is dismissed.

**Clients** (`api ← client ← app-core ← ui`):

- `client`: the typed client for the daemon's API: the Unix socket for local clients, and TCP+TLS pinned
  to the daemon's certificate fingerprint, authenticated by a device token, for phones (ADR-10, ADR-15;
  see [docs/remote-access.md](../docs/remote-access.md)).
- `app-core`: screen models as typed event → state + effects, tested headless. **No UI framework**,
  even transitively (ADR-08, kept by ADR-22); `check-boundaries` fails if one appears. See *Consuming app-core* below.
- `commander`: the ⌘K palette's logic (plan e563d222): the command catalogue types, fuzzy scoring with highlight
  spans, and `rank`, which merges commands, id matches, search hits and recents into ordered groups. Pure and
  synchronous (no I/O, no async, no UI framework); `app-core` maps its own types into its inputs and both UIs
  render the result. Depends on `domain` only.
- `ui`: views over `app-core`, in whichever framework the UI spike picks. Broadcast mode (plan 01a2c5ba decision 16)
  hides sensitive text while the screen is shared: the patterns are `app-core`'s `broadcast.rs`, written for both the
  `regex` crate and JavaScript, and `assets/broadcast.js` finds them in the page, so a view needs nothing for it. Text
  the system draws (a window title, a notification) must go through `broadcast_mode::shown`.
  A panic while drawing stops at `crash::Guard`, around the shell: the screen offers Try again, and the app's
  driver and window go on. Each panic is a line in `~/.openthrottle/apex/logs/app-panics.log`.
- `design-tokens`: tokens as data (TOML), generated into CSS and Swift.
- `themes`: the theme file format (plan 01a2c5ba), pure functions with no I/O. `Theme::parse` reads the full form
  (`light` and/or `dark`) or the short one (`appearance`, `canvas`, `accent`), `to_json` writes the full form, and
  `Side::derive` fills every colour token with text at 4.5:1 or more. `id_for_name` and `id_for_file` never give a
  built-in palette's id. The file's schema is `schemas/theme.schema.json`. Depends on `design-tokens` only.
  `check_css` refuses CSS that loads anything; `parse` and `to_json` run it. What CSS may target is in
  [docs/themes.md](../docs/themes.md): the `data-slot` attributes, which a test in `ui` compares with that page. A new
  `.btn` needs `"data-slot": "button"`.
  `import` also reads T3 Code's themes and VS Code's colour themes: `src/import/` has a file per format, and
  `fixtures/` a hand-written theme of each. `app-core`'s `ThemeImport` is the preview with its answers: nothing is
  written until it is saved.
  In `app-core`, `ThemeCatalogue` holds the built-in palettes and any theme added to them. The page root, visuals
  and the terminal resolve the light and the dark theme id through it, never straight from the tokens: an id it
  lacks draws as the default palette and stays stored.
  The user's own themes are `app-core`'s `ThemeLibrary`: one JSON file each in `app-themes/`, beside the prefs file.
  In `ui`, `appearance::Themes` holds it for a window and tells the other windows, which are apps of their own;
  `appearance::catalogue()` is the built-in themes and these, and drawing code calls it so it follows a change.
  The theme editor's `ThemeDraft` stores nothing until it is saved: `appearance::drawn_in()` gives the prefs and themes the
  page, visuals and terminals are drawn in meanwhile, so use it, not the stored prefs, for anything that shows colours.
  A theme's background image is a file beside its own with the same base name (`app-core`'s `ThemeImage`), judged by its
  bytes; the library saves, copies and deletes it with the theme. `ui`'s `theme_image` hands the page its bytes once, for an
  object URL in `--ot-theme-background-image`; two `ThemeImage`s are equal while the file is unchanged, so only another
  image is loaded.
  A file input in `ui` is `FilePick` (`file_pick.rs`): Dioxus answers a plain one with no files on iOS. `status_bar.rs`
  sets the iPhone's status bar text by the theme's background. A new control on the Appearance page must be a 44 px target
  in a narrow window: the `themes-phone` scenario measures them (`fitstouch`).
  Published themes are `otd`'s: one JSON file each in `<data dir>/themes/` with the default in `theme-default.json`
  (`service`'s `themes.rs`, `themes.*`). The folder is watched with `DirWatcher::start_with_contents`; a file that does not
  parse keeps its last good theme in memory. `app-core`'s `published_themes` follows them in the driver and hands them to
  the UI (`Platform::machine_themes`), where they join the catalogue as `otd--<id>`, an id no own theme can have. Their
  CSS is held until the user allows that exact text: anything that applies or copies a theme's CSS asks
  `AppearancePrefs::held_css` first. `files` in `themes` names files for both folders.
  `ot theme` and `ot-mcp`'s `themes` toolset publish and set them. `publish_theme`'s description is all an agent has to
  write a theme from: a new colour token must be named there (a test checks) and in `docs/themes.md`.
  The theme picker (⌥⌘A) is `app-core`'s `ThemePicker`, held by the UI as the prefs are. While it is open
  `Previewing` is set: nothing is saved, and `use_appearance` leaves out custom CSS, so a theme that hides the
  app can be left.
  The app's page loads no style, image or font from the network (`PAGE_POLICY`): draw a picture from the web with
  `RemotePicture`, which fetches it in Rust and hands the page a `data:` URL.
- `ffi`: UniFFI bindings over `app-core` and `client` for Swift. After changing it, run
  `cargo xtask codegen` and commit `native/generated/`; CI fails on drift.

**Shared leaf** (no internal dependencies; a crate that needs it adds it to its `LAYERS` row):

- `markdown`: Markdown parsed into an owned, framework-free tree (`parse`, `to_plain_text`,
  `is_safe_link`) that both UIs render natively (ADR-23). pulldown-cmark stays private to it. Math is each
  device's choice, off by default (plan 01a2c5ba decision 14): parse a view's text with `parse_for_view`, whose
  `Document::with_math` is what the Dioxus renderer draws when it is on. `to_mathml` is the only way TeX becomes
  markup: pulldown-latex writes it, an allowlist checks it, and anything else is shown as its source.
- `charts`: framework-free chart models (plan ed3dae8b): `TimeSeriesChart` (nice-number y ticks,
  sparse x labels, monotone-smoothed paths as `PathCommand`s in a unit viewport), `ProportionBar`,
  and the `compact_tokens` / `usd` formatters. `app-core` builds them; Dioxus draws SVG and SwiftUI
  draws `Path` from the same commands, so the charts match. No chart library on either side.
- `toast`: a generic toast queue with injected time (plan f0d67eeb): `ToastQueue<A>` keeps at most 3 toasts
  visible, newest first, with a "+N more" overflow; a `key` replaces in place; hover pauses; a per-toast
  generation makes a stale timer a no-op. The caller schedules the `Timer`s from `take_timers(now)`. Pure, no
  I/O or async; `app-core` builds it and both UIs draw it.
- `preview`: what an attachment's preview shows, from its name and bytes (plan 01a29437): `preview` gives a
  `Content` (code runs, Markdown, a CSV table, a ZIP's entries, PDF pages drawn to PNG by hayro, HTML for the
  sandboxed frame, image, audio), `read_limit` how much of a large file it needs. Nothing is unpacked or
  written. Depends on `markdown` only; `app-core` uses it.

- `browser`: the dedicated browser profile (plan 01a25310; folder `~/.openthrottle/browser`, the global `browser.location`
  setting). `discover` lists where a Chromium-family browser may be (macOS `/Applications` and `~/Applications`,
  Linux `PATH`, Windows Program Files) and `SystemFinder` picks the first installed; none is a normal state.
  `BrowserHost` owns the one process Chrome allows per `--user-data-dir`, and `service` keeps one host per
  browser profile folder (`for_another_profile`, plan 01a27bad-f70c): `open` launches it headed with
  `--remote-debugging-port=0` (the port lands in `<profile>/DevToolsActivePort`, `debugging_port`), remembers it and,
  while it runs, relaunches on the same folder so it opens a new window; `clear_profile` refuses while it runs.
  Launch and discovery sit behind `Launcher` and `Finder`, so tests never open a browser. It never reads the
  profile's cookies or tokens. A leaf; only `service` uses it (`browser.status`, `browser.open`, `browser.clearProfile`).
  Behind the `cdp` feature it also holds a hand-rolled DevTools client (`cdp::Cdp`: JSON by id, events, flat sessions over
  `tokio-tungstenite`, `browser_ws_url` from `/json/version`); `ot-mcp --browser` enables it to drive the agents' tabs, and
  `service` (so `otd`) for the tabs it streams to the apps (`tabs::TabSession`, `browser.tabs.*`). `browser.ensure` (the one agent-allowed browser method) starts the browser if needed and returns the port and the global `browser.allowedSites`
  (empty allows any site; `domain::site_allowed` matches a host and its subdomains). A thread has the browser tools only with
  `chats.browser` on (`chat.setBrowser`, denied to agents); the chat runner then adds `McpContext::browser_instance`.
  A run with a site list of its own (plan 01a2631d) uses `McpContext::browser_instance_for(sites)` and holds the returned
  `BrowserGrant` until it settles: the list stays in `otd` under the grant's token (`BrowserGrants`, shared with
  `Service`), `ot-mcp --browser --run-grant` shows the token to `browser.ensure` and `browser.checkGrant`, and dropping the
  grant refuses its calls and closes its tabs.
- `cookie-import`: the one-time import of sign-ins (plan 01a27bad). `Importer::sources` lists the user's own browsers'
  profiles by name (Chrome, Chromium, Edge, Brave, Arc, Helium from `Local State`; Firefox and Zen from `profiles.ini`;
  Safari on macOS), `hosts` returns each site with a cookie count and decrypts nothing, and `cookies` returns full cookies
  only for the hosts asked for and their subdomains. Each SQLite store is read from a temporary copy removed on success and
  error; Safari's `Cookies.binarycookies` is read into memory, and a denied read is `Error::FullDiskAccess`. Chromium's
  `v10`/`v11` values use the Safe Storage key (Keychain, Secret Service through `secret-tool`, DPAPI through PowerShell),
  behind `Secrets` for tests; `v20` (app-bound) values are skipped and counted. It never reads `~/.openthrottle` or any
  folder passed as excluded (every dedicated profile). A leaf; only `service` may use it.
- `devices`: iOS Simulators, Android emulators and phones over `adb` (plan 01a2a1bd; how they are captured is in
  [docs/devices.md](../docs/devices.md)). `DeviceHost::list` returns one `HostDevice` type (not `domain::Device`, a paired
  phone) and a `ToolStatus` with fix text per tool: a missing or broken Xcode or Android SDK is never an error. `boot`
  returns once the start is under way, `attach` waits until the device is ready (and gives the reason when it quit),
  `shutdown` waits until it has gone; a phone can only be attached to. An emulator started here outlives `otd`. The tools
  sit behind `Finder` and `Runner`, so tests use the recorded output in `src/fixtures`; one `#[ignore]` test boots real
  devices. `open` connects to a running device's `Screen`: `watch` gives JPEG frames, made only while someone watches,
  and `send` takes an `Input` (a button the kind lacks is an error naming the kind). `Input::Rotate` turns the device; frames stay
  upright and positions are fractions of what they show. `fold` is for foldable emulators. `controls`,
  `change` and `inspect` are the Tools drawer's: settings, permissions, location, push and the accessibility tree, with a reason
  for what a device lacks. Each platform has a helper process
  speaking `src/wire.rs`: `otd --simulator-helper` for simulators, a server pushed over `adb` for Android. After
  changing `android/DeviceServer.java` run `cargo xtask device-server`. The `device_screen` example drives a real one. `DeviceHost::fake`
  (`otd --devices fake`) has made-up devices behind the real code. `service` serves it all as `devices.*`: starting and
  stopping are for local clients only, and a paired device's stream is capped lower in size and rate (`REMOTE_CAP`). Agents have only `devices.agent.list` and `act` (`ot-mcp --devices`, `ot device`), under a
  grant per turn (`agents::device_grant`) that the chat runner issues while `devices.agentsAllowed` and `chats.devices` are both
  on; `service::agent_devices` checks both again on each call and refuses input while the user holds the device. A thread's open device tabs
  (`devices.tabs.*`, table `chat_device_tabs`) are one per device; closing one never stops its device. `DeviceHosts` holds
  this machine's `DeviceHost` and one per machine added over SSH (`devices.sources.*`, table `device_sources`, local clients only):
  `remote.rs` probes it and copies the helpers there, `ssh.rs` is the `Runner` that runs each command through the system's `ssh`.
  otd's helpers have one pinned version each, and `helpers.rs` installs it before use and then removes the old one
  (`devices.versions.check` and `.update`, Settings › Devices › Check versions).
  A `DeviceId` names the machine (`ssh://<host>/ios:<udid>`). Uses `ssh`; only `service` may use it.
  It must not know about threads, agents, grants or who is calling (`service` decides those), use `api` or `store`, need an
  install beyond Xcode and the Android SDK (no Node, no ffmpeg), load Apple's private frameworks outside the simulator helper
  process, or ask for a password over SSH. Nothing else in the workspace runs `simctl`, `emulator` or `adb` for a user's
  devices. Simlock pools are not built (plan 01a2ba6c-677c-75d1-957b-ec2d985fc580).
- `trace`: otd's local traces (plan 01a2d21b): a `tracing_subscriber` layer that writes each finished span of an apex crate
  (info and above) as one JSON line of `trace.<date>.jsonl` beside the logs, the reader, newest first, and the summary per
  span name that `ot trace summary` prints from the files, with no `otd`. It has its own
  filter, so `RUST_LOG` does not silence it; a line is dropped rather than waited for, and a day stops at 100 MB.
  `logs.retentionDays` deletes the files with the logs (`service::retention`). Only `ATTRIBUTES`, the outcome and an error
  code are written. It must not hold content (prompts, replies, command arguments, paths, repository names, URLs, error
  messages) or send anything anywhere. A leaf, so any crate may use it. Spans are made where all work passes, not function
  by function: `rpc` (`service::rpc_trace`, a middleware on every connection), `job` (`jobs::worker`), `turn` (`chat`),
  `loop_turn` (`loop`), `agent_process` (`agents::process`), `git` (`ot_git::GitSpan`: run git through `Git`, or make one),
  `textgen` and `embed`. Work that can be dropped mid-way holds an `Ending`, so it records `cancelled`. A task spawned
  inside a span needs `.in_current_span()` to stay under it, and holds the span open until it ends: never for work that
  outlives what is measured.
  Export to the user's own OTLP/HTTP receiver is in `otd` (`applications/daemon/src/otlp.rs`), not here: it reads the very
  lines the trace files get, so it sends nothing they do not hold. Off until `diagnostics.otlpTracesUrl` or an
  `OTEL_EXPORTER_OTLP_*` endpoint variable names an address; headers come only from those variables and are never logged
  or returned. `ot-service` reaches it through the `TraceExport` trait (`diagnostics.exportState`, `.exportTest`).
- `oauth`: the OAuth 2.1 client `otd` signs in to remote MCP servers with (plan c95247a4): discovery
  (RFC 9728 resource metadata, RFC 8414 / OpenID server metadata), dynamic registration (RFC 7591),
  PKCE S256 with `resource` (RFC 8707), the one-shot 127.0.0.1 redirect listener, code exchange and
  refresh, over the workspace's only HTTP client (`reqwest`, rustls with ring and the platform
  verifier). A leaf with no internal dependencies; only `service` uses it, which keeps tokens and
  client secrets in the secret store (`mcp/<id>/oauth:*`) and refreshes before each run through
  `McpContext::oauth` (`ot_agents::mcp::McpAuthRefresher`). Plain `http` only to loopback hosts.
- `power`: power management: waking the Mac for scheduled runs, holding it awake during runs (both plan 9be2c046), and
  keeping it awake and unlocked while `otd` runs (plan 01a2cdeb). The `Power` trait (a wake registered a minute before
  the earliest enabled fire with `IOPMSchedulePowerEvent`, and a `PreventUserIdleSystemSleep` assertion held mid-run),
  IOKit on macOS (the only `unsafe` here, in `mac.rs`), `NoPower` elsewhere, `FakePower` for tests. Scheduling or
  cancelling a wake needs root (`kIOReturnNotPrivileged`, as does `pmset schedule`); the assertion and listing wakes
  do not, so a login item gets a "needs admin" error shown in Settings. Owns only wakes carrying `SCHEDULER_ID`.
  `service` decides when (`power.rs`) and saves the setting in `wake-for-automations.json` (it still reads the older `wake-for-schedules.json`); lid-closed and battery
  behaviour is in the crate's docs.
  **Keep this Mac awake** (Settings › General, off by default, macOS only) is a hold of its own, `keep_display_awake`: the
  child `/usr/bin/caffeinate -di -w <otd's pid>` (`caffeinate.rs`). `-i` stops idle sleep; `-d` keeps the display on, so
  the Mac does not lock from inactivity; `-w` ends the child with `otd`, even after a crash. It watches `otd` and not the
  app because `otd` does the work and outlives the app's window. It does not stop sleep from closing the lid, someone
  choosing Sleep or Lock Screen, or a lock enforced by an administrator's policy. `service` (`keep_awake.rs`) saves the
  setting in `keep-awake.json` in the data folder and holds it the whole time `otd` runs. The child can end on its own,
  so every scheduler tick checks `is_alive` and starts it again, or retries a failed start. `keepAwake.get` returns
  `enabled`, `supported`, `active` and `error`; `keepAwake.set` applies a change at once, for local clients only, and
  refuses turning it on off macOS. The wake setting (`wake.get` / `wake.set`) is separate: it wakes a sleeping Mac for a
  scheduled run and needs root, which this does not. The holds during automation runs (`power.rs`) and loops
  (`chain_runner.rs`) use `keep_awake`, whatever this setting says: they stop idle sleep only, so the display can still
  turn off and the Mac can lock.
- `snap-shot`: the macOS engine of SnapShots ([docs/snapshots.md](../docs/snapshots.md), plan 01a2bf4e), behind app-core's `SnapShotEngine`; `ot-app` passes
  `ot_snap_shot::engine(permissions, chords, landing)`, which is `None` elsewhere. `window::choose` picks the window (pure; a full-screen browser's toolbar is a window of its own and gives way to the page); `engine.rs` reads the
  window list as the capture is asked for, then takes pictures one at a time on its own thread, 5 s each; `mac.rs` has all
  the `unsafe`. ScreenCaptureKit, in memory: no picture is written to disk, and none, nor a title, is logged.
  With Include app text, `mac/tree.rs` reads the window's accessibility tree beside the picture, 3 s at most, and
  `text.rs` (pure) matches the window by place and title and walks it. What an element is gets asked before its value, so
  a password field is never read. With the toggle off no accessibility call is made, and OpenThrottle's own window
  never has text. macOS 27.3 can allow Accessibility per app: the status is granted only for all of them.
  Permissions go through `ot_permissions::from_app` on a thread of their own: a new process of `ot-app` says what macOS
  allows now, and when this one cannot use it yet the status is `NeedsReopen`. Turning SnapShots on asks for Screen
  Recording alone, Include app text for Accessibility alone. **Reset and ask** clears the entry shared with `otd`, so the
  model offers it only once asking plainly has not helped, and runs it only on that button.
  `watch.rs` listens for the shortcut on a thread that exists only while SnapShots are on; a refused shortcut leaves the
  one before it. A pair of modifiers is polled every 50 ms (`pair.rs` decides, pure) from the modifier flags and a count of
  typed keys, never which; that needs no permission. The sleep is a `NOTE_CRITICAL` kernel timer: macOS stretches a plain
  one in a background app to some 200 ms. A chord goes through `Chords`, which `ot-app` implements with Dioxus's
  registry (`chords.rs`), after `chord_taken` has asked macOS's own list and for an exclusive claim, as registering a taken
  chord succeeds and then never fires. A chord another app holds without claiming it exclusively cannot be detected.
  `mac/feedback.rs` shows a capture: the system's screenshot sound and a tint over the window once the frame is taken,
  and, as the capture is handed over, the picture flying to the composer, which `ot-app` finds (`Landing`,
  `landing.rs`). The panels ignore the mouse, never become key and are over full-screen apps. With Reduce Motion, or
  with OpenThrottle's window in another Space or on another display, there is no flight; nothing waits for one.
  Settings › SnapShots is app-core's `snap_shot::page`: `Test capture` goes through `SnapShotSink::for_test`, so it
  reaches the window that asked and no draft, and its picture is read with `Controller::snap_shot_test_picture`. The
  recorder and the test end with the page (`App::snap_shot_page_sync`).
- `git`: running git (`Git`, a typed argv, never a shell) and creating a worktree (`slug`, `valid_branch`,
  `base_ref`, `prepare`). `sparse` (plan 01a2bf4f) is how every new worktree is added (`add_worktree`: full, or sparse
  by a pattern file read from the start commit) and has `init_submodules`. In a sparse worktree a plain `git add -A`
  fails on a new file outside the patterns, so stage with `stage_all`, and compare with the worktree's own index
  (`capture_tree`), never one made by `read-tree HEAD`, which takes every left-out file for deleted. `fast_clone`
  (macOS, off by default) fills a new worktree from a pristine checkout per repository in
  `<data dir>/worktree-cache/<repository id>`, which only git writes: `clonefile` per top-level entry, then the cache's
  index with the clones' inodes and change times, since letting git hash the files costs as much as writing them.
  Anything unusual ends in the normal checkout and a log line. `worktree_reap` removes a cache unused for 30 days.
  That job also slims a worktree a policy picked and only local changes kept (`ot_loop`'s `reaper/slim.rs`): ignored
  `node_modules` and `CACHEDIR.TAG` folders go, unless one holds a tracked file or a git repository.
  `pull` fast-forwards a primary checkout to its upstream (`check_pull`, `fetch_for_pull`, `fast_forward`): the fetch
  goes to a private ref without the repository lock and can never prompt, then the check is repeated and the merge
  made under it. A `PullSkip` leaves the checkout as it was. Any new network git command run unattended needs the same
  environment (`GIT_TERMINAL_PROMPT=0`, an empty `GIT_ASKPASS`, SSH `BatchMode`).
  `prepared` moves or deletes a worktree made early (`chat`'s `prepared` module: `chat.worktree.prepare`, off by
  default). Until its message is sent it is in `prepared_worktrees`, not a checkout, and nothing but git runs in it, with
  `Git::without_hooks`. Shared by `loop` and `chat` (`git ← {loop, chat}`); loop-only git steps (commit footers,
  squash, stash, harvest) stay in `loop`. `custom_worktree` (OT plan a2a61f62) reads a repository's
  `.openthrottle/worktree.json` `create`/`remove` commands from its primary checkout and runs one (`sh -c`, 10 minute
  timeout, own process group) only when the caller passes the hash of an approval of that exact text (`decide`);
  approvals live in `store`, never here. The same file's `setup` and `teardown` lists (the block shape of
  `loop_config`) are read from the worktree's own checkout, approved by `list_hash` (`decide_list`) and run in the
  worktree by `CommandRunner::run_list`. A loop run instead runs the approved `setup` list through its own list
  runner (allowlisted environment, plan output, cancel), before the loop's `setup`, once per attempt, and again
  after its own rebase (see `loop`).
  `chat` runs it when it creates a worktree (chats, automations, added repositories) and on each later turn that
  reuses one; unapproved is a notice, a failure fails the turn (an added repository: a warning) and rolls back
  only a worktree that call made. Every removal runs the approved `teardown` list first (`tear_down`): the
  cleanup reaper in `loop` (before it takes the repository lock), automation-run cleanup and rollbacks in `chat`.
  Unapproved or failing keeps the worktree, except in a rollback, which goes on; after it runs, the guards are
  checked again. `browser_config` (plan 01a2631d) reads the sites of `.openthrottle/browser.json`; `ot_loop::loop_browser_sites` says which of them a loop run may open (the approved
  list, narrowed by a non-empty `browser.allowedSites`), and `browser.sites` / `.approveSites` / `.revokeSites`
  (local clients only) serve and approve it. Not a strict leaf: it uses `domain` for `normalize_site`.
  `project_config` (plan 01a2bf50; for users: [docs/project-config.md](../docs/project-config.md)) reads
  `.openthrottle/project.json` from the primary checkout into
  `domain::ProjectConfig`: a bad value or an unknown key is a warning and costs only itself, and `action_hash` is what
  an approval of a shared action is keyed on. `service/shared_actions` serves the file's actions after the user's
  own in `actions.list`, reading the file on every list and run: ids are derived (`ProjectActionId::shared`), the
  user's approval, hiding and shortcut are in `shared_action_states`, and an unapproved or changed one is refused
  (`Conflict::SharedActionNotApproved`). Whatever starts an action goes through `runnable_action`, which makes that
  check, and runs what it returns. `actions.run` also starts `service/preview_probe`'s wait for the action's
  `previewUrl`; a settling thread's run calls `start_terminal` directly, so it opens nothing. The file's `worktree` values come after the user's settings and before the
  built-in default: whatever creates a worktree (`chat`, so automations too, and `loop`) passes
  `read_worktree_defaults(primary)` to `Store::resolve_worktree_settings`, and an unusable file gives nothing.
  `domain::ThreadModeDefaults::resolve` is the same rule for `chat.defaultThreadMode`, served by
  `chat.threadModeDefaults`; the composer applies it (`app-core` `composer/thread_mode.rs`) until the user touches the
  worktree picker, and that choice is saved with the draft (`ComposerDraft::worktree`). The file's `icon` is read by
  `git::project_icon` (cached by path, size and modification time) and served by `service/project_icons` as the
  avatar of a project with exactly one repository and no upload; its `avatar_version` has the top bit set and follows
  from the image, so it can come back after another one. All four parsers read keys through `ConfigObject::get`, never a raw
  map: `schema_tests` records those reads and compares them with `schemas/*.schema.json`.
- `textgen`: background text generation (plan 01a23a7f): `TextGen::generate(kind, context)` for a chat title,
  a branch slug, a commit message or a pull request's title and body, from whichever `Generator` settings
  chose. It fails soft: no generator, an error, a timeout or an unusable answer is `None`, and the caller
  keeps the text it writes today. `kind::clean` turns a model's answer into usable text (no quotes,
  labels, fences or attribution lines); `TextGen::branch_name` gives a whole branch name as the worktree
  settings' `BranchNaming` asks (loop runs and threads both call it, then check it with
  `ot_git::branch_name_fits`; a thread's static name is `ResolvedWorktreeSettings::thread_branch`); `recent()` keeps the last 20 generations in memory for settings.
  The default generator is `CliGenerator`: one headless run of the signed-in agent CLI (first of `cli::PREFERENCE`
  installed and not logged out) on its `fast_model` (Claude's `haiku`) at its lowest effort, with no MCP servers,
  in a scratch directory. Dedicated generators are `HttpGenerator`s (`http::Provider`: OpenAI, Anthropic, OpenRouter, or
  any OpenAI-compatible base URL such as Ollama), keyed by `key_ref(provider)` (`textgen/<provider>/api-key`) in the
  secret store; errors carry the status and the provider's message, never the key.
- `automation`: automations' rules (plan 9be2c046; `schedule` before plan 73054dd5): `next_fire` (a schedule spec's next instant in its IANA time
  zone, with `jiff`), `validate` and `validate_draft` (the save-time checks), and the run title and worktree
  branch names. Pure and synchronous; depends on `domain` only, and `store` uses it to advance `next_fire_at`.
  An automation's action is a prompt or one shell line (`AutomationAction`, plan 735b50a9). A command ignores the
  prompt-only fields of its draft, may run for 1440 minutes, and its run (`AutomationRun::command`) keeps its
  steps, questions and the chats its script started in `store`'s `command_runs.rs`. `Store::fire_command`
  writes its run (`fire_automation` refuses it) and `service`'s `command_runs.rs` runs it: no chat, turn or job,
  the line in the login shell (`-l -c`) in a process group of its own, an allowlisted environment with
  `OT_COMMAND_RUN_ID` and `OT_EVENT_FILE` (what started it, as JSON: `command_events.rs`, 0600, deleted after
  7 days; the only way event data reaches a command), output in `<data dir>/command-runs/<run id>.log` (0600, the last 10 MB). Cancel, timeout
  and shutdown stop the whole group. Its worktree has no chat, so whatever asks if a worktree is in use must
  count command runs too (`CheckoutUsage::in_use`).
  A script's `ot step <name> -- <command>` (`applications/cli/src/step.rs`) runs its command itself and asks `otd`
  (`commandRuns.startStep` / `endStep`, local callers only, `service`'s `command_steps.rs`) whether the run has finished it:
  then the saved stdout comes back. Only a run this process has may use a step. Another command under a finished
  name stops the run, `FAILED` with `CommandRun::changed_step` set: such a run may only be started over.
  `ot ask <name> <title> --choices a,b` (`ask.rs` there) puts a question to a person: it calls `commandRuns.ask`
  (local callers only, `service`'s `command_questions.rs`) over and over, each call held up to 20 s, which is also how it
  outlives an `otd` restart. The run is `WAITING`, its timeout paused, while a living `ot ask` waits on an open question.
  `commandRuns.answer` is for local callers and devices with `operate`, never an agent; `ot automation questions` and
  `ot automation answer` are its shell form (`ot schedule` is a hidden alias of `ot automation`). Other choices under a known name are a changed step.
  `ot state get|set|delete|list` (`state.rs` there, plan 01a2cfe3) keeps text from one run to the next, per automation:
  `automation.state.*` (`automation_state.rs` in `service` and `store`, which checks the limits in the write's
  transaction). Local callers write it, a paired device may read it, an agent has none of it. Only a run this process has
  may use its automation's; it goes with `delete_automation`. Never log a value: `SavedValue`'s `Debug` has its size only.
  `ot thread start|send` and `ot chat create|send` in a script pass the run's id (`TurnSettings::command_run_id`), which
  makes a chat they start the run's (`Chat::command_run_id`, and so of what its agent delegates; `commandRuns.chats`
  lists them). `Store::access_ceiling` holds it to the automation's `agent_access`, a webhook's run through
  `effective_access`. It is in no thread list or count while it does not need the user (`Store::query_chats`,
  `is_hidden` in `app-core`'s `chat_list`), and a stop of the run stops its turns. A script's message in a chat of the
  user's own is held to the ceiling too, but the chat stays theirs.
  A command run left `RUNNING` or `WAITING` by an earlier `otd` is dealt with in the scheduler's first tick (`service`'s
  `command_resume.rs`): what is left of its process group (pid and start time) is stopped, then it settles
  `INTERRUPTED` or resumes, as its automation's `if_interrupted` says, at most `MAX_AUTO_RESUMES` times, a restart while it
  only waited on a question not counted. `automation.resumeRun` (same run, saved steps) and `automation.startRunOver`
  (new run, same event and folder) are a person's. All of them put the run in line with the folder it goes back to, so a
  waiting run with a `checkout_path` runs its own line there (`Store::start_kept_command`). `updates.apply` waits for running
  commands and holds new ones back (`Service::update_holds_commands`).
  `commandRuns.get` is a run with its steps, questions and chats, `.stepOutput` one step's output, `.log` a page of the
  log and `.subscribeLog` the log as it grows (`command_view.rs`, `command_log.rs`). Log offsets count from the first byte
  the run ever printed; `<run id>.start` beside the log holds how many were dropped from its front. 30 days after a run
  ended, or with its automation, its log, steps and questions go (`command_cleanup.rs`, `Store::clean_command_runs`); its row
  stays with `cleaned_at` set and can only be started over. An open run is never cleaned.
  The same hourly sweep (`Service::sweep_expired`, its first tick after a start included) prunes stored webhook
  payloads: a delivery's body and rendered prompt after 7 days and its row after 30
  (`Store::prune_webhook_deliveries`), and a relay inbox row, deleted whole, 7 days after it was handled
  (`Store::prune_webhook_inbox`), an unhandled one never. A cleanup that fails is logged and the others still run.
  Who may do what: only a local caller makes, changes, turns on, approves, duplicates or deletes a command automation
  (`Service::may_change_automation`, checked against the draft before and after). An agent may propose one on a clock,
  which waits for approval, and none on a webhook. One that new issues or pull requests start
  (`AutomationSpec::watches_items`) is the user's alone to make or change, a prompt's too. A paired device reads runs, answers with `operate`, and runs now,
  cancels and resumes with `admin`. An agent reads no log, step output or question.
  `AutomationListItem` carries what `app-core`'s `automations.rs` notifies about: the last run, `overtaken_runs` (older ones
  that ended after it was made) and `questions`. `ot automation list|run|runs|show|log|cancel|resume|start-over` is the
  shell form of all this. For whoever writes such a script it is in [docs/command-automations.md](../docs/command-automations.md),
  whose examples run as written in `ot`'s `command_automations` tests: change one there and the copy in
  `skills/ot-command-automation` with it. Those tests, `step` and `ask` beside them run the real `ot` under a real `otd`.
  A fire while the automation is already running is `service`'s `automation_queue.rs` to decide (`Overlap`: skip,
  queue, or parallel up to a limit then queue), under one lock held until the run is written. A run that waits is
  a `QUEUED` row with `waits_turn` set and no chat, turn, checkout or process (`store`'s `automation_queue.rs`), so
  it outlives `otd`; each tick starts those whose turn has come, with the automation's settings as they are then.
  `automations.maxConcurrent` (1 to 20, not set by default, never written by an agent; plan 01a2cfe3) bounds the runs of all
  automations together, in the same file: prompts and commands queued to start or running count, those waiting on
  `ot ask`, a permission or a question do not, nor do loops and chats. A run it holds back waits, oldest first, whatever its overlap
  (an automation set to skip has one waiting at most); "Run now" ignores it. A usage-limited run's continuation is started by its
  chat's job, so `Dispatch` asks `admit_resume` first; held, it is the one waiting run with a chat and a turn.
  Two triggers need no webhook (plan a499dbeb): `issueOpened` and `pullRequestOpened` (`AutomationSpec`; their runs'
  triggers are `issue` and `pullRequest`), each on the one repository of the automation's workspace, with `authors`
  (`me` by default, `meAnd` names, `anyone`), `labels` (any one of them) and, for pull requests, `checkOut` and
  `fromForks`. `item_watch.rs` asks each watched repository once a minute for what was opened or changed
  (`changed_since`, `changed_pull_requests`), one request for all its automations, backing off up to 15 minutes after
  failures, with one notice after 30. What was opened before the automation was made, or while it was off, never counts.
  New issues and pull requests start runs in two steps: `item_watch.rs` records what matched as
  `waiting` rows of `automation_items`, and `item_runs.rs` turns those into runs, oldest opened first, at most 100
  waiting and 20 an hour. The run, its subject and the item's `started` are one transaction (`ItemFire`), so an item
  gets one automatic run whatever happens to `otd`. Each is read again first: a closed one is dropped, and so is one
  the automation opened itself (`Service::whose`, over `store`'s `automation_own_work.rs`); one that may be its own
  waits until the run that may have opened it ends. "Run now" names an item and leaves its automatic run alone.
  Two known gaps: an item the automation's agent opened with none of the signs `whose` knows (a linked pull request, a
  worktree's branch, `issues.create` from its thread, the URL in what it printed) starts a run, bounded only by the 20
  an hour; and an item opened and closed between two checks is never seen, so it never starts one.
  `service`'s `item_triggers` tests take both triggers from the item to the settled run, over a restart.
  With "check out the pull request" on, the run's worktree starts at the pull request's head, fetched into
  `origin/pr/<n>` as a thread's is (`chat`'s `pull_request_base`). `store`'s `automation_check_out.rs` holds the one rule:
  from a fork, or not known to be from none, it is refused (`CheckOutRefused`) unless `from_forks` is on, and the run
  settles `SKIPPED`. It is asked when the run is written, when a waiting one starts, and before the worktree's first fetch.
  A prompt's `{{item.<name>}}` (names and prefilled prompts in `domain`'s `item_prompt.rs`, unknown ones refused on save)
  goes through the same steps as a webhook's values (`webhook`'s `render.rs` and `item.rs`) when the run is made; a
  command reads the originals from `item` in its event file. `automation.testItem` renders one without starting a run.
  `automation.itemSource` gives the editor (`app-core`'s `automation_editor/items.rs`) the signed-in account and the labels.
  It owns OT's allowed-command format (plan 01a2804e): literal words, optionally a last word `*` that also
  matches the bare command (`git log *`), checked by `check_allowed_commands`; `command_matches` (`command.rs`)
  matches a command against a list at word boundaries, each part of a compound command on its own, never a
  substitution or file redirection; `entry_for_rule` turns a thread rule's scope into an entry. `store`
  rewrites old `x:*` entries to `x *` on open, and answers an automation turn's matching permission request
  itself (`record_permission_request`, resolver `schedule`) from the commands saved on the turn, never on
  the user's own follow-up.
  Any other request, or a question, of a turn an automation started waits 10 minutes for an answer; then `chat` refuses
  it, and later ones at once until the user answers one (plan 01a2ca66). When the run settles (`settle_run_in`),
  `AutomationRun::permission_denials` counts those with the CLI's own refusals, one that both report once, and a run
  with any is never quiet. `refused_commands` names the first three nobody answered, a short line each, read from
  `chat_permission_requests` with the run and stored nowhere else; `refused_line` adds how many more there were. The
  automation's page, the notification, `ot automation list|runs` and `list_automations` show it. A run that reaches its
  timeout with a request open, its own or one of a thread it delegated to (which waits with no limit), settles
  `FAILED` with "timed out after 240 minutes, waiting for permission to run `git fetch`": keep how that line starts,
  `settle_run_in` finds the run by it.
- `guard`: the unattended-run guard (plan 01a28f12): one driver-neutral rule set (`Rule::ALL`: five secret
  rules, `.env` files, `~/.ssh`, credential files, keychain, OT's own secret files; four destructive ones,
  recursive `rm` of a top-level folder or a checkout, a forced `git push`, `sudo`, a file tool's write outside
  the worktree) and one matcher, `judge(tool, input, &Context) -> Verdict`, whose `Refusal::message` is what the
  model is told. It reads a call by its shape, never by driver: a shell tool's simple commands and their words
  (`shell.rs`: quotes removed, heredoc bodies dropped, `$(…)` words never matched), or the paths a file tool names.
  Every path is resolved (`~`, `..`, symbolic links) before it is judged; temp folders are never secrets. A leaf
  with no internal dependencies. Each driver's form of the rules is `ot_agents::driver_guard` (*Guard by agent*).

A new crate needs a row in `LAYERS` (`xtask/src/boundaries.rs`), a `[workspace.dependencies]` entry,
`[lints] workspace = true`, and the `ot-` package prefix.

## Live driver tests

Every driver's end-to-end test is `#[ignore]`: it runs the real CLI with your own login and may spend
a little usage, so no gate runs it. Each `crates/agents/tests/it/live_<driver>.rs` runs a turn and a
resumed one through the real process path. Run them by hand after a driver change or a CLI upgrade:

```bash
cargo nextest run --workspace --run-ignored only -E 'package(ot-agents) & test(/^live_pi::/)'
cargo nextest run --workspace --run-ignored only -E 'package(ot-agents) & test(/^live_/)'   # every driver
```

The CLI must be on `PATH` (or named by its `OT_<NAME>_BIN`, see `agents` above) and signed in. A run on
a version outside the driver's gate is refused before it starts, so the test fails with that message.
Pi, Goose, Cline and Hermes take the model from `OT_PI_TEST_MODEL`, `OT_GOOSE_TEST_MODEL`,
`OT_CLINE_TEST_MODEL` and `OT_HERMES_TEST_MODEL` (`provider/model`, such as `ollama/qwen3.5:latest`;
the CLI's own default when unset). The versions below are the ones the recordings in
`fixtures/replays/<driver>/` were made with (each recording's `header.cliVersion`); a live run on
another version is the check that the CLI has not drifted from them:

| Driver | Test | Recorded on | Gate |
| --- | --- | --- | --- |
| `codex` | `live_codex` | codex-cli 0.172.0 (limits: 0.177.3) | |
| `claude` | `live_claude` (limits only, no turn) | Claude Code 2.1.358 | |
| `antigravity` | `live_antigravity` | agy 1.5.21 | |
| `cursor` | `live_cursor` | cursor-agent 2026.12.01 | |
| `grok` | `live_grok` | grok 1.0.92 | |
| `opencode` | `live_opencode` | opencode 2.4.1 | |
| `copilot` | `live_copilot` | Copilot CLI 1.0.118 | |
| `pi` | `live_pi` | Pi 1.9.1 (accept-edits confinement and allowed commands checked on 1.10.0) | 1.1 or later |
| `goose` | `live_goose` | Goose 1.63.0 | 1.53 or later |
| `cline` | `live_cline` | Cline 3.0.77 | 3.0 or later |
| `hermes` | `live_hermes` | Hermes Agent 1.0.2 | 1.0.x only |

**Hermes is macOS-only.** `hermes::guard` starts it under `sandbox-exec`, which macOS has deprecated
but still ships, with every skill folder read-only; there is no sandbox for it on Linux or Windows, so
`live_hermes` fails there and is run on a Mac only.

A loop run end to end is the daemon's `loop_runs::a_real_<driver>_runs_a_two_task_plan_end_to_end`
(claude, cursor, opencode, copilot, grok, pi, goose, cline and hermes; the same `OT_*_TEST_MODEL`
variables apply). `live_claude` only reads the limits and is not in `cargo xtask nightly`, so this is Claude Code's only live turn:

```bash
cargo nextest run --workspace --run-ignored only --no-capture -E 'package(otd) & test(/^loop_runs::a_real_claude_/)'
```

### Allowed commands by agent

An automation's allowed commands (OT's format: literal words, optionally followed by ` *`; plan
01a2804e) reach each agent as below, as of 2026-12-18. "Exact" means the agent allows what OT's
matcher allows, or less; "widened" means the automation editor and the permission card show the wider
form. An agent marked no has `allowed_commands: false`, so an automation on it cannot list any. ACP
(PR3 of the plan) moves one from no to yes once a live test shows it asks the app.

The ACP probe (`tests/it/live_acp.rs`, 2026-12-18) asks each CLI's ACP mode to `touch` a file on
a supervised run and denies every request. It passed on Antigravity (`agy acp`), Copilot
(`copilot --acp`), Cursor (`cursor-agent acp`) and OpenCode (`opencode acp`, only with `bash`
set to `ask` in its inline config: by default it runs the shell unasked). It failed on Grok
(`grok agent stdio`, 1.0.116, ran the command without asking, in both probes), Cline and Goose.
Cline (3.0.77) asks and waits, but only with a placeholder `CLINE_API_KEY` and its model set over
ACP: its ACP mode otherwise wants `authenticate`, an interactive sign-in to Cline, ClinePass or
ChatGPT, never restores a provider set up with `cline auth`, and the key it is given replaces that
provider's own; its shell call is `run_commands` with a `commands` list, which the app cannot
match. Goose (1.64.0, run on local Ollama since its provider had no credits) asks and waits in
its `approve` mode, but its shell request is `kind: "other"`, so it never reaches the app as
`Bash`, and the driver offers full access only (its one reading tool is `shell`). Neither has a
native list, so neither takes allowed commands (Q15). Passing makes a driver eligible. The `_allow` probes (Antigravity, Copilot, Cursor, OpenCode)
hold each request 5 s and then allow it: nothing ran before the answer and the command ran after
it. OpenCode (2.4.1) has switched as well: a supervised or auto-accept-edits run that does not
fork runs `opencode acp`, whose inline config sets the denied `edit` and `bash` to `ask` and
carries the model; it starts its own private server, which takes that config and exits with it,
and its sessions cross between `run` and ACP both ways. Through `otd`,
`automation_grant::a_real_opencode_…` shows `touch ok.txt` answered by the app and
`GIT_EDITOR=… git tag` left to a card (OpenCode ends the turn after that deny, so a request still
open is closed as interrupted). Antigravity (1.6.1) and Copilot (1.0.129) have switched: a supervised or auto-accept-edits run
goes over ACP, and `otd`'s `automation_grant::a_real_{antigravity,copilot}_…` runs show the
automation's `touch ok.txt` answered by the app with no card and `GIT_EDITOR=… git tag` left to the
user's card. Their sessions cross between `-p` and ACP both ways, so a thread may change access
mode. Cursor (2026.12.04) passed both probes but stays headless: `cursor-agent acp` ignores
`--add-dir` (a chat's extra folders would be lost) and takes no `--plugin-dir` (its run's MCP
servers), and its ACP sessions and headless chats cannot resume each other (`session/load` of a
headless id is "not found", and `--resume` of an ACP id starts a fresh chat). Its reject did reach
the model (forum.cursor.com/t/153825 did not reproduce), and an agy request reached the client in
every one of eight runs (discuss.ai.google.dev/t/198151 did not reproduce):

```bash
cargo nextest run --workspace --run-ignored only --no-capture -E 'package(ot-agents) & test(/^live_acp::/)'
```

| Agent | `permission_prompts` | `allowed_commands` | How | Form |
| --- | --- | --- | --- | --- |
| Claude Code | yes | yes | `--allowedTools Bash(<entry>)`, and the app answers a matching request itself | exact |
| OpenCode | yes | yes | over ACP: the app answers a matching request itself; a headless fork gets `bash` patterns | exact; a fork leaves out an entry holding `?` |
| Antigravity | yes | yes | over ACP: the app answers a matching request itself | exact |
| Copilot | yes | yes | over ACP: the app answers a matching request itself | exact |
| Hermes | no | yes | `command_allowlist` in the thread's `config.yaml`, `--yolo` dropped, approvals `manual` | exact for the commands Hermes gates (its dangerous patterns); others run as under full access |
| Pi | no | yes | the driver's extension checks each `bash` call with a port of `command_matches` | exact |
| Cursor | no | no | `Shell(…)` rules ignore a `VAR=…` prefix and never match a redirection; ACP passed but loses extra folders, MCP servers and session resume | |
| Grok | no | no | headless `--allow` only auto-approves, so an unlisted command runs anyway; `grok agent stdio` (ACP) runs the shell without asking | |
| Codex | no | no | execpolicy rules load only from a config layer's `rules/`, with no per-run route | |
| Goose, Cline, `local` | no | no | no native list; ACP asks, but Goose's shell request is not `Bash` (and it is full access only) and Cline's needs a Cline sign-in, not its own provider; `local` not live-tested | |

The probe the yes rows passed: a supervised run with `echo hello *`, `ls`, `touch ok.txt` and
`git tag *` allowed is asked to try the commands in `tests/it/allowlist_probe.rs`, and the files on
disk show that only the listed ones ran, a `VAR=…` or `env VAR=…` prefix in front of `git tag`
included (`live_opencode`, `live_antigravity`; Pi's and Hermes' own tests in `live_pi` and
`live_hermes`). Through a real `otd`, an automation run on each is
`automation_grant::a_real_<opencode|antigravity|pi>_automation_run_runs_only_its_allowed_commands`:

```bash
cargo nextest run --workspace --run-ignored only --no-capture -E 'package(otd) & test(/^automation_grant::a_real_/)'
```

The PR1 checklist itself, on each agent that asks the app over ACP, is
`automation_grant::a_real_<opencode|antigravity|copilot>_grant_reaches_the_next_run` (passed
2026-12-18 on OpenCode 2.4.1, agy 1.6.1 and Copilot 1.0.129): the first run's `touch granted.txt`
gets a card offering "Allow on every run of Daily poster", picking it runs the command and adds
the entry, approval, the on/off switch, the anchor and the next fire are unchanged, and the next
run's same request is answered by the automation with no card. Hermes and Pi cannot ask the app
(`permission_prompts: false`), so they never show the card: their automation's list is edited in the
automation editor only.

Hermes has no such daemon test: it runs on full access only, which needs a new worktree per run.
Its live tests need a provider; with none in `~/.hermes`, point `HERMES_HOME` at a folder whose
`config.yaml` names a local model (`provider: custom`, `base_url: http://localhost:11434/v1`) and
that links `hermes-agent`, `installs`, `runtime` and `tools` from `~/.hermes`. The service test
`automations::allowed_command_forms_follow_each_agents_live_tested_allow_list` holds the table's
last column.

### Guard by agent

The unattended-run guard (plan 01a28f12) refuses a loop run's tool call that reads a known secret or does
destructive work outside the run's worktree, before it runs, on the drivers that can stop a call. The model
gets the refusal as the tool's error ("OpenThrottle refused this: <rule>: <why>. This run is unattended; do
the task another way, or say in your summary what you needed."), and the plan output gets one line. A refusal
blocks that call only, never the task. The rules are code (`Rule::ALL` in `crates/guard`), not a file a
repository can change:

| Rule | Refuses | Allows (the near miss) |
| --- | --- | --- |
| `secret.env-file` | reading a `.env` or `.env.<x>` file anywhere | `.env.example`, `.sample`, `.template`, `.dist`, `.default(s)`; `grep ".env"` |
| `secret.ssh` | a private file under `~/.ssh` | `*.pub`, `known_hosts*`, `~/.ssh/config` |
| `secret.credentials` | `~/.aws`, `~/.config/gcloud`, `~/.azure`, `~/.gnupg` (even listing them), `~/.kube/config`, `~/.docker/config.json`, `~/.netrc`, `~/.git-credentials`, `~/.config/gh/hosts.yml`, `~/.npmrc`, `~/.pypirc`, `~/.cargo/credentials[.toml]` | agents' own logins (`~/.codex/auth.json` and the like), `otd.db` |
| `secret.keychain` | `security find-*-password` with `-w` or `-g`, `security dump-keychain` or `export`, files under `~/Library/Keychains` | other `security` subcommands |
| `secret.openthrottle` | `~/.openthrottle/apex/tls/`, `phone-access.json`, `~/.openthrottle/signing/password` | the rest of the data folder |
| `destructive.rm-root` | a recursive `rm` of `/`, the home folder, a direct child of either, OT's data folder, the repository's primary checkout, or a folder holding the run's worktree (`rm -r dir/*` counts as `dir`) | any other recursive `rm`, outside the worktree too (`/Applications/<app>`); `rm -r <link>`, which deletes the link |
| `destructive.git-force-push` | `git push` with `--force*`, `-f`, `--mirror`, `--delete`, `-d`, or a `+` or `:` refspec | a plain push |
| `destructive.sudo` | `sudo`, `doas` | |
| `destructive.write-outside` | a file tool's write (edit, write, `apply_patch`) outside the worktree, its extra folders, temp folders and `OT_SCREENSHOT_DIR` | shell commands, which this rule never judges |

Every path is resolved (`~`, `$HOME`, `..`, symbolic links) before it is judged, and temp folders are never
secrets.

**It is a guardrail, not a sandbox.** It stops plain mistakes and plainly injected calls, and nothing more:

- A shell command is judged by its words. A word known only at run time (`$VAR` other than `$HOME`, `$(…)`,
  backticks) is never matched, quoted text that does not look like a path is an argument (`cat ".env"` is
  allowed), heredoc bodies are skipped, and shell redirections (`> ~/file`) are not judged as writes.
- A program that opens a file itself (`python -c 'open(…)'`, a build script, a test) is not seen at all, nor
  is what an MCP server's tool does.
- Only the primary checkout is protected from `rm -r`, not the repository's other worktrees.
- It runs only in loop runs, not in chats or automation runs, and a plan can switch it off with
  `"guard": "off"` in its run config, which the run's start line then says. A plan is agent-writable.
- Where a driver cannot stop a call, nothing stops it: the table below says which.

How each agent enforces the rules (plan 01a28f12, D3), as `ot_agents::driver_guard` declares them; every hook
form runs `ot hook pre-tool-use` (ADR-05):

| Agent | Mechanism |
| --- | --- |
| Claude Code | `PreToolUse` hook in `.claude/settings.local.json`; Bypass kept |
| OpenCode, Antigravity, Copilot | the turn runs supervised and asks the app over ACP; the loop runner answers every request itself, never a person (OpenCode asks for `edit` and `bash` only; its `external_directory` rule refuses a `read` outside the worktree) |
| Pi | its run extension asks `ot hook pre-tool-use` before `bash`, `read`, `grep`, `find`, `edit`, `write` |
| Hermes | its `sandbox-exec` profile makes `SECRET_PATHS` and `.env` files unreadable; `approvals.deny` globs for literal spellings of the command rules (not given to loop runs yet) |
| Codex | `PreToolUse` hook in `.codex/hooks.json`, with `--dangerously-bypass-hook-trust` |
| Cursor | `beforeShellExecution` and `beforeReadFile` hooks in `.cursor/hooks.json` (no hooks fire on Linux; no before-write hook) |
| Grok | `preToolUse` hook in `.grok/hooks/ot-guard.json` |
| Goose, Cline, `local` | none: no pre-tool hook, and full access only |

Coverage, driver by rule. E is exact (OT's matcher decides every call the rule is about), W widened (the
agent's own mechanism decides, broader or narrower; `DriverGuard::notice` says how), U unsupported (nothing
refuses it). A cell is the designed form. A form not yet seen refusing a call in a live run (Live-verified
no) is reported as U on every rule in the run's start line, so a run never claims coverage nobody has seen.
A run on a driver with every rule U still runs, with that start line. The table is generated:
`guard::tests::the_documented_coverage_table_is_the_code_s` fails when it differs from
`ot_agents::coverage_table`, and prints the lines to paste between the markers.

<!-- guard-coverage:start (generated: guard::coverage_table) -->
| Agent | `secret.env-file` | `secret.ssh` | `secret.credentials` | `secret.keychain` | `secret.openthrottle` | `destructive.rm-root` | `destructive.git-force-push` | `destructive.sudo` | `destructive.write-outside` | Live-verified |
|---|---|---|---|---|---|---|---|---|---|---|
| Claude Code (`claude`) | E | E | E | E | E | E | E | E | E | no |
| OpenCode (`opencode`) | W | E | E | E | E | E | E | E | E | no |
| Antigravity (`antigravity`) | W | E | E | E | E | E | E | E | E | no |
| GitHub Copilot (`copilot`) | W | E | E | E | E | E | E | E | E | no |
| Pi (`pi`) | E | E | E | E | E | E | E | E | E | yes |
| Hermes (`hermes`) | W | W | W | W | W | W | W | W | U | no |
| Codex (`codex`) | E | E | E | E | E | E | E | E | E | no |
| Cursor (`cursor`) | E, U off macOS | E, U off macOS | E, U off macOS | E, U off macOS | E, U off macOS | E, U off macOS | E, U off macOS | E, U off macOS | U | no |
| Grok (`grok`) | E | E | E | E | E | E | E | E | E | no |
| Goose (`goose`) | U | U | U | U | U | U | U | U | U | no |
| Cline (`cline`) | U | U | U | U | U | U | U | U | U | no |
| Local models (`local`) | U | U | U | U | U | U | U | U | U | no |
<!-- guard-coverage:end -->

How a loop run applies it (`crates/loop/src/guard.rs`, plan 01a28f12, D4). The guard is on unless the
plan's run config says `"guard": "off"`, and every run's start notice gives its driver's line, or says
the guard is off. An asking form runs the turn supervised with `permission_prompts`, and the runner
answers every request in-process from `ot_guard::judge`: it refuses what a rule matches with the
refusal's message, and allows anything else at once, outside the worktree too. No card is raised,
nothing is stored and nobody is waited on; a question is declined with "No one is watching this
run". A hook form gets its file written into the worktree. That is Claude's settings, or
`.codex/hooks.json`, `.cursor/hooks.json` or `.grok/hooks/ot-guard.json`, never over a repository's
own file, and kept out of commits like the settings (`MANAGED_FILES` in `crates/loop/src/hooks.rs`).
The hook and extension forms also get the driver's flags (`AgentDriver::apply_guard`: Codex's hook
trust flag, Pi's extension with `guardCommand`), and the run's `ot_guard::Context` in
`OT_GUARD_CONTEXT`, which `ot hook pre-tool-use` judges with: exit 2 and the message on stderr
refuse. A refusal is a plan-output line, `[guard] refused <tool> (<rule>): <call>`. The asking path
writes it as it answers; for a hook it is read from the tool error carrying the message. Hermes'
sandbox and deny form is not given to loop runs yet, so its line says it is not applied.

### Pushes that run Git hooks

Below full access, a push that would run local hooks asks first (plan 01a29438, P4). `ot_git::push_hooks`
lists them (`pre-push`, `reference-transaction`, and git 2.54's `hook.<name>.event`; hooks folder from
`git rev-parse --git-path hooks`). `chat.push`, `chat.openPullRequest` and `chat.shipAll` answer
`needsConfirmation` until the call carries `confirmHooks`; nothing is remembered. An agent's permission
request with a `git push` names the hooks on its card (`chat.permission.pushHooks`), and an existing
"always allow" rule keeps answering it. **This only reaches an agent that asks the app** (Claude Code,
OpenCode, Antigravity, Copilot, outside full access and Auto). Codex, Cursor, Grok and the other agents
whose CLI never asks cannot be stopped this way, nor can any agent's Auto review: their own sandbox or
review decides. Loop runs' pushes are unchanged.

## Consuming app-core

`app-core` is the whole app minus pixels. One `App` model holds navigation (plans list → plan detail →
live run; search; settings), the connection, the status-event cursor and the offline cache around five
screen models (`plans`, `detail`, `run_screen`, `search`, `settings`). Each is `update(event) -> effects`
plus `view() -> flat struct`; the `driver` performs the effects against a `Source` (a real `otd` socket, or
the in-memory demo daemon with data for every screen) and publishes an `AppView` at most once per 16 ms.

`app-core::source` is how a launcher picks the `Source` (demo, local daemon, or a paired daemon over
TCP+TLS from a 0600 credentials file); the Dioxus `ot-app` uses `source_from_env`.

A UI (Dioxus through `ot-ui`, SwiftUI through `ot-ffi`'s `AppHandle`):

1. starts it once (`driver::spawn(source, options, sink)`; Swift `AppHandle.daemon/demo(listener:…)`);
2. renders each `AppView` the sink receives: `screen` (a `ScreenView` of five screens), `title`, `tab`,
   `can_go_back`, `connection`, and `commander` (the ⌘K palette, drawn over `screen` while it is
   `Some`). It keeps no state of its own beyond the latest view;
3. sends `Intent`s (`OpenTab`, `OpenPlan`, `OpenRun`, `Back`, `Refresh`, `SetPlanFilter`, `StartRun`,
   `CancelRun`, `SetQuery`, `SubmitQuery`, `StartPairing`, `DismissPairing`, `RevokeDevice`, `SetPhoneAccess`,
   `SetPhoneAddresses`) carrying the string ids the views carry.

**Offline writes** (plan 01a29436, decision 13, extends ADR-16's scope for these four actions only). Offline, the
app is a read-only cache except for settle, reactivate, snooze and wake, which wait in the offline queue
(`offline_queue.rs`) and are sent on reconnect. Everything else stays disabled; adding an action to the queue
is a decision, not a detail.

- **The file** is `offline-queue.json` beside `app-cache.json`, with its own `VERSION`, so a cache version bump
  does not lose it. It holds one entry per thread (the newest action wins), apart for each daemon
  (`AppConfig::daemon_key`: the socket, or a paired daemon's certificate), so nothing reaches another one. Each
  entry has the action, the absolute wake time, when the user did it, and the thread's row as it was.
- **The model** is `chat_list/offline.rs`. A waiting thread is always drawn as the daemon last told it with the
  action on top, so no page or live change moves it back; its row carries `ChatRowView::sync_label` ("Will
  sync"). UIs enable the four from `ChatListView::can_rest` and `ChatBulkView::can_rest`, and everything else
  from `can_write` / `can_act`. Undo takes the entry back, or puts back the one it replaced.
- **On reconnect** `App` sends the queue (`Effect::SendOfflineQueue`) before it subscribes, and the list is read
  only after `QueueSent`. Entries go one at a time, in order, with `ifNotActiveSince`; each leaves the file
  when it is answered, so a lost connection resends only what was not confirmed. A thread that moved on, was
  deleted or archived, or whose wake time has passed is skipped, and one toast names them all.
- **Windows** share one `Outbox` per daemon through the `WindowGroup`: a change in one shows in the others, and
  one window sends at a time.

Agent drivers (plan 9be2c046): the composer's `drivers` / `can_pick_driver` (a new chat only; an existing
chat shows `driver_name` fixed, with `driver_disabled_reason`) send `SetChatDriver`; the plan detail's
`run_config` (driver, model, effort pickers, "Automatic" is the empty id) sends `SetPlanRunDriver`,
`SetPlanRunModel`, `SetPlanRunEffort`; settings' `agents` rows (version, login, billed account, `fix`) have
`RefreshAgents`. A driver whose CLI is missing or logged out has `can_select: false` and its one-line fix in
`disabled_reason` (`login: unknown` never disables one). A driver that is installed but cannot run now (the `local` driver's endpoint is unset or does not answer, `AgentStatus::unavailable`) is disabled the same way, with that reason.
Settings › Models › Local models (plan 22da6d99) is `SettingsView::local_models`, a `LocalModelsSettingsView` that sends `Intent::LocalModels` (`SetKind`, `EditUrl`/`SetBaseUrl`/`ResetUrl`, `SetKey`/`SaveKey`/`ClearKey`, `Save`, `Test`); the URL rules are `LocalEndpointConfig::resolved_base_url`'s, and the key is never in a view's `Debug`. `billed_account` on a turn and a run is drawn as is.

The plan chat dock (plan 43854e09) is `PlanDetailView::dock` / `TaskDetailView::dock`, a `DockView`: while
a plan or task screen is on top, the app's one conversation and composer are the plan's chat (`thread`,
with `thread.composer`), and the Chats tab gets its own conversation back when it opens. Draw the chip
from `subject_label` / `has_subject` (`ClearDockSubject` clears it until the subject changes), send
with `SendDockChat` (Return in its composer; it also expands a collapsed dock). `expanded` is remembered
per width class: the expand button sends `ToggleChatDock`; the collapse control, Escape and the narrow
sheet's `isPresented` binding send `SetChatDockExpanded { expanded }`, which saves only a change. The
chip's clear button sends `ClearDockSubject`; "open in Chats" sends `OpenDockChat` once `chat_id` is set.
The composer's own intents work as on the Chats tab. A dock's new chat with no target chosen works in
the plan's own checkout (`run_config` `workspace.checkoutId`, when registered). A plan chat's sidebar row carries `plan_id` / `plan_title`.

The ⌘K palette (plan e563d222) is `commander::CommanderScreen`, an overlay rather than a tab. Bind ⌘K (Ctrl+K off
Apple platforms) to `ToggleCommander`, also while a text field has focus; Escape sends `CloseCommander`.
The query box sends `SetCommanderQuery { query }` on every keystroke, the arrow keys
`MoveCommanderSelection { delta: -1 | 1 }` (it wraps), Return `ActivateCommanderSelection`, and a click
`ActivateCommanderRow { row_id }`. Render `CommanderView`: `groups` of `CommanderRowView`s in order, the
row whose `id` equals `selected` highlighted, `title_highlights` and `id_highlight` as char ranges of
`title` and `id_text`, `status` in `status_tone`, and a disabled row's `disabled_reason` (it stays
selectable; activating it does nothing). `id_lookup_pending` / `search_pending` are for a spinner,
`search_mode_note` is the keyword-only notice and `stale` means the daemon is unreachable (commands still
work, lookups are skipped). Activating an enabled row closes the palette and sends the app's own intents
(`OpenTab`, `OpenPlan`, `OpenTask`, `OpenRun`, `StartRun`, …); the catalogue is built in app-core from the
current screen's view, so a new command never needs a view change. Recents (plans and tasks opened from
anywhere, commands run from the palette) live in `commander-prefs.json` beside the offline cache.

The route toolbar (plan 5d8063eb) is `AppView::toolbar`, a `RouteToolbarView` the plan, run and task
screens supply: draw its `breadcrumb` (ancestors send their `Intent`), `secondary` actions, `menus`, a
`stepper` (N of M with previous and next), the `more` ⋯ menu and the `primary` action, a split button
when `primary.menu` is not empty. Every action carries its `disabled_reason`; a UI never decides one.
A toolbar may also carry a `status` pill (text and tone, drawn after the breadcrumb), and an action may carry
a diff `stat` (`+88 −41`) and a `count` badge. The thread screen's toolbar rides on `ChatView::toolbar` (the
app view's stays empty there): `thread_chrome::toolbar` builds it with Changes (`Intent::Changes` `SetOpen`,
the panel's open state is app-core's), Terminal, Open worktree (`Intent::OpenThreadWorktree`), Stop while a
turn runs, and a more menu with the session actions, Add repositories and Archive. The same module builds the
properties column (`DrawerView::properties`: Status … Started, branch with Copy branch, Work in OpenThrottle,
changed files that open the changes at the file with `ChangesInput::Reveal`, Keys) and decides whether the
strip of repositories and linked issues shows (`ChatView::strip_visible`).

Loops and chains (plan 01a25266) are `AppView::loops`, a `LoopsView` current whatever screen is on show. The
sidebar's `Tab::Loops` opens `ScreenView::Loops` (no payload: draw `AppView::loops`), a plan's Loop tab draws
`LoopsView::loop_of(plan_id)` over its attempts, and Settings › General draws the slot cap (`slots_total`, 1 to
`slots_max`, sent as `SetMaxConcurrent { slots }`, which writes `loops.maxConcurrent`). `plan_choices` (the plans
a delegate or a new chain may name) is filled only while the Loops list or a loop's detail is on top.
`SelectStack { stack_id }` pushes the detail route, `ScreenView::LoopDetail` (no payload either: draw
`LoopsView::panel`, the tree, settings and actions of that stack), `StepStack` swaps the stack it shows and
`CloseStack` leaves it; the app leaves it by itself when the stack is gone. `filters` (`LoopsFilterView`) is the list's
sidebar: stats over every stack, and the state, project or repository and text filters that narrow `groups`
(`SetFilterState`, `SetFilterScope`, `SetFilterText`, `ClearFilters`). It holds the slots header (`slots_label`, "2 of 3 slots", and `waiting_label`), the active and paused loops and
the chains at work as a lineage `tree` of `LoopNodeView`s in drawing order (each with its `depth`), a
`recent` list folded behind `recent_open`, every chain's editor in `chains` (`ChainPanelView`: numbered
`cards`, `segments`, `settings`, `start`/`pause`/`stop` with disabled reasons) and `confirm_stop` while a
stop is being confirmed (`also_stop_children_label` when a loop has children). It is one `loop.overview`
read, refreshed on any loop or chain change and, while anything works, on task and run changes. Every change
goes through `Intent::Loops { input }` (`StartLoop`, `ResumeLoop`, `RequestStopLoop`/`RequestStopChain`
then `ConfirmStop { stop_children }` or `CancelStop`, `DeleteLoop`, `SetAutoStartChildren`, `DelegatePlan`,
`DelegateChain`, `CreateChain`, `DeleteChain`, `ToggleRecent`, `SetMaxConcurrent`, and `Chain { chain_id, input }` for one
chain's `Add`, `AddBefore`, `Remove`, `MoveUp`, `MoveDown`, `Move { plan_id, before }`, settings, `Start`,
`Pause`, `Retry`, `ClearFinished`); a drag is only a shortcut for one of them. Plan rows carry `loop_label`
(what holds the plan) and `can_start_loop`.

The Needs-you panel (OT plan "threads UX round") is `ChatListView::needs_you`, a `NeedsYouView` that is `None`
while no loaded thread waits on a question or a permission request: draw it as a column beside the threads list (folded
from its header, and from the toolbar button labelled `badge_label`) on a wide window and as a sheet on a narrow one.
It shows one thread at a time, longest wait first, with `position` ("1 of 2") and previous and next
(`Intent::NeedsYouStep`; `N`, `next_key`, is `ChatShortcut` in SwiftUI and a page key in Dioxus, outside text fields). Its
`request` is `Loading`, a `Question` (one single-choice question with numbered options: `NeedsYouPick { request_id, index }`),
a `Permission` (`NeedsYouAllow` and `NeedsYouDeny`, keys `1` and `3`; on a turn an automation started, its `automation` button
"Allow on every run of <automation>" sends `NeedsYouAllowOnAutomation`, key `4`, from `chat.permission.automationOffer`, plan 01a2804e) or `OpenToAnswer` (several questions, several
choices or a delegated thread's ask: only Open thread). `reply` is the free text: a question's answer in the user's own
words, and for a permission request a deny whose text is the message the agent is told (`NeedsYouReply`). `before` is the
"Read 9 files, edited 3 files, ran 1 command" line. Open thread is `Intent::OpenChat { chat_id }`. Answers send the very
effects the thread's cards send; the request is read with `chat.turns` (a window of one), and the list stream's republish
of the chat drops or replaces it, so a UI keeps no state beyond folding the column, the sheet and the reply draft.

Toasts (plan f0d67eeb) are `AppView::toasts` (a `Vec<ToastView>`, newest first, at most three) and
`toast_overflow` ("+N more"). Draw each from its `tone`, `title`, `body`, `actions` (`ToastActionView { id,
label }`), a close button when `dismissible`, and a progress bar from `remaining_ms` / `total_ms` (`None`
while it stays until dismissed). Send `ToastAction { toast_id, action_id }` for a button (app-core dismisses
the toast when the button asks to), `DismissToast { toast_id }` for the close button, and
`SetToastHovered { toast_id, hovered }` as the pointer enters or leaves (a hovered toast's timer is paused).
`CopyText { text, label }` copies and shows a keyed two-second "Copied <label>" toast, so repeated copies keep
one. Every error toast carries its full text in `copy_text` and a Copy button; a UI never builds that itself.
A screen model raises a toast by returning `Effect::Toast(Toast::success("Saved").with_key("saved"))` beside
its other effects (`Toast::error_from("Could not save", &failure)` for a failed call, `with_link` to open a
plan, task, run, chat, automation or settings page, `with_intent` for a Retry), and never touches the queue:
`App` takes the effect out, so the driver never sees it. `App::push_toast` does the same from outside a
screen. The queue runs on `AppConfig::clock` (time since the app was built), so a test moves the clock by hand.
The shells perform the effects the driver cannot: `Effect::ToastTimer` is the driver's own (it sleeps and sends
`Event::ToastExpired`), while `Effect::CopyText` and `Effect::OpenUrl` go to `Options::platform`, a
`Platform` the shell supplies (Swift `AppHandle(... platform:)`, Dioxus `ChannelPlatform`); with none the
driver logs and drops them. A link is only opened when `markdown::is_safe_link` accepts it; a refused
one shows a "Link not opened" warning toast.
App-level toasts for daemon events (`app/watch.rs`, same no-flood rule as `notifications.rs`: only changes seen
after a baseline): "Pull request opened" when a known chat's first pull request (`Chat::first_pull_request_url`; a chat keeps one per repository since OT plan a2a61f62) changes on the chat-list stream (skipped
for the chat on screen); a plan run that was seen open and settles (sticky error with Copy of the reason on a
failure; app-core polls the runs it knows are open with `Effect::PollOutput` under `u64::MAX`, since no stream
event says a run settled, and learns of one from a loaded detail or run screen, a started run, or a task going
`InProgress`); "Pull request merged" (OT plan 700f39eb) for a chat's or a plan run's pull request, whose signal
is otd's `pr_watch` job asking the forge every two minutes: a chat's rides the chat-list stream
(`ChatPullRequest::merged_at`) and toasts when a known chat's pull request seen unmerged comes back merged, even
on screen (then without "Open chat"); a run's is `Change::PlanRunsChanged`, on which app-core reads that plan's
runs once if it has seen one with an unmerged pull request, and toasts with "Open run" when it comes back
merged; and an automation run that settles by the notification rules, raised beside `Effect::Notify`.
app-core raises the automation toast whatever the app's focus; Swift's `ScheduleNotifier.willPresent` returns no
banner while the app is active so the user gets the toast, not both. A shell does nothing for any of them.
A failed user action that left its screen as it was (a toggle or save refused, a run that would not start,
a delete refused) is an error toast with Copy, and a Retry when the action can be resent as it was. A Retry names the screen it belongs to (`RetryTarget`, required by `Toast::action_failed_retry`) and is refused, toast kept, while another screen is on top. A view's
`banner` is for what the screen itself is in: a load failure, a missing item, or a run's own failed status.
Field validation stays beside its field.

Buttons follow the view's `can_*` flag and show the sibling `*_disabled_reason`; every view has `stale`
(cached, or the daemon is unreachable). Do not re-derive any of it in a view.

Markdown arrives parsed. A plan's and each task's `description_doc` (`ot_app_core::markdown::Document`,
the `ot-markdown` tree; `Document` over UniFFI) sits beside the raw `description`, which stays for
copying and editing. Render the tree with the platform's own views, open a link only when
`markdown::is_safe_link` (Swift: `markdownIsSafeLink`) says so, and never parse in a view. New screen logic goes in
`app-core` with a headless test (the fake is `memory::MemoryDaemon`, reachable and unreachable on demand);
a new view field is added to the matching `#[uniffi::remote]` record in `crates/ffi` in the same change,
then `cargo xtask codegen`.
