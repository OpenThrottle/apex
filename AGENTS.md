# AGENTS.md

Guidance for every agent (Claude Code, Codex, Cursor, …) working in **apex**, the Rust-native rebuild of
OpenThrottle. Tier files add detail for their folder: [applications/AGENTS.md](applications/AGENTS.md),
[crates/AGENTS.md](crates/AGENTS.md).

## What apex is

`otd`, a Rust daemon, owns one SQLite file, the job runner and agent runs. Every UI (the macOS and iOS
apps, `ot`, `ot-mcp`) is a thin client of it over a typed JSON-RPC API. Local-only, single user, no
Node on the user's machine. The foundational decisions behind this are ADRs 01–25 in
[docs/decisions/](docs/decisions/README.md). That set is closed: read the relevant ADR before changing
anything it covers, but never add or edit a file there (see below).

**Build UI in Dioxus only.** Every screen and UI change goes in `crates/ui` and `applications/app`,
for macOS, iOS, Linux and Windows. The SwiftUI app in `native/apple` is frozen: leave it as it is, do
not port changes to it, and do not delete it (plan `9be2c046`, decided 2026-12-07, overriding ADR-22).
`app-core` stays free of any UI framework and the UniFFI build stays in the gate, so SwiftUI can return.

## Plans and decisions live in OpenThrottle

Plans, tasks and the decisions behind them live in OpenThrottle (OT), never in Markdown files here. Use
the `ot-plans` skill to read or update them and `ot-loop-apex` to execute one. For apex, use apex's own MCP
server (`openthrottle-apex`, the `ot-mcp` binary), not v1's `openthrottle-mcp`: v1 data is imported
and apex is being dogfooded. A gap or bug in it is worth reporting, not working around through v1. The rebuild itself is plan
`9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`.

A decision grilled for a plan goes in that plan's description, under `## Decisions`. When it changes
or overrides an ADR, it names the ADR by number (for example "extends ADR-06's scope"). A decision
recorded in a plan wins over the ADR it names.

A plan's context (specs, designs, threads, kept `show_visual` visuals; owned by a project or one
plan) is described in [docs/context.md](docs/context.md).

## Links behind a login

A link that needs a sign-in (a claude.ai artifact, a dashboard, a ticket) comes back from a plain
web fetch as an empty shell. Do not guess at the page or rebuild it from other sources: if you have
the `browser` server's tools (`mcp__browser__*`), open the link and read it with `read_text`, or
screenshot one element. A blocked host means the site is missing from the allowed sites.

- **In a thread** without those tools, ask the user to turn the browser on for this thread (the
  Browser switch in the composer) and to sign in to the site once, then wait.
- **In a loop run** you have them when the repository's `.openthrottle/browser.json` is approved, for
  the sites it lists. There is nobody to wait for: without the tools, or when the site is refused or
  asks for a sign-in, say in the task summary that the link could not be read. Do not guess.

How it works: [docs/browser.md](docs/browser.md).

## Secrets and triage

How a key reaches OpenThrottle or an agent, and what stays visible to the agent: [docs/secrets.md](docs/secrets.md). Need one
in a thread? Call `request_secret`; never ask for it in the chat, and never print it. An agent that investigates
OpenThrottle itself: [docs/triage.md](docs/triage.md).

## Diagnostics, privacy, power and feedback

The trace files and the attributes a span may carry, `ot trace summary`, the OTLP export, every host `otd`
contacts by itself, power profiles, keep awake and agent feedback: [docs/diagnostics.md](docs/diagnostics.md).
Read it before adding a span attribute, a background loop or a new outbound connection, and update it.

## Usage, cost and limits

What is read of an agent's usage and when, model prices, subscription limits, HTTP quota sources, and
`ot usage limits|tokens|cost`: [docs/usage.md](docs/usage.md).

## Layout

