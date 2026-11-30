# crates/AGENTS.md

Libraries. Keep each crate small and single-purpose: compile times are the agent loop.

**Backend** (`domain ← api ← {store, jobs, search, agents} ← loop ← service`):

- `domain`: plain types and rules. No I/O, no async runtime, no database.
- `api`: the JSON-RPC method traits (`jsonrpsee`) and wire types. The contract every client shares.
- `store`: SQLite through compile-checked `sqlx::query!`; migrations in `databases/openthrottle/migrations/`.
- `jobs`: the leased `jobs` table that replaces BullMQ; jobs must survive a crash mid-run.
- `search`: FTS5 + sqlite-vec hybrid search with local embeddings.
- `agents`: typed agent CLI drivers; Claude Code first (ADR-20), specified by `fixtures/replays/`.
- `loop`: the OT Loop, orchestrating plan runs over `jobs` and `agents`.
- `service`: implements the `api` traits for `otd`.

**Clients** (`api ← client ← app-core ← ui`):

- `client`: the typed client for the daemon's API.
- `app-core`: screen models as typed event → state + effects, tested headless. **No UI framework**,
  even transitively (ADR-08); `check-boundaries` fails if one appears.
- `ui`: views over `app-core`, in whichever framework the UI spike picks.
- `design-tokens`: tokens as data (TOML), generated into CSS and Swift.
- `ffi`: UniFFI bindings over `app-core` and `client` for Swift. After changing it, run
  `cargo xtask codegen` and commit `native/generated/`; CI fails on drift.

A new crate needs a row in `LAYERS` (`xtask/src/boundaries.rs`), a `[workspace.dependencies]` entry,
`[lints] workspace = true`, and the `ot-` package prefix.
