# Verifying the UI with `cargo xtask verify-app`

Use it when a change touches what the Dioxus app (`ot-app`) shows or does and you need to see it in the
running app, not a test or a rendered HTML copy. It builds `otd` and `ot-app` from **this worktree** (so
the daemon has your fixes, never the installed one), starts a seeded sandbox, drives the app with a
script and writes one window-only PNG per `shot` step. No real agent runs and nothing touches the
network or `~/.openthrottle`.

```bash
cargo xtask verify-app list                                   # the scenarios
cargo xtask verify-app review-round-trip --out /tmp/shots     # build, run, capture
cargo xtask verify-app changes-tab --out /tmp/shots --no-build
```

It exits non-zero, naming the step, when a step fails (the app exits with status 3) or when Screen
Recording is not allowed. Each run starts a fresh sandbox (`/tmp/ot-verify`), because the round trip
approves the seeded task. `cargo xtask verify-sandbox` seeds it alone.

Scenarios:

- `changes-tab`: the seeded task's Changes tab and its first file's diff.
- `review-round-trip`: comments on a diff line, sends it, waits for the scripted fix turn (a driver that
  appends one line and commits, no agent CLI), and approves, with a shot at each stage.

Screenshots are written as `<out>/<n>-<name>.png`, at the default window size.

## Add a scenario

Add a `Scenario` to `SCENARIOS` in `xtask/src/verify_app.rs`: a name, a one-line `about`, whether it opens
the seeded task on its Changes tab (`open_task`), and a comma-separated `OT_APP_SCRIPT`. The steps are
parsed by `ot_app_core::script`; besides the existing ones there are `comment:<file>:<line>:<text>` (no
commas in the text), `sendreview`, `reviewwait:<awaiting|requested|addressed>`, `approve` and
`shot:<name>`. Try steps without a new scenario with `--script "<steps>"`. A new step belongs in
`crates/app-core/src/script.rs`, with a test.

## One-time Screen Recording grant

A capture without the grant is a blank image, so the command checks first and names the process that
needs it. Allow it in System Settings > Privacy & Security > Screen & System Audio Recording, for the
terminal you run it from, or for `otd` in a loop run. A run that has no grant cannot take screenshots:
say so in the task summary instead of guessing.

## Attach the PNGs to a task summary

Run with `--out` set to a folder you keep, then list each file in the task summary: its path and one
line on what it shows (for example `/tmp/shots/3-requested.png: the comment sent, round requested`).
Report any step that failed by name, and file what broke as a new task on the plan.