| Folder | Holds |
| --- | --- |
| `applications/` | Binaries: `daemon` (`otd`), `app` (`ot-app`), `mcp` (`ot-mcp`), `cli` (`ot`); `relay` (`ot-relay`, the Cloudflare Worker: its own wasm32 workspace, outside the native gate) |
| `crates/` | Libraries: `domain`, `markdown`, `commander`, `charts`, `toast`, `file-drop`, `preview`, `automation`, `guard`, `triage`, `api`, `trace`, `store`, `jobs`, `search`, `file-index`, `git`, `import`, `session-import`, `agents`, `textgen`, `loop`, `issues`, `chat`, `usage`, `oauth`, `power`, `terminal`, `ssh`, `relay-wire`, `webhook-wire`, `webhook`, `browser`, `cookie-import`, `devices`, `update`, `service`, `client`, `app-core`, `snap-shot`, `ui`, `design-tokens`, `themes`, `ffi`, `ffi-bindgen` |
| `databases/openthrottle/migrations/` | `sqlx` migrations |
| `.openthrottle/` | What OpenThrottle reads from this repository: `ot-loop.json` (a loop's commands) and `browser.json` (the sites a loop run's browser may open); each counts only once the user approves it. Also `worktree.json` (a worktree's commands) and `project.json` (shared actions, each approved before it runs, and defaults). All four: [docs/project-config.md](docs/project-config.md) |
| `schemas/` | The JSON schemas of those four files, written by hand; a test in `ot-git` fails when a key is in a parser and not its schema, or the reverse. Also `theme.schema.json`, the theme file ([docs/themes.md](docs/themes.md)), kept in step by a test in `ot-themes` |
| `native/` | Swift: the generated UniFFI bindings (`native/generated/`) and native app projects |
| `tests/` | Cross-crate integration tests |
| `fixtures/replays/` | Recorded agent streams, the agent drivers' spec |
| `evals/` | Scores a change to agent guidance (this file, skills, the loop prompt, MCP tools) with the real Claude Code: [evals/README.md](evals/README.md), driven by the `ot-agent-evals` skill. Not part of the gate |
| `xtask/` | Repo automation (`cargo xtask …`) |
| `vendor/` | Two patched third-party crates, for iOS 27 only and to be dropped: [vendor/README.md](vendor/README.md) |
| `skills/` | Agent skills authored or carried here; `ot-skill-sync` links them into `.agents/skills/`, `.claude/skills/` and `.cline/skills/` |
| `docs/` | The closed set of ADRs (01–25) and other docs |

Package names carry an `ot-` prefix (`crates/store` is `ot-store`); the binaries are `otd`, `ot`,
`ot-mcp` and `ot-app`.

**Dependency direction** (an arrow points at what a crate may use):

```
domain ← api ← {store, jobs, search, agents} ← {loop, chat, usage} ← service ← daemon
              api ← client ← app-core ← ui ← app
                     ffi ← {app-core, client}          mcp, cli ← client
      {store, search, git} ← import ← cli (the v1 importer, retired at cutover: ADR-18)
domain ← git ← {loop, chat, import}      (running git and creating worktrees, plan 9be2c046)
          automation ← git          (a verify command is checked as an allowed command, plan 01a26879)
markdown ← {app-core, search}      (a leaf with no internal dependencies, ADR-23)
{domain, git} ← triage ← {service, cli}  (a masked report, a playbook and the source for an agent that triages apex itself, plan 01a2c5bb)
client ← service                   (linking another machine: its pairing and route connector, plan 01a2a1cb)
oauth ← service                    (the OAuth client otd signs in to MCP servers with, plan c95247a4)
session-import ← service          (past agent sessions as chats: a reader per agent, one writer; needs store and git to place a session at its checkout, plan 01a29eb2)
loop ← issues ← service            (issue trackers: the forges' issues, Linear and Jira Cloud, plan 01a2344c)
api ← file-index ← service       (a folder's paths for `@` mentions: gitignore-aware walk, fuzzy search)
api ← host ← service              (memory, CPU, load and disks of the daemon's machine, on sysinfo: `host.stats`, plan 01a2a1c2)
trace ← {git, agents, jobs, search, textgen, loop, chat, service, daemon, cli}  (a leaf: `trace.<date>.jsonl` beside the logs, the layer that writes finished spans, never content, the reader, and how a span ended, plan 01a2d21b)
api ← update ← service            (the updater: a track's release feed, a verified download; no install logic, plan 01a2a1c2)
power ← service                    (wake the Mac for a scheduled run, keep it awake mid-run, or awake and unlocked while otd runs, a setting; awake, idle sleep only, while a chat turn runs; whether it is on battery, in Low Power Mode or locked, which pauses background work (`power.profile`); macOS IOKit and `caffeinate`, plans 9be2c046, 01a2cdeb, 01a2d21b)
app-core ← snap-shot ← app         (SnapShots: capture the front window with ScreenCaptureKit; macOS only, docs/snapshots.md, plan 01a2bf4e)
permissions ← {service, loop, cli, daemon} (Screen Recording status in otd, read by running otd again; its fix text shared by the loop and `ot doctor`, plans 01a272da, 01a26879, 01a2b345)
permissions ← {snap-shot, app}     (the app's own Screen Recording and Accessibility, read by running the app again, plan 01a2bf4e)
browser ← service                  (the dedicated browser profile: find a Chromium-family browser, own its one process, plan 01a25310)
cookie-import ← service            (a one-time copy of sign-ins from the user's own browsers, plan 01a27bad)
devices ← service                  (iOS Simulators, Android emulators and phones over simctl, emulator and adb, here and over SSH, plan 01a2a1bd)
terminal ← service                 (a PTY shell with bounded scrollback for project actions, plan 69db36ec)
webhook-wire ← service          (otd's relay client: register, long-poll, ack, re-register; `webhookRelay.*` RPC, plan 01a2a1b8)
domain ← webhook ← service       (a delivery's signature check and its safe prompt, pure functions, plan 01a2a1b8)
relay-wire ← webhook-wire       (the webhook relay's wire types, signed requests, sealed box and mailbox logic; the Worker in `applications/relay` is outside the native gate, docs/relay.md, plan 01a2a1b8)
ssh ← {client, devices, service}   (SSH hosts: the system ssh, a ControlMaster, a managed otd and a forward; the `ssh` route kind, plan 01a2a1cb)
design-tokens ← app-core           (token CSS for the sandboxed HTML surface, plan 01a2344c)
design-tokens ← themes ← {app-core, service, cli}  (the theme file format: parse, write and derive a theme, pure functions, plan 01a2c5ba)
git ← textgen                      (background titles, branch names, commit and PR text, plan 01a23a7f)
file-drop ← {app-core, ui, chat}    (a dropped file judged by its bytes; `decode` for ui and for chat, which scales a large attachment, plans 01a26736, 01a29437)
markdown ← preview ← app-core      (an attachment's preview from its bytes: CSV, ZIP listing, PDF pages, plan 01a29437)
toast ← app-core                   (the toast queue both UIs draw, a leaf: plan f0d67eeb)
charts ← app-core                  (chart geometry both UIs draw, a leaf too: plan ed3dae8b)
domain ← commander ← app-core      (the ⌘K palette's scoring and ranking, plan e563d222)
app-core ← mcp                     (check_visual renders in the apps' sandbox document, plan 01a2344c)
domain ← automation ← store        (next fire and validation of automations, plan 9be2c046)
          automation ← chat         (the `automation/` worktree branch prefix, and the older `schedule/`, plan 9be2c046)
          automation ← agents       (a driver's native form of an allowed command is checked too, plan 01a2804e)
guard ← {agents, loop, cli}        (the unattended-run guard's rules; each driver's form, the loop's answers, `ot hook pre-tool-use`, plan 01a28f12)
```

A crate may use anything below it, transitively. `app-core` must never reach a UI framework (ADR-08, kept by ADR-22).
`cargo xtask check-boundaries` enforces both; the table is `LAYERS` in `xtask/src/boundaries.rs`, and a
new crate fails the check until it is added there.

## Commands

> **CI is paused** (2026-11-30): `.github/workflows/ci.yml` runs only when started by hand, so nothing
> checks a PR for you. Until it resumes, the local gate is the only gate: run
> `cargo xtask ci --base origin/main`, and see it pass, before every push. The whole gate runs on
> `main` every night (see "The nightly full gate" below).

```bash
cargo xtask ci --base origin/main        # a branch's gate: only what its changes call for
cargo xtask ci                           # the whole local gate; stops at the first failure
cargo xtask nightly                      # `ci`, then the agent drivers' live tests: real turns on your own logins
cargo check --workspace                  # the fast gate
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace            # cargo install cargo-nextest
cargo xtask check loop                   # while you work: clippy, then one crate's tests, in a few lines of output
cargo deny check                         # cargo install cargo-deny
cargo xtask check-boundaries
cargo xtask check-spacing                # every padding, gap and line height is a token (ADR-26)
cargo xtask check-tests                  # no crate has more than one top-level tests/*.rs
cargo xtask licenses [--check]           # the licence of everything shipped, into crates/app-core/assets/licenses.json.gz; rerun after a dependency change
cargo xtask affected --base origin/main  # changed files → crates to check
cargo xtask validate-task --base <sha>   # one change's check: fmt, clippy + nextest on affected crates, matching drift checks
cargo xtask app-icon [--check]           # compile AppIcon.icon into the committed AppIcon.compiled/ (macOS 26+ Mac); rerun after editing the .icon
cargo xtask device-server                # compile the Android device server (ot-devices) into its committed .dex; needs a JDK and an Android SDK
cargo xtask codegen [--check]            # UniFFI Swift bindings into native/generated/
cargo xtask sqlx-prepare [--check]       # offline sqlx query data into .sqlx/ (no DATABASE_URL needed)
cargo xtask swift-smoke                  # macOS: compile and run native/smoke/main.swift against the bindings, nothing from native/apple
cargo xtask agent-config [--check]       # regenerate agent tool configs from .agents/agent-config.json
cargo xtask sweep [--dry-run] [--min-age M] [--all-worktrees]  # delete dead build units from target.noindex/
cargo xtask install-hooks                # once per clone: commit-msg lint, attribution guard, post-merge/post-checkout skill sync
cargo xtask local-signing                # once per Mac: sign local app builds so macOS keeps privacy grants
cargo xtask dev-app                      # macOS: the dev ot-app as target.noindex/dev-app/OpenThrottle Dev.app, own bundle id, for computer use
cargo xtask verify-app --check-access    # macOS: is Screen Recording allowed for this process? (exit 0 off macOS)
bash skills/ot-skill-sync/scripts/sync.sh  # once per clone: link skills for agents
```

**To check your work as you go, run `cargo xtask check <crate>…`** and nothing else: clippy, then those
crates' tests. A crate is its package, folder or path (`ot-store`, `store`, `crates/store`); with none it
takes the crates you have uncommitted changes in, and `--test <name>` narrows the tests. It prints a line
per step, or the end of a failure, so do not pipe it. Give it a 10-minute timeout.

Never pass `-p <crate>` to `cargo check`, `clippy`, `build`, `test` or `nextest`: it resolves dependency
features for that crate alone, so it compiles again what is already built (14 crates and 10 s against
none and 1 s, measured 2026-12-09) and keeps another copy in `target.noindex/`. When you need a cargo
command `check` does not cover, keep `--workspace` and select with `-E 'package(<package>)'`. Package
names are not always the folder's: `applications/cli` is `ot`, `applications/daemon` is `otd`.

The same goes for a plain `cargo build --workspace`: it leaves out the dev-dependencies' features, so
nearly every workspace crate compiles a second time. Add `--example shared_units` to a dev build of a binary
(`cargo build --workspace --bin otd --example shared_units`) and it reuses the units the tests were built from. codegen,
swift-smoke, `verify-app` and `dev-app` do (`SHARED_UNITS` in `xtask/src/workspace.rs`). Never for a release build.

`cargo xtask ci` runs, cheapest first so a red gate is red early: fmt; the checks that only read files
(check-boundaries, agent-config `--check`, tokens `--check`, app-icon `--check`, check-spacing, check-tests, the skill
layout check, the release script tests, cargo-deny, licenses `--check`); clippy; codegen `--check` and sqlx-prepare `--check`, which compile; nextest;
and on macOS swift-smoke. The scoped gate keeps that order. Once all of them pass, it sweeps this worktree's `target.noindex/` (see below); a
failed sweep prints `sweep failed: …` and the gate still passes. With `--base <rev>` it is scoped to
what changed since the merge-base with `<rev>`: fmt, clippy and nextest over the affected crates and
their dependents (the output names how many), the skill layout check every time (it takes seconds and
checks this checkout; a failure says to run `bash skills/ot-skill-sync/scripts/sync.sh`), the other drift
checks the changed files call for, and swift-smoke when `ot-ffi` is affected or `native/` changed. It runs the whole gate instead when the
toolchain, `Cargo.lock`, a root `Cargo.toml` or lint config, `.cargo/`, `.config/`, `xtask/`,
`fixtures/` or `tests/support/` changed (`UNSCOPED` in `xtask/src/ci.rs`), except an xtask file no gate
step reaches (`verify_app.rs`, `package.rs`, … : `XTASK_EXEMPT` there), which is scoped to `xtask`'s own
clippy and tests; a new or unlisted xtask file still runs the whole gate. The scoped gate does not
run cargo-deny unless a manifest or `deny.toml` changed, nor the tests of crates the change does not
reach. swift-smoke checks the generated bindings only: no gate builds `native/apple`, which may go stale
while it is frozen (plan 01a2678b). Change anything in `crates/ffi`
and regenerate the bindings with `cargo xtask codegen`, committing the result. Add or change a
`sqlx::query!` or a migration and run `cargo xtask sqlx-prepare`, committing `.sqlx/`.

`cargo xtask licenses` reads the crates of `ot-app`, `otd`, `ot` and `ot-mcp` for the released targets (`SHIPPED` in
`xtask/src/licenses.rs`) and their licence files, and what is not a crate (xterm.js, fonts, the embedding model, a
note per `vendor/` folder) from `licenses.toml`. A crate with no licence file gets the standard text in
`xtask/licenses/`, and the command lists those. After changing a dependency, `vendor/`, vendored assets or
`licenses.toml`, run it and commit the file; the scoped gate checks it when a manifest, `Cargo.lock`, `vendor/`,
`crates/ui/assets/vendor/`, `licenses.toml` or the file itself changed.

Cargo never deletes old build units, so `target.noindex/` only grows. `cargo xtask sweep` removes the
`build/<pkg>/<hash>/` units (also in `test-bins/`, `sqlx-prepare/` and `swift-smoke/`) that cargo
could never reuse: a source in its depfile is newer than the build or gone, its registry version left
`Cargo.lock`, or a dependency is dead or gone. Live units stay however old they are. An
`incremental/<crate>-<id>/` dir goes with the unit it is hard-linked to; one with no link is kept only
while its crate has a kept unit with no link of its own, newest first. It never touches
anything written in the last `--min-age` minutes (default 30), keeps and reports one it cannot read, and
skips a target dir that a running cargo holds the lock on. It runs at the end of a passing
`cargo xtask ci`, on that worktree only.

A new worktree needs neither once-per-clone command: the `setup` list in
`.openthrottle/worktree.json` runs the skill sync and seeds `target.noindex/` (see Speed), and the git hooks
already apply, since `core.hooksPath` is shared by every worktree of a clone. otd (once the list is
approved in the app) and the `ot-worktree` skill run it when they create a worktree and again when
they reuse or heal one, and a loop also after its own rebase moved the branch, so every command in it must be safe to repeat. `.openthrottle/ot-loop.json`
holds what only a loop needs: its `setup` runs after the worktree's. Its per-task `validation` is only
`cargo fmt --all` (5 min), so a task that does not compile, fails clippy or fails its tests is first
refused by the `finalValidation`, `cargo xtask ci --base origin/main` (45 min), after the last task.
To check one change sooner, run `cargo xtask validate-task --base <sha>` by hand; it also counts
uncommitted and untracked files. Two optional top-level keys bound a loop run: `turnTimeoutMinutes` (one agent turn's wall-clock limit, 1 to 1440, default 300) and
`maxRunCostUsd` (the run's cost ceiling, none by default); a plan's run config may only lower either.
What each does is in [crates/AGENTS.md](crates/AGENTS.md) (`loop`).

### Automations that run a command

An automation sends a prompt to an agent or runs one shell line (plan 735b50a9). How to write such a script,
with `ot step`, `ot ask` and `OT_EVENT_FILE`, is in [docs/command-automations.md](docs/command-automations.md);
the `ot-command-automation` skill teaches it to an agent. An agent may propose one on a clock and never on a
webhook. The nightly gate below is a prompt, because a red night needs an agent to file the plan.

### The nightly full gate

`cargo xtask nightly` runs on `main` every night as an apex automation (an agent can propose one with
`create_automation`, which `ot-mcp` offers by default; it runs only once the user approves it in
the app). It covers (plan 01a2678b):

- The whole `cargo xtask ci`, except that its nextest step runs with `--no-fail-fast`, so one night
  reports every failing test. `cargo xtask ci` itself, with or without `--base`, still stops early.
  A failing step still ends the gate: nothing after it runs.
- Then, even when `ci` failed, the `#[ignore]`d live tests of the CLIs in `CLIS`
  (`xtask/src/nightly.rs`), one CLI at a time. They run real turns on the user's own logins, so `ci`
  never runs them. A CLI that is not installed is skipped, as is codex, grok or copilot when not signed
  in. A failed CLI is retried once, unless every failed test failed because of the account: Hermes with
  no provider set up, or any CLI whose run ended in a usage limit or without credits. That CLI is listed
  as skipped, with the reason, and does not fail the night. Any other failure does, a mix of the two and
  a missing login the report does not recognise included.
- A report with `ci` and `live drivers` apart, so a broken driver or a provider outage is not taken
  for a red gate. Either one failing fails the command.
- A log of everything it prints, the steps' output included, in `target.noindex/nightly/nightly.log`
  (the target directory `cargo metadata` reports), named at the start and in the report. Read a red
  night there; do not redirect the command elsewhere or run it again to get its output.
- The gate's `junit.xml`, copied to `target.noindex/nightly/junit.xml` before the live tests overwrite
  nextest's own. There is none when the gate failed before its tests.
- The free space of the worktree's disk, at the start and in the report. It never fails the night.

The `live_acp` probes and otd's own live tests stay manual. The automation:

- **Name** `Nightly full gate`; **driver** Claude Code; **workspace** a new worktree per run of the
  apex repository, based on `origin/main`; keep 1 worktree.
- **When** every day at 06:00, the Mac's time zone; misfire: run once when missed. **Timeout** 180 min.
- **Allowed commands** `cargo xtask nightly`. An entry is literal words, optionally followed by ` *` for
  any arguments (`git log *`). Picking "Allow on every run of <automation>" on a run's permission card,
  or in Needs-you, adds one to this list without touching its approval or timing; remove it in the
  automation editor (plan 01a2804e). That is the per-job grant: "Always allow in this thread" still
  lasts only for that thread, and every automation run opens a new one. Only Claude Code, OpenCode,
  Antigravity and Copilot ask the app, so only their cards offer the choice; Hermes and Pi take a
  list set in the editor. Which, and how, is in [crates/AGENTS.md](crates/AGENTS.md) (*Allowed
  commands by agent*).
- **Prompt:** "Run `cargo xtask nightly` from the worktree root, in the background, and wait for it to
  finish. If it passes, reply with one line: the commit, the time it took and the live drivers it
  skipped. If it fails, create an OpenThrottle plan in this repository titled `Nightly full gate red on
  <short sha>`. Its description has a `## ci` heading, naming the failing step and quoting the last 60
  lines of its output, or saying `passed`, and apart from it a `## Live drivers` heading listing each
  driver that failed after its retry, with the last 30 lines of its test output, or saying `none
  failed`, and the skipped drivers with their reason. Then reply with the plan's id. Do not change any
  file."

A red night is that plan in OT, ready for a loop; a run that could not finish notifies on its own.

## In the shell

Most agents get zsh on macOS here. These four cost agents the most failed commands:

- Quote a pattern the command itself expands: `grep -rn foo crates --include='*.rs'`. zsh drops the whole
  line when an unquoted one matches no file, and `2>/dev/null` does not help. The same goes for a path
  you are not sure of (`docs/19*.md`, `CHANGELOG*`): list the folder first, or use `find docs -name '19*'`.
- `sed -i '' 's/a/b/' file`: macOS's sed needs the suffix.
- Stay at the repository root. The folder lasts from one command to the next, so a second
  `cd crates/x` fails.
- Do not pipe cargo into `tail` or `grep`: the exit status is then the pipe's, and a failure looks like a
  pass. `cargo xtask check` is already short; send anything else to a file, then read the file.

## Speed

Keep crates small: the compile loop is the agent loop. Linux links with mold (`.cargo/config.toml`;
install it). Prefer `cargo check` while iterating.

Every `cargo nextest run` (so every gate) writes each test's duration to
`target.noindex/nextest/default/junit.xml`, replacing the last run's (`.config/nextest.toml`; local only).
After a slow gate, list the slowest tests with:

```bash
sed -nE 's/.*<testcase name="([^"]*)" classname="([^"]*)".* time="([^"]*)".*/\3 \2 \1/p' target.noindex/nextest/default/junit.xml | sort -rn | head -20
```

Wait on the event, never on a guess. Start a gate, build or package run in the background and let your
harness tell you when it ends. If yours does not, poll for the end itself every second or two
(`until grep -q '^exit=' run.log; do sleep 1; done`), and have the command write that line whether it
passes or fails (`cargo xtask ci --base origin/main > run.log 2>&1; echo "exit=$?" >> run.log`).
Do not open with `sleep 300`: it runs to the end even when the build failed in its first ten seconds. In the
agent history up to 2026-12-28, 380 calls did, for 8.4 hours of sleeping.

Tests do not replay the migrations for each new database. nextest's `test-db` setup script (`cargo xtask
test-db`) makes one migrated file, and a debug build of `ot-store` copies it whenever it creates a database
(`OT_TEST_DB_TEMPLATE`, `crates/store/src/db.rs`), in a test or in an `otd` a test starts. With 154 migrations that took
`ot-store`'s 445 tests from about 285 s of CPU to 45 s. The migrator still runs over every copy, so a changed
migration fails its checksum. `cargo test` has no setup script and replays them, as before.

Loop runs split the cores by gates, not by loops: only a loop inside a validation or final command
counts (`crates/loop/src/share.rs`), each getting `cores / gates` through `CARGO_BUILD_JOBS` and
`NEXTEST_TEST_THREADS`, and a lone gate is never capped, however many other loops are in agent
turns. Set either variable yourself to override it for a command. It does not cover work started
outside a loop run (interactive sessions, chats, automations, a hand-run `cargo`). Measured on 2026-12-17
(OT plan 01a284ec): gates that overlap finish no sooner in total than the same gates run back to
back, so no lock was added; a lock would give the last gate no earlier finish.

A fresh worktree is the slow case: its first build compiles some 520 third-party crates before the
workspace. On macOS the worktree setup list seeds a new worktree's `target.noindex/` with a copy-on-write
clone of the primary checkout's (`.openthrottle/scripts/seed-target.sh`; `OT_SEED_TARGET=0` turns it
off, and anything missing just means a build from scratch). It clones only the dev profile's third-party
units, which cargo reuses; the workspace crates are rebuilt with or without their old units and incremental
state, so those are left out, as are release, iOS and packaging output (21,000 files instead of 65,000: 8 to 14 s of
system CPU instead of 24 to 37 s). Measured on a 10-core Mac (OT plan 01a25cdf), a one-crate
`cargo xtask validate-task` took 7 min 09 s in a fresh worktree and 4 min 55 s in a seeded one.

A loop moves a finished worktree to reuse it, and cargo does not rebuild a binary with the old folder
compiled in (`env!("CARGO_MANIFEST_DIR")`). The same script, on every OS, then touches the sources that
use it, so they build again. After moving a worktree by hand, run it there yourself.

sccache is optional. Switch it on per machine, in `~/.cargo/config.toml`
(`[build] rustc-wrapper = "/opt/homebrew/bin/sccache"`), which also reaches cargo started by `otd`
without restarting it; `RUSTC_WRAPPER=sccache` does the same for one shell, and an empty
`RUSTC_WRAPPER=` turns it off. CI always sets it. On the same Mac it made no measurable difference
to a fresh worktree (66-70 % cache hits, the same wall time with and without): it skips the
incremental workspace crates, where the time goes. Never put a wrapper in the repo's
`.cargo/config.toml`: a machine without sccache must still build.

Cargo builds into `target.noindex/`, not `target/` (`build.target-dir` in `.cargo/config.toml`), on
every OS. macOS Spotlight skips a folder whose name ends in `.noindex`, so no clone needs a manual
Search Privacy entry. An empty `target/.metadata_never_index` does not keep Spotlight out on macOS
27.2.1 (a new file under it was indexed within seconds). Measured on 2026-12-17 (OT plan 01a284ef),
a `cargo build --workspace` after touching `ot-domain` took 1 min 26 s while Spotlight indexed
`target/`, and `mds`/`mdworker` used a median of 18 % (average 51 %, peak 148 %) of one core during
it, against 0.6 % at idle. With the target dir out of the index, a 30 s rebuild of `ot-domain` and
its dependents ran at a median of 7 % (average 13 %), and the two minutes after it at an average of
1 % (16 % before). In code, read the target dir from `cargo metadata` (`target_directory`) as xtask
does, since `CARGO_TARGET_DIR` still overrides it. The only fixed paths are in
`native/Package.swift`, `.github/workflows/release.yml` and `seed-target.sh`. A clone from before
the move can delete its old `target/` (OT plan 01a28534).

## Rust conventions

- Edition 2024, toolchain pinned in `rust-toolchain.toml`. Bump it deliberately, in its own PR.
- Third-party versions live once, in the root `[workspace.dependencies]`; members write
  `<name>.workspace = true`. Every member has `[lints] workspace = true`.
- Clippy runs with `all = deny`; `unwrap()` is denied outside tests. Return `Result` and add context.
- Types are the contract: share them from `domain` and `api` rather than redefining shapes per layer.
  SQL goes through compile-checked `sqlx::query!`.
- A placeholder crate keeps `use <dep> as _;` lines so the dependency graph is real before code uses it;
  delete each line once the crate imports from that dependency for real.

## Git

- Conventional commits: `type(scope): subject`, lower-case subject, header ≤ 100 characters. The scope
  is optional and must be a crate (folder or package name) or one of the extras in
  `xtask/commit-lint/src/lib.rs`. The `commit-msg` hook and CI (`cargo xtask lint-commit`) both run it.
- Commits made for an OT task carry `Plan-Id: <uuid>` and `Task-Id: <uuid>` footers.
- Never add tool or model attribution (`Co-authored-by:` an assistant, "Generated with …", 🤖) to a
  commit, PR title or PR body. The `commit-msg` hook strips it, and `pre-push` and CI fail on it; the
  guard is `skills/github-pull-request/scripts/check-attribution.sh`.
- Branch from `main`; never push to `main` directly. PRs open as drafts. Push once per plan: every push
  to a PR branch is a full CI run, and macOS minutes are expensive here (ADR-11).
- "Rebase and push" is one request for all of it, so do not ask about a step: `git fetch origin`, rebase
  onto `origin/main`, run `cargo xtask ci --base origin/main`, `git push --force-with-lease`, then update
  the PR body's Testing section, which names the commit the gate passed on. Run `git push` as a command
  of its own: the deny rules for `--force`, `-f` and `+` match anywhere after it on the line, so a push
  chained to an `rm -f` or to a body text with a `+` in it is refused whole.
- Before you commit to a branch that was pushed earlier, run `gh pr view --json number,state`. When the PR
  is `MERGED`, a push to that branch reaches nobody: branch from `origin/main` and open a new draft PR.
- CI is paused for now (see § Commands). A PR shows no checks, so say in its Testing section that
  `cargo xtask ci --base origin/main` passed on its head commit, and whether it ran scoped or fell
  back to the whole gate.

## Agent config

`.agents/agent-config.json` is the single source for MCP servers and the permission policy;
`.claude/settings.json` and `.mcp.json` are generated from it (`cargo xtask agent-config`). Never edit
a generated file.

Skills are authored in `skills/`, once. The `ot-skill-sync` skill generates the links:
`.agents/skills/<name>` → `skills/<name>`, and `.claude/skills/<name>` and `.cline/skills/<name>` →
`.agents/skills/<name>`. The links are gitignored by its managed `.gitignore` block, so never commit
them. Third-party skills are the exception: they are vendored as real folders in `.agents/skills/` and pinned in `skills-lock.json`.
After cloning, or after adding or renaming a skill, run (a new worktree runs the sync itself, from
its setup list):

```bash
bash skills/ot-skill-sync/scripts/sync.sh           # create the links
bash skills/ot-skill-sync/scripts/sync.sh --check   # verify the layout (CI runs both)
```

A change to the default agent folders (`AGENT_SKILL_DIRS_DEFAULT` in
`skills/ot-skill-sync/scripts/common.sh`) needs a re-sync on every existing checkout and worktree, or
the layout check goes red there. `sync.sh --check` names the folders it found missing and the command
to run; say so in the PR that changes the list.
