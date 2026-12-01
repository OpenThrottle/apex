Initialise **`OpenThrottle/apex`** (private and empty as of 2026-11-30; it has no default branch yet, so the first commit creates `main`) with the layout in the plan description, still empty of features.

- **Licence:** Apache-2.0 `LICENSE.md` plus `LICENSE-EULA.md`, copied from v1 (ADR-07).
- **Decision records:** commit task 1's 21 ADRs as `docs/decisions/NNNN-<slug>.md`, one file per ADR.
- **Workspace files:** the Cargo workspace (`[workspace.dependencies]`, `[workspace.lints]` with clippy `deny`), `rust-toolchain.toml`, `.cargo/config.toml` (mold, sccache, xtask alias), `deny.toml`, `rustfmt.toml`, `clippy.toml`.
- **Crates:** an empty crate for every folder in the layout, so the dependency graph exists from the start. `applications/cli` gets a stub `ot hook <event>` subcommand (ADR-05), and an `ot doctor` stub (ADR-21).
- **`xtask` commands:**
  - `check-boundaries`: the dependency rules, from `cargo metadata`, plus a ban on any UI framework (`dioxus`) in `app-core`
  - `affected`: changed files → crates
  - `codegen`: UniFFI Swift bindings, committed and gated for drift
- **CI (ADR-11; private repo, so mind macOS cost):**
  - Linux, on every PR: fmt, clippy, nextest, cargo-deny, check-boundaries, all scoped by `affected`, with a Rust cache.
  - macOS, only on PRs touching `crates/{app-core,client,ffi,ui}` or `native/`, plus nightly on `main`: the UniFFI Swift smoke build.
- **Agent assets:** carry over a root `AGENTS.md` plus `applications/` and `crates/` tier files, `CLAUDE.md`, the relevant `skills/`, the agent-config parity file, the attribution guard, commitlint (conventional commits), and the Plan-Id / Task-Id footer convention.
- **Linking:** register the apex checkout in v1 OT and set this plan's `runConfigJson.workspace.repositoryId`. Read it back with `get_plan` and merge, because the field replaces the whole value.

Done when CI is green on an empty workspace and a deliberate boundary violation fails `check-boundaries`.
