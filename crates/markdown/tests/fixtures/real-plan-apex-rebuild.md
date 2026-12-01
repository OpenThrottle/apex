## Goal

Rebuild OpenThrottle from scratch in a **new Rust monorepo, `OpenThrottle/apex`** (private), using today's repo as a strong reference rather than porting it. The priorities, in order:

1. **Native applications** (no Electron, no Node on the user's machine)
2. **Speed** (runtime and the dev/agent compile loop)
3. **Strong typing throughout** (UI → API → service → SQL)

Today's stack, for scale: about 170k lines of NestJS server code, 190k lines of React UI, 661 GraphQL operations over 540 types, 30 BullMQ queues, Redis in 19 files, and 216 Postgres migrations.

## Decisions

All 21 foundational decisions were locked in task 1 (grilled 2026-11-29) and committed as ADRs in apex `docs/decisions/`. The spike review (task 7, 2026-11-30) confirmed them, with the changes marked below. In short:

**Process model.**
- `otd` is a Rust daemon that owns one SQLite file, the job runner and the agent runs.
- It runs as a macOS `SMAppService` login item, so it outlives the app window.
- Every UI is a thin client.
- Local-only and single-user, with no sync engine. The schema is one file per user, so hosting later is one file per tenant.
- Data lives in `~/.openthrottle/apex/`, sharing v1's model cache.

**Storage.**
- SQLite in WAL mode, through `sqlx` compile-checked queries. Offline query data is committed in `.sqlx/` (`cargo xtask sqlx-prepare`).
- FTS5 and sqlite-vec for search. Local nomic-embed-text-v1.5 runs in-process through **tract** (pure Rust, no ONNX Runtime). *Spike review:* its vectors match v1's stored ones (median cosine 0.992), so v1's embeddings are imported, not recomputed.
- A `jobs` table with leases replaces BullMQ, and an in-process broadcast channel replaces Redis. *Spike review:* events also get a durable table with a cursor, so a reconnecting client misses nothing.
- IDs are TEXT UUIDs: v1's are kept on import, new rows get UUIDv7.

**Types are the contract; no GraphQL.**
- The `api` crate defines a typed JSON-RPC 2.0 API (`jsonrpsee`). Locally it is served over a Unix socket and for the phone over TCP+TLS, as WebSocket on both so subscriptions work everywhere.
- Rust clients share the crate; Swift uses it through UniFFI.

**Security.**
- The phone pairs by QR code and gets a per-device token.
- The daemon's certificate is self-signed and pinned.
- Remote access works only through Tailscale or another private network.

**Runtime.**
- Everything is Rust: the MCP server (`rmcp`), the agent drivers and the OT Loop.
- Agent CLIs run from a typed argv, never a shell string; drivers turn their output into CLI-neutral events.
- Hooks are subcommands of `ot`.
- Only Claude Code is required at cutover.
- `tracing` writes local logs, nothing is sent as telemetry, and `ot doctor` reports health.

**UI: macOS and iOS polished in the first release.**
- *Spike review:* **both Dioxus and SwiftUI are kept for now.** Every core screen is built in both on one `app-core`, and a decision task picks one afterwards, recorded as a new ADR superseding ADR-08. The UI spike leaned SwiftUI: it started in 283 ms against 482 ms, used 96 MB against 217 MB, and pulled in 183 crates against 422.
- Linux and Windows desktop: compile in CI only if Dioxus is picked (ADR-02 is revisited at the decision). Android comes later.
- Either way, the four keep-the-door-open rules hold, and the UI spike proved all four:
  1. `app-core` has no UI-framework dependency, enforced by the build
  2. screens are typed event → state + effects models, tested headless
  3. the UniFFI Swift build runs from day one
  4. design tokens are data (`crates/design-tokens/tokens.toml`, generated into CSS and Swift)
- The iOS app keeps a read-only cache marked stale while the daemon is offline.

**Repo layout.**
- Top level: `applications/` (daemon, app, mcp, cli), `crates/` (domain, api, store, jobs, search, agents, loop, service, client, app-core, ui, design-tokens, ffi), `databases/openthrottle/migrations`, `native/`, `tests/`, `fixtures/replays/`, `xtask/`, `skills/`, `.agents/`, `docs/`.
- Dependency direction: `domain ← api ← {store, jobs, search, agents} ← loop ← service ← daemon`; `api ← client ← app-core ← ui ← app`; `ffi ← {app-core, client}`.
- `xtask check-boundaries` enforces it.

**Tooling and CI.**
- A Cargo workspace with workspace dependencies and lints (clippy deny), plus a pinned toolchain, cargo-deny, nextest, mold, sccache and xtask. No Nx or pnpm.
- Because apex is private (macOS minutes cost about 10×): Linux CI runs on every PR. Apple-target checks run only on paths touching `app-core`, `client`, `ffi`, `ui` or `native/`, plus nightly. Pushes are batched once per plan.
- CI is paused until the workspace works locally; `cargo xtask ci` is the only gate meanwhile.

**Distribution.** macOS as a notarized Developer ID DMG; iOS through TestFlight; no App Store yet.

## Carry over from v1 as reference

The domain model, `schema.gql` as the feature inventory, the migrations as the data-model spec, tests as behaviour specs, agent replay fixtures, skills, tiered AGENTS.md files, the attribution guard, and Plan-Id / Task-Id footers.

## Scope of v1 of the rebuild

**In:** plans, tasks, runs, work sessions, the ledger, notes, search, repositories and worktrees, skills injection, the OT Loop, MCP, the macOS and iOS apps, and a re-runnable v1 importer.

**Out:** CMS, social, showroom, website, evals, admin, chat, IDE, scheduled jobs, projects, notifications, rollout flags, billing and multi-user permissions. Chat and scheduled jobs come first after cutover.

## Risks

- **Second-system effect:** hold the scope above.
- **Rust compile times:** small crates, mold, sccache, `cargo check` as the fast gate. *Measured:* a cold check takes 18 s; editing one crate and re-checking the whole workspace takes 0.5–1.1 s. tract's cold release build takes about 3.5 min.
- **Bootstrapping:** the first milestone is v2 running its own plans.
- **UI framework:** decided after the core screens exist in both frameworks.
- **macOS CI cost on a private repo:** path filters plus nightly.
- **Embedder footprint:** about 357 MB resident and a 26 MB binary; load it lazily.

## Status of the tasks

- Tasks 1–6 are COMPLETED: the decisions, the apex skeleton, the CI pause, and the four spikes. Every spike found GO; their findings are in each task's summary.
- Task 7, the spike review on 2026-11-30, made four decisions:
  - **Go** on Rust, SQLite, jsonrpsee and local embeddings.
  - **Keep both UI frameworks** for now.
  - **Keep the build phase in this plan.**
  - **Ran the search comparison against v1's corpus:** vector top-5 agreement 4.95 of 5, hybrid 3.75 of 5.
- The build phase, by wave:
  - **Wave 2:** daemon robustness; durable events and three-state patches; the core domain; notes, repositories and checkouts; the agent fixture recorder.
  - **Wave 3:** the work ledger; the OT Loop runner; search in the daemon; the app screens in both frameworks.
  - **Wave 4:** the importer; `ot-mcp`; the UI-framework decision; daemon lifecycle and distribution; phone pairing.
  - **Wave 5:** the dogfood cutover.
