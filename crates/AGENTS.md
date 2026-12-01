# crates/AGENTS.md

Libraries. Keep each crate small and single-purpose: compile times are the agent loop.

**Backend** (`domain ← api ← {store, jobs, search, agents} ← {loop, chat} ← service`):

- `domain`: plain types and rules. No I/O, no async runtime, no database.
- `api`: the JSON-RPC method traits (`jsonrpsee`) and wire types. The contract every client shares.
- `store`: SQLite through compile-checked `sqlx::query!`; migrations in `databases/openthrottle/migrations/`.
  Builds read the schema from the committed `.sqlx/`; after changing a query or a migration, run
  `cargo xtask sqlx-prepare`. It also owns the in-process event channel (task status changes).
- `jobs`: the leased `jobs` table that replaces BullMQ; jobs must survive a crash mid-run.
- `search`: FTS5 + sqlite-vec hybrid search with local embeddings.
- `import`: the re-runnable v1 Postgres to SQLite importer behind `ot import v1` (ADR-18): upserts by v1
  id, v1 wins for imported rows, v2-created rows are never touched; copies v1's embeddings into the
  search index. Retired at cutover.
- `agents`: typed agent CLI drivers; Claude Code first (ADR-20), specified by `fixtures/replays/`.
- `loop`: the OT Loop, orchestrating plan runs over `jobs` and `agents`.
- `chat`: chat turns (ADR-24): the `chat_turn` job over `store`, `jobs` and `agents`, a sibling of `loop`
  that never depends on it. Streams deltas live, stores complete events as `ChatAgentEvent`s.
- `service`: implements the `api` traits for `otd`.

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
- `ui`: views over `app-core`, in whichever framework the UI spike picks.
- `design-tokens`: tokens as data (TOML), generated into CSS and Swift.
- `ffi`: UniFFI bindings over `app-core` and `client` for Swift. After changing it, run
  `cargo xtask codegen` and commit `native/generated/`; CI fails on drift.

**Shared leaf** (no internal dependencies; a crate that needs it adds it to its `LAYERS` row):

- `markdown`: Markdown parsed into an owned, framework-free tree (`parse`, `to_plain_text`,
  `is_safe_link`) that both UIs render natively (ADR-23). pulldown-cmark stays private to it.

A new crate needs a row in `LAYERS` (`xtask/src/boundaries.rs`), a `[workspace.dependencies]` entry,
`[lints] workspace = true`, and the `ot-` package prefix.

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

Buttons follow the view's `can_*` flag and show the sibling `*_disabled_reason`; every view has `stale`
(cached, or the daemon is unreachable). Do not re-derive any of it in a view.

Markdown arrives parsed. A plan's and each task's `description_doc` (`ot_app_core::markdown::Document`,
the `ot-markdown` tree; `Document` over UniFFI) sits beside the raw `description`, which stays for
copying and editing. Render the tree with the platform's own views, open a link only when
`markdown::is_safe_link` (Swift: `markdownIsSafeLink`) says so, and never parse in a view. New screen logic goes in
`app-core` with a headless test (the fake is `memory::MemoryDaemon`, reachable and unreachable on demand);
a new view field is added to the matching `#[uniffi::remote]` record in `crates/ffi` in the same change,
then `cargo xtask codegen`.
