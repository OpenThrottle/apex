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
- `model-picker`: the Threads tab's composer with its model picker open (the `modelpicker` step).
- `threads-list`: the Threads list, its icon toolbar and status-only rows.
- `threads-bulk`: the Threads list with three rows picked (`pick:1,pickrange:3`), the bulk bar in the
  tab strip's place.
- `plan-chat`: the seeded plan with its docked strip and compact composer, a message sent from it
  (`docksend`), and the Chat tab at full height (`plantab:chat`).
- `plan-tabs-narrow`: the seeded plan in a 520 px window: icon tabs with only the selected one
  labelled, on Tasks and on Chat.
- `tabs`: the tab strip over the seeded plan: one tab, a new tab (`newtab`) moved to Threads, the
  first thread opened behind it (`opentab:1`), back on the plan (`selecttab:1`), and the thread's
  tab closed (`closetab:3`).
- `tabs-move`: two tabs over the seeded plan, the second moved through Threads to Usage; its
  right-click menu, then Move Tab to New Window: the new window in front, holding that tab with
  its back (`inwindow:2` brings it forward for the shot).
- `tabs-narrow`: a 520 px window with three tabs: the header's tabs button and count, its list of
  the tabs, a cross that closes one with the list kept open, a row that switches and shuts it, and
  the window widened to 1000 px with the strip back.
- `open-in-window`: the Plans list's row menu with Open in New Window, a ⇧⌘-click on the plan
  that opens it in a second window (shot there, 600 × 480), the first window back in front still
  on Plans, ⌘K there marking the plan "Other window · switch", and ↵ leaving that window as it was.
- `windows`: two windows, 1100 × 760: the seeded plan in the first, a second opened with New
  Window (`newwindow`) and moved to Threads (`inwindow:2`), and a shot of each window, the second's
  first (`threads-window`, then `plan-window` after `inwindow:1`).
- `race-panel`: the seeded plan's Output tab with its race: candidates, scores, the winner and the
  per-driver win rate and cost.
- `review-round-trip`: comments on a diff line, sends it, waits for the scripted fix turn (a driver that
  appends one line and commits, no agent CLI), and approves, with a shot at each stage.

Screenshots are written as `<out>/<n>-<name>.png`, at the default window size unless the scenario
sets one.

## Add a scenario

Add a `Scenario` to `SCENARIOS` in `xtask/src/verify_app.rs`: a name, a one-line `about`, whether it opens
the seeded task on its Changes tab (`open_task`) or the seeded plan (`open_plan`), a window size or
`None` (`window`), and a comma-separated `OT_APP_SCRIPT`. The steps are
parsed by `ot_app_core::script`; besides the existing ones there are `comment:<file>:<line>:<text>` (no
commas in the text), `sendreview`, `reviewwait:<awaiting|requested|addressed>`, `approve`,
`modelpicker`, `pick:<n>` and `pickrange:<n>` (tick the threads list's nth row; a range is a shift-click),
`plantab:<label>` (a plan tab by its label, such as `chat`), `docksend:<text>` (send from the plan
chat dock), `tabsbutton`, `tabsrow:<n>` and `tabsclose:<n>` (a narrow window's tabs button, and its
list's nth row and cross), `newtab` (a tab on the active one's route, as ⌘T), `selecttab:<n>` and
`closetab:<n>` (the window's nth tab), `tabmenu:<n>` (right-click the strip's nth tab: Move Tab
to New Window, Close Tab), `opentab:<n>` (the nth row of the Plans or Threads list on
screen, in a background tab), `window:<w>x<h>` (resize the window the script runs in, in points), `newwindow` (open another
window, as New Window does; the script goes on in the one it was in), `inwindow:<n>` (once the nth
window is open, counted in the order they opened from 1, bring it to the front and run the rest of
the script there: its view, intents, page steps and `window:` size),
`planwindow:<n>` and `rowwindow:<n>` (⇧⌘-click the nth plan or thread row: open it in a new
window), `planmenu:<n>` (right-click the nth plan row), `palettekey:shiftcmdenter` (⇧⌘↵ in ⌘K) and
`shot:<name>`. A capture takes the app's front window, so with several windows put the script in
the one to capture with `inwindow:<n>` first: a window that was never brought forward can capture
as a blank page. Try steps without a new scenario with `--script "<steps>"`. A new step belongs in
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
