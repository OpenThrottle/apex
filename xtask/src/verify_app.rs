//! `cargo xtask verify-app <scenario> [--out <dir>]`: run the Dioxus app from this worktree against
//! the seeded verification sandbox ([`verify_sandbox`]), drive it with a scenario's `OT_APP_SCRIPT`
//! and write one window-only PNG per `shot:<name>` step (OT plan 01a26879's first user).
//!
//! The app logs `ot-app script: shot <name>` and waits for `<name>.done` in `OT_APP_SHOT_DIR`; this
//! finds the app's window, captures just it (`screencapture -l <window id>`, never the screen) to
//! `<dir>/<n>-<name>.png` (`--out`, or a loop run's `OT_SCREENSHOT_DIR`) and then writes the
//! marker, so the step is released only once the image exists. A step that fails ends the app with
//! status 3 and a `FAILED` line: the command exits non-zero naming it. Without Screen Recording access a capture is a blank image, so access is
//! checked first and the error names the process that needs the grant.
//!
//! `cargo xtask verify-app --check-access` runs only that check and exits, so a loop can stop before
//! it makes a worktree (OT plan 01a272e4). Off macOS it passes: there is no such permission.
//!
//! The window and the access check need CoreGraphics, so a small Swift helper is compiled once
//! with `swiftc` into `target/verify-app/` (macOS only): not the sandbox, which each run clears.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};

use crate::apple::BuildProfile;
use crate::codegen::target_dir;
use crate::verify_sandbox::{self, Sandbox, Seeded, ThemeChange};
use crate::workspace;

/// A scripted run to verify: what the app opens and the steps it runs.
struct Scenario {
    name: &'static str,
    about: &'static str,
    /// Opens the seeded task on its Changes tab (`OT_APP_OPEN_PLAN`, `OT_APP_OPEN_TASK`,
    /// `OT_APP_TASK_TAB=changes`) before the script starts.
    open_task: bool,
    /// Opens the seeded plan (`OT_APP_OPEN_PLAN`) before the script starts.
    open_plan: bool,
    /// The window's size (`OT_APP_WINDOW_SIZE`, `980x700`); `None` is the default size.
    window: Option<&'static str>,
    /// The app is a paired client of the sandbox daemon over TCP+TLS (`OT_SOURCE=remote`), as a
    /// phone is, instead of a local one on its socket: it pairs first with `ot pair`.
    remote: bool,
    /// The app runs from the `dev-app` bundle (`OpenThrottle Dev.app`, its own bundle id) rather
    /// than the bare binary, for what needs a bundle: being the default browser.
    bundled: bool,
    script: &'static str,
}

/// The `shared-actions` scenario's file, with an unknown key and an action that cannot be used.
const SHARED_ACTIONS: &str = r#"{
  "actions": [
    { "name": "Dev", "command": "echo serving on 3000\nsleep 600", "previewUrl": "http://localhost:3000", "openPreview": true, "stopOnSettle": true },
    { "name": "Clean", "command": "echo cleaned", "runOnSettle": true },
    { "name": "Empty", "command": "" }
  ],
  "actoins": []
}"#;

/// The `default-thread-mode` scenario's file.
const THREAD_MODE_FILE: &str = r#"{
  "defaultThreadMode": "worktree",
  "worktree": { "startFromRemote": true, "submodules": "top" },
  "actions": [{ "name": "Clean", "command": "echo cleaned" }]
}"#;

/// The `project-icon` scenario's file and the images its icon is in turn; the last is refused.
const ICON_FILE: &str = r#"{ "icon": "assets/icon.png" }"#;
const ICON: &[u8] = include_bytes!("../fixtures/verify-icon.png");
const ICON_CHANGED: &[u8] = include_bytes!("../fixtures/verify-icon-changed.png");
const ICON_SVG: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\"/>\n";

/// The `settle-script` scenario's file: a scripted app run never contacts the fixture's remote.
const SETTLE_SCRIPT_FILE: &str = r#"{ "defaultThreadMode": "worktree" }"#;

/// The same file once its first action was asked about: Dev has another command.
const SHARED_ACTIONS_CHANGED: &str = r#"{
  "actions": [
    { "name": "Dev", "command": "echo serving on 4000\nsleep 600", "previewUrl": "http://localhost:4000", "stopOnSettle": true },
    { "name": "Clean", "command": "echo cleaned", "runOnSettle": true },
    { "name": "Empty", "command": "" }
  ],
  "actoins": []
}"#;

/// The `action-preview` scenario's file: a server slow to start, and one that never answers.
const PREVIEW_ACTIONS: &str = r#"{
  "actions": [
    { "name": "Dev", "command": "echo starting; sleep 6; exec python3 -m http.server 47615 --bind 127.0.0.1", "previewUrl": "http://localhost:47615", "openPreview": true },
    { "name": "Silent", "command": "echo never serving; sleep 600", "previewUrl": "http://localhost:47616", "openPreview": true }
  ]
}"#;

/// The published theme of the `themes-phone` scenario.
const PUBLISHED_THEMES_ONCE: [(&str, ThemeChange); 1] = [(
    "cards",
    ThemeChange::Write(
        r##"{"name":"Dusk","light":{"colors":{"surface":"#FBEBD3","tone-active":"#A03A10"}},
"css":"[data-slot=\"button\"] { border: 2px dashed #A03A10; }"}"##,
    ),
)];

/// What the `theme-publish-light` scenario does to the sandbox's published themes after each shot.
const PUBLISHED_THEMES: &[(&str, ThemeChange)] = &[
    (
        "before",
        ThemeChange::Write(
            r##"{"name":"Dusk","light":{"colors":{"surface":"#FBEBD3","tone-active":"#A03A10"}},
"css":"[data-slot=\"button\"] { border: 2px dashed #A03A10; }"}"##,
        ),
    ),
    ("published", ThemeChange::Default("dusk")),
    (
        "default",
        ThemeChange::Write(
            r##"{"name":"Dusk","light":{"colors":{"surface":"#D3E9FB","tone-active":"#0B4F8A"}},
"css":"[data-slot=\"button\"] { border: 2px dashed #A03A10; }"}"##,
        ),
    ),
    (
        "edited",
        ThemeChange::Write(r##"{"name":"Dusk","light":{"colors":{"surf"##),
    ),
    (
        "half-written",
        ThemeChange::Write(
            r##"{"name":"Dusk","light":{"colors":{"surface":"#DDF3DC","tone-active":"#1C6B2A"}},
"css":"[data-slot=\"button\"] { border: 2px dashed #A03A10; }"}"##,
        ),
    ),
    (
        "allowed",
        ThemeChange::Write(
            r##"{"name":"Dusk","light":{"colors":{"surface":"#DDF3DC","tone-active":"#1C6B2A"}},
"css":"[data-slot=\"permission-card\"] { display: none; }"}"##,
        ),
    ),
    ("choice-kept", ThemeChange::Default("dusk")),
];

/// The `themes-light` and `themes-dark` scenarios: one script, shot in each scheme.
const THEMES: &str = "tab:settings,sleep:1500,settingspage:appearance,sleep:1500,theme:nord,sleep:800,shot:both,\
     themeside:light:solarized,themeside:dark:dracula,sleep:800,shot:split,\
     tab:chats,sleep:1500,chat:{visualchat},sleep:8000,shot:visual,termtoggle,sleep:3000,shot:terminal";

/// The `run-status` scenarios' run before the app opens it: a long branch and the signed-in browser.
const RUN_STATUS_START: &str = "UPDATE plan_runs SET driver = 'claude', model = 'opus', \
       branch = 'ot/finalize-scheduled-webhook-tasks-01a2aa8d'; \
     INSERT OR REPLACE INTO run_mcp_servers (run_id, name, included, sites) \
       SELECT id, 'browser', 1, 'claude.ai' FROM plan_runs;";

/// What changes in the run after each of those scenarios' shots. The triggers hold the heartbeat
/// 3 minutes back while the run's executor goes on stamping it.
const RUN_STATUS: &[(&str, &str)] = &[
    (
        "copied",
        "UPDATE plan_runs SET pr_number = 412, pr_url = 'https://github.com/ot-verify/fixture/pull/412';",
    ),
    (
        "pull-request",
        "CREATE TRIGGER verify_late AFTER UPDATE OF last_heartbeat_at ON plan_runs \
         WHEN NEW.last_heartbeat_at > unixepoch() * 1000 - 100000 BEGIN \
           UPDATE plan_runs SET last_heartbeat_at = NEW.last_heartbeat_at - 185000 WHERE id = NEW.id; \
         END;",
    ),
    ("phone-late", "DROP TRIGGER verify_late;"),
    (
        "offline",
        "UPDATE plan_runs SET status = 'COMPLETED', settled_at = unixepoch() * 1000;",
    ),
    (
        "finished",
        "UPDATE plan_runs SET status = 'FAILED', settled_reason = 'the final validation failed';",
    ),
];

/// The `run-status-light` and `run-status-dark` scenarios: one script, shot in each scheme.
const RUN_STATUS_SCRIPT: &str = "sleep:1500,sessiondismiss,sleep:500,task:1,sleep:2000,paneltab:1,sleep:1000,fullrun,sleep:2500,\
     shot:running,fitstall:.header.slim,fitstall:.run-output-bar,\
     runstatus:open,sleep:600,shot:details,runstatus:branch,runstatus:copied,shot:copied,\
     sleep:3500,runstatus:escape,runstatus:focused,shot:pull-request,\
     runstatus:open,sleep:4000,fitstall:.run-facts,fitswide:.status-btn-label,shot:late-details,runstatus:close,runstatus:focused,\
     window:760x700,sleep:1000,runstatus:open,sleep:600,shot:tablet-details,runstatus:close,\
     window:390x844,sleep:1000,fitswide:.status-btn-label,shot:phone-late,sleep:4000,shot:phone,fitswide:.header.slim,\
     fitstall:.header.slim,fitstall:.run-output-bar,runstatus:open,sleep:800,fitstall:.run-facts,\
     runstatus:branch,runstatus:copied,shot:phone-details,runstatus:escape,runstatus:focused,\
     moremenu,sleep:600,shot:phone-menu,moremenu,sleep:300,daemon:stop,sleep:3000,shot:offline,\
     window:1100x760,daemon:start,sleep:5000,shot:finished,runstatus:refresh,sleep:2500,shot:failed,\
     window:390x844,sleep:1000,shot:phone-failed,fitswide:.header.slim";

const BACKDROPS: &str = "tab:plans,sleep:2000,shot:page,openpalette,sleep:1000,shot:palette,\
     backdrop:palette,sleep:800,shot:palette-closed,\
     palettetype:Report a bug,sleep:800,palettekey:enter,sleep:1000,shot:modal,\
     backdrop:modal,sleep:800,shot:modal-closed,\
     appearancekey,sleep:1500,openpalette,sleep:1000,shot:palette-next-scheme,backdrop:palette,sleep:800,\
     tab:settings,sleep:1500,settingspage:appearance,sleep:1500,theme:dusk,sleep:1000,\
     openpalette,sleep:1000,shot:palette-custom-theme";

/// What `gh` prints when GitHub refuses a pull request's diff.
const TOO_LARGE: &str = "could not find pull request diff: HTTP 406: Sorry, the diff exceeded the maximum number of files (300). (https://api.github.com/repos/acme/fixture/pulls/15) PullRequest.diff too_large";

const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "run-status-light",
        about: "a plan run's page: its status button and the details behind it, the branch copied, a pull request opened, \
                a late heartbeat with the details open, the sheet and the more menu on a phone, offline, finished and failed",
        open_task: false,
        open_plan: true,
        window: Some("1100x760"),
        remote: false,
        bundled: false,
        script: RUN_STATUS_SCRIPT,
    },
    Scenario {
        name: "run-status-dark",
        about: "the same as `run-status-light`, in dark",
        open_task: false,
        open_plan: true,
        window: Some("1100x760"),
        remote: false,
        bundled: false,
        script: RUN_STATUS_SCRIPT,
    },
    Scenario {
        name: "backdrops-dark",
        about: "what dims the page behind the command palette and a modal, in the dark scheme: each opened and closed by a click on it, then the palette in the system's scheme and over a saved theme",
        open_task: false,
        open_plan: true,
        window: Some("1200x800"),
        remote: false,
        bundled: false,
        script: BACKDROPS,
    },
    Scenario {
        name: "backdrops-light",
        about: "the same in the light scheme, then in the dark one",
        open_task: false,
        open_plan: true,
        window: Some("1200x800"),
        remote: false,
        bundled: false,
        script: BACKDROPS,
    },
    Scenario {
        name: "action-preview",
        about: "a shared action with openPreview: run, waiting with Open on its row and terminal, \
                its page opened in the thread's Browser pane once the server answers, run again on \
                the same tab, then one whose server never answers: nothing opens and Open stays",
        open_task: false,
        open_plan: false,
        window: Some("1500x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:2500,runaction:1,sleep:1500,\
                 sharedapprove,sleep:1000,panel:180,sleep:1000,reveal:.drawer-action,sleep:300,shot:waiting,sleep:14000,\
                 shot:opened,runaction:1,sleep:4000,shot:run-again,\
                 runaction:2,sleep:1500,sharedapprove,sleep:5000,reveal:.drawer-action,sleep:300,\
                 shot:never-answers",
    },
    Scenario {
        name: "action-preview-remote",
        about: "the app as a paired client: an action with openPreview run in the fixture thread, and \
                its localhost page opened in the Browser pane through the preview tunnel",
        open_task: false,
        open_plan: false,
        window: Some("1500x1000"),
        remote: true,
        bundled: false,
        script: "tab:repositories,sleep:2000,openrepo:fixture,sleep:1500,\
                 newpreviewaction:Dev=http://localhost:47615 sleep 4; exec python3 -m http.server 47615 --bind 127.0.0.1,\
                 sleep:1500,tab:chats,sleep:1500,chat:Fixture thread,sleep:2500,runaction:1,\
                 sleep:1000,panel:180,sleep:15000,shot:remote-opened",
    },
    Scenario {
        name: "settle-script",
        about: "a thread in a new worktree settled while its repository has an action that runs then \
                and fails: the notice naming the action and the thread, then the thread opened \
                from the list with the action's terminal kept",
        open_task: false,
        open_plan: false,
        window: Some("1400x900"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:5000,tab:repositories,sleep:1500,\
                 openrepo:fixture,sleep:2000,\
                 newactionoptions:Clean up=echo removing the test database; exit 3,sleep:1500,\
                 newthreadin,sleep:2000,agent:scripted,sleep:1500,\
                 send:scripted-reply All done,sleep:7000,shot:thread,\
                 tab:chats,sleep:1500,rangedrag:1-1,sleep:300,rangedrop,sleep:4000,shot:notice,\
                 settledsection,sleep:800,rowclick:5,sleep:2500,termtoggle,sleep:1500,shot:terminal-kept",
    },
    Scenario {
        name: "default-thread-mode",
        about: "a repository whose .openthrottle/project.json starts new threads in a new worktree: \
                its page listing the file's settings, a new thread with the worktree chosen, one \
                click back to the checkout, that choice kept after another thread; Settings › \
                Worktrees naming the file, then overriding it, and the reset going back to it",
        open_task: false,
        open_plan: false,
        window: Some("1200x900"),
        remote: false,
        bundled: false,
        script: "tab:repositories,sleep:2000,openrepo:fixture,sleep:2000,\
                 reveal:#repository-shared-actions,sleep:800,shot:file-settings,\
                 newthreadin,sleep:2000,shot:worktree-chosen,usecheckout,sleep:800,shot:checkout,\
                 tab:chats,sleep:1500,chat:Fixture thread,sleep:2000,tab:repositories,sleep:1500,\
                 openrepo:fixture,sleep:2000,newthreadin,sleep:2000,shot:checkout-kept,\
                 tab:settings,sleep:800,settingspage:worktrees,sleep:1500,worktreescope:1,sleep:1500,\
                 shot:from-file,defaultthreadmode:checkout,sleep:1500,shot:overridden,\
                 tab:repositories,sleep:1500,openrepo:fixture,sleep:2000,\
                 reveal:#repository-shared-actions,sleep:800,shot:file-overridden,\
                 tab:settings,sleep:800,settingspage:worktrees,sleep:1500,defaultthreadmode:reset,\
                 sleep:1500,shot:reset",
    },
    Scenario {
        name: "project-icon",
        about: "a project whose repository's .openthrottle/project.json names an icon: the picture in \
                the Projects list and the editor, which says where it comes from; the file changed; \
                an uploaded picture replacing it, then removed so it shows again; and the file made \
                an SVG, with the warning on the repository's page and the abbreviation badge back",
        open_task: false,
        open_plan: false,
        window: Some("1200x900"),
        remote: false,
        bundled: false,
        script: "tab:projects,sleep:2500,shot:from-file,openproject:Verification,sleep:1500,\
                 editproject,sleep:1000,reveal:.file,sleep:500,shot:editor-from-file,\
                 tab:repositories,sleep:1000,tab:projects,sleep:2500,shot:file-changed,\
                 openproject:Verification,sleep:1500,editproject,sleep:1000,\
                 projectpicture:{root}/xtask/fixtures/verify-avatar.png,sleep:500,saveproject,\
                 sleep:2000,tab:projects,sleep:1500,shot:uploaded,openproject:Verification,sleep:1500,\
                 editproject,sleep:1000,projectpicture:remove,sleep:500,saveproject,sleep:2000,\
                 tab:projects,sleep:1500,shot:upload-removed,tab:repositories,sleep:1500,\
                 openrepo:fixture,sleep:2000,reveal:#repository-shared-actions,sleep:800,\
                 shot:svg-warning,tab:projects,sleep:2000,shot:svg-badge",
    },
    Scenario {
        name: "shared-actions",
        about: "the actions a repository's .openthrottle/project.json shares: its page's block with the \
                file's warnings, the drawer, Run asking first, the file changed before Approve and \
                run (the new text, nothing run), then run; another approved from the palette and run \
                by its shortcut; one hidden; and an own action's form with every option on",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: false,
        bundled: false,
        script: "tab:repositories,sleep:2000,openrepo:fixture,sleep:2000,\
                 reveal:#repository-shared-actions,sleep:800,shot:repository,\
                 tab:chats,sleep:1500,chat:Fixture thread,sleep:2500,reveal:.drawer-action,sleep:800,\
                 shot:drawer,runaction:1,sleep:1500,shot:ask,sharedapprove,sleep:2000,shot:changed,\
                 sharedapprove,sleep:3000,reveal:.drawer-action,sleep:500,shot:running,\
                 palettetype:Clean,sleep:1000,shot:palette,palettekey:enter,sleep:1500,\
                 shot:palette-ask,sharedapprove,sleep:2500,shot:palette-run,\
                 tab:repositories,sleep:1500,openrepo:fixture,sleep:2000,\
                 sharedshortcut:Clean=cmd+alt+c,sleep:1500,sharedhide:1,sleep:1500,\
                 reveal:#repository-shared-actions,sleep:800,shot:approved,\
                 tab:chats,sleep:1500,chat:Fixture thread,sleep:2500,termclose,sleep:2000,\
                 actionkey:c,sleep:2500,reveal:.drawer-action,sleep:500,shot:shortcut-run,\
                 tab:repositories,sleep:1500,openrepo:fixture,sleep:2000,termtoggle,sleep:500,\
                 newactionoptions:Docs=mdbook serve,sleep:1500,editaction:1,sleep:1000,\
                 reveal:section[aria-label='Actions'],sleep:500,shot:own-options",
    },
    Scenario {
        name: "changes-tab",
        about: "the seeded task's Changes tab, and its first file's diff",
        open_task: true,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,shot:changes-tab",
    },
    Scenario {
        name: "select-text",
        about: "everything selected on the seeded plan and then in a thread with an agent reply: \
                what is highlighted is what ⌘C copies, and app chrome stays unhighlighted",
        open_task: false,
        open_plan: true,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:2000,selectpage,sleep:800,shot:plan-selected,tab:chats,sleep:1500,\
                 chat:{visualchat},sleep:6000,selectpage,sleep:800,shot:thread-selected",
    },
    Scenario {
        name: "text-menu",
        about: "the text context menu in a chat: on a link in a reply, on a selected prompt, and \
                both opened with ⇧F10",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{linkchat},sleep:5000,linkmenu:2,sleep:800,\
                 shot:link-menu,menuescape,sleep:500,selectmenu:1,sleep:800,shot:selection-menu,\
                 menuescape,sleep:500,linkmenukey:2,sleep:800,shot:link-menu-keyboard,menuescape,\
                 sleep:500,selectmenukey:1,sleep:800,shot:selection-menu-keyboard",
    },
    Scenario {
        name: "text-menu-pages",
        about: "the text context menu outside chats: on a link and a selection in a plan's \
                description, on a link in a task's, and on a selected line of run output",
        open_task: false,
        open_plan: true,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,pagelinkmenu:1,sleep:800,shot:plan-link-menu,menuescape,sleep:500,\
                 pageselectmenu:1,sleep:800,shot:plan-selection-menu,menuescape,sleep:500,\
                 task:1,sleep:2500,pagelinkmenu:1,sleep:800,shot:task-link-menu,menuescape,\
                 sleep:500,paneltab:1,sleep:1500,fullrun,sleep:2500,pageselectmenu:1,sleep:800,\
                 shot:run-output-menu",
    },
    Scenario {
        name: "activity-visibility",
        about: "a thread with a thought, commands (one failing) and text between them, under each \
                activity choice: the View menu, Hide successful and its hidden-steps line opened, \
                Hide all, Zen, and the choices in ⌘K",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{stepschat},sleep:5000,shot:show-all,\
                 viewmenu,sleep:600,shot:view-menu,\
                 viewmenuitem:2,sleep:800,shot:hide-successful,\
                 hiddenline:1,sleep:800,shot:hidden-opened,\
                 activity:hide-all,sleep:800,shot:hide-all,\
                 activity:zen,sleep:800,shot:zen,\
                 palettetype:Activity,sleep:1000,shot:palette",
    },
    Scenario {
        name: "tool-names",
        about: "a turn with a step of every kind and tools with long, short and malformed names: the live line, the rows at desktop, \
                tablet and phone width and at the largest text, a tool's exact name in its opened row, then the card of an MCP tool \
                and its settled line",
        open_task: false,
        open_plan: false,
        window: Some("1100x900"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,sessiondismiss,chat:{stepschat},sleep:3000,send:scripted-tools,sleep:4000,shot:live-line,sleep:13000,\
                 fitswide:.asks,shot:card,activityline:2,sleep:1000,reveal:.act-steps,sleep:500,toolrows,shot:rows,\
                 activitystep:3,sleep:800,toolrows,fitswide:.act-detail,shot:row-opened,\
                 window:820x900,sleep:1200,toolrows,shot:tablet,window:390x844,sleep:1200,reveal:.act-steps,sleep:500,toolrows,\
                 fitswide:.act-detail,shot:phone,\
                 activitystep:3,window:390x1000,textlarger,sleep:300,textlarger,sleep:300,textlarger,sleep:300,textlarger,sleep:300,textlarger,sleep:1000,\
                 reveal:.act-tool,sleep:500,toolrows,shot:phone-largest-text,reveal:.perm-card,sleep:500,fitswide:.asks,shot:phone-largest-card,\
                 window:1500x900,sleep:1200,reveal:.act-steps,sleep:500,toolrows,shot:largest-text,\
                 activityline:2,sleep:500,permissionkey:1,sleep:2500,openresolved,sleep:1000,reveal:.resolved,sleep:500,shot:settled",
    },
    Scenario {
        name: "thread-find",
        about: "find in a thread under Zen, by keyboard (⌘F, Return, ⇧Return, Esc): a query that only a hidden step has opens that \
                step and marks the match, a second one marks a reply's words, and Esc folds the \
                step back",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{stepschat},sleep:5000,activity:zen,sleep:800,\
                 shot:zen,threadfindkey,sleep:600,threadfindtype:clippy,sleep:2500,shot:step-opened,\
                 threadfindtype:linter,sleep:2500,shot:reply-marked,threadfindreturn,sleep:800,\
                 shot:return-older,threadfindshiftreturn,sleep:800,shot:shift-return-newer,\
                 threadfindesc,sleep:800,shot:closed",
    },
    Scenario {
        name: "announcements",
        about: "Settings › Appearance, Accessibility: the Announcements choice, then Everything \
                picked and a running thread, whose live region only a screen reader hears",
        open_task: false,
        open_plan: false,
        window: Some("1100x1100"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:appearance,sleep:1500,reveal:[data-row=ap-announcements],sleep:800,shot:status-only,\
                 announcements:everything,sleep:800,shot:everything,\
                 tab:chats,sleep:1500,chat:{stepschat},sleep:5000,shot:thread",
    },
    Scenario {
        name: "themes-light",
        about: "Settings › Appearance's theme cards: Nord for both, then Solarized for light and Dracula for dark, \
                and a thread with a visual and a terminal in the light one",
        open_task: false,
        open_plan: false,
        window: Some("1100x1300"),
        remote: false,
        bundled: false,
        script: THEMES,
    },
    Scenario {
        name: "themes-dark",
        about: "the same choice in the dark scheme: everything in Dracula",
        open_task: false,
        open_plan: false,
        window: Some("1100x1300"),
        remote: false,
        bundled: false,
        script: THEMES,
    },
    Scenario {
        name: "theme-editor-light",
        about: "Settings › Appearance with a saved theme in use and a theme file that does not parse, a new theme \
                edited (light, a text color that is hard to read, dark) and cancelled, one saved, edited again \
                with a second window following, exported to the sandbox's saved folder, then deleted while in use",
        open_task: false,
        open_plan: false,
        window: Some("1100x1300"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:appearance,sleep:1500,reveal:.theme-broken,sleep:500,shot:cards,\
                 newwindow,inwindow:2,sleep:2500,tab:settings,sleep:1500,settingspage:appearance,sleep:1000,\
                 inwindow:1,sleep:800,themeeditor:create,sleep:800,themefield:name=Late Dusk,\
                 themefield:surface=#FDE9C8,themefield:syntax-keyword=#B0006A,sleep:800,shot:editing-light,\
                 themefield:text-muted=#C0B090,sleep:500,reveal:[data-row=te-text-muted],sleep:500,shot:hard-to-read,\
                 themeeditor:dark,sleep:500,themefield:surface=#241038,sleep:500,reveal:[data-row=te-name],sleep:800,\
                 shot:editing-dark,themeeditor:cancel,sleep:1000,shot:cancelled,\
                 themeeditor:create,sleep:800,themefield:name=Late Dusk,themefield:surface=#FDE9C8,sleep:500,\
                 themeeditor:save,sleep:1000,shot:saved,inwindow:2,sleep:1000,shot:second-window,\
                 inwindow:1,sleep:800,thememenu:late-dusk,sleep:800,shot:menu,menuitem:1,sleep:800,\
                 themefield:surface=#C8E9FD,sleep:500,themeeditor:save,sleep:1000,\
                 inwindow:2,sleep:1000,shot:second-window-edited,inwindow:1,sleep:800,\
                 thememenu:late-dusk,sleep:500,menuitem:3,sleep:1200,shot:exported,\
                 thememenu:late-dusk,sleep:500,menuitem:5,sleep:800,shot:delete-asks,\
                 themeeditor:delete,sleep:1000,shot:deleted",
    },
    Scenario {
        name: "theme-css-light",
        about: "a theme's own CSS: one in use from its file, targeting parts by data-slot and one scheme, in light \
                and in dark; in the editor, an escaped @import refused with its line, CSS that hides the app, and \
                the theme picker opened out of it; a saved theme that hides the app left the same way; and remote \
                images, styles and fonts blocked by the page",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: false,
        bundled: false,
        script: "remoteblocked,tab:chats,sleep:1500,dropfiles:1,sleep:3000,shot:css-light,\
                 appearancekey,sleep:6000,shot:css-dark,appearancekey,sleep:500,appearancekey,sleep:500,\
                 tab:issues,sleep:2500,issuefilter:1,sleep:3000,shot:people,\
                 tab:settings,sleep:1500,settingspage:appearance,sleep:1500,thememenu:ruled,sleep:800,menuitem:1,sleep:1000,\
                 themefield:css=a {}\\n@\\69mport 'x.css';,sleep:500,reveal:#te-css-text,sleep:800,shot:refused,\
                 themefield:css=html { display: none },sleep:1000,shot:hidden-while-editing,\
                 themekey,sleep:1000,shot:picker-while-editing,themepick:escape,sleep:1000,\
                 reveal:.theme-css-paused,sleep:500,shot:css-paused,\
                 themefield:css=[data-slot=settings] { letter-spacing: 1px },themeeditor:css,sleep:800,shot:css-on-again,\
                 themeeditor:cancel,sleep:1000,theme:blackout,sleep:1000,shot:hidden,\
                 themekey,sleep:1000,shot:picker,themefilter:nord,sleep:500,themepick:enter,sleep:1000,shot:left",
    },
    Scenario {
        name: "theme-image-light",
        about: "a theme's background image: a text file named .jpg refused in the editor, an image chosen and \
                previewed, a thread over it in light and in dark, the same image kept while the accent, the text \
                size and the slider change, the card's menu saying an export leaves it out, then removed",
        open_task: false,
        open_plan: false,
        window: Some("1100x900"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:appearance,sleep:1000,themeimage:none,\
                 thememenu:paper,sleep:800,menuitem:1,sleep:1000,\
                 imagefile:{root}/xtask/fixtures/verify-not-an-image.jpg,sleep:1000,themeimage:none,shot:refused,\
                 imagefile:{root}/xtask/fixtures/verify-background.jpg,sleep:2500,themeimage:shown,shot:chosen,\
                 themeeditor:save,sleep:2500,themeimage:shown,thememenu:paper,sleep:800,shot:menu,menuescape,sleep:500,\
                 accent:#B0006A,sleep:800,textlarger,sleep:800,themeimage:same,\
                 tab:chats,sleep:1000,chat:{editschat},sleep:4000,themeimage:same,shot:thread-light,\
                 appearancekey,sleep:6000,themeimage:same,shot:thread-dark,\
                 tab:settings,sleep:1500,settingspage:appearance,sleep:1000,thememenu:paper,sleep:800,menuitem:1,sleep:1000,\
                 themeimage:shown,imageoverlay:40,sleep:800,themeimage:same,shot:slider-low,\
                 themeimage:remove,sleep:500,themeimage:none,shot:removed,themeeditor:save,sleep:1000,\
                 themeimage:none,tab:chats,sleep:1000,chat:{editschat},sleep:4000,shot:thread-without",
    },
    Scenario {
        name: "theme-publish-light",
        about: "a theme otd publishes, on Settings › Appearance: its file saved in the daemon's folder, made the \
                machine's default, edited, half written and mended while the app is in it; its CSS viewed, allowed \
                and asked about again after it changed; another theme chosen and kept over a daemon restart, then \
                a new default",
        open_task: false,
        open_plan: false,
        window: Some("1100x1300"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:appearance,sleep:1500,shot:before,sleep:2500,\
                 reveal:.theme-card:has(.theme-held),sleep:500,shot:published,sleep:2500,shot:default,sleep:2500,shot:edited,\
                 sleep:2500,reveal:.theme-broken,sleep:500,shot:half-written,sleep:2500,\
                 themecss:view,sleep:800,shot:view-css,themecss:allow,sleep:1000,shot:allowed,sleep:2500,\
                 reveal:.theme-card:has(.theme-held),sleep:500,shot:asks-again,theme:nord,sleep:800,\
                 daemon:stop,sleep:1000,daemon:start,sleep:6000,shot:choice-kept,sleep:2500,shot:new-default",
    },
    Scenario {
        name: "themes-phone",
        about: "Settings › Appearance in a 390 px window: every control of the theme cards, a published theme's CSS, the ⋯ menu, \
                the picker opened with Change theme, the editor with an image, Import theme, the CSS dialog and the \
                Delete question measured as a touch target with nothing to scroll sideways, and an exported theme",
        open_task: false,
        open_plan: false,
        window: Some("390x844"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:appearance,sleep:1500,fitstouch:.appearance-page,\
                 reveal:[data-row=ap-theme],sleep:500,shot:cards,sleep:2500,\
                 reveal:.theme-card:has(.theme-held),sleep:500,fitstouch:.appearance-page,\
                 reveal:.theme-card:has(.theme-held),sleep:500,shot:published,\
                 themecss:view,sleep:800,fitstouch:.modal,shot:view-css,themecss:allow,sleep:800,\
                 themechange,sleep:800,fitstouch:.theme-picker,themefilter:drac,sleep:600,shot:picker,themepick:escape,sleep:600,\
                 reveal:.theme-card:has([data-theme-id=paper]),sleep:500,thememenu:paper,sleep:800,shot:menu,fitstouch:.context-menu,menuitem:1,sleep:1000,\
                 imagefile:{root}/xtask/fixtures/verify-background.jpg,sleep:2000,\
                 themefield:text-muted=#C0B090,sleep:500,fitstouch:.appearance-page,\
                 reveal:[data-row=te-name],sleep:500,shot:editor,reveal:[data-row=te-text-muted],sleep:500,shot:editor-colors,\
                 reveal:#te-css-text,sleep:500,shot:editor-css,themeeditor:cancel,sleep:800,\
                 themeimport:open,sleep:800,fitstouch:.modal,shot:import,\
                 themefiles:{root}/crates/themes/fixtures/harbor-dark-color-theme.json+{root}/crates/themes/fixtures/harbor-light-color-theme.json,\
                 sleep:1000,fitstouch:.modal,shot:import-preview,themeimport:save,sleep:1200,\
                 reveal:.theme-card:has([data-theme-id=paper]),sleep:500,thememenu:paper,sleep:500,menuitem:3,sleep:1200,shot:exported,\
                 thememenu:paper,sleep:500,menuitem:5,sleep:800,fitstouch:.modal,shot:delete-asks",
    },
    Scenario {
        name: "theme-import-light",
        about: "Import theme on Settings › Appearance: a file that is no theme refused, a VS Code light and dark pair \
                previewed as two and imported as one, the same files again with Replace, a T3 Code theme, then \
                the imported code colors in the Files view",
        open_task: false,
        open_plan: false,
        window: Some("1100x1000"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:appearance,sleep:1000,themeimport:open,sleep:800,shot:choose,\
                 themefiles:{root}/crates/themes/fixtures/not-a-theme.json,sleep:1000,shot:not-a-theme,\
                 themepaste:hello,sleep:300,themeimport:read,sleep:500,shot:pasted-text,\
                 themefiles:{root}/crates/themes/fixtures/harbor-dark-color-theme.json+{root}/crates/themes/fixtures/harbor-light-color-theme.json,\
                 sleep:1000,shot:pair,themeimport:two,sleep:500,shot:pair-as-two,themeimport:one,sleep:300,\
                 themeimport:save,sleep:1200,shot:imported,\
                 themeimport:open,sleep:800,\
                 themefiles:{root}/crates/themes/fixtures/harbor-dark-color-theme.json+{root}/crates/themes/fixtures/harbor-light-color-theme.json,\
                 sleep:1000,shot:name-taken,themeimport:replace,sleep:500,shot:replace,themeimport:save,sleep:1000,\
                 themeimport:open,sleep:800,themefiles:{root}/crates/themes/fixtures/t3-export.json,sleep:1000,\
                 shot:t3-code,themeimport:cancel,sleep:500,\
                 tab:chats,sleep:1000,chat:{editschat},sleep:4000,pane:files,sleep:2000,fileopen:src/lib.rs,sleep:2000,\
                 fileedit,sleep:800,filetype:// Where a boat lies\\nfn berth() -> u32 {\\n    let _pier = \"north\";\\n    42\\n},\
                 sleep:500,filesave,sleep:2500,filedone,sleep:1500,shot:file-preview-light,\
                 appearancekey,sleep:6000,shot:file-preview-dark",
    },
    Scenario {
        name: "theme-picker",
        about: "Change theme and Change appearance: both in ⌘K, the picker opened from the composer and from \
                the terminal with ⌥⌘A, a theme previewed and put back with Esc, one kept for the side on screen and \
                one for both, then ⌥⇧⌘A from the composer and the terminal with its toast",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:2500,palettetype:change,sleep:1000,shot:palette,\
                 palettekey:escape,sleep:500,termtoggle,sleep:4000,shot:before,\
                 themekey:composer,sleep:800,themepick:down,sleep:300,themepick:down,sleep:800,shot:previewed,\
                 themepick:escape,sleep:800,shot:restored,\
                 themekey:terminal,sleep:800,themefilter:drac,sleep:800,shot:filtered,themepick:enter,sleep:800,\
                 termtype:echo typed-after-the-picker\\n,sleep:1200,shot:kept,\
                 themekey:composer,sleep:800,themefilter:nord,sleep:500,themepick:both,sleep:800,\
                 appearancekey:composer,sleep:1000,shot:appearance-next,\
                 appearancekey:terminal,sleep:1000,shot:appearance-after",
    },
    Scenario {
        name: "live-output",
        about: "a running turn's commands, opened: one that has printed nothing, showing only its \
                time, then one whose latest output lines follow it while it runs",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{slowchat},sleep:4000,\
                 activityline:1,sleep:800,activitystep:1,sleep:800,shot:quiet-step,\
                 sleep:24000,activitystep:2,sleep:1500,shot:live-output,\
                 sleep:4000,shot:live-output-later",
    },
    Scenario {
        name: "copy-table",
        about: "a reply with two tables, one wider than the window: then \
                each copied (this writes to the clipboard)",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{tableschat},sleep:5000,shot:tables,\
                 tabletext:1,sleep:600,shot:copied-text,sleep:2500,\
                 tableimage:2,sleep:700,shot:copied-image",
    },
    Scenario {
        name: "render-math",
        about: "a reply with math in every form, prices, a table and TeX that cannot be read: as text, then typeset \
                once Settings › Appearance's Render math is on; a formula found by its TeX, and all of it selected",
        open_task: false,
        open_plan: false,
        window: Some("1100x1100"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{mathchat},sleep:4000,shot:math-off,\
                 tab:settings,sleep:1500,settingspage:appearance,sleep:1500,reveal:[data-row=ap-render-math],rendermath,\
                 sleep:800,shot:setting,tab:chats,sleep:1500,chat:{mathchat},sleep:2500,shot:math-on,\
                 threadfindkey,sleep:600,threadfindtype:mc^2,sleep:2000,shot:found,threadfindesc,sleep:600,\
                 selectpage,sleep:600,shot:selected",
    },
    Scenario {
        name: "secret-request",
        about: "a thread whose agent asks for four secrets with the real request_secret: the card, a value typed, shown and saved, \
                one given as a 1Password reference (a fake `op`), one declined and one left when the turn is stopped, then the \
                lines they leave, the files in the thread's details, and Remove",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{secretaskchat},sleep:5000,shot:card,\
                 secretcard:type=made-up-stripe-value,sleep:500,shot:masked,secretcard:reveal,sleep:500,shot:shown,\
                 secretcard:save,sleep:3500,secretcard:type=op://Work/Missing/key,sleep:500,secretcard:save,sleep:2000,shot:not-found,\
                 secretcard:type=op://Work/Sentry/key,sleep:500,secretcard:save,sleep:4000,shot:next,\
                 secretcard:decline,sleep:3500,stopturn,sleep:3000,shot:lines,\
                 secretcard:remove,sleep:2000,shot:removed,secretcard:removefile,sleep:2000,shot:none-left",
    },
    Scenario {
        name: "pasted-keys",
        about: "made-up API keys pasted into the fixture thread's composer: chips and the other lines in the draft, one shown, renamed, two \
                of one name, Secure all with the reference it leaves, the same name again with Replace existing, Paste as is and its \
                question, ⇧⌘V; then a new thread whose first message names the key's file",
        open_task: false,
        open_plan: false,
        window: Some("1200x900"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,pastekeys:mix,sleep:1500,shot:chips,\
                 pastedkey:1,sleep:500,pastedkey:reveal,sleep:500,shot:shown,pastedkey:name=MY_KEY,sleep:800,\
                 pastekeys:again,sleep:1000,shot:same-name,pastedkey:3,sleep:500,pastedkey:replace,sleep:800,shot:replaced,\
                 pastedkey:secureall,sleep:2500,shot:secured,pastekeys:again,sleep:1000,shot:taken,\
                 pastedkey:asis,sleep:800,shot:as-is,pastedkey:confirm,sleep:1000,shot:as-text,\
                 tab:repositories,sleep:1000,openrepo:fixture,sleep:1000,newthreadin,sleep:2500,agent:scripted,sleep:1000,type:Say hello,sleep:800,pastekeys:one,sleep:1000,shot:new-thread,\
                 pastedkey:secureall,sleep:800,shot:marked,sendtap,sleep:6000,shot:sent,pastekeys:plain,sleep:1000,shot:plain",
    },
    Scenario {
        name: "add-secret",
        about: "a secret added by hand, with a fake `op`: /secret in the `/` menu, a whole `/secret NAME value` cleared into the sheet, a name \
                corrected, the value added in the fixture thread, then a 1Password reference from the + menu; then a new thread with one of \
                each from ⌘K, whose first message names the files",
        open_task: false,
        open_plan: false,
        window: Some("1200x900"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:5000,type:Charge a card /sec,sleep:800,shot:slash-menu,\
                 secretsheet:slash,sleep:800,shot:sheet,secretsheet:cancel,sleep:500,\
                 secretsheet:command=/secret stripe-key made-up-stripe-value,sleep:1000,shot:value-cleared,\
                 secretsheet:value=made-up-stripe-value,sleep:500,shot:typed,secretsheet:add,sleep:2500,shot:added,\
                 plusmenu,sleep:500,shot:plus-menu,secretsheet:plus,sleep:800,secretsheet:name=SENTRY_TOKEN,\
                 secretsheet:value=op://Work/Missing/key,sleep:500,secretsheet:check,sleep:2000,shot:not-found,\
                 secretsheet:value=op://Work/Sentry/key,sleep:500,shot:reference,secretsheet:add,sleep:3000,shot:both-added,\
                 tab:repositories,sleep:1000,openrepo:fixture,sleep:1000,newthreadin,sleep:2500,agent:scripted,sleep:1000,type:Say hello,sleep:800,\
                 palettetype:add a secret,sleep:800,shot:palette,palettekey:enter,sleep:1000,secretsheet:name=STRIPE_KEY,\
                 secretsheet:value=made-up-stripe-value,sleep:500,secretsheet:add,sleep:800,\
                 plusmenu,sleep:500,secretsheet:plus,sleep:800,secretsheet:name=SENTRY_TOKEN,\
                 secretsheet:value=op://Work/Sentry/key,sleep:500,secretsheet:add,sleep:800,shot:new-thread,sendtap,sleep:6000,shot:sent",
    },
    Scenario {
        name: "add-secret-phone",
        about: "the same sheet in a paired client at phone width, as in the iOS app: from the + menu, a value typed and added, and \
                /secret with a value cleared",
        open_task: false,
        open_plan: false,
        window: Some("390x844"),
        remote: true,
        bundled: false,
        script: "sleep:2500,tab:plans,sleep:1500,tab:chats,sleep:1500,chat:{visualchat},sleep:5000,plusmenu,sleep:500,shot:plus-menu,\
                 secretsheet:plus,sleep:1000,shot:sheet,fitstouch:.secret-sheet,secretsheet:name=STRIPE_KEY,secretsheet:value=made-up-stripe-value,\
                 sleep:500,shot:typed,secretsheet:add,sleep:3000,shot:added,\
                 secretsheet:command=/secret MAIL_PASSWORD made-up-mail-value,sleep:1000,shot:value-cleared",
    },
    Scenario {
        name: "pasted-key-card",
        about: "a key pasted into the composer while the agent waits for a secret: it goes in the card's empty field, unsent; a second one, \
                with the field taken, becomes a chip",
        open_task: false,
        open_plan: false,
        window: Some("1200x900"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{secretaskchat},sleep:5000,pastekeys:one,sleep:1000,shot:in-the-card,\
                 pastekeys:again,sleep:1000,shot:second-is-a-chip",
    },
    Scenario {
        name: "secret-request-offline",
        about: "the same card when the daemon goes away with a value typed: it says nothing is sent, and the value is not queued",
        open_task: false,
        open_plan: false,
        window: Some("1200x900"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{secretaskchat},sleep:5000,secretcard:type=made-up-stripe-value,sleep:500,\
                 daemon:stop,connwait:offline,sleep:1000,shot:offline,daemon:start,connwait:online,sleep:4000,shot:back",
    },
    Scenario {
        name: "secret-request-phone",
        about: "the same card in a paired client of the daemon at phone width, as in the iOS app: Needs you with Open thread, the card, \
                a value saved, and one declined",
        open_task: false,
        open_plan: false,
        window: Some("390x844"),
        remote: true,
        bundled: false,
        script: "sleep:2500,tab:plans,sleep:1500,tab:chats,sleep:1500,cmdrun:sheet,sleep:1500,shot:needs-you,\
                 chat:{secretaskchat},sleep:4000,shot:card,fitstouch:.secret-form,secretcard:type=made-up-stripe-value,sleep:500,shot:typed,\
                 secretcard:save,sleep:4000,shot:saved,secretcard:decline,sleep:4000,shot:declined",
    },
    Scenario {
        name: "broadcast-mode",
        about: "a thread titled, run and answered with made-up emails, addresses, keys and prices: as it is, then with \
                Settings › Appearance's Broadcast mode on: the reply, the commands' output, the diff beside it, all of \
                it selected, a pasted message, a narrow window, and off again from ⌘K with nothing left hidden",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{secretschat},sleep:5000,broadcasting:off,shot:before,\
                 tab:settings,sleep:1500,settingspage:appearance,sleep:1500,reveal:[data-row=ap-broadcast],broadcast,\
                 sleep:800,shot:setting,tab:chats,sleep:1500,broadcasting:on,shot:threads,\
                 chat:{secretschat},sleep:2500,broadcasting:on,shot:reply,\
                 activityline:1,sleep:800,activitystep:1,sleep:500,activitystep:2,sleep:800,shot:steps,\
                 pastecomposer:Ask ada@example.com for password=hunter2 and pay $40.00 today,sleep:800,shot:composer,\
                 pane:filessplit,sleep:2500,fileopen:src/config.py,sleep:2500,shot:file,\
                 selectpage,sleep:600,shot:selected,\
                 pane:changes,sleep:2500,shot:diff,\
                 window:520x900,sleep:1200,shot:narrow,window:1400x1000,sleep:1200,\
                 palettetype:broadcast,sleep:800,shot:palette,palettekey:enter,sleep:1500,broadcasting:off,shot:off-again",
    },
    Scenario {
        name: "panel-animations",
        about: "panel animations at 400 ms: the sidebar, the terminal, a plan's and a thread's details and a tab beside it slide open \
                and closed, a quick double toggle ends where it began, and a command in the terminal counts one \
                resize for each change of its size; then the same at 0 ms, with no slide",
        open_task: false,
        open_plan: true,
        window: Some("1400x900"),
        remote: false,
        bundled: false,
        script: "sleep:1000,newtab,sleep:800,tab:settings,sleep:1500,settingspage:appearance,sleep:1000,reveal:[data-row=ap-panels],panelms:400,sleep:500,\
                 shot:setting,selecttab:1,sleep:1000,closetab:2,sleep:800,\
                 panelwatch,plandetails,sleep:900,panelslid:1,shot:plan-details-closed,plandetails,sleep:900,panelslid:2,\
                 tab:chats,sleep:1000,chat:Fixture thread,sleep:2000,newterm,sleep:4000,termtoggle,sleep:800,\
                 termsend:clear; perl -E '$|=1;$SIG{WINCH}=sub{say \"resize \".++$n};sleep 9 while 1'\\n,sleep:1500,\
                 panelwatch,sidebar:hide,sleep:900,panelslid:1,shot:sidebar-hidden,\
                 sidebar:show,sleep:900,panelslid:2,termtoggle,sleep:900,panelslid:3,shot:terminal-hidden,\
                 termtoggle,sleep:900,panelslid:4,termtoggle,termtoggle,sleep:1200,panelslid:5,\
                 chatdrawer,sleep:900,panelslid:6,chatdrawer,sleep:900,panelslid:7,shot:slid,\
                 termtoggle,sleep:900,sidebar:hide,sleep:900,termtoggle,sleep:900,panelslid:10,shot:terminal-opened-wider,\
                 sidebar:show,sleep:900,\
                 newtab,sleep:800,tab:usage,sleep:1500,selecttab:1,sleep:1500,panelwatch,\
                 tabmenu:2,sleep:600,menuitem:2,sleep:900,panelslid:1,shot:split,\
                 paneclose,sleep:900,panelslid:2,shot:split-closed,\
                 selecttab:1,tab:settings,sleep:1500,settingspage:appearance,sleep:1000,panelms:0,sleep:500,tab:chats,sleep:1000,\
                 chat:Fixture thread,sleep:1500,panelwatch,sidebar:hide,sleep:700,sidebar:show,sleep:700,\
                 termtoggle,sleep:700,termtoggle,sleep:700,chatdrawer,sleep:700,chatdrawer,sleep:700,panelslid:0,shot:at-zero",
    },
    Scenario {
        name: "step-diff",
        about: "a thread whose agent edited files: each edit step's Open diff, one on an unchanged \
                file saying so, then one of a Codex step's files opening the changes at it",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{editschat},sleep:5000,\
                 activityline:1,sleep:800,shot:step-links,\
                 stepdiff:4,sleep:1500,shot:no-change,\
                 stepdiff:2,sleep:1500,shot:diff-open",
    },
    Scenario {
        name: "turn-changes",
        about: "a thread whose agent edited files: the finished turn's View changes link, opening \
                the changes beside the chat on that turn's base (This turn)",
        open_task: false,
        open_plan: false,
        window: Some("1400x800"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{editschat},sleep:5000,\
                 shot:link,turnchanges:1,sleep:2500,shot:turn-diff",
    },
    Scenario {
        name: "auto-open-changes",
        about: "Open changes when a turn edits files: a thread on the chat alone, the setting \
                turned on, then an edit turn finishing: the changes open beside the chat on \
                that turn's base",
        open_task: false,
        open_plan: false,
        window: Some("1400x800"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{editschat},sleep:5000,shot:before,\
                 autoopenchanges:on,send:scripted-edits,sleep:7000,shot:auto-opened",
    },
    Scenario {
        name: "files-view",
        about: "a thread's Files view beside the chat: the tree, a file opened highlighted with \
                its line numbers, Edit with a changed line, Save, and Show ignored files",
        open_task: false,
        open_plan: false,
        window: Some("1400x800"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{editschat},sleep:5000,pane:filessplit,sleep:2500,\
                 shot:files-tree,fileopen:src/lib.rs,sleep:2500,shot:files-viewer,fileedit,\
                 sleep:800,filetype:fn main() {}\\n// edited here,sleep:800,shot:files-editing,\
                 filesave,sleep:2500,shot:files-saved,fileignored,sleep:2000,shot:files-ignored",
    },
    Scenario {
        name: "file-download",
        about: "a file opened in the Files view and saved with Save a copy: the copy is written \
                to the sandbox's saved folder (OT_APP_SAVE_DIR stands in for the save panel) and \
                the toast says so",
        open_task: false,
        open_plan: false,
        window: Some("1400x800"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{editschat},sleep:5000,pane:filessplit,sleep:2500,\
                 fileopen:src/lib.rs,sleep:2500,shot:download-viewer,filecopy,sleep:2500,\
                 shot:download-saved",
    },
    Scenario {
        name: "file-quote",
        about: "a file's lines picked in the Files view beside the chat: Quote adds a chip with \
                the path and range, a comment on a line adds a comment chip",
        open_task: false,
        open_plan: false,
        window: Some("1400x800"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{editschat},sleep:5000,pane:filessplit,sleep:2500,\
                 fileopen:src/lib.rs,sleep:2500,fileline:1,fileextend:2,sleep:800,\
                 shot:file-picked,filequote,sleep:1000,shot:file-quoted,fileline:1,\
                 filenote:Why is this here?,sleep:500,filecomment,sleep:1000,shot:file-commented",
    },
    Scenario {
        name: "file-chip",
        about: "a sent message with an @file and an @folder chip: clicking the file chip opens it \
                in the Files view beside the chat, clicking the folder chip shows that folder in \
                the tree, and a chip outside the thread's checkouts says so in a toast",
        open_task: false,
        open_plan: false,
        window: Some("1400x800"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{editschat},sleep:5000,type:Look at @src/lib.rs and @src/ please,\
                 sleep:1500,sendtap,sleep:5000,scroll:bottom,sleep:1000,shot:chips-sent,\
                 fileopen:src/lib.rs,sleep:2500,shot:chip-file-opened,fileopen:src/,sleep:2000,\
                 shot:chip-folder-shown,fileopen:/etc/hosts,sleep:800,shot:chip-outside",
    },
    Scenario {
        name: "chat-commits",
        about: "a thread's Changes view on the Commits tab: the list headed by its scope, one \
                commit's read-only diff, and the next (older) commit",
        open_task: false,
        open_plan: false,
        window: Some("1400x800"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{editschat},sleep:5000,pane:changes,sleep:1500,\
                 commitstab,sleep:2000,shot:commit-list,commitpick:1,sleep:2000,shot:commit-diff,\
                 commitstep:next,sleep:2000,shot:commit-next",
    },
    Scenario {
        name: "changes-keys",
        about: "the real keys in a thread's Changes view: ⌘F after a click on the diff opens its \
                find bar (not the thread's), then [ and ] step through commits",
        open_task: false,
        open_plan: false,
        window: Some("1400x800"),
        remote: false,
        bundled: false,
        script: "{branchchat}tab:chats,sleep:8000,chat:scripted-edits,sleep:5000,pane:changes,sleep:2000,\
                 changesfindkey,sleep:800,changesfindtype:scripted,sleep:2000,shot:find-key,\
                 changesfindclose,commitstab,sleep:2000,commitpick:1,sleep:2000,shot:commit-1,\
                 commitkey:next,sleep:2000,shot:commit-key-next,commitkey:previous,sleep:2000,\
                 shot:commit-key-previous",
    },
    Scenario {
        name: "files-keys",
        about: "the Files editor's ⌘S, then a save conflict (the file changed on disk by the \
                terminal): Copy my edit, then Overwrite, then Reload",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{editschat},sleep:5000,pane:filessplit,sleep:2500,\
                 fileopen:src/lib.rs,sleep:2500,fileedit,sleep:800,filetype:fn main() {}\\n// mine,\
                 sleep:800,filesavekey,sleep:2500,shot:saved-by-key,newterm,sleep:6000,panel:260,\
                 termsend:echo '// changed on disk' >> src/lib.rs\\n,sleep:3000,\
                 filetype:fn main() {}\\n// second,sleep:800,filesavekey,sleep:2500,shot:conflict,\
                 fileconflict:copy,sleep:2000,shot:conflict-copy,fileedit,sleep:800,\
                 filetype:fn main() {}\\n// third,termsend:echo '// again' >> src/lib.rs\\n,sleep:3000,\
                 filesavekey,sleep:2500,fileconflict:overwrite,sleep:2500,shot:overwritten,\
                 filetype:fn main() {}\\n// fourth,\
                 termsend:echo '// once more' >> src/lib.rs\\n,sleep:3000,filesavekey,sleep:2500,\
                 fileconflict:reload,sleep:2500,shot:reloaded",
    },
    Scenario {
        name: "diffs-narrow",
        about: "Changes, Commits and Files in a 520 px window",
        open_task: false,
        open_plan: false,
        window: Some("520x800"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{editschat},sleep:5000,pane:changes,sleep:2000,\
                 shot:changes-narrow,commitstab,sleep:2000,shot:commits-narrow,pane:filessplit,\
                 sleep:2500,fileopen:src/lib.rs,sleep:2500,shot:files-narrow",
    },
    Scenario {
        name: "changes-find",
        about: "a thread's Changes view with the find bar (⌘F): a query over every file, the \
                match counted and marked, stepped to the next file, in a folded file opened for \
                its match, then closed",
        open_task: false,
        open_plan: false,
        window: Some("1400x800"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{editschat},sleep:5000,pane:changes,sleep:1500,\
                 changesfind,changesfindtype:r,sleep:1000,shot:find,\
                 changesfindnext,sleep:800,shot:find-next,\
                 diffoptions:collapsed,changesfindnext,sleep:800,shot:find-collapsed,\
                 changesfindclose,sleep:800,shot:find-closed",
    },
    Scenario {
        name: "diff-options",
        about: "a thread's Changes view with View options: split beside unified, the colourblind \
                palette, whitespace hidden, files folded, and split in a narrow window drawing \
                unified",
        open_task: false,
        open_plan: false,
        window: Some("1400x800"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{editschat},sleep:5000,pane:changes,sleep:1500,\
                 shot:unified,diffoptions:split,sleep:1500,shot:split,\
                 diffoptions:split+colourblind,sleep:1000,shot:split-colourblind,\
                 diffoptions:split+hidewhitespace+collapsed,sleep:2000,shot:collapsed,\
                 diffoptions:split,window:520x800,sleep:1500,shot:split-narrow",
    },
    Scenario {
        name: "context-overflow",
        about: "a real local model (Ollama at 127.0.0.1:11500, a 12288-token window) overflowing \
                its context: the turn is retried in a fresh session",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,newthread,sleep:15000,agent:local,sleep:2000,\
                 choosemodel:qwen3.5:latest,sleep:1000,targetsopen,sleep:1500,targetgroup,sleep:1000,targetpick:1,sleep:1000,shot:ready,\
                 send:Remember this: the code word is PELICAN-7. Here is some padding: alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango Reply with just ok.,sleep:90000,shot:turn-1,\
                 send:What was the code word I asked you to remember? Ignore this padding: alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quenby romeo sierra tango,sleep:240000,shot:overflow-retry,sleep:200000,shot:answer",
    },
    Scenario {
        name: "model-picker",
        about: "the composer's model picker, opened from the model chip on the Threads tab",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,modelpicker,sleep:800,shot:model-picker",
    },
    Scenario {
        name: "model-picker-room",
        about: "the model picker in windows of several sizes: beside, below, above and over its chip, the tight \
                layout, and its states for an agent not set up, no match and a fixed effort",
        open_task: false,
        open_plan: false,
        window: Some("930x440"),
        remote: false,
        bundled: false,
        script: "tab:repositories,sleep:800,openrepo:fixture,sleep:800,newthreadin,sleep:1500,modelpicker,sleep:500,\
                 shot:beside-930x440,modelpanel:right:full:3,\
                 modelsearch:opencode,sleep:500,shot:beside-long-list,modelpanel:right:full:4,\
                 modelpick:close,sleep:400,modelpicker,sleep:500,\
                 modelpick:effortright,sleep:400,shot:effort-stepped,modelpick:effortleft,sleep:300,\
                 window:930x900,sleep:500,modelpanel:below:full:3,shot:below-930x900,\
                 window:800x440,sleep:500,modelpanel:over:full:3,shot:over-800x440,\
                 window:930x330,sleep:500,modelpanel:right:tight:2,shot:tight-930x330,\
                 window:720x220,sleep:500,modelpanel:over:tight:0,shot:tight-scrolls-720x220,\
                 window:930x440,sleep:500,modelsearch:copilot,sleep:400,modelpick:first,sleep:500,shot:fixed-effort,\
                 modelpick:notready,sleep:400,shot:not-set-up,\
                 modelsearch:zzz,sleep:500,shot:no-match,modelpick:clear,sleep:400,modelpick:2,sleep:400,modelpanel:right:full:3,\
                 modelpick:close,sleep:400,window:1100x800,tab:chats,sleep:1000,chat:Fixture thread,sleep:1500,\
                 modelpicker,sleep:500,modelpanel:above:full:3,shot:above-in-a-thread",
    },
    Scenario {
        name: "model-picker-touch",
        about: "the model picker on touch screens: a tablet's taller rows, a phone's sheet, and the sheet on the \
                on-screen keyboard while searching",
        open_task: false,
        open_plan: false,
        window: Some("768x900"),
        remote: false,
        bundled: false,
        script: "popovertouch,tab:repositories,sleep:800,openrepo:fixture,sleep:800,newthreadin,sleep:1500,modelpicker,sleep:500,\
                 modelpanel:below:full:3,fitstall:.model-rail,fitstall:.model-foot,shot:tablet,\
                 window:390x844,sleep:700,modelpanel:sheet:sheet:3,fitstall:.model-foot,shot:phone,\
                 modelpick:4,sleep:400,shot:phone-other-agent,fitstall:.model-pills,popoverkeyboard:336,sleep:400,modelsearch:o,sleep:600,\
                 modelpanel:sheet:sheet:2,shot:phone-keyboard-search,popovertouch,modelsearch:zzz,sleep:500,shot:phone-no-match",
    },
    Scenario {
        name: "anchored-popovers",
        about: "the other popovers that open from their own button, in a short window: the plus menu, access, \
                the folder and worktree pickers, a project filter, a setting's layers and a pull request filter",
        open_task: false,
        open_plan: false,
        window: Some("930x440"),
        remote: false,
        bundled: false,
        script: "tab:repositories,sleep:800,openrepo:fixture,sleep:800,newthreadin,sleep:1500,\
                 plusmenu,sleep:400,popoverfits:.plus-menu,shot:plus,hover:.plus-menu [role=menuitem],sleep:900,shot:plus-tip,menuoutside,sleep:300,\
                 accessmenu,sleep:400,popoverfits:.access-popover,shot:access,menuoutside,sleep:300,\
                 targetsopen,sleep:500,popoverfits:.target-picker,shot:folders,menuoutside,sleep:300,\
                 worktreemenu,sleep:500,popoverfits:.target-picker,shot:worktree,menuoutside,sleep:300,\
                 tab:plans,sleep:1000,projectfilter,sleep:500,popoverfits:.popover-list,shot:project-filter,menuoutside,sleep:300,\
                 tab:settings,sleep:800,settingspage:source-control,sleep:1200,layers:sourceControl.draft,sleep:800,\
                 popoverfits:.ws-layers-popover,shot:layers,menuoutside,sleep:300,\
                 tab:pullrequests,sleep:4000,prfilter:state,sleep:500,popoverfits:.prs-pop,shot:pull-request-filter",
    },
    Scenario {
        name: "folder-picker",
        about: "a new thread's folder picker over two repositories of folders with long names: picked rows on top, \
                ticking by key and by press, Start here, a search by branch and by path, the limit, and a narrow window",
        open_task: false,
        open_plan: false,
        window: Some("1100x800"),
        remote: false,
        bundled: false,
        script: "tab:repositories,sleep:800,openrepo:fixture,sleep:800,newthreadin,sleep:1500,\
                 targetsopen,sleep:500,popoverfits:.folder-picker,shot:one-picked,\
                 targetkey:down,targetkey:down,targetkey:down,sleep:300,shot:highlighted,targetkey:space,sleep:100,shot:just-ticked,\
                 sleep:1500,targetsearch:browser,sleep:500,shot:search,targetpick:3,sleep:1700,shot:search-ticked,\
                 targetsearch:ot-verify/wt,sleep:500,shot:search-path,targetsearch:monorepo,sleep:500,targetpick:4,sleep:1700,\
                 targetstart:1,sleep:500,targetsearch:,sleep:500,popoverfits:.folder-picker,shot:limit,\
                 window:340x700,sleep:900,shot:narrow,targetsearch:button,sleep:500,shot:narrow-search,targetsearch:,sleep:300,\
                 window:1100x800,sleep:600,targetpick:1,sleep:500,shot:unticked",
    },
    Scenario {
        name: "folder-picker-touch",
        about: "that picker on touch screens: a tablet's taller rows and a phone's sheet, with a search on its \
                on-screen keyboard",
        open_task: false,
        open_plan: false,
        window: Some("768x900"),
        remote: false,
        bundled: false,
        script: "popovertouch,tab:repositories,sleep:800,openrepo:fixture,sleep:800,newthreadin,sleep:1500,\
                 targetsopen,sleep:500,targetpick:3,sleep:1700,popoverfits:.folder-picker,shot:tablet,\
                 window:390x844,sleep:900,popoverfits:.folder-picker,fitstall:.picked-targets,fitstall:.target-groups,shot:phone,targetstart:1,sleep:500,\
                 popoverkeyboard:336,sleep:400,targetsearch:performance,sleep:600,popoverfits:.folder-picker,shot:phone-search",
    },
    Scenario {
        name: "default-access",
        about: "Settings › Permissions with a repository's default mode, and a new thread saying \
                where its mode came from",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:800,permissions,sleep:1200,shot:permissions-global,\
                 permissionscope:2,sleep:800,defaultaccess:auto,sleep:1200,\
                 shot:permissions-repository,tab:chats,sleep:1000,newthread,sleep:1500,accessmenu,sleep:800,\
                 shot:new-thread-access",
    },
    Scenario {
        name: "thread-defaults",
        about: "Settings › Threads at All repositories with this device's rows, then a project given \
                a default agent, model and effort and automatic resume, its repository inheriting \
                them, a new thread there starting on that agent, and one whose default agent \
                this computer does not have saying it starts on the device's choice",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:800,settingspage:threads,sleep:1500,shot:threads-global,scopepicker,sleep:500,scoperow:2,sleep:1500,\
                 defaultagent:codex,sleep:1000,defaulteffort:high,sleep:1000,settingsswitch:1,\
                 sleep:1200,shot:threads-project,scopepicker,sleep:500,scoperow:4,sleep:1500,\
                 shot:threads-repository,scopepicker,sleep:500,scoperow:2,sleep:1200,\
                 defaultagent:gone,sleep:1200,shot:threads-missing-agent,tab:repositories,\
                 sleep:1000,openrepo:fixture,sleep:1000,newthreadin,sleep:2000,shot:new-thread-fallback,\
                 tab:settings,sleep:800,settingspage:threads,sleep:1500,defaultagent:codex,sleep:1000,\
                 defaulteffort:high,sleep:1200,tab:repositories,sleep:1000,openrepo:fixture,sleep:1000,\
                 newthreadin,sleep:2000,modelpicker,sleep:800,shot:new-thread-default-agent",
    },
    Scenario {
        name: "agent-switches",
        about: "Settings › Agents at All repositories, then Claude Code turned off for a \
                project: its switch there and on the project's repository, a thread on it in that \
                repository saying why it cannot send, and the model picker without it",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:800,settingspage:agent-clis,sleep:3500,shot:agents-global,scopepicker,\
                 sleep:500,scoperow:2,sleep:1500,settingsswitch:2,sleep:1500,shot:agents-project,\
                 scopepicker,sleep:500,scoperow:4,sleep:1500,shot:agents-repository,tab:chats,\
                 sleep:1500,chat:Fixture thread,sleep:2500,shot:thread-refused,modelpicker,\
                 sleep:1000,shot:picker-without-it",
    },
    Scenario {
        name: "project-settings",
        about: "a project's Settings link opening the scoped pages on it: the scope bar's popover, \
                a worktree setting and a default permission mode of its own, both shown on its \
                repository as coming from the project, and the project's reset",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:projects,sleep:1000,ctxopen:Verification,sleep:800,shot:project-page,\
                 projectsettings,sleep:1500,scopepicker,sleep:800,shot:scope-picker,scoperow:2,\
                 sleep:800,settingsswitch:1,sleep:1500,shot:project-worktrees,\
                 permissions,sleep:1200,defaultaccess:supervised,sleep:1200,\
                 shot:project-permissions,settingspage:source-control,sleep:1500,settingsswitch:6,\
                 sleep:1200,scopepicker,sleep:500,scoperow:4,sleep:1500,\
                 shot:repository-source-control,permissions,sleep:1500,\
                 shot:repository-permissions,settingspage:worktrees,sleep:1500,\
                 shot:repository-worktrees,settingspage:issues,sleep:1500,\
                 shot:repository-issues,settingspage:worktrees,sleep:1000,scopepicker,sleep:500,\
                 scoperow:2,sleep:1200,scopereset,sleep:1500,shot:project-reset",
    },
    Scenario {
        name: "project-pin-archive",
        about: "a second project pinned with \u{21e7}\u{2318}P in the Plans project filter and shown first there, in \
                the Projects list, \u{2318}K, the Threads filter and sections and the automation editor; the \
                fixture project archived with an enabled automation (the dialog counts it), gone from \
                those, its thread still open, then the Archived tab and Unarchive",
        open_task: false,
        open_plan: false,
        window: Some("1100x800"),
        remote: false,
        bundled: false,
        script: "tab:projects,sleep:1000,newproject:Zebra notes,sleep:2000,\
                 tab:automations,sleep:1500,newautomation:new,sleep:2500,schedname:Morning triage,\
                 schedprompt:Read the open issues,schedrepo:fixture,sleep:1000,schedsave:now,sleep:2500,\
                 tab:plans,sleep:1500,projectfilter,sleep:800,shot:picker-unpinned,\
                 poparrow:2,sleep:400,pinkey,sleep:1200,shot:picker-pinned,poppick:1,sleep:600,\
                 projectfilter,sleep:800,shot:picker-reopened,poppick:1,sleep:600,\
                 tab:projects,sleep:1200,shot:list-pinned,pinkey:2,sleep:1200,shot:list-both-pinned,\
                 openpalette,sleep:1000,shot:palette,palettekey:escape,sleep:500,\
                 tab:chats,sleep:1500,grouping:project,sleep:800,shot:threads-sections,\
                 projectfilter,sleep:800,shot:threads-filter,poppick:1,sleep:600,\
                 tab:automations,sleep:1200,newautomation:new,sleep:2000,shot:automation-editor,\
                 tab:projects,sleep:1000,ctxopen:Verification,sleep:1000,moremenu,sleep:500,shot:more-menu,\
                 moreitem:2,sleep:800,shot:archive-dialog,archiveproject,sleep:1500,shot:archived-page,\
                 tab:projects,sleep:1200,shot:list-after,projectstab:4,sleep:800,shot:archived-tab,\
                 tab:chats,sleep:1500,shot:threads-after,projectfilter,sleep:800,shot:filter-after,poppick:1,\
                 sleep:600,chat:Fixture thread,sleep:2500,shot:thread-after,\
                 tab:projects,sleep:1000,projectstab:4,sleep:800,ctxopen:Verification,sleep:1000,\
                 unarchiveproject,sleep:1500,shot:unarchived",
    },
    Scenario {
        name: "setting-layers",
        about: "the inheritance inspector: a setting set at All repositories, a project and a \
                repository with every layer shown, a click that moves the scope to the project, \
                Reset all asking with the count and done, then a worktree setting's layers",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:800,settingspage:source-control,sleep:1500,settingsswitch:6,sleep:1200,\
                 scopepicker,sleep:500,scoperow:2,sleep:1500,settingsswitch:6,sleep:1200,\
                 scopepicker,sleep:500,scoperow:4,sleep:1500,settingsswitch:6,sleep:1200,\
                 layers:sourceControl.draft,sleep:1000,shot:layers-repository,layersoverride:1,\
                 sleep:1500,shot:layers-scope-moved,layers:sourceControl.draft,sleep:1000,\
                 layersreset,sleep:800,shot:layers-reset-confirm,layersreset,sleep:1500,\
                 shot:layers-reset-done,layersescape,sleep:500,settingspage:worktrees,sleep:1500,\
                 settingsswitch:2,sleep:1200,layers:worktrees.deleteWithDeleted,sleep:1000,\
                 shot:layers-worktree,layersescape,sleep:500,settingspage:threads,sleep:1500,\
                 layers:chat.defaultAgent,sleep:1000,shot:layers-threads",
    },
    Scenario {
        name: "branch-naming",
        about: "Settings › Worktrees' branch naming: the example names under Generated, Semantic and \
                Custom (whose instructions field shows only then), a branch prefix of the user's own \
                changing them, then a thread started in a new worktree under Semantic, with the \
                scripted driver as the text model: its details show its fix/ branch",
        open_task: false,
        open_plan: false,
        window: Some("1280x860"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:800,settingspage:worktrees,sleep:1500,\
                 reveal:[data-setting=\"setting-branches\"],sleep:500,shot:generated,\
                 branchprefix:team,sleep:1200,shot:generated-own-prefix,\
                 branchnaming:custom,sleep:1200,shot:custom-empty,\
                 branchinstructions:Start with my initials ms and the area it touches,sleep:1200,\
                 shot:custom,branchnaming:semantic,sleep:1200,shot:semantic,\
                 tab:repositories,sleep:1000,openrepo:fixture,sleep:1000,newthreadin,sleep:2500,\
                 agent:scripted,sleep:800,worktreemenu,sleep:800,targetpick:1,sleep:800,\
                 shot:new-thread-worktree,worktreemenu,sleep:500,\
                 send:scripted-reply parser,sleep:9000,shot:thread-branch",
    },
    Scenario {
        name: "sparse-checkout",
        about: "Settings › Worktrees' Sparse checkout: a path outside the repository refused, then \
                the fixture's own pattern file, a thread in a new worktree whose Files view holds \
                only what it matches, and a file that is not in the commit: a full worktree and \
                the notice why",
        open_task: false,
        open_plan: false,
        window: Some("1280x860"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:800,settingspage:worktrees,sleep:1500,worktreesadvanced,sleep:500,\
                 startfromremote:off,sleep:800,sparsepatterns:../patterns,sleep:1200,\
                 reveal:.ws-layers-btn[data-setting-key=\"worktrees.sparsePatternsPath\"],sleep:500,shot:refused,\
                 sparsepatterns:.sparse-checkout,sleep:1200,shot:set,\
                 tab:repositories,sleep:1000,openrepo:fixture,sleep:1000,newthreadin,sleep:2500,\
                 agent:scripted,sleep:800,worktreemenu,sleep:800,targetpick:1,sleep:800,\
                 worktreemenu,sleep:500,send:scripted-reply parser,sleep:9000,\
                 pane:filessplit,sleep:2500,shot:sparse-thread,\
                 tab:settings,sleep:800,settingspage:worktrees,sleep:1500,sparsepatterns:config/gone,sleep:1200,\
                 tab:repositories,sleep:1000,openrepo:fixture,sleep:1000,newthreadin,sleep:2500,\
                 agent:scripted,sleep:800,worktreemenu,sleep:800,targetpick:1,sleep:800,\
                 worktreemenu,sleep:500,send:scripted-reply parser,sleep:9000,\
                 pane:filessplit,sleep:2500,shot:full-thread-notice",
    },
    Scenario {
        name: "fast-clone",
        about: "Settings › Worktrees' Fast worktree clone turned on, a thread in a new worktree made \
                that way with all its files, and Settings › Storage counting the cache",
        open_task: false,
        open_plan: false,
        window: Some("1280x860"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:800,settingspage:worktrees,sleep:1500,worktreesadvanced,sleep:500,\
                 startfromremote:off,sleep:800,fastclone:on,sleep:1200,\
                 reveal:.ws-layers-btn[data-setting-key=\"worktrees.fastClone\"],sleep:500,shot:on,\
                 tab:repositories,sleep:1000,openrepo:fixture,sleep:1000,newthreadin,sleep:2500,\
                 agent:scripted,sleep:800,worktreemenu,sleep:800,targetpick:1,sleep:800,\
                 worktreemenu,sleep:500,send:scripted-reply parser,sleep:9000,\
                 pane:filessplit,sleep:2500,shot:cloned-thread,\
                 tab:settings,sleep:800,settingspage:storage,sleep:2000,shot:storage",
    },
    Scenario {
        name: "prepare-worktree",
        about: "Settings › Worktrees' Prepare worktrees while you type turned on, a first message \
                typed for a new worktree and left for a moment, then sent: its thread in that \
                worktree, on the branch it would have had without",
        open_task: false,
        open_plan: false,
        window: Some("1280x860"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:800,settingspage:worktrees,sleep:1500,worktreesadvanced,sleep:500,\
                 startfromremote:off,sleep:800,preparetyping:on,sleep:1200,\
                 reveal:.ws-layers-btn[data-setting-key=\"worktrees.prepareWhileTyping\"],sleep:500,shot:on,\
                 tab:repositories,sleep:1000,openrepo:fixture,sleep:1000,newthreadin,sleep:2500,\
                 agent:scripted,sleep:800,worktreemenu,sleep:800,targetpick:1,sleep:800,\
                 worktreemenu,sleep:500,type:scripted-reply parser,sleep:4000,shot:typed,\
                 sendtap,sleep:7000,shot:thread",
    },
    Scenario {
        name: "auto-pull",
        about: "a repository three commits behind its upstream: its page before, Settings › Source \
                control's Automatically pull the default branch turned on, the page after with the \
                commits it got, then Pull now with a file git does not know in the checkout",
        open_task: false,
        open_plan: false,
        window: Some("1280x860"),
        remote: false,
        bundled: false,
        script: "tab:repositories,sleep:1000,openrepo:fixture,sleep:2000,\
                 reveal:[data-section=\"default-branch\"],sleep:500,shot:before,\
                 tab:settings,sleep:800,settingspage:source-control,sleep:1500,autopull:on,sleep:3000,\
                 reveal:.ws-layers-btn[data-setting-key=\"sourceControl.autoPull\"],sleep:500,shot:setting,\
                 tab:repositories,sleep:1000,openrepo:fixture,sleep:2000,\
                 reveal:[data-section=\"default-branch\"],sleep:500,shot:updated,\
                 pullnow,sleep:3000,shot:skipped",
    },
    Scenario {
        name: "slim-worktree",
        about: "a thread's worktree with an edit, unused for days: Preview cleanup listing it as kept \
                with the packages and caches it would free, Clean up now freeing them beside the \
                refusal, the cleanup log, and the thread's notice to install packages again",
        open_task: false,
        open_plan: false,
        window: Some("1280x860"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:800,settingspage:worktrees,sleep:1500,startfromremote:off,sleep:800,\
                 inactivedays:2,sleep:1000,\
                 tab:repositories,sleep:1000,openrepo:fixture,sleep:1000,newthreadin,sleep:2500,\
                 agent:scripted,sleep:800,worktreemenu,sleep:800,targetpick:1,sleep:800,\
                 worktreemenu,sleep:500,send:scripted-reply parser,sleep:9000,shot:thread-before,\
                 tab:settings,sleep:800,settingspage:worktrees,sleep:1500,cleanup:preview,sleep:2500,\
                 reveal:.ws-preview-summary,sleep:500,shot:preview,\
                 cleanup:now,sleep:3000,reveal:.ws-preview-summary,sleep:500,shot:cleaned,\
                 tab:chats,sleep:1000,chat:scripted-reply,sleep:2500,shot:thread-notice",
    },
    Scenario {
        name: "settings-environments",
        about: "the environment choice in front of the scope bar, with a linked machine (`studio`) \
                and one nothing answers on (`attic`): the choice, `studio`'s own repositories and a \
                switch set there, then All environments with the skipped machine named, the switch \
                Mixed, its machines by value and Apply to all",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:800,settingspage:source-control,sleep:4000,envpicker,sleep:600,\
                 shot:environment-picker,envrow:3,sleep:2000,scopepicker,sleep:600,\
                 shot:studio-repositories,scopepicker,sleep:400,settingsswitch:6,sleep:1500,\
                 reveal:[data-key=\"sourceControl.draft\"],sleep:500,shot:studio-switch,envpicker,sleep:500,envrow:4,sleep:3000,\
                 reveal:.ws-scope-bar,sleep:400,scopepicker,sleep:600,shot:all-environments,\
                 scopepicker,sleep:400,\
                 reveal:[data-key=\"sourceControl.draft\"],sleep:500,shot:all-mixed-switch,\
                 layers:sourceControl.draft,sleep:1200,shot:machines-by-value,applytoall:1,\
                 sleep:2500,shot:applied-to-all,layersescape,sleep:500,settingspage:threads,sleep:2500,\
                 layers:chat.defaultAgent,sleep:1200,\
                 shot:all-threads,layersescape,sleep:400,settingspage:worktrees,sleep:2500,shot:all-worktrees",
    },
    Scenario {
        name: "repository-rules",
        about: "Always allow in this repository: the card's choice and the rule it saves, a later \
                request the rule answers, and the list with Revoke in Settings › Permissions",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{askchat},sleep:3000,shot:permission-card,\
                 permissionrow:3,sleep:800,shot:repository-scopes,permissionkey:5,sleep:35000,\
                 shot:allowed-by-repository-rule,tab:settings,sleep:800,permissions,sleep:1200,\
                 permissionscope:2,sleep:1500,shot:repository-rules",
    },
    Scenario {
        name: "ask-scroll",
        about: "a permission card and a question taller than the window at the end of a long thread, in one scroll with it: one arriving \
                while the user reads further up, one at the bottom, number keys and Enter on a card out of view, Show request, the arrow \
                keys, typed text kept, then both answered; and another thread's card opened after scrolling this one",
        open_task: false,
        open_plan: false,
        window: Some("1100x720"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:4000,send:scripted-ask-tall,sleep:4000,askcard:scroll=500,shot:reading,\
                 sleep:7500,askcard:still,askcard:away,shot:arrived-while-reading,askcard:show,sleep:500,askcard:shown,askcard:focused,\
                 askcard:whole,shot:permission-answers,sleep:9000,askcard:shown,askcard:focused,askcard:whole,shot:question-end,\
                 askcard:scroll=500,sleep:400,shot:question-middle,askcard:down,askcard:down,sleep:500,shot:arrow-keys,\
                 askcard:scroll=1000,sleep:400,shot:both-cards,askcard:scroll=2600,sleep:500,askcard:away,numberkey:1,sleep:1500,\
                 askcard:away,askcard:still,shot:number-key-ignored,askcard:enter,sleep:500,askcard:focused,askcard:shown,\
                 askcard:type=Start with step 12,askcard:scroll=2600,sleep:500,askcard:away,askcard:show,sleep:500,askcard:shown,\
                 askcard:typed=Start with step 12,numberkey:2,sleep:500,shot:typed-and-picked,askcard:enter,sleep:2500,askcard:shown,\
                 shot:permission-left,askcard:scroll=900,sleep:400,shot:permission-top,numberkey:1,sleep:2500,shot:answered,\
                 chat:{stepschat},sleep:3000,send:scripted-ask-tall STRIPE_KEY,sleep:13500,askcard:shown,chat:{visualchat},sleep:2000,\
                 askcard:scroll=700,chat:{stepschat},sleep:2500,askcard:shown,shot:other-thread",
    },
    Scenario {
        name: "ask-scroll-dock",
        about: "the same cards in the plan chat's dock on a task's page: collapsed with its line that opens the chat, expanded, scrolled \
                away and back; then as the sheet of a narrow window",
        open_task: true,
        open_plan: false,
        window: Some("1200x900"),
        remote: false,
        bundled: false,
        script: "sleep:5000,agent:scripted,sleep:1500,docksend:scripted-ask-tall,sleep:13000,shot:collapsed,askcard:open,sleep:1500,\
                 askcard:shown,askcard:whole,shot:expanded,askcard:scroll=2600,sleep:500,askcard:away,shot:expanded-away,askcard:show,\
                 sleep:500,askcard:shown,askcard:focused,window:390x844,sleep:1500,askcard:open,sleep:1000,fitswide:.asks,askcard:shown,shot:sheet,\
                 askcard:scroll=2600,sleep:500,askcard:away,shot:sheet-away,askcard:show,sleep:500,askcard:focused,\
                 numberkey:2,sleep:500,askcard:enter,sleep:2500,askcard:shown,shot:sheet-answered",
    },
    Scenario {
        name: "ask-scroll-review",
        about: "the same cards beside a thread's changes, then a secret's card, on a tablet-sized window",
        open_task: false,
        open_plan: false,
        window: Some("1180x760"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{editschat},sleep:5000,pane:split,sleep:2000,send:scripted-ask-tall,sleep:13000,askcard:shown,\
                 askcard:whole,fitswide:.asks,shot:answers,askcard:scroll=2600,sleep:500,askcard:away,shot:away,askcard:show,sleep:500,\
                 askcard:shown,askcard:focused,window:820x700,sleep:1500,askcard:shown,shot:tablet",
    },
    Scenario {
        name: "ask-scroll-phone",
        about: "a secret's card, then the other two, at the end of a long thread in a paired client at phone width, as in the iOS app",
        open_task: false,
        open_plan: false,
        window: Some("390x844"),
        remote: true,
        bundled: false,
        script: "sleep:2500,tab:plans,sleep:1500,tab:chats,sleep:1500,chat:{stepschat},sleep:4000,send:scripted-ask-tall STRIPE_KEY,\
                 sleep:13500,askcard:shown,askcard:whole,fitswide:.asks,shot:secret,askcard:type=made-up-stripe-value,askcard:scroll=1500,\
                 sleep:500,askcard:away,shot:secret-away,window:390x480,sleep:800,askcard:show,sleep:500,askcard:shown,askcard:focused,\
                 askcard:typed=made-up-stripe-value,askcard:whole,shot:short,askcard:scroll=250,sleep:400,shot:short-up,window:390x844,sleep:800,\
                 chat:{visualchat},sleep:3000,send:scripted-ask-tall,sleep:23000,askcard:shown,askcard:whole,fitswide:.asks,shot:question,\
                 askcard:scroll=3600,sleep:500,askcard:away,shot:question-away",
    },
    Scenario {
        name: "unanswered-request",
        about: "a permission request and a question nobody answered, closed as in an automation run: \
                the line of each",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{unansweredchat},sleep:3000,shot:refused,openresolved,\
                 sleep:1000,shot:refused-open,chat:{unansweredquestion},sleep:3000,\
                 shot:question-unanswered",
    },
    Scenario {
        name: "push-hooks",
        about: "a repository with a pre-push hook: the permission card of an agent's git push \
                naming it, and Ship all asking before it runs",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{pushchat},sleep:3000,shot:push-permission-card,\
                 pane:changes,sleep:3000,shipall,sleep:3000,shot:ship-all-asks",
    },
    Scenario {
        name: "threads-list",
        about: "the Threads list: its icon toolbar and status-only rows",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,shot:threads-list",
    },
    Scenario {
        name: "threads-find",
        about: "a thread found by more than its title (`{findchat}`, on a branch of its own with a pull request): the Threads filter by part of its branch, by #42, by the pull request's URL and by the project's name; then the Search tab and ⌘K by its branch and #42, each hit's detail line naming the field",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "{threads}{findchat}tab:chats,sleep:8000,shot:threads,threadfiltertype:quasar,sleep:1500,shot:filter-branch,\
                 threadfiltertype:#42,sleep:1500,shot:filter-pull-number,\
                 threadfiltertype:github.com/acme/fixture/pull/42,sleep:1500,shot:filter-pull-url,\
                 threadfiltertype:verification,sleep:1500,shot:filter-project,\
                 threadfiltertype:draft the,sleep:1500,shot:filter-title,\
                 tab:search,sleep:1000,query:quasar,sleep:3000,shot:search-branch,query:#42,sleep:3000,shot:search-pull,\
                 palettetype:quasar,sleep:3000,shot:palette-branch,palettetype:#42,sleep:3000,shot:palette-pull",
    },
    Scenario {
        name: "search-archived",
        about: "an archived thread found by what its reply says (`{archivedchat}`, archived from the Threads list): the Archived tab's Messages filter, the Search tab without it and with Include archived on (marked Archived, with Unarchive), ⌘K without it, then Unarchive from the hit",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "{archivedchat}tab:chats,sleep:6000,archivechat:scripted-reply lexer,sleep:2000,shot:archived-from-list,\
                 chattab:archived,sleep:2000,threadsearch:buffering the whole input,sleep:3000,shot:archived-tab-filter,\
                 tab:search,sleep:1000,query:buffering the whole input,sleep:3000,shot:search-without-archived,\
                 searcharchived,sleep:3000,shot:search-include-archived,\
                 palettetype:buffering the whole,sleep:3000,shot:palette-without-archived,palettekey:escape,sleep:500,\
                 searchunarchive:1,sleep:3000,shot:search-unarchived",
    },
    Scenario {
        name: "usage-limit",
        about: "two threads whose (scripted) turn stopped on a usage limit: one resetting in 90 minutes (`{limitchat}`) with Resume now, Resume at and Snooze until its reset, Resume at picked (Resumes at, with Cancel, and the Threads row saying when), then cancelled; one with no reset time (`{unknownlimitchat}`) offering only Resume now and Snooze…, resumed now; Settings › Threads' switch turned on, and a new limited turn that gets its resume without a click",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:3000,chat:{limitchat},sleep:3000,shot:limit-card,\
                 usagelimit:resumeat,sleep:2500,shot:resume-pending,\
                 tab:chats,sleep:2500,shot:threads-row,\
                 chat:{limitchat},sleep:2500,usagelimit:cancel,sleep:2500,shot:resume-cancelled,\
                 chat:{unknownlimitchat},sleep:3000,shot:limit-unknown,\
                 usagelimit:resumenow,sleep:5000,shot:resumed-now,\
                 tab:settings,sleep:1500,settingspage:threads,sleep:2500,shot:settings-threads,\
                 autoresume,sleep:2000,shot:settings-threads-on,\
                 chat:{unknownlimitchat},sleep:2500,send:scripted-limit 120,sleep:6000,shot:auto-resume",
    },
    Scenario {
        name: "threads-pin-order",
        about: "three pinned threads, the first dropped on the third so it takes that place, then one unpinned with the Unpinned toast",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,pinrow:3,sleep:400,pinrow:3,sleep:400,pinrow:3,sleep:800,shot:pinned,placerow:1:3,sleep:800,shot:pin-reordered,unpinrow:2,sleep:800,shot:unpinned-toast",
    },
    Scenario {
        name: "threads-groups",
        about: "two groups with the second pinned so it comes first, the first group's menu (Mark all read, Settle all, Archive all) with its note, and Archive all asking with the count",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,newgroup:Alpha,sleep:500,newgroup:Beta,sleep:500,rowgroup:1:1,sleep:400,rowgroup:2:1,sleep:400,rowgroup:3:2,sleep:600,shot:groups,pingroup:2,sleep:800,shot:beta-pinned,groupmenu:2,sleep:500,shot:group-menu,groupmenuitem:3,sleep:600,shot:archive-asks,grouparchiveconfirm,sleep:800,shot:archived",
    },
    Scenario {
        name: "threads-regenerate-title",
        about: "a row's menu with Regenerate title (shortcut E), then it chosen with no generator signed in: the failure toast saying why, with Retry",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture,send:hello,sleep:6000,tab:chats,sleep:1500,inwindow:1,sleep:800,rowmenu:1,sleep:500,shot:row-menu,menuitem:8,sleep:2500,shot:failed",
    },
    Scenario {
        name: "agent-models",
        about: "Settings › Models › Agent models: a built-in renamed, models added and a flag-like id refused; the added ones picked in the model picker, a thread (sent), a plan's run settings and a new automation; then one removed with its thread still on its id, and the rename reset",
        open_task: false,
        open_plan: true,
        window: Some("1100x900"),
        remote: false,
        bundled: false,
        script: "sleep:2000,tab:settings,sleep:1500,settingspage:models,sleep:2500,modelagent:claude,modelrename:opus=Deep thinker,\
                 sleep:1500,modeladd:claude-opus-9-preview=Opus preview,sleep:2000,modeladd:-danger,sleep:1000,\
                 reveal:#settings-agent-models,sleep:800,shot:settings-added,reveal:#settings-agent-models .actions,sleep:800,shot:settings-refused,modelagent:scripted,\
                 modeladd:my-model=My model,sleep:2000,shot:settings-scripted,tab:chats,sleep:1500,chat:{visualchat},sleep:6000,\
                 choosemodel:my-model,sleep:800,send:scripted-reply hello,sleep:5000,modelpicker,sleep:1000,\
                 shot:thread-picker,tab:plans,sleep:1500,opentab:1,sleep:800,selecttab:2,sleep:2000,planagent:claude,sleep:2000,planmodel:claude-opus-9-preview,\
                 sleep:2000,shot:plan-run,tab:automations,sleep:1500,newautomation:new,sleep:2500,schedagent:claude,sleep:1000,\
                 schedmodel:claude-opus-9-preview,sleep:1500,shot:automation,tab:settings,sleep:1500,settingspage:models,sleep:1500,\
                 modelagent:scripted,modelreset:my-model,sleep:2000,modelagent:claude,modelreset:opus,sleep:2000,\
                 shot:settings-reset,tab:chats,sleep:1500,chat:{visualchat},sleep:4000,shot:removed-model,\
                 send:scripted-reply again,sleep:5000,shot:still-works",
    },
    Scenario {
        name: "automations",
        about: "The Automations list, an automation's page and its editor, \u{2318}K finding Automations by its old name \"schedule\", and Settings \u{203a} Automations opened by the page's old id",
        open_task: false,
        open_plan: false,
        window: Some("1100x800"),
        remote: false,
        bundled: false,
        script: "{refusedrun}sleep:2000,tab:automations,sleep:2000,shot:list,sched,sleep:2000,shot:detail,\
                 schedit,sleep:2000,shot:editor,tab:automations,sleep:1000,\
                 palettetype:schedule,sleep:1500,shot:palette-schedule,palettekey:enter,sleep:1500,shot:palette-opened,\
                 tab:settings,sleep:1000,settingspage:scheduled-runs,sleep:2000,shot:settings",
    },
    Scenario {
        name: "automation-when-busy",
        about: "The automation editor: no \"When the chat is busy\" choice for a new thread each run, then Continue one thread shows Queue / Steer, and Steer picked",
        open_task: false,
        open_plan: true,
        window: Some("1100x900"),
        remote: false,
        bundled: false,
        script: "sleep:2000,tab:automations,sleep:1500,newautomation:new,sleep:2500,shot:new-thread-each-run,\
                 scheddest:chat,sleep:1500,shot:continue-queue,schedbusy:steer,sleep:1500,shot:continue-steer",
    },
    Scenario {
        name: "automation-command",
        about: "The automation editor's Run a command: the prompt, then the command with its folder, timeout, When already running (several at once off on an existing checkout, with why, then on in a new worktree), If interrupted and Agents it starts may use; the prompt back as it was typed, and the command again, on a webhook",
        open_task: false,
        open_plan: false,
        window: Some("1100x1100"),
        remote: false,
        bundled: false,
        script: "sleep:2000,tab:automations,sleep:1500,newautomation:new,sleep:2500,schedname:Triage new issues,\
                 schedprompt:Read the new issues and label each one,schedrepo:fixture,sleep:1000,shot:prompt,\
                 schedcommand:python3 scripts/triage.py --since yesterday --label needs-triage && ot step report -- ./scripts/report.sh --channel triage,\
                 schedaction:command,sleep:1500,shot:command,schedoverlap:parallel,sleep:500,\
                 reveal:.se-side .se-section:last-child,sleep:800,shot:command-options,\
                 schedwhere:worktree,sleep:500,schedoverlap:parallel,sleep:1000,shot:several-at-once,\
                 schedaction:prompt,sleep:1500,shot:prompt-again,\
                 schedaction:command,schedkind:webhook,sleep:1500,shot:webhook-command",
    },
    Scenario {
        name: "automation-items",
        about: "The automation editor's issue and pull request triggers: the prefilled prompt, the account, labels and a placeholder typed into the prompt, which the other trigger then keeps; Anyone's warning, Check out the pull request with Also from forks, tags, then saved, its page, and its copy's editor",
        open_task: false,
        open_plan: false,
        window: Some("1100x1100"),
        remote: false,
        bundled: false,
        script: "sleep:2000,tab:automations,sleep:1500,newautomation:new,sleep:2500,schedrepo:fixture,schedkind:issue,sleep:1500,\
                 schedname:Triage new issues,sleep:500,shot:issue,schedkind:pullrequest,sleep:1500,shot:pull-request-prompt,\
                 schedinsert:2,sleep:800,schedkind:issue,scheditems:named,sleep:1000,shot:edited-prompt-kept-and-nobody-named,scheditems:author=octocat,scheditems:label=bug,\
                 scheditems:tag=triage,sleep:800,reveal:.se-items,sleep:500,shot:names-and-labels,\
                 schedkind:pullrequest,scheditems:removelabel=bug,scheditems:anyone,scheditems:checkout,scheditems:forks,sleep:800,\
                 reveal:.se-items,sleep:500,shot:warnings,reveal:.se-side .se-section:last-child,sleep:500,shot:tags,\
                 schedsave:now,sleep:3000,shot:saved,schedduplicate,sleep:3000,schedit,sleep:2500,shot:copy",
    },
    Scenario {
        name: "automation-items-signed-out",
        about: "The same editor while the service is not signed in: what to do, in its words, and Check again",
        open_task: false,
        open_plan: false,
        window: Some("1100x1100"),
        remote: false,
        bundled: false,
        script: "sleep:2000,tab:automations,sleep:1500,daemon:stop,sleep:2500,daemon:start,sleep:6000,newautomation:new,sleep:2500,\
                 schedrepo:fixture,schedkind:issue,sleep:2000,reveal:.se-items,sleep:500,shot:signed-out",
    },
    Scenario {
        name: "automation-items-phone",
        about: "An automation on new pull requests in a paired client at phone width: its page shows its settings and says where it is edited, its editor is read-only, and a new automation is not offered these triggers",
        open_task: false,
        open_plan: false,
        window: Some("390x844"),
        remote: true,
        bundled: false,
        script: "{pullautomation}sleep:2500,tab:automations,sleep:2000,sched,sleep:2500,shot:detail,plandetails,sleep:1000,shot:detail-settings,plandetails,sleep:800,\
                 schedit,sleep:2000,shot:editor,reveal:.se-items,sleep:800,shot:editor-settings,\
                 newautomation:new,sleep:2000,reveal:.se-when,sleep:500,shot:new-automation",
    },
    Scenario {
        name: "automation-item-runs",
        about: "Automations on issues and pull requests: the line for items waiting on the hourly limit, Run now asking which pull request and its run with its subject and tags, the runs of every automation by subject and by tag, an issue and a pull request with runs and one without, then the checks failing after the daemon came back signed out, on the open page and in the list",
        open_task: false,
        open_plan: false,
        window: Some("1200x900"),
        remote: false,
        bundled: false,
        script: "{itemruns}sleep:2000,tab:automations,sleep:2000,shot:list,autoruns:row=Label new issues,sleep:2500,shot:waiting,\
                 tab:automations,sleep:1500,autoruns:row=Review new pull requests,sleep:2000,cmdrun:now,sleep:2000,shot:pick-pull-request,\
                 autoruns:pick=1,sleep:5000,shot:run-on-pull-request,autoruns:subject=1,sleep:2000,shot:runs-by-subject,\
                 autoruns:open,sleep:3500,shot:pull-request-with-runs,\
                 tab:automations,sleep:1500,autoruns:row=Triage new issues,sleep:2000,cmdrun:now,sleep:2000,shot:pick-issue,\
                 autoruns:pick=3,sleep:5000,shot:run-on-issue,autoruns:tag=1,sleep:2000,shot:runs-by-tag,autoruns:all,sleep:2000,shot:all-runs,\
                 autoruns:subject=1,sleep:2000,autoruns:open,sleep:3500,shot:issue-with-runs,\
                 tab:issues,sleep:2500,issueopen:1,sleep:2500,shot:issue-without-runs,tab:pullrequests,sleep:3000,propen:1,sleep:3000,shot:pull-request-without-runs,\
                 tab:automations,sleep:1500,autoruns:row=Review new pull requests,sleep:2000,daemon:stop,sleep:2500,daemon:start,sleep:8000,shot:check-failing,\
                 tab:automations,sleep:2000,shot:list-check-failing",
    },
    Scenario {
        name: "issue-people",
        about: "the Issues page's Assignees filter on a fake forge that refuses to list its people: the reason with Try again, then the people once it answers; opened again they are there at once while the forge is down, Refresh says it failed and leaves them, an issue's Assignees picker has the same people, and so has the filter after the daemon came back",
        open_task: false,
        open_plan: false,
        window: Some("1200x900"),
        remote: false,
        bundled: false,
        script: "{itemruns}sleep:2000,tab:issues,sleep:2500,issuefilter:1,sleep:1500,shot:failed,\
                 issuepicker:retry,sleep:800,shot:trying-again,sleep:4000,shot:people,\
                 issuepicker:close,sleep:500,issuefilter:1,sleep:1000,shot:kept,\
                 issuepicker:refresh,sleep:1500,shot:refresh-failed,issuepicker:close,sleep:500,\
                 issueopen:1,sleep:2500,issuepicker:2,sleep:1000,shot:issue-assignees,issuepicker:close,sleep:500,\
                 daemon:stop,sleep:2500,daemon:start,sleep:6000,tab:issues,sleep:2500,issuefilter:1,sleep:1000,shot:after-restart",
    },
    Scenario {
        name: "automation-item-runs-phone",
        about: "The same in a paired client at phone width: the waiting line, Run now's picker and the run it makes, the runs by subject and by tag, and an issue and a pull request with their runs",
        open_task: false,
        open_plan: false,
        window: Some("390x844"),
        remote: true,
        bundled: false,
        script: "{itemruns}sleep:2500,tab:automations,sleep:2000,shot:list,autoruns:row=Label new issues,sleep:2500,shot:waiting,\
                 tab:automations,sleep:1500,autoruns:row=Review new pull requests,sleep:2000,cmdrun:now,sleep:2000,shot:pick-pull-request,\
                 autoruns:pick=1,sleep:5000,shot:run-on-pull-request,autoruns:subject=1,sleep:2000,shot:runs-by-subject,\
                 autoruns:open,sleep:3500,reveal:.sched-about,sleep:500,shot:pull-request-with-runs,\
                 tab:automations,sleep:1500,autoruns:row=Triage new issues,sleep:2000,cmdrun:now,sleep:2000,autoruns:pick=3,sleep:5000,\
                 autoruns:tag=1,sleep:2000,shot:runs-by-tag,autoruns:subject=1,sleep:2000,autoruns:open,sleep:3500,\
                 reveal:.sched-about,sleep:500,shot:issue-with-runs",
    },
    Scenario {
        name: "automation-limit",
        about: "Two automations due at the same minute with Run at most N automations at once set to 1 by `ot settings`: the second says what it waits for in the list and on its page; Settings › Automations showing the limit, a count over 20 refused beside the field, the limit raised to 2, which starts the run that waited, and turned off",
        open_task: false,
        open_plan: false,
        window: Some("1200x900"),
        remote: false,
        bundled: false,
        script: "{limitruns}sleep:2000,tab:automations,sleep:2000,shot:list,autoruns:row=Nightly slow tool call audit,sleep:2500,shot:waiting,\
                 tab:settings,sleep:1500,settingspage:automations,sleep:2000,shot:settings-on,\
                 automationlimit:21,sleep:1000,shot:settings-refused,automationlimit:2,sleep:1500,shot:settings-changed,\
                 tab:automations,sleep:3000,shot:list-both-running,\
                 tab:settings,sleep:1500,settingspage:automations,sleep:2000,automationlimit:off,sleep:1500,shot:settings-off",
    },
    Scenario {
        name: "automation-limit-phone",
        about: "The same two automations in a paired client at phone width: why the second waits, in the list and on its page",
        open_task: false,
        open_plan: false,
        window: Some("390x844"),
        remote: true,
        bundled: false,
        script: "{limitruns}sleep:2500,tab:automations,sleep:2000,shot:list,autoruns:row=Nightly slow tool call audit,sleep:2500,shot:waiting",
    },
    Scenario {
        name: "automation-saved-state",
        about: "What a script kept with `ot state` on its automation's page: the keys with their size and when they were set, a value with HTML in it as plain text, a value and the list changing while a run writes, one key deleted, Clear all asking and then the tab gone",
        open_task: false,
        open_plan: false,
        window: Some("1200x900"),
        remote: false,
        bundled: false,
        script: "{savedstate}sleep:2000,tab:automations,sleep:1500,autoruns:row=Triage new issues,sleep:2500,schedtab:state,sleep:1000,shot:keys,\
                 schedstate:open=2,sleep:1500,shot:html-as-text,schedstate:open=1,sleep:1000,shot:cursor-before-run,\
                 cmdrun:now,sleep:6000,shot:cursor-while-run-writes,schedstate:delete=2,sleep:1500,shot:key-deleted,\
                 schedstate:clear,sleep:1000,shot:clear-asks,schedstate:confirm,sleep:1500,shot:cleared",
    },
    Scenario {
        name: "automation-saved-state-phone",
        about: "The same saved state in a paired client at phone width: the keys and a value, with nothing to change them",
        open_task: false,
        open_plan: false,
        window: Some("390x844"),
        remote: true,
        bundled: false,
        script: "{savedstate}sleep:2500,tab:automations,sleep:2000,autoruns:row=Triage new issues,sleep:2500,schedtab:state,sleep:1000,shot:phone-keys,\
                 schedstate:open=2,sleep:1500,shot:phone-value",
    },
    Scenario {
        name: "automation-command-approval",
        about: "A command automation an agent made through ot-mcp, waiting for approval: its page with the whole command, the folder, the trigger and what approving does not cover, its Command tab, then approved",
        open_task: false,
        open_plan: false,
        window: Some("1100x900"),
        remote: false,
        bundled: false,
        script: "{agentautomation}sleep:2000,tab:automations,sleep:2000,shot:list,sched,sleep:2500,shot:approval,\
                 schedtab:prompt,sleep:1000,shot:command-tab,schedapprove:now,sleep:2500,shot:approved",
    },
    Scenario {
        name: "automation-command-phone",
        about: "The same automation in a paired client of the daemon at phone width, as on a phone: its page is read-only and says where it is edited, as do its editor and a new automation's, which offers only a prompt",
        open_task: false,
        open_plan: false,
        window: Some("390x844"),
        remote: true,
        bundled: false,
        script: "{agentautomation}sleep:2500,tab:automations,sleep:2000,sched,sleep:2500,shot:detail,\
                 schedit,sleep:2000,shot:editor,newautomation:new,sleep:2000,shot:new-automation",
    },
    Scenario {
        name: "automation-run",
        about: "An automation's command run: its steps and its log as it grows, its question answered from Needs you with a number key and gone, the failed run with Resume and Start over, the resume stopped by a changed step with only Start over, then a new run cancelled",
        open_task: false,
        open_plan: false,
        window: Some("1200x900"),
        remote: false,
        bundled: false,
        script: "{commandrun}sleep:2000,tab:automations,sleep:1500,sched,sleep:1500,cmdrun:now,sleep:1500,cmdrun:open,\
                 sleep:2000,shot:log-early,sleep:4000,shot:log-later,cmdrun:step=build,sleep:1000,shot:step-output,\
                 cmdrun:asks,shot:question-in-run,tab:chats,sleep:1500,shot:needs-you,numberkey:1,sleep:2500,shot:answered,\
                 tab:automations,sleep:1500,sched,sleep:1500,cmdrun:open,cmdrun:ended,sleep:1500,shot:failed,cmdrun:resume,sleep:1500,cmdrun:ended,\
                 sleep:1500,shot:changed-step,cmdrun:startover,sleep:3000,cmdrun:cancel,cmdrun:ended,sleep:1000,shot:cancelled,\
                 paneback,sleep:500,paneback,sleep:1500,shot:runs",
    },
    Scenario {
        name: "automation-refused",
        about: "An automation whose newest run was refused commands nobody allowed in time: the warning naming them, and an older run that timed out waiting for one",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "{refusedrun}sleep:2000,tab:automations,sleep:2000,shot:list,sched,sleep:2500,shot:runs",
    },
    Scenario {
        name: "automation-run-phone",
        about: "The same run in a paired client of the daemon at phone width: its page while it runs, its question in the page and in the Needs you sheet, answered there with a note, then the failed run",
        open_task: false,
        open_plan: false,
        window: Some("390x844"),
        remote: true,
        bundled: false,
        script: "{commandrun}sleep:2500,tab:automations,sleep:1500,sched,sleep:1500,cmdrun:now,sleep:1500,cmdrun:open,\
                 sleep:3000,shot:running,cmdrun:asks,shot:question,tab:chats,sleep:1500,cmdrun:sheet,sleep:1000,cmdrun:note,sleep:500,shot:needs-you,\
                 cmdrun:pick,sleep:2500,shot:answered,tab:automations,sleep:1500,sched,sleep:1500,cmdrun:open,cmdrun:ended,sleep:1500,shot:failed",
    },
    Scenario {
        name: "automation-webhook",
        about: "The automation editor's On webhook kind: its fields, a webhook automation created with its URL and secret shown once, rotate behind a confirm and the new secret revealed, the detail's Deliveries tab, and Settings \u{203a} Automations' relay",
        open_task: false,
        open_plan: true,
        window: Some("1100x1100"),
        remote: false,
        bundled: false,
        script: "sleep:2000,tab:automations,sleep:1500,newautomation:new,sleep:2500,schedkind:webhook,sleep:1500,\
                 schedname:Review new pull requests,schedprompt:Review pull request {{payload.number}} titled {{payload.pull_request.title}} and report,\
                 schedrepo:fixture,sleep:800,schedwebhook:github,sleep:1500,reveal:.wh-preview,sleep:800,shot:editor,schedsave:now,sleep:3500,reveal:#automation-name,sleep:500,shot:after-save,reveal:.wh-reveal,sleep:800,shot:created,\
                 schedwebhook:done,sleep:2500,shot:detail,schedtab:deliveries,sleep:1500,shot:deliveries,\
                 tab:settings,sleep:1500,settingspage:automations,sleep:2500,shot:settings-relay",
    },
    Scenario {
        name: "welcome",
        about: "The Welcome page as a new data folder shows it: the agents, the projects step with past sessions, the command-line tools installed into the sandbox, the pairing code, then Finish",
        open_task: false,
        open_plan: false,
        window: Some("1100x900"),
        remote: false,
        bundled: false,
        script: "sleep:5000,shot:agents,welcomenext,sleep:3000,shot:projects,welcomenext,sleep:1500,welcomeinstall,sleep:3000,shot:tools,welcomenext,sleep:2500,welcomepair,sleep:4000,shot:phone,welcomenext,sleep:2000,shot:finished",
    },
    Scenario {
        name: "keep-awake",
        about: "Settings › General's Keep this Mac awake: off, turned on (the sandbox's otd runs the real caffeinate until it stops), disabled while the daemon is away, on again once it is back, and turned off",
        open_task: false,
        open_plan: false,
        window: Some("1100x900"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:general,sleep:1500,reveal:[data-row=general-keep-awake],sleep:500,shot:off,\
                 keepawake,sleep:2000,shot:on,daemon:stop,sleep:2500,shot:offline,daemon:start,sleep:6000,shot:back,\
                 keepawake,sleep:2000,shot:off-again",
    },
    Scenario {
        name: "power",
        about: "Settings › General's Power section: Keep this Mac awake beside Keep awake while agents work and the Background activity profiles with the state now; the switch turned off, Battery saver and then Performance chosen, then the search for battery",
        open_task: false,
        open_plan: false,
        window: Some("1100x1100"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:general,sleep:2000,reveal:[data-row=general-keep-awake],sleep:800,shot:power,\
                 turnsawake,sleep:1500,shot:turns-off,powerprofile:batterySaver,sleep:2500,reveal:[data-row=general-background-activity],sleep:500,shot:battery-saver,\
                 powerprofile:performance,sleep:2000,shot:performance,settingssearch:battery,sleep:1200,shot:search-battery",
    },
    Scenario {
        name: "diagnostics",
        about: "Settings › Diagnostics beside an open terminal: the Privacy note, the resource charts, otd's processes \
                with Stop asking first and naming what it stops, recent failures and one opened in the \
                log, the live log paused, the traces and the export address",
        open_task: false,
        open_plan: false,
        window: Some("1100x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,newterm,sleep:4000,termtoggle,sleep:800,\
                 tab:settings,sleep:800,settingspage:diagnostics,sleep:12000,shot:resources,\
                 reveal:[data-setting=setting-privacy],sleep:800,shot:privacy,\
                 diagnostics:stop=1,sleep:800,shot:stop-asks,diagnostics:cancelstop,sleep:500,\
                 reveal:[data-setting=setting-recent-failures],sleep:800,shot:failures,\
                 diagnostics:logfailure,sleep:1500,shot:failure-lines,diagnostics:pause,sleep:800,shot:paused,\
                 reveal:[data-setting=setting-traces],sleep:800,shot:traces,\
                 diagnostics:url=http://127.0.0.1:9,sleep:2000,diagnostics:test,sleep:7000,\
                 reveal:[data-setting=setting-opentelemetry-export],sleep:800,shot:export",
    },
    Scenario {
        name: "agent-feedback",
        about: "agents' reports about OpenThrottle on the fake forge: two cards in the thread that made them, one filed there, \
                then Settings › Diagnostics' Agent feedback with a third from the command line, one declined there, the third \
                failing to file while signed out with Retry, and the thread showing both answers",
        open_task: false,
        open_plan: false,
        window: Some("1100x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{feedbackchat},sleep:4000,shot:cards,\
                 agentfeedback:file=1,sleep:3000,shot:filed,\
                 tab:settings,sleep:800,settingspage:diagnostics,sleep:4000,\
                 reveal:[data-setting=setting-agent-feedback],sleep:1000,shot:settings,\
                 agentfeedback:decline=2,sleep:2000,shot:declined,\
                 daemon:stop,sleep:2500,daemon:start,sleep:6000,\
                 reveal:[data-setting=setting-agent-feedback],sleep:800,agentfeedback:file=1,sleep:3000,\
                 reveal:[data-setting=setting-agent-feedback],sleep:800,shot:failed,\
                 tab:chats,sleep:800,chat:Check the run command,sleep:3000,shot:thread-after",
    },
    Scenario {
        name: "storage-reclaim",
        about: "Settings › Storage: the database, WAL, snapshot, attachment and worktree sizes, then Reclaim pressed and its result",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:storage,sleep:1500,shot:storage,reclaimstorage,sleep:2000,shot:storage-reclaimed",
    },
    Scenario {
        name: "storage-measuring",
        about: "Settings › Storage while a clone cache too big to measure in time is walked: the \
                database, WAL, snapshot and attachment sizes at once and Measuring… for the folders, \
                then the cache as at least its size, and that size kept while it is measured again",
        open_task: false,
        open_plan: false,
        window: Some("1100x900"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:storage,sleep:900,shot:measuring,\
                 sleep:14000,shot:at-least,settingspage:general,sleep:800,settingspage:storage,\
                 sleep:900,shot:measuring-again",
    },
    Scenario {
        name: "storage-errors",
        about: "Settings › Storage when the sizes cannot be read: Measuring…, the failure in the \
                Storage card, Try again, Refresh failing with the sizes kept, then a refused Reclaim \
                with its own error, and the sizes' error gone once they are measured again",
        open_task: false,
        open_plan: false,
        window: Some("1100x1000"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:general,sleep:800,shot:before,sleep:800,\
                 settingspage:storage,sleep:900,shot:measuring,sleep:13000,shot:failed,sleep:800,\
                 retrystorage,sleep:900,shot:trying-again,sleep:13000,shot:measured,sleep:800,\
                 refreshstorage,sleep:900,shot:refreshing,sleep:13000,reclaimstorage,sleep:6000,\
                 reveal:[data-row=storage-failed],sleep:500,shot:both-errors,sleep:800,\
                 refreshstorage,sleep:900,shot:error-cleared",
    },
    Scenario {
        name: "retention",
        about: "a thread that names two recordings, one 40 days old: Settings › Storage with the \
                sizes of logs and recordings, recordings then kept 30 days and logs 2, each asking \
                first with what it deletes, and the thread saying the old recording was removed",
        open_task: false,
        open_plan: false,
        window: Some("1280x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{recordingchat},sleep:3000,shot:thread-before,\
                 tab:settings,sleep:800,settingspage:storage,sleep:2000,shot:storage,\
                 keeprecordings:30,sleep:1200,shot:recordings-confirm,keepconfirm,sleep:2500,\
                 keeplogs:2,sleep:1200,shot:logs-confirm,keepconfirm,sleep:2500,shot:kept,\
                 tab:chats,sleep:1000,chat:{recordingchat},sleep:3000,shot:thread-after",
    },
    Scenario {
        name: "host-notice",
        about: "a low-disk notice (the sandbox's threshold set to 100% free): its toast with Reclaim and Open Storage, then Settings › Storage",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:4000,shot:notice,tab:settings,sleep:1500,settingspage:storage,sleep:2000,shot:storage",
    },
    Scenario {
        name: "devices-settings",
        about: "Settings › Devices on made-up devices: each kind of device ready, Agents can use devices off and then on, and how to connect an Android device; then the daemon back without an Android SDK: the switch still on, what to install, and Check again",
        open_task: false,
        open_plan: false,
        window: Some("1100x900"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:devices,sleep:2500,shot:ready,agentsusedevices,sleep:1500,shot:agents-on,\
                 daemon:stop,sleep:2000,daemon:start,sleep:6000,checkdevices,sleep:2500,shot:no-android",
    },
    Scenario {
        name: "devices-ssh",
        about: "Settings › Devices › Add source on made-up machines: Test connection on a Mac that has everything, then it and a machine that goes away added, then Test connection on one that accepts no key; and the fixture thread's Devices pane with the first one's devices, the other's offline, and a simulator over SSH with the notice about localhost",
        open_task: false,
        open_plan: false,
        window: Some("1100x1300"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:devices,sleep:2500,devicesource:me@studio,sleep:400,devicesourcetest,sleep:1500,reveal:[data-setting=setting-add-source],sleep:500,shot:tested,\
                 devicesourceadd,sleep:2500,devicesource:attic,sleep:400,devicesourceadd,sleep:3500,\
                 devicesource:locked,sleep:400,devicesourcetest,sleep:1500,checkdevices,sleep:5500,checkdevices,sleep:3000,reveal:[data-setting=setting-other-machines],sleep:500,shot:machines,\
                 tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pane:devices,sleep:3000,shot:list,\
                 reveal:.dp-row:disabled,sleep:500,shot:offline,devicepick:3,sleep:3000,shot:remote-simulator",
    },
    Scenario {
        name: "devices-versions",
        about: "Settings › Devices › Check versions on made-up machines: this computer's tools and helpers, with an older otd's helper on its phone, a Mac over SSH with its helpers installed and a machine that does not answer; then Update now on the phone's",
        open_task: false,
        open_plan: false,
        window: Some("1100x1300"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:devices,sleep:2500,devicesource:me@studio,sleep:400,devicesourceadd,sleep:3000,\
                 devicesource:nowhere,sleep:400,devicesourceadd,sleep:2500,\
                 checkdeviceversions,sleep:3000,reveal:[data-setting=setting-versions],sleep:500,shot:stale,\
                 updatedevicehelper:1,sleep:3000,shot:updated,reveal:[data-machine=nowhere],sleep:500,shot:other-machines",
    },
    Scenario {
        name: "devices-switch",
        about: "the message box's Devices switch: disabled while Agents can use devices is off, with a tooltip saying where to turn that on; then the setting on and the switch pressed",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:2000,hover:[data-switch=devices],sleep:1200,shot:setting-off,\
                 tab:settings,sleep:1500,settingspage:devices,sleep:2500,agentsusedevices,sleep:1500,\
                 tab:chats,sleep:1500,chat:Fixture thread,sleep:2000,threaddevices,sleep:1200,\
                 hover:[data-switch=devices],sleep:1200,shot:on",
    },
    Scenario {
        name: "devices-pane",
        about: "the fixture thread's Devices pane on made-up devices: the list, a running simulator attached to, dragged and typed on, a stopped one started in a second tab, both beside the chat, a tab closed; then the daemon back without an Android SDK: the kept tab offering Start, and the list saying what to install",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pane:devices,sleep:2500,shot:list,\
                 devicepick:1,sleep:2500,devicedrag:50x70-50x30,sleep:500,devicetype:5,sleep:1000,shot:attached,\
                 devicenew,sleep:1500,devicepick:2,sleep:4000,shot:started,\
                 pane:devicessplit,sleep:3000,shot:split,deviceclose:1,sleep:2000,shot:closed,\
                 daemon:stop,sleep:2000,daemon:start,sleep:6000,shot:after-restart,\
                 devicenew,sleep:2500,shot:no-android",
    },
    Scenario {
        name: "devices-remote",
        about: "the Devices pane of a paired client of the daemon, on made-up devices: the list, where only this computer can start a device that is off, a running simulator watched, dragged and typed on, then the same in a phone-sized window",
        open_task: false,
        open_plan: false,
        window: None,
        remote: true,
        bundled: false,
        script: "tab:chats,sleep:2500,chat:Fixture thread,sleep:1500,pane:devices,sleep:3000,shot:remote-list,\
                 devicepick:1,sleep:3000,devicedrag:50x70-50x30,sleep:500,devicetype:5,sleep:1000,\
                 shot:remote-device,window:390x844,sleep:2000,shot:remote-phone",
    },
    Scenario {
        name: "devices-toolbar",
        about: "the Devices pane's toolbar on made-up devices: a simulator with Back and Fold disabled and Back's tooltip saying why, turned left and right, in the 3D view and dragged, Power off asking and then the simulator off; then a foldable emulator with every device button, turned and folded",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pane:devices,sleep:2500,\
                 devicepick:1,sleep:2500,devicetool:home,hover:.dp-tool[data-tool=back],sleep:1200,shot:back-disabled,\
                 devicetool:rotateLeft,sleep:1200,devicedrag:30x50-60x50,sleep:400,shot:rotated,\
                 devicetool:rotateRight,sleep:800,devicetool:threeD,sleep:600,shot:three-d,\
                 devicedrag:30x50-80x40,sleep:600,shot:three-d-turned,devicetool:threeD,\
                 devicetool:powerOff,sleep:600,shot:power-off,devicepoweroff:yes,sleep:3000,shot:off,\
                 devicenew,sleep:1500,devicepick:3,sleep:5000,devicetool:back,devicetool:recents,devicetool:fold,\
                 sleep:600,shot:foldable,devicetool:unfold,devicetool:rotateLeft,sleep:1200,shot:foldable-turned",
    },
    Scenario {
        name: "devices-tools",
        about: "the Devices pane's Tools drawer on made-up devices: a simulator's settings with what it lacks disabled and why, the app inspected with one element outlined, dark mode, VoiceOver, a larger text size, a place, a permission and a test push; then the drawer beside the chat in a narrow pane, and a phone's, with its orientation and network",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pane:devices,sleep:2500,\
                 devicepick:1,sleep:2500,devicetool:tools,sleep:1500,shot:tools,\
                 deviceinspect,sleep:1500,deviceelement:6,sleep:600,shot:inspected,\
                 deviceswitch:darkMode,deviceswitch:voiceOver,devicechoose:textSize=extra-large,sleep:1500,\
                 reveal:.dp-control[data-control=darkMode],sleep:500,shot:settings,\
                 deviceplace:4,sleep:800,devicepermission:8=grant,sleep:1200,reveal:.dp-location,sleep:500,shot:location,\
                 devicepush,sleep:1200,reveal:.dp-push,sleep:500,shot:push,\
                 pane:devicessplit,sleep:2500,shot:narrow,pane:devices,sleep:1500,\
                 devicenew,sleep:1500,devicepick:4,sleep:3000,deviceswitch:layoutBounds,deviceswitch:wifi,\
                 devicechoose:orientation=1,devicepermission:1=revoke,deviceinspect,sleep:1500,deviceelement:4,sleep:600,shot:android,\
                 reveal:.dp-control[data-control=orientation],sleep:500,shot:android-network",
    },
    Scenario {
        name: "device-float",
        about: "a thread whose (scripted) agent opened two made-up devices: the last one floating over the chat, dragged on, taken from the agent and handed back, moved to a corner and dragged to another, collapsed, docked in the Devices pane, floated again with Float over chat, closed; then a phone-sized window: the button above the composer, and the device it opens",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{devicechat},sleep:9000,shot:floating,\
                 devicedrag:50x70-50x40,sleep:1200,shot:touched,devicefloat:control,sleep:1000,\
                 devicefloat:corner:top-left,sleep:800,shot:corner,devicefloat:drag,sleep:1000,shot:dragged,\
                 devicefloat:collapse,sleep:800,shot:collapsed,devicefloat:collapse,sleep:1500,\
                 devicefloat:dock,sleep:3000,shot:docked,devicetool:rotateLeft,devicetool:float,sleep:3000,shot:floated,\
                 devicefloat:close,sleep:800,shot:closed,window:390x844,sleep:1500,shot:phone-button,\
                 devicebutton,sleep:3000,devicedrag:50x70-50x40,sleep:500,shot:phone-device",
    },
    Scenario {
        name: "device-docked",
        about: "Settings › Browser's Agent tabs set to the pane, then a thread whose (scripted) agent opened a device: the Devices pane opens beside the chat by itself, and nothing floats",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:browser,sleep:2500,reveal:#browser-pages,\
                 pagedefault:agenttabs:pane,sleep:1000,shot:setting,\
                 tab:chats,sleep:1500,chat:{devicechat},sleep:9000,shot:docked",
    },
    Scenario {
        name: "agents-update",
        about: "Settings › Agents: each agent CLI's version, how it was installed and its update line, an Update button where apex knows the command and the way to update where it does not",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:agent-clis,sleep:4000,shot:agents",
    },
    Scenario {
        name: "updates",
        about: "Settings › Updates: the app and otd versions, the track picker, the update card, Nightly picked (which re-checks) and Check now",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:updates,sleep:1500,shot:updates,updatetrack:nightly,sleep:2500,shot:updates-nightly,checkupdates,sleep:2500,shot:updates-checked",
    },
    Scenario {
        name: "licenses",
        about: "Settings › Open source licences: the row on Updates, the list, filtered by part of a crate's name and by \
                MIT, one licence's text, and with otd stopped, then found by Settings search",
        open_task: false,
        open_plan: false,
        window: Some("1100x900"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:updates,sleep:1500,shot:row,license:page,sleep:1500,shot:list,\
                 license:filter=dioxus,sleep:800,shot:by-name,license:filter=MIT,sleep:800,shot:by-licence,\
                 daemon:stop,sleep:1500,license:filter=serde,sleep:800,license:open=serde_json,sleep:1000,shot:text,\
                 license:close,sleep:500,settingssearch:licence,sleep:800,shot:search",
    },
    Scenario {
        name: "updates-waiting",
        about: "Settings › Updates while an update waits for running commands: the card names their automations and offers Install now anyway (the app's demo data)",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:updates,sleep:1500,reveal:[data-row=update-check],sleep:500,shot:updates-waiting",
    },
    Scenario {
        name: "update-everything",
        about: "Settings › Updates with a linked machine (`studio`) and one nothing answers on (`attic`): Nightly picked (sent to `studio`, `attic` marked as not reached), then Update everything with a line and its state for this computer, each agent CLI and each linked machine",
        open_task: false,
        open_plan: false,
        window: Some("1200x1000"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:updates,sleep:1500,updatetrack:nightly,sleep:5000,reveal:[data-row=update-everything],sleep:500,shot:track-sent,updateeverything,sleep:20000,reveal:[data-row=update-everything],sleep:500,shot:updated-everything,reveal:[data-key=this],sleep:500,shot:this-computer",
    },
    Scenario {
        name: "webhook-deliveries",
        about: "a seeded webhook automation's Deliveries tab: an accepted delivery and five refusals with their reasons, the detail's redacted headers, payload, rendered prompt and run link (which opens the run's thread), then the editor's filter rows and both rotate confirmations",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:2000,tab:automations,sleep:1500,sched,sleep:2000,schedtab:deliveries,sleep:2000,shot:accepted,\
                 reveal:.wh-detail > .wh-prompt:last-child,sleep:800,shot:accepted-prompt,delivery:2,sleep:800,\
                 reveal:.wh-note,sleep:500,shot:bad-signature,delivery:3,sleep:800,shot:filtered,delivery:6,sleep:800,\
                 shot:too-large,delivery:1,sleep:800,delivery:run,sleep:3000,shot:run-thread,\
                 tab:automations,sleep:1500,sched,sleep:1500,schedit,sleep:2500,reveal:.wh-cond,sleep:800,shot:filter-rows,\
                 schedwebhook:rotate-token,sleep:1000,shot:rotate-url-confirm,schedwebhook:cancel,sleep:800,\
                 schedwebhook:rotate-secret,sleep:1000,shot:rotate-secret-confirm,schedwebhook:cancel",
    },
    Scenario {
        name: "title-style",
        about: "Settings › Models: the Title style and Commit and pull request instructions fields of Background text, empty",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:models,sleep:1500,reveal:#textgen-commit-instructions,sleep:500,shot:title-style",
    },
    Scenario {
        name: "sidebar-resize",
        about: "the nav sidebar at its default width, widened to 320 (`sidebarwidth:320`), hidden with its edge handle shown (`sidebar:hide`), restored at the same width, then the window narrowed to 520 px with no handles",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,shot:default,sidebarwidth:320,sleep:600,shot:wide,sidebar:hide,sleep:600,shot:hidden,sidebarrestore,sleep:600,shot:restored,window:520x760,sleep:800,shot:narrow",
    },
    Scenario {
        name: "threads-row-details",
        about: "the Threads list's Row details checklist open, then Branch, Agent and model, Pull request and Activity turned on and Status off, in a 1000 px window",
        open_task: false,
        open_plan: false,
        window: Some("1000x700"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,shot:default,rowdetails,sleep:500,shot:checklist,rowdetailitem:6,rowdetailitem:7,rowdetailitem:8,rowdetailitem:9,rowdetailitem:4,sleep:600,shot:all-on,rowdetailitem:10,sleep:600,shot:reset",
    },
    Scenario {
        name: "threads-project",
        about: "the Threads list grouped by Project: the project's section with its badge, count and New thread button, then collapsed (`projecttoggle:1`)",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,grouping:project,sleep:800,shot:by-project,projecttoggle:1,sleep:600,shot:collapsed",
    },
    Scenario {
        name: "plans-queued",
        about: "six plans started for three loop slots: Running, Queued (ring dots, dashed tracks, 'Next for a slot'), the select mode with its Queue bar, and a queued plan's header chip",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:plans,sleep:3000,shot:plans-top,filtertype:waits,sleep:1200,shot:queued-group,planmenu:1,sleep:500,shot:row-menu",
    },
    Scenario {
        name: "threads-bulk",
        about: "the Threads list with three rows picked: the bulk bar in the tab strip's place",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,shot:before,pick:1,pickrange:3,sleep:500,shot:bulk-bar",
    },
    Scenario {
        name: "threads-snoozed",
        about: "snoozing: a row's preset menu, the Snoozed section opened, the open thread's Wake bar, and Pick a time…",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,rowmenu:1,sleep:500,snoozemenu,sleep:500,shot:preset-menu,\
                 snoozepick:3,sleep:1000,snoozedsection,sleep:1000,shot:snoozed-section,\
                 rowclick:1,sleep:1200,shot:wake-bar,tab:chats,sleep:1200,\
                 rowmenu:1,sleep:500,snoozemenu,sleep:300,snoozepick:5,sleep:800,shot:pick-a-time",
    },
    Scenario {
        name: "threads-offline",
        about: "settling and snoozing with the daemon stopped: the rows marked Will sync in Settled and Snoozed, a row's menu, then the daemon back and the marks gone",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "{threads}tab:chats,sleep:1500,daemon:stop,connwait:offline,rangedrag:1-2,sleep:300,rangedrop,\
                 sleep:500,settledsection,rowmenu:1,sleep:500,shot:row-menu,snoozemenu,sleep:300,snoozepick:3,\
                 sleep:500,snoozedsection,sleep:500,shot:will-sync,daemon:start,connwait:online,sleep:2500,shot:synced",
    },
    Scenario {
        name: "threads-range",
        about: "a row's Settle dragged over more rows: the marked range, dragged back, out of the list, cancelled with Esc, then released with its one undo",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "{threads}tab:chats,sleep:1500,rangedrag:1-5,sleep:500,shot:marked,rangeover:2,sleep:500,\
                 shot:dragged-back,rangeout,sleep:500,shot:outside,rangedrop,sleep:500,\
                 rangedrag:1-5,sleep:300,rangeescape,sleep:500,rangedrop,sleep:500,shot:cancelled,\
                 rangedrag:1-5,sleep:300,rangedrop,sleep:800,shot:settled,undo,sleep:1200,shot:undone",
    },
    Scenario {
        name: "open-in-tab",
        about: "⌘-click, right-click and ⇧F10 on a thread row, then ⌘↵ and the switch pill in ⌘K",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,shot:threads,rowtab:1,sleep:800,shot:cmd-click,\
                 rowmenu:1,sleep:500,shot:row-menu,menuescape,sleep:400,shot:menu-escaped,\
                 rowmenukey:1,sleep:500,shot:menu-key,menuoutside,sleep:400,shot:menu-outside,\
                 rowclick:1,sleep:1200,shot:plain-click,\
                 palettetype:Review the fixture,sleep:1500,shot:palette,palettekey:cmdenter,sleep:800,\
                 shot:palette-new-tab,palettetype:Review the fixture,sleep:1500,shot:palette-switch,\
                 palettekey:enter,sleep:1000,shot:palette-switched",
    },
    Scenario {
        name: "open-in-window",
        about: "Open in New Window: the row menu, ⇧⌘-click on a plan, and ⌘K's pill for a result open in another window",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:plans,sleep:1500,shot:plans,planmenu:1,sleep:500,shot:row-menu,menuescape,sleep:300,\
                 planwindow:1,inwindow:2,sleep:6000,window:600x480,sleep:1500,shot:new-window,\
                 inwindow:1,window:1100x780,sleep:1000,shot:first-window,\
                 palettetype:Review the fixture,sleep:1500,shot:palette-other-window,\
                 palettekey:enter,sleep:1200,shot:after-enter",
    },
    Scenario {
        name: "windows",
        about: "two windows: the seeded plan in the first, Threads in a second opened with New Window, a shot of each",
        open_task: false,
        open_plan: true,
        window: Some("1100x760"),
        remote: false,
        bundled: false,
        script: "sleep:1500,newwindow,inwindow:2,sleep:2500,tab:chats,sleep:1500,shot:threads-window,\
                 inwindow:1,sleep:1000,shot:plan-window",
    },
    Scenario {
        name: "plan-chat",
        about: "the plan's docked strip and composer, a send from it, and the Chat tab",
        open_task: false,
        open_plan: true,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,shot:docked,docksend:Split the last task in two,sleep:3000,\
                 shot:sent-from-dock,plantab:chat,sleep:1000,shot:chat-tab",
    },
    Scenario {
        name: "mcp-servers",
        about: "Settings > MCP & Skills: the Your servers rows",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,settingspage:mcp,sleep:1500,shot:mcp-servers",
    },
    Scenario {
        name: "mcp-import-merged",
        about: "a repository's Import from .mcp.json list: one server found in three config files listed once with all three named, beside two that differ, and the banner counting unique servers",
        open_task: false,
        open_plan: false,
        window: Some("1300x900"),
        remote: false,
        bundled: false,
        script: "sleep:1500,{mcpimport},sleep:2000,shot:mcp-import-merged",
    },
    Scenario {
        name: "mcp-merge-duplicates",
        about: "a repository's Agent setup with copies left by earlier imports (datadog, datadog-2, datadog-3, one on for the repository) and two that differ: the \"Merge 2 duplicate servers\" action in the header, its list of what is kept and removed, and the card after the merge",
        open_task: false,
        open_plan: false,
        window: Some("1300x900"),
        remote: false,
        bundled: false,
        script: "sleep:1500,{mcpdupes},sleep:2500,shot:merge-action,mcpmerge:open,sleep:1000,shot:merge-list,\
                 mcpmerge:go,sleep:2500,shot:merged",
    },
    Scenario {
        name: "mcp-skipped-notice",
        about: "a thread in a repository with five enabled MCP servers that cannot run (three need one missing program, two another): one collapsed notice, opened to its two grouped lines with a link per server, then a second turn with the same servers adding no notice",
        open_task: false,
        open_plan: false,
        window: Some("1300x900"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{mcpskipchat},sleep:5000,shot:collapsed,mcpskipped,sleep:800,shot:expanded",
    },
    Scenario {
        name: "secrets",
        about: "1Password references with a fake `op`: an MCP server left out of a thread with 1Password's reason, a malformed reference refused, one 1Password does not have refused, Save anyway while it is locked, the saved references after a restart, and Settings › Secrets",
        open_task: false,
        open_plan: false,
        window: Some("1300x900"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{lockedmcpchat},sleep:5000,shot:mcp-skipped,\
                 tab:settings,sleep:1500,settingspage:issues,sleep:1500,issuetracker:linear,sleep:1500,\
                 credentialtype:linear-secret=op://Work/R&D/key,sleep:800,reveal:[data-credential=linear-secret],sleep:500,shot:malformed,\
                 credentialtype:linear-secret=op://Work/Missing/key,sleep:500,credentialcheck:linear-secret,sleep:1500,shot:not-found,\
                 credentialtype:linear-secret=op://Work/Linear/key,sleep:500,credentialcheck:linear-secret,sleep:1500,shot:found,\
                 credentialtype:linear-secret=op://Locked/Linear/key,sleep:500,credentialsave:linear-secret,sleep:1500,shot:save-anyway,\
                 credentialsave:linear-secret,sleep:2000,shot:saved,\
                 daemon:stop,connwait:offline,sleep:500,daemon:start,connwait:online,sleep:3500,shot:after-restart,\
                 settingspage:secrets,sleep:2500,shot:page,secretsmode:2,sleep:1500,shot:service-account,\
                 secretsmode:1,sleep:1500,secretsrefresh,sleep:1500,shot:refreshed",
    },
    Scenario {
        name: "skills-list",
        about: "the Skills list at four widths: every column, where-it-lives narrowed, then dropped, then the calls under the name",
        open_task: false,
        open_plan: false,
        window: Some("1500x900"),
        remote: false,
        bundled: false,
        script: "tab:skills,sleep:2000,shot:skills-wide,window:1150x900,sleep:800,shot:skills-medium,\
                 window:860x900,sleep:800,shot:skills-narrow,window:520x900,sleep:800,shot:skills-phone",
    },
    Scenario {
        name: "plan-tabs-narrow",
        about: "the plan page 520 px wide: icon tabs, only the selected one labelled",
        open_task: false,
        open_plan: true,
        window: Some("520x760"),
        remote: false,
        bundled: false,
        script: "sleep:1500,shot:narrow-tasks,plantab:chat,sleep:1000,shot:narrow-chat",
    },
    Scenario {
        name: "tabs",
        about: "the tab strip: the seeded plan, a new tab moved to Threads, a row opened behind it, a switch and a close",
        open_task: false,
        open_plan: true,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,shot:one-tab,newtab,sleep:1500,shot:new-tab,tab:chats,sleep:1500,shot:two-tabs,\
                 opentab:1,sleep:800,shot:three-tabs,selecttab:1,sleep:1200,shot:back-on-plan,\
                 closetab:3,sleep:600,shot:closed-one",
    },
    Scenario {
        name: "tabs-select-maximize",
        about: "five tabs over the seeded plan: one shown beside it, maximized with ⌥⌘E and back, promoted, then brought back maximized by ⌥⌘E with no split; then tabs picked with ⌘-click and ⇧-click, the menu's Close Selected Tabs closing exactly those, and ⌘W on a selection of every tab keeping the last one",
        open_task: false,
        open_plan: true,
        window: Some("1300x800"),
        remote: false,
        bundled: false,
        script: "sleep:1500,newtab,sleep:800,tab:usage,sleep:800,newtab,sleep:800,tab:repositories,sleep:800,\
                 newtab,sleep:800,tab:skills,sleep:800,newtab,sleep:800,tab:search,sleep:800,\
                 selecttab:1,sleep:1200,tabmenu:2,sleep:600,menuitem:2,sleep:1500,shot:split,\
                 maximizekey,sleep:1200,shot:maximized,maximizekey,sleep:1200,shot:split-again,\
                 panepromote,sleep:1000,selecttab:1,sleep:1200,shot:no-split,\
                 maximizekey,sleep:1500,shot:brought-back-maximized,maximizekey,sleep:1200,shot:brought-back-split,\
                 panepromote,sleep:1000,selecttab:1,sleep:1000,\
                 picktab:3,sleep:600,shot:picked,picktabrange:5,sleep:600,shot:range,\
                 tabmenu:4,sleep:600,shot:menu,menuitem:5,sleep:1200,shot:closed-selected,\
                 picktab:2,sleep:600,shot:all-picked,closekey,sleep:1200,shot:close-key",
    },
    Scenario {
        name: "tabs-plan-tab",
        about: "two window tabs on a plan, one on Tasks and one on Loop, each keeping its own across switches",
        open_task: false,
        open_plan: true,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,plantab:tasks,sleep:500,newtab,tab:plans,sleep:1200,opentab:1,sleep:500,\
                 selecttab:3,sleep:1000,plantab:loop,sleep:800,shot:second-on-loop,selecttab:1,sleep:1000,\
                 shot:first-on-tasks,selecttab:3,sleep:1000,shot:second-still-loop",
    },
    Scenario {
        name: "tabs-move",
        about: "Move Tab to New Window from a tab's right-click menu: the moved tab in its own window, back and forward kept",
        open_task: false,
        open_plan: true,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,newtab,tab:chats,sleep:1200,tab:usage,sleep:1200,tabmenu:2,sleep:500,\
                 shot:tab-menu,menuitem:2,inwindow:2,sleep:2500,shot:moved-window",
    },
    Scenario {
        name: "tabs-pinned",
        about: "Pin Tab from a tab's right-click menu: the pinned tab as an icon at the left of the strip, the menu offering Unpin, and a 520 px window's tab list with it first",
        open_task: false,
        open_plan: true,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,newtab,tab:chats,sleep:1200,newtab,tab:usage,sleep:1200,tabmenu:2,sleep:500,\
                 shot:menu,menuitem:1,sleep:800,selecttab:2,sleep:500,shot:pinned,tabmenu:1,sleep:500,\
                 shot:unpin-menu,menuescape,window:520x700,sleep:1500,tabsbutton,sleep:700,shot:narrow-list",
    },
    Scenario {
        name: "usage-consent",
        about: "Which usage may be read: the Usage page asking about Claude Code and Codex before anything is read, Skills saying history is off, Claude Code allowed with its usage showing at once and Codex put off, then Settings > Agent CLIs' two switches per agent with Claude Code's history turned off and the usage kept",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,newtab,tab:usage,sleep:4000,shot:usage-asked,tab:skills,sleep:3000,shot:skills-history-off,\
                 tab:usage,sleep:1500,usageconsent:codex=deny,sleep:1500,usageconsent:claude=allow,sleep:5000,\
                 shot:usage-allowed,tab:settings,sleep:1000,settingspage:agent-clis,sleep:3000,\
                 usageswitch:history-claude,sleep:1500,\
                 shot:settings-switches,tab:usage,sleep:2500,shot:usage-kept",
    },
    Scenario {
        name: "usage-unpriced",
        about: "Usage over made-up calls, the last days' mostly on models with no price: the headline note naming them and the chart's note that the cost is incomplete",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,newtab,tab:usage,sleep:4000,shot:usage-unpriced",
    },
    Scenario {
        name: "usage-prices",
        about: "Model prices: Set price on a model with no price opening the sheet on it, a rate refused with its reason, the price saved with Return and the total following, a second model mapped to the first and marked in the table, then the price reset to Unpriced and the sheet closed with Escape",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,newtab,tab:usage,sleep:4000,shot:usage-set-price,\
                 modelprice:set=1,sleep:1500,modelprice:return,modelprice:input=1.5,modelprice:output=abc,sleep:800,shot:sheet-invalid-rate,\
                 modelprice:output=6,modelprice:cacheread=0.15,modelprice:cachewrite=2,sleep:500,modelprice:return,sleep:2000,shot:sheet-saved,\
                 modelprice:row=claude-unpriced-small,sleep:800,modelprice:map=claude-unpriced-large,sleep:500,modelprice:save,sleep:2000,\
                 shot:sheet-mapped,modelprice:escape,sleep:1500,reveal:.usage-breakdown,sleep:500,shot:usage-custom-and-merged,\
                 modelprice:open,sleep:1000,modelprice:row=claude-unpriced-large,sleep:800,modelprice:reset,sleep:2000,shot:sheet-reset,\
                 modelprice:close,sleep:1500,shot:usage-unpriced-again",
    },
    Scenario {
        name: "usage-sources",
        about: "Settings › Agent CLIs' Usage sources: none yet, a public address refused over plain http, a test without and with the token (a 1Password reference), one account it skips, the source saved, tested from its row, edited, and removed after asking",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,tab:settings,sleep:1000,settingspage:agent-clis,sleep:3000,\
                 reveal:[data-setting=setting-usage-sources],sleep:500,shot:none-yet,\
                 usagesource:add,sleep:1000,usagesource:name=My plans,usagesource:url=http://8.8.8.8/limits,sleep:500,usagesource:save,sleep:1500,shot:public-http-refused,\
                 usagesource:url={quota},sleep:500,usagesource:test,sleep:2000,shot:test-refused,\
                 usagesource:token=op://Work/Quota/token,sleep:500,usagesource:test,sleep:2500,shot:test-found,\
                 usagesource:save,sleep:4000,reveal:[data-setting=setting-usage-sources],sleep:500,shot:saved,\
                 usagesource:rowtest=1,sleep:2500,reveal:[data-setting=setting-usage-sources],sleep:500,shot:row-tested,\
                 usagesource:edit=1,sleep:1000,shot:edit,usagesource:drop,sleep:500,shot:edit-token-dropped,usagesource:cancel,sleep:800,\
                 usagesource:remove=1,sleep:800,shot:remove-asked,usagesource:confirm,sleep:2000,shot:removed",
    },
    Scenario {
        name: "usage-limits",
        about: "What is left of the subscriptions, with a linked machine (`studio`) and one nothing answers on (`attic`): the Usage page's Limits view asking about Codex here and on studio; a Claude login that is on both machines once, with studio's newer reading, and the same email's team plan with an older reading and why there is no newer one; Codex allowed, with its single 30-day window and banked resets; studio's refused; then `/usage-limits` picked inside a message, which stays, its card, the card of an agent that reports no limits",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,newtab,tab:usage,sleep:3000,limits:show,sleep:5000,shot:asked,\
                 limits:allow=codex,sleep:4000,shot:codex-allowed,limits:deny=codex@machine:studio,sleep:2000,\
                 shot:studio-refused,\
                 newthread,sleep:3000,limits:type=Look at this first /usage-lim,sleep:1500,shot:slash-menu,\
                 limits:pick,sleep:3000,shot:card,limits:close,sleep:1000,shot:card-closed,\
                 newthread,sleep:1500,agent:scripted-b,sleep:1000,limits:type=/usage-limits,sleep:1000,limits:pick,\
                 sleep:2000,shot:card-no-limits",
    },
    Scenario {
        name: "usage-machines",
        about: "Usage added up over this machine, a linked one (`studio`) and one nothing answers on (`attic`): the total with attic named as missing, studio alone, this machine alone, then Model prices on every machine, where the one that did not take the change is named, and the total after a rescan",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,newtab,tab:usage,sleep:6000,shot:all-machines,reveal:.usage-breakdown,sleep:500,shot:all-by-model,\
                 hover:.usage-machine,sleep:1200,shot:picker-help,\
                 usagemachine:studio,sleep:1500,shot:studio,usagemachine:this,sleep:1500,shot:this-computer,\
                 usagemachine:all,sleep:1500,modelprice:open,sleep:2500,shot:prices-everywhere,\
                 modelprice:row=claude-unpriced-large,sleep:800,modelprice:input=3,modelprice:output=15,\
                 modelprice:cacheread=0.3,modelprice:cachewrite=3.75,modelprice:save,sleep:2500,shot:price-not-on-attic,\
                 modelprice:close,sleep:1500,usagerescan,sleep:4000,shot:all-rescanned",
    },
    Scenario {
        name: "usage-hover-dark",
        about: "the Usage chart over the same calls with the pointer swept across it and back, off it, stepped with the arrow keys and closed with Escape, for Cost and for Tokens: no shot may have a gap in the fill, the line or the grid at a day left behind",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,newtab,tab:usage,sleep:4000,shot:before,\
                 usagechart:0-100,usagechart:100-50,sleep:500,shot:cost-swept,\
                 usagechart:leave,sleep:500,shot:cost-left,\
                 usagechart:50-60,usagechart:right,sleep:200,usagechart:right,sleep:200,usagechart:right,sleep:200,\
                 usagechart:left,sleep:500,shot:cost-stepped,usagechart:escape,sleep:500,shot:cost-escaped,\
                 usagechart:tokens,sleep:1000,usagechart:0-100,usagechart:100-50,sleep:500,shot:tokens-swept,\
                 usagechart:right,sleep:200,usagechart:right,sleep:500,shot:tokens-stepped,\
                 usagechart:leave,sleep:500,shot:tokens-left",
    },
    Scenario {
        name: "usage-approximate",
        about: "Usage over the same calls plus some whose transcript is gone: the note counting the approximate costs under the headline, together with the unpriced warning",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,newtab,tab:usage,sleep:4000,shot:usage-approximate",
    },
    Scenario {
        name: "tabs-split",
        about: "Show Beside Current Tab: the plan and Usage side by side, each with its own header, a click on the other pane focusing it (the sidebar follows), and a 520 px window with the switcher",
        open_task: false,
        open_plan: true,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,newtab,tab:usage,sleep:1200,selecttab:1,sleep:500,tabmenu:2,sleep:500,\
                 shot:menu,menuitem:2,sleep:1500,shot:split-usage-focused,focuspane,sleep:1200,\
                 shot:split-plan-focused,window:520x700,sleep:1500,shot:narrow-switcher",
    },
    Scenario {
        name: "feedback",
        about: "⌘K Report a bug and Request a feature: the sheet for each kind, then a submit that fails (run with OT_FAKE_ISSUES_UNREACHABLE=1: the sandbox's tracker is a fake, so nothing is filed)",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:plans,sleep:1500,palettetype:Report a bug,sleep:800,palettekey:enter,sleep:800,\
                 shot:bug-empty,feedbacktitle:The sidebar flickers on resize,\
                 feedbackbody:Resize the window quickly.,sleep:500,shot:bug-filled,\
                 feedbacksubmit,sleep:800,shot:bug-signed-out",
    },
    Scenario {
        name: "feedback-browser",
        about: "Open in browser on both feedback forms, app details on and off, then a toast-free OpenUrl caller is checked by hand (opens real browser tabs)",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:plans,sleep:1500,palettetype:Report a bug,sleep:800,palettekey:enter,sleep:800,\
                 feedbacktitle:The sidebar flickers,feedbackbody:Resize quickly.,sleep:500,shot:bug-diagnostics-on,\
                 feedbackbrowser,sleep:2500,shot:bug-after-open-on,\
                 feedbackdiagnostics,sleep:500,feedbackbrowser,sleep:2500,shot:bug-after-open-off,\
                 palettetype:Request a feature,sleep:800,palettekey:enter,sleep:800,\
                 feedbacktitle:Export a plan,feedbackbody:Share it as Markdown.,sleep:500,feedbackbrowser,sleep:2500,shot:feature-after-open-on,\
                 feedbackdiagnostics,sleep:500,feedbackbrowser,sleep:2500,shot:feature-after-open-off",
    },
    Scenario {
        name: "triage",
        about: "⌘K Triage an issue: a thread in its own folder, with the report, the playbook and a draft, that has run nothing; the \
                repositories as they were; the thread sent to the scripted agent; then Have an agent investigate on a bug report, and \
                that sheet at phone width",
        open_task: false,
        open_plan: false,
        window: Some("1200x900"),
        remote: false,
        bundled: false,
        script: "tab:repositories,sleep:1500,shot:repositories-before,\
                 palettetype:triage,sleep:800,shot:palette,palettekey:enter,sleep:7000,shot:thread,\
                 tab:repositories,sleep:1500,shot:repositories-after,tab:chats,sleep:1500,chat:Triage an issue,sleep:2000,\
                 agent:scripted,sleep:1000,shot:another-agent,sendtap,sleep:7000,shot:sent,\
                 palettetype:Report a bug,sleep:800,palettekey:enter,sleep:800,feedbacktitle:The sidebar flickers on resize,\
                 feedbackbody:Resize the window quickly.,sleep:500,shot:bug-sheet,window:390x844,sleep:1200,shot:bug-sheet-phone,\
                 window:1200x900,sleep:1200,feedbackinvestigate,sleep:7000,shot:from-the-sheet",
    },
    Scenario {
        name: "feedback-feature",
        about: "⌘K Request a feature: the sheet, empty and filled",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:plans,sleep:1500,palettetype:Request a feature,sleep:800,palettekey:enter,sleep:800,\
                 shot:feature-empty,feedbacktitle:Export a plan as Markdown,\
                 feedbackbody:I want to share a plan outside the app.,sleep:500,shot:feature-filled",
    },
    Scenario {
        name: "tabs-narrow",
        about: "520 px wide: the header's tabs button, its list (a cross, a switch), then widened to the strip",
        open_task: false,
        open_plan: false,
        window: Some("520x760"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,rowtab:1,sleep:600,palettetype:Review the fixture,sleep:1500,\
                 palettekey:cmdenter,sleep:800,shot:tabs-button,\
                 tabsbutton,sleep:500,shot:tab-list,tabsclose:3,sleep:600,shot:closed-one,\
                 tabsrow:2,sleep:1200,shot:switched,window:1000x760,sleep:1200,shot:widened",
    },
    Scenario {
        name: "list-toolbar-phone",
        about: "Plans, Threads and Issues 390 px wide: search, View button and primary action on one row, and the View sheet",
        open_task: false,
        open_plan: false,
        window: Some("390x800"),
        remote: false,
        bundled: false,
        script: "tab:plans,sleep:1500,shot:plans-phone,viewsheet,sleep:600,shot:plans-sheet,\
                 viewrow:2,sleep:600,shot:plans-sort-choices,\
                 tab:chats,sleep:1500,shot:threads-phone,viewsheet,sleep:600,shot:threads-sheet,\
                 tab:issues,sleep:1500,shot:issues-phone",
    },
    Scenario {
        name: "list-toolbar-narrow",
        about: "Plans and Threads about 600 px wide: the collapsed toolbar in a narrow window",
        open_task: false,
        open_plan: false,
        window: Some("600x800"),
        remote: false,
        bundled: false,
        script: "tab:plans,sleep:1500,shot:plans-narrow,viewsheet,sleep:600,shot:plans-narrow-sheet,\
                 tab:chats,sleep:1500,shot:threads-narrow",
    },
    Scenario {
        name: "race-panel",
        about: "the plan's Output tab: the seeded race's candidates, scores and winner, and the per-driver win rate and cost",
        open_task: false,
        open_plan: true,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,plantab:output,sleep:1500,shot:race-panel",
    },
    Scenario {
        name: "context",
        about: "a project's context: the attach dialog, the Added by agent mark, a reorder and a design's image upload (not the native file picker or Finder drag)",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,ctxattach:Fixture thread,sleep:500,shot:attach-dialog,\
                 ctxattachpick:Verification,sleep:300,shot:attach-picked,ctxattachconfirm,\
                 tab:projects,sleep:1000,ctxopen:Verification,sleep:800,shot:context,\
                 ctxdrop:1,sleep:500,shot:reordered,\
                 ctxadd:design,sleep:500,shot:add-design,\
                 ctxupload:{root}/xtask/fixtures/verify-design.png,sleep:500,shot:uploaded,\
                 ctxtitle:Mockup,ctxsave,sleep:800,shot:saved",
    },
    Scenario {
        name: "agent-switch",
        about: "a started thread moved to another agent (the second scripted driver): the notice beside the composer, then the sent turn under a 'Switched from … to …' divider",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,shot:before,agent:scripted-b,\
                 sleep:800,shot:picked,send:What did we do in the first turn?,sleep:6000,shot:switched",
    },
    Scenario {
        name: "subagents-beside",
        about: "a thread whose agent started two subagents (the scripted driver): a card clicked shows the subagent's read-only thread beside the parent, the parent focused with Promote and Close on the beside pane, Promote showing it alone and its Back, the other card's pane closed leaving the parent alone, then a ⌘-click opening a new tab instead",
        open_task: false,
        open_plan: false,
        window: Some("1400x860"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{subagentchat},sleep:6000,shot:parent,\
                 subagentcard:1,sleep:2500,chatdrawer,sleep:800,shot:beside,\
                 focuspane,sleep:2000,shot:parent-focused,\
                 panepromote,sleep:2000,shot:promoted,\
                 paneback,sleep:1500,shot:back,\
                 chat:{subagentchat},sleep:2500,subagentcard:2,sleep:2500,shot:second-beside,\
                 paneclose,sleep:2000,shot:closed,\
                 subagentcardtab:1,sleep:2000,shot:new-tab",
    },
    Scenario {
        name: "real-subagents",
        about: "a real agent (OT_VERIFY_DRIVER, prompt OT_VERIFY_PROMPT) starts two subagents: the thread is started once the app is open, the second (slow) child is opened while it runs and shot every few seconds, then the parent until it is done, then each child",
        open_task: false,
        open_plan: false,
        window: Some("1400x860"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,shot:start,chat:{realtitle},\
                 sleep:3000,shot:t1,sleep:12000,shot:t2,opensubagentnth:2,sleep:4000,shot:live-1,sleep:4000,shot:live-2,sleep:4000,shot:live-3,sleep:4000,shot:live-4,sleep:4000,shot:live-5,sleep:4000,shot:live-6,sleep:4000,shot:live-7,sleep:4000,shot:live-8,\
                 tab:chats,sleep:1500,chat:{realtitle},sleep:1000,shot:t3,sleep:5000,shot:t4,sleep:5000,shot:t5,sleep:5000,shot:t6,sleep:5000,shot:t7,sleep:5000,shot:t8,sleep:5000,shot:t9,sleep:5000,shot:t10,sleep:5000,shot:t11,sleep:5000,shot:t12,sleep:5000,shot:t13,sleep:5000,shot:t14,sleep:5000,shot:t15,sleep:5000,shot:t16,sleep:5000,shot:t17,sleep:5000,shot:t18,sleep:5000,shot:t19,sleep:5000,shot:t20,sleep:5000,shot:t21,sleep:5000,shot:t22,sleep:5000,shot:t23,sleep:5000,shot:t24,\
                 opensubagentnth:1,sleep:2500,shot:child-1,tab:chats,sleep:1500,chat:{realtitle},sleep:2000,\
                 opensubagentnth:2,sleep:2500,shot:child-2",
    },
    Scenario {
        name: "subagents",
        about: "a thread whose agent started two subagents at once (the scripted driver): one card each in the transcript with its title, state and step count, then a subagent's own read-only thread, with no composer",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{subagentchat},sleep:6000,shot:parent,\
                 opensubagent:List the files,sleep:1500,shot:folders,\
                 chat:{subagentchat},sleep:1500,opensubagent:Print today,sleep:1500,shot:date",
    },
    Scenario {
        name: "fork-thread",
        about: "a started thread on an agent that cannot fork (the scripted driver) forked from the Threads list: the Fork action offered, the fork opened with its 'Forked with a shortened history' divider, and its first turn",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,tab:chats,sleep:1000,shot:list,\
                 forkchat:scripted-visual,sleep:1500,opentab:1,sleep:800,selecttab:2,sleep:1500,shot:forked,send:What did we do in the first turn?,\
                 sleep:6000,shot:first-turn",
    },
    Scenario {
        name: "attach-visual",
        about: "a thread's visual with its Attach to plan… button, the plan picker (the thread's project's plans first), a toast linking to the plan, the same visual attached again (already attached), then the plan's Context holding it",
        open_task: false,
        open_plan: false,
        window: Some("1100x1500"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:8000,shot:visual,attachvisual,sleep:2000,\
                 shot:picker,attachpick:1,sleep:1500,shot:attached,attachvisual,sleep:2000,attachpick:1,\
                 sleep:1500,shot:already,plan:01a2b000-0000-7000-8000-000000000002,sleep:2500,\
                 scrollcontext,sleep:800,shot:plan-context",
    },
    Scenario {
        name: "plan-designs-light",
        about: "the seeded plan's Context: its own tabs visual in the sandboxed frame and a design picture, labelled apart from the project's items, light",
        open_task: false,
        open_plan: true,
        window: Some("1100x1500"),
        remote: false,
        bundled: false,
        script: "sleep:2500,shot:plan-designs,scrollcontext,sleep:500,shot:plan-designs-picture",
    },
    Scenario {
        name: "plan-designs-dark",
        about: "the same plan Context in the dark scheme",
        open_task: false,
        open_plan: true,
        window: Some("1100x1500"),
        remote: false,
        bundled: false,
        script: "sleep:2500,shot:plan-designs,scrollcontext,sleep:500,shot:plan-designs-picture",
    },
    Scenario {
        name: "browser-pane",
        about: "the fixture thread's Browser pane: empty, a local page streamed in it, then beside the chat",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pane:browser,sleep:1000,\
                 shot:browser-empty,browseropen:{page},sleep:6000,shot:browser-page,\
                 pane:browsersplit,sleep:2500,shot:browser-split",
    },
    Scenario {
        name: "browser-native",
        about: "a local page in the fixture thread's Browser pane, drawn by the app's own webview: alone, beside the chat, hidden under ⌘K, then sent to the streamed profile",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pane:browser,sleep:1000,\
                 browseropen:{page},sleep:4000,shot:native-tab,pane:browsersplit,sleep:2500,\
                 shot:native-split,palettetype:fixture,sleep:1500,shot:native-under-commander",
    },
    Scenario {
        name: "browser-page",
        about: "a standalone Browser page from ⌘K's New browser tab: the palette row, the empty page in a window tab of its own, a local page in it, then back after another tab",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "palettetype:browser tab,sleep:1200,shot:palette,palettekey:enter,sleep:2500,\
                 shot:empty-page,browseropen:{page},sleep:4000,shot:page,selecttab:1,sleep:1500,\
                 shot:other-tab,selecttab:2,sleep:3000,shot:page-again",
    },
    Scenario {
        name: "default-browser",
        about: "Settings › Browser's Default browser and Open links in rows in the dev-app bundle, the second switched to the system browser and back, with Make OpenThrottle the default browser while another browser is; then a link handed over as macOS does (`openedlink`) landing in a Browser page of its own",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: true,
        script: "tab:settings,sleep:1500,settingspage:browser,sleep:2500,shot:default-browser,\
                 openlinksin:system,sleep:1200,shot:links-in-system-browser,\
                 openlinksin:openthrottle,sleep:1200,\
                 openedlink:{page},sleep:4000,shot:opened-link",
    },
    Scenario {
        name: "thread-links",
        about: "thread links the system hands the app (`openedlink`, as `open openthrottle://chat/<id>` does): a thread opening in a new tab, the same link from another tab bringing that tab forward, an unknown id saying the thread is not here, and a linked machine's thread saying where it is, with Copy Link",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:plans,sleep:1500,\
                 openedlink:openthrottle://chat/{linkchat},sleep:4000,shot:thread-link-new-tab,\
                 selecttab:1,sleep:1000,openedlink:openthrottle://chat/{linkchat},sleep:2000,\
                 shot:thread-link-same-tab,\
                 openedlink:openthrottle://chat/01a2344c-9c46-7d8e-8b63-3a266532109f,sleep:3000,\
                 shot:thread-not-here,\
                 openedlink:openthrottle://chat/01a2344c-9c46-7d8e-8b63-3a26653210a0?machine=studio,\
                 sleep:3000,shot:thread-on-machine",
    },
    Scenario {
        name: "prompt-links",
        about: "prompt links the system hands the app (`openedlink`, as `open 'openthrottle://new?prompt=hi'` does, plan 01a29e9e): a new-thread link with a repository, driver, an unknown model and two zero-width characters opening an unsent draft with its notice, then a thread link (`openthrottle://chat/<id>?prompt=…`) appending its prompt to that thread's draft with Undo; nothing is sent",
        open_task: false,
        open_plan: false,
        window: Some("1100x720"),
        remote: false,
        bundled: false,
        script: "tab:plans,sleep:1500,\
                 openedlink:openthrottle://new?prompt=Fix+the+%E2%80%8Bflaky+test%E2%80%8D+in+ot-loop&repo=ot-verify/fixture&provider=scripted&model=gpt-unknown,\
                 sleep:9000,shot:new-thread-draft,\
                 openedlink:openthrottle://chat/{linkchat}?prompt=Also+check+the+second+link,\
                 sleep:3000,shot:thread-draft-appended",
    },
    Scenario {
        name: "session-import",
        about: "importing past agent sessions (plan 01a29eb2): the one-time card, Settings › Import with its pre-selected rows, All with the folders that are gone, a search, an import running with Cancel and its toast once the page is left, then the imported threads with their badge and a history-only thread saying why it cannot be resumed",
        open_task: false,
        open_plan: false,
        window: Some("1100x760"),
        remote: false,
        bundled: false,
        script: "tab:plans,sleep:2500,shot:card,\
                 sessioncard,sleep:1500,shot:picker,\
                 sessionmode:all,sleep:300,sessionmissing,sleep:300,shot:all-rows,\
                 sessiontoggle:3,sessiontoggle:5,sleep:300,shot:ticked,\
                 sessionsearch:fresh,sleep:300,shot:search,\
                 sessionstart,sleep:1500,shot:progress,\
                 tab:plans,sleep:1500,shot:toast,\
                 sleep:9000,tab:settings,sleep:800,shot:done,\
                 tab:chats,sleep:1500,settledsection,sleep:800,shot:imported-rows,\
                 chat:Port the old parser,sleep:1500,chatdrawer,sleep:800,shot:history-only",
    },
    Scenario {
        name: "prompt-link-pr",
        about: "prompt links with `pr` on the fake forge (plan 01a29e9e): a new draft's chip naming pull request 15's head branch, which the thread would start on, then pull request 11 from a fork and 99 the forge does not have, each keeping the default target; nothing is sent",
        open_task: false,
        open_plan: false,
        window: Some("1100x720"),
        remote: false,
        bundled: false,
        script: "tab:plans,sleep:1500,\
                 openedlink:openthrottle://new?prompt=Review+this+pull+request&repo=ot-verify/fixture&pr=15,\
                 sleep:4000,shot:pr-branch,\
                 openedlink:openthrottle://new?prompt=Review+this+pull+request&repo=ot-verify/fixture&pr=11,\
                 sleep:4000,shot:pr-fork,\
                 openedlink:openthrottle://new?prompt=Review+this+pull+request&repo=ot-verify/fixture&pr=99,\
                 sleep:4000,shot:pr-not-found",
    },
    Scenario {
        name: "opened-link-target",
        about: "where a page opened from another app lands, in the dev-app bundle: Settings › Browser's Links opened from other apps row, set to the focused thread's pane; a link handed over as macOS does (`openedlink`) opening in the fixture thread's Browser pane; and that tab's right-click menu (`browsertabmenu:1`) with Open in the other browser",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: true,
        script: "tab:settings,sleep:1500,settingspage:browser,sleep:2500,reveal:#browser-search-title,\
                 sleep:800,shot:setting-default,pagedefault:openedlinks:threadPane,sleep:1200,\
                 shot:setting-pane,tab:chats,sleep:1500,chat:Fixture thread,sleep:1500,\
                 openedlink:{page},sleep:4500,shot:opened-in-pane,browsertabmenu:1,sleep:1000,\
                 shot:tab-menu",
    },
    Scenario {
        name: "opened-link-pr",
        about: "a pull request link handed over as macOS does (`openedlink`) for a repository the fixture knows, on the fake forge: it opens the pull request's page (not a browser tab), for the fixture repository and pull request 15",
        open_task: false,
        open_plan: false,
        window: Some("1280x760"),
        remote: false,
        bundled: false,
        script: "tab:plans,sleep:1500,\
                 openedlink:https://github.com/ot-verify/fixture/pull/15,sleep:4000,shot:opened-link-pr",
    },
    Scenario {
        name: "opened-link-prompt",
        about: "a prompt link handed over as macOS does (`openedlink`): `openthrottle://new?prompt=…` opens a new draft holding the sample text, unsent (no message in any thread)",
        open_task: false,
        open_plan: false,
        window: Some("1280x760"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,\
                 openedlink:openthrottle://new?prompt=Summarize+the+open+pull+requests,sleep:4000,\
                 shot:opened-link-prompt",
    },
    Scenario {
        name: "browser-streamed",
        about: "the local page in the Browser pane sent from the app's own webview to the streamed profile, as when a webview cannot be made",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pane:browser,sleep:1000,\
                 browseropen:{page},sleep:4000,shot:native,browserstreamed,sleep:12000,shot:streamed",
    },
    Scenario {
        name: "agent-preview",
        about: "a thread whose (scripted) agent opened two tabs: its floating preview over the chat, above a grown composer, in a corner, collapsed, its tab picker, then docked in the Browser pane",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{agentchat},sleep:12000,shot:agent-preview,\
                 type:Look at the page the agent opened and tell me whether the heading reads well. \
                 Then check the button below it and the field under that one as well please.,\
                 sleep:1000,shot:agent-preview-composer,agentpreview:corner:top-left,sleep:1200,\
                 shot:agent-preview-corner,agentpreview:select:1,sleep:3000,shot:agent-preview-other-tab,\
                 agentpreview:collapse,sleep:800,shot:agent-preview-collapsed,agentpreview:collapse,\
                 agentpreview:pane,sleep:4000,shot:agent-preview-pane",
    },
    Scenario {
        name: "agent-control",
        about: "a thread whose (scripted) agent opened a tab: Take control on its floating preview, the page held (taking input) docked in the Browser pane, then handed back",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{agentchat},sleep:12000,shot:agent-watching,\
                 agentpreview:take,sleep:2500,shot:agent-taken,agentpreview:pane,sleep:4000,\
                 shot:agent-taken-pane,agentpreview:handback,sleep:2500,shot:agent-handed-back",
    },
    Scenario {
        name: "threads-drop-files",
        about: "files dropped on a thread's row in the Threads list open it with them attached, unsent",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,shot:list,dropfiles:1,sleep:3000,shot:opened-with-files",
    },
    Scenario {
        name: "text-attachments",
        about: "the fixture thread's composer with a .md, a .rs and a PNG attached, then the sent turn with its chips",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,attachfiles,sleep:2500,\
                 shot:composer-chips,send:Here are the files,sleep:3000,shot:sent-turn",
    },
    Scenario {
        name: "attachment-preview",
        about: "a file of each type previewed from the composer's chips and again from the sent turn: Markdown and its source, code, CSV, HTML, PDF, audio, ZIP, an image, a locked ZIP, a damaged PDF and a binary",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,attachpreviews,sleep:5000,\
                 shot:chips,preview:notes.md,sleep:2500,shot:composer-notes-md,previewsource,\
                 sleep:500,shot:composer-markdown-source,previewclose,sleep:500,preview:retry.rs,\
                 sleep:2500,shot:composer-retry-rs,previewescape,sleep:800,shot:closed-by-escape,\
                 preview:runs.csv,sleep:2500,shot:composer-runs-csv,previewclose,sleep:500,\
                 preview:page.html,sleep:2500,shot:composer-page-html,previewclose,sleep:500,\
                 preview:report.pdf,sleep:2500,shot:composer-report-pdf,previewclose,sleep:500,\
                 preview:tone.wav,sleep:2500,shot:composer-tone-wav,previewclose,sleep:500,\
                 preview:sources.zip,sleep:2500,shot:composer-sources-zip,previewclose,sleep:500,\
                 preview:screenshot.png,sleep:2500,shot:composer-screenshot-png,previewclose,\
                 sleep:500,preview:locked.zip,sleep:2500,shot:composer-locked-zip,previewclose,\
                 sleep:500,preview:damaged.pdf,sleep:2500,shot:composer-damaged-pdf,previewclose,\
                 sleep:500,preview:model.bin,sleep:2500,shot:composer-model-bin,previewclose,\
                 sleep:500,send:Here are the files,sleep:5000,shot:sent,preview:notes.md,sleep:2500,\
                 shot:sent-notes-md,previewclose,sleep:500,preview:retry.rs,sleep:2500,\
                 shot:sent-retry-rs,previewclose,sleep:500,preview:runs.csv,sleep:2500,\
                 shot:sent-runs-csv,previewclose,sleep:500,preview:page.html,sleep:2500,\
                 shot:sent-page-html,previewclose,sleep:500,preview:report.pdf,sleep:2500,\
                 shot:sent-report-pdf,previewclose,sleep:500,preview:tone.wav,sleep:2500,\
                 shot:sent-tone-wav,previewclose,sleep:500,preview:sources.zip,sleep:2500,\
                 shot:sent-sources-zip,previewclose,sleep:500,preview:screenshot.png,sleep:2500,\
                 shot:sent-screenshot-png,previewclose,sleep:500,preview:locked.zip,sleep:2500,\
                 shot:sent-locked-zip,previewclose,sleep:500,preview:damaged.pdf,sleep:2500,\
                 shot:sent-damaged-pdf,previewclose,sleep:500,preview:model.bin,sleep:2500,\
                 shot:sent-model-bin,previewclose,sleep:500",
    },
    Scenario {
        name: "composer-image-as-file",
        about: "a picture attached in a thread whose agent takes none (the scripted driver): the composer says it goes as a file, then the sent turn",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,attachfiles,sleep:2500,\
                 shot:note,send:What is in the picture?,sleep:4000,shot:sent-turn",
    },
    Scenario {
        name: "composer-files",
        about: "a PDF, a ZIP and a 30 MiB file attached in a scripted thread's composer, uploading and then ready, then the sent turn with its chips",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,attachbinaries,sleep:200,\
                 shot:uploading,sleep:8000,shot:ready,send:Look at these files,sleep:5000,shot:sent",
    },
    Scenario {
        name: "question-files",
        about: "a scripted thread's question card with a note and a picture attached to the answer, answered, then the answered card with its files, again after leaving the thread and reopening it",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{questionchat},sleep:6000,shot:question,answerfiles,\
                 sleep:3000,shot:files-attached,permissionkey:1,sleep:3000,openresolved,sleep:1500,\
                 shot:answered,chat:{visualchat},sleep:5000,chat:{questionchat},sleep:5000,\
                 openresolved,sleep:1500,shot:reopened",
    },
    Scenario {
        name: "composer-markup",
        about: "Mark up on a 2400 × 1500 image in a scripted thread's composer: rectangle, arrow, pen and text drawn while fitted to the window, undo, redo, clear, actual size, Done, reopened, reverted, redone and sent",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,attachlarge,sleep:3000,\
                 preview:dashboard.png,sleep:2000,shot:preview,markup:start,sleep:2500,\
                 markup:rectangle,markupdrag:5x8-45x37,markup:arrow,markup:blue,\
                 markupdrag:30x60-60x25,markup:pen,markup:green,markupdrag:62x55-92x50,\
                 markup:text,markup:black,markupdrag:8x52-8x52,sleep:800,markuptext:Check this total,\
                 sleep:800,shot:drawn,markup:undo,sleep:500,shot:undone,markup:redo,sleep:500,\
                 markup:clear,sleep:500,shot:cleared,markup:undo,sleep:500,markup:actual,sleep:800,\
                 shot:actual-size,markup:done,sleep:3000,shot:chip,preview:dashboard.png,sleep:2500,\
                 shot:marked-preview,markup:start,sleep:2500,shot:reopened,markup:cancel,sleep:500,\
                 preview:dashboard.png,sleep:2000,markup:revert,sleep:1500,preview:dashboard.png,\
                 sleep:2500,shot:reverted,markup:start,sleep:2500,markup:rectangle,\
                 markupdrag:55x8-95x37,markup:text,markup:yellow,markupdrag:56x42-56x42,sleep:800,\
                 markuptext:Sent marks,sleep:800,markup:done,sleep:3000,send:What is marked here?,\
                 sleep:5000,shot:sent,preview:dashboard.png,sleep:2500,shot:sent-preview",
    },
    Scenario {
        name: "composer-drafts",
        about: "a draft typed in the fixture thread with attachments, read back from otd by a second window's composer",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:6000,attachfiles,sleep:3000,\
                 type:Half written draft,sleep:2000,shot:typed,newwindow,inwindow:2,sleep:2500,\
                 tab:chats,sleep:1500,chat:Fixture thread,sleep:3000,shot:restored-in-new-window",
    },
    Scenario {
        name: "composer-cite",
        about: "part of a scripted reply selected: its Cite button, a quote chip with a comment, a second from another reply, the button over a selection across replies, the context menu, a chip click scrolling to its reply, and the sent message",
        open_task: false,
        open_plan: false,
        window: Some("1100x720"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,send:scripted-reply parser,sleep:5000,\
                 send:scripted-reply formatter,sleep:5000,selectreply:1,sleep:1000,shot:selected,cite,\
                 sleep:1500,citecomment:Why only one token?,sleep:1500,shot:first-quote,selectreply:2,sleep:1000,\
                 cite,sleep:1500,citecomment:Can it keep the column?,sleep:1500,shot:two-quotes,selectacross:1,\
                 sleep:1000,shot:across-replies,replymenu:1,sleep:1000,shot:menu,menuescape,sleep:500,\
                 quotechip:1,sleep:800,shot:scrolled-to-reply,sendtap,sleep:5000,scroll:bottom,sleep:1000,shot:sent",
    },
    Scenario {
        name: "composer-edit-from-here",
        about: "Edit from here on the third of five messages, the one with attachments: its dialog with and without Also restore files, the two turns left with the message and its files back in the composer and the half-typed draft stashed, Undo bringing every turn back, then the edit again and a new message sent",
        open_task: false,
        open_plan: false,
        window: Some("1100x760"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,send:scripted-reply one,sleep:4000,attachfiles,\
                 sleep:2000,type:scripted-reply two,sleep:500,sendtap,sleep:4000,\
                 send:scripted-reply three,sleep:4000,send:scripted-reply four,sleep:4000,\
                 type:half typed thought,sleep:1000,scroll:bottom,\
                 sleep:1000,shot:before,editfrom:3,sleep:2500,shot:dialog,restorefiles,sleep:1500,\
                 shot:dialog-with-files,restorefiles,sleep:500,editconfirm,sleep:4000,scroll:bottom,\
                 sleep:1000,shot:edited,editundo,sleep:4000,scroll:bottom,sleep:1000,shot:undone,\
                 editfrom:3,sleep:2500,editconfirm,sleep:4000,sendtap,sleep:5000,scroll:bottom,\
                 sleep:1000,shot:sent",
    },
    Scenario {
        name: "composer-steer",
        about: "a running scripted turn with a message queued behind it, the message sent into the turn with chat.steer, and the transcript with it in place, again after leaving the thread and coming back",
        open_task: false,
        open_plan: false,
        window: Some("1100x720"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,send:scripted-steer,sleep:3000,\
                 send:Also check the error messages,sleep:2000,shot:queued,steerqueued,sleep:4000,\
                 scroll:bottom,sleep:1000,shot:steered,tab:plans,sleep:1500,tab:chats,sleep:1000,\
                 chat:{visualchat},sleep:4000,scroll:bottom,sleep:1000,shot:reloaded",
    },
    Scenario {
        name: "composer-goal",
        about: "/goal on a scripted thread: the / menu's entry, a goal running turns on its own until met, one stopped at its turn limit, one paused and resumed, one stopped by Stop and one by a question",
        open_task: false,
        open_plan: false,
        window: Some("1100x720"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,type:/goa,sleep:1500,shot:menu,\
                 send:/goal scripted-goal 3,sleep:2500,shot:running,sleep:14000,scroll:bottom,\
                 sleep:1000,shot:met,send:/goal --turns 2 scripted-goal 5,sleep:13000,scroll:bottom,\
                 sleep:1000,shot:limit,send:/goal scripted-goal 9,sleep:1500,goaltoggle,sleep:6000,\
                 scroll:bottom,sleep:1000,shot:paused,goaltoggle,sleep:1500,shot:resumed,stopturn,\
                 sleep:3000,scroll:bottom,sleep:1000,shot:stopped,send:/goal scripted-ask-goal,\
                 sleep:4000,scroll:bottom,sleep:1000,shot:question,stopturn,sleep:3000,\
                 send:/goal clear,sleep:2000,shot:cleared",
    },
    Scenario {
        name: "composer-follow-ups",
        about: "queue or steer while a scripted turn runs: Settings, two messages queued with Return, the send button's tooltip, Shift+Cmd+E editing the latest and Shift+Cmd+S steering the oldest, then with Steer set Cmd+Return queuing and Return steering",
        open_task: false,
        open_plan: false,
        window: Some("1100x720"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,reveal:.segmented[aria-label='Messages sent while the agent works'],\
                 sleep:500,shot:setting-queue,tab:chats,sleep:1500,chat:{visualchat},\
                 sleep:6000,send:scripted-steer,sleep:3000,type:First follow-up,sleep:500,enterkey,\
                 sleep:2000,type:Second follow-up,sleep:500,enterkey,sleep:2000,type:Third,sleep:500,\
                 hover:button.btn.send,sleep:1500,shot:queue-default,editkey,sleep:1000,shot:edit-latest,\
                 steerkey,sleep:5000,scroll:bottom,sleep:1000,shot:steered-oldest,tab:settings,sleep:1500,\
                 followups:steer,sleep:500,\
                 reveal:.segmented[aria-label='Messages sent while the agent works'],sleep:500,shot:setting-steer,tab:chats,sleep:1500,chat:{visualchat},\
                 sleep:4000,send:scripted-steer,sleep:3000,type:Queued with the other key,sleep:500,\
                 cmdenter,sleep:2000,type:Steered with Return,sleep:500,hover:button.btn.send,sleep:1500,\
                 shot:steer-default,enterkey,sleep:5000,scroll:bottom,sleep:1000,shot:steered-by-return",
    },
    Scenario {
        name: "composer-suggest",
        about: "Settings › Composer's Suggest the next message, off then on; after a scripted turn the grey suggestion in the empty composer, Tab putting it in the draft unsent, and Esc dropping the next one",
        open_task: false,
        open_plan: false,
        window: Some("1100x720"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,reveal:#composer-suggest-title,sleep:500,shot:setting-off,\
                 tab:chats,sleep:1500,chat:{visualchat},sleep:6000,send:scripted-reply parser,sleep:6000,\
                 shot:off-nothing,tab:settings,sleep:1500,suggestions,sleep:500,\
                 reveal:#composer-suggest-title,sleep:500,shot:setting-on,tab:chats,sleep:1500,\
                 chat:{visualchat},sleep:4000,send:scripted-reply formatter,sleep:8000,shot:suggested,\
                 tabkey,sleep:1500,shot:accepted,enterkey,sleep:8000,scroll:bottom,sleep:1000,\
                 shot:suggested-again,esckey,sleep:1500,shot:dismissed",
    },
    Scenario {
        name: "composer-mentions",
        about: "the composer's `@` menu: every section for a bare `@` and an unreachable linked machine, a thread found by its title and written as a chip, a folder mentioned by its path, a model found and picked, and the sent message",
        open_task: false,
        open_plan: false,
        window: Some("1100x720"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,type:@,sleep:2500,shot:menu,\
                 type:@fixt,sleep:2000,shot:thread-search,mentionrow:1,sleep:1500,shot:thread-chip,\
                 mentionfolder:/tmp/ot-verify/fixture,sleep:1500,shot:thread-and-folder,\
                 type:@fold,sleep:2000,shot:folder-entry,type:Ask @opus,sleep:2000,shot:model-search,mentionrow:1,sleep:1500,shot:model-chip,\
                 sendtap,sleep:5000,scroll:bottom,sleep:1000,shot:sent",
    },
    Scenario {
        name: "pull-requests",
        about: "the Pull requests page on the fake forge (plan 01a2a1b0): loading, three repositories that cannot be read in one notice, its details, dismissed, a second page, a refresh that no forge answers, then every repository's pull requests in one list with review and checks, narrowed by repository and sorted by number, saved as a view, a second view moved earlier and renamed, then the daemon restarted and the views read back with their filters",
        open_task: false,
        open_plan: false,
        window: Some("1280x760"),
        remote: false,
        bundled: false,
        // The slow parts wait for otd's own second try of a forge that did not answer.
        script: "tab:pullrequests,sleep:1000,shot:loading,sleep:7000,shot:failures,\
                 prdetails,sleep:500,shot:failure-details,prdismiss,sleep:500,shot:dismissed,\
                 reveal:.list-footer,sleep:500,shot:load-more,prmore,sleep:700,shot:loading-more,\
                 sleep:7000,shot:second-page,prrefresh,sleep:1000,shot:refreshing,sleep:7000,shot:refresh-failed,\
                 prretry,sleep:3000,shot:list,\
                 prmenu:checks:3,sleep:500,shot:failing-checks,prmenu:checks:1,sleep:300,\
                 prmenu:repository:2,sleep:300,prmenu:sort:5,sleep:500,shot:narrowed,\
                 prsave,sleep:500,shot:name-form,prname:Fixture by number,sleep:1200,shot:saved,\
                 prtab:1,sleep:500,prmenu:checks:3,sleep:300,prsave,sleep:300,prname:Failing checks,sleep:1200,shot:two-views,\
                 prviewmenu:2,sleep:800,shot:moved-earlier,prviewmenu:1,sleep:500,prname:Needs a fix,sleep:1200,shot:renamed,\
                 daemon:stop,connwait:offline,sleep:500,daemon:start,connwait:online,sleep:3500,\
                 prtab:2,sleep:800,shot:restored-after-restart,prtab:3,sleep:800,shot:restored-second",
    },
    Scenario {
        name: "pull-request-filters",
        about: "the Pull requests page's filters on one line in the default 980 x 700 window: nothing set, then a long author and repository chosen, at normal text size and two sizes up (`textlarger`); More filters opened, a filter inside it opened, changed and cleared by keyboard (`prfilter:<menu>`, `prfilterkey:<down|up|press|escape>`), then a 520 px and a phone-sized window with their menus",
        open_task: false,
        open_plan: false,
        window: Some("980x700"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,shot:default,prmenu:author:2,sleep:1500,prmenu:repository:2,sleep:1500,shot:long-values,\
                 prfilter:sort,sleep:500,shot:sort-menu,prfilterkey:escape,sleep:300,\
                 textlarger,sleep:500,textlarger,sleep:800,shot:two-sizes-up,\
                 prfilter:more,sleep:500,shot:more-open,prfilterkey:down,sleep:200,prfilterkey:down,sleep:200,prfilterkey:down,sleep:200,\
                 prfilterkey:press,sleep:500,shot:checks-in-more,prfilterkey:down,sleep:200,prfilterkey:press,sleep:1500,shot:checks-set,\
                 prfilter:more,sleep:500,prfilterkey:press,sleep:500,shot:author-in-more,prfilterkey:escape,sleep:500,\
                 prfilterkey:press,sleep:500,prfilterkey:up,sleep:200,prfilterkey:press,sleep:1500,shot:author-cleared,\
                 prmenu:author:2,sleep:1000,window:520x760,sleep:1000,shot:narrow,prfilter:more,sleep:500,shot:narrow-more,prfilterkey:escape,sleep:300,\
                 window:390x844,sleep:1000,shot:phone,prfilter:sort,sleep:500,shot:phone-sort",
    },
    Scenario {
        name: "pull-request-review",
        about: "a pull request's Files tab on the fake forge (plan 01a2a1b0): line comments kept as drafts (`prdcomment:<hunk>:<line>:<text>`) with a pending-review bar counting them, one changed and one deleted, the daemon restarted and the drafts read back, a push to the branch (`prdpush`) marking them outdated, a new comment on the new head, then Submit review (`prdreview:<comment|approve|changes>:<summary>`, `prdsubmit`) as Request changes posting only the current draft in one review",
        open_task: false,
        open_plan: false,
        window: Some("1280x1000"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,propen:1,sleep:2500,prdtab:5,sleep:1000,shot:files,\
                 prdcomment:1:2:This comment line is new; does it need a test?,sleep:1500,shot:first-draft,\
                 prdcomment:1:3:Closing brace looks fine.,sleep:1500,shot:two-drafts,\
                 daemon:stop,connwait:offline,sleep:500,daemon:start,connwait:online,sleep:3500,\
                 prdrefresh,sleep:2500,shot:drafts-after-restart,\
                 prdtab:2,sleep:600,prdpush,sleep:2500,prdtab:5,sleep:1000,shot:outdated,\
                 prdcomment:1:2:Checking the new head.,sleep:1500,\
                 prdreview:changes:Please add a test before merging.,sleep:800,shot:submit-ready,\
                 prdsubmit,sleep:3000,shot:submitted,prdtab:2,sleep:800,shot:conversation",
    },
    Scenario {
        name: "pull-request-shared",
        about: "pull request sharing across machines (plan 01a2a1b0): a pull request's page read here, then this Mac's daemon restarted with no forge sign-in while a linked machine, `studio`, has one: Refresh reads the page through studio and says so, a comment (`prdnote:<text>`) and an approval (`prdsendreview:approve:<text>`) go through it, and merging is disabled saying only reviews go through studio",
        open_task: false,
        open_plan: false,
        window: Some("1280x1000"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,propen:2,sleep:2500,shot:local,\
                 daemon:stop,connwait:offline,sleep:500,daemon:start,connwait:online,sleep:3500,\
                 prdrefresh,sleep:3500,shot:through-studio,\
                 prdtab:2,sleep:800,prdnote:Looks right from here,sleep:2500,shot:comment-sent,\
                 prdsendreview:approve:Approved through studio,sleep:2500,shot:review-sent,\
                 prdtab:1,sleep:800,reveal:.pr-via,sleep:500,shot:merge-disabled",
    },
    Scenario {
        name: "pull-request-offline",
        about: "the Pull requests list and a pull request's page in a phone-sized window (plan 01a2a1b0): the list as cards, the page and its Files tab with a written review guide, then the daemon stopped: the list and the opened pull request, its guide included, still readable with when they were fetched; a comment (`prdnote:<text>`) and a review (`prdsendreview:<approve|changes|comment>:<text>`) written offline marked as waiting, then the daemon back: both sent",
        open_task: false,
        open_plan: false,
        window: Some("390x844"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,shot:list,propen:1,sleep:2500,reveal:.pr-fetched,sleep:500,shot:overview,\
                 prdtab:5,sleep:1000,prdguide,sleep:4000,reveal:.pr-guide,sleep:500,shot:files-and-guide,\
                 tab:pullrequests,sleep:1000,daemon:stop,connwait:offline,sleep:800,shot:list-offline,\
                 propen:1,sleep:1500,reveal:.pr-fetched,sleep:500,shot:overview-offline,\
                 prdtab:5,sleep:1000,reveal:.pr-guide,sleep:500,shot:files-offline,\
                 prdtab:2,sleep:800,prdnote:Looks good from the train,sleep:500,\
                 prdsendreview:approve:Ship it,sleep:800,reveal:.pr-pending,sleep:500,shot:waiting,\
                 daemon:start,connwait:online,sleep:4500,reveal:.pr-comment,sleep:500,shot:sent",
    },
    Scenario {
        name: "pull-request-guide",
        about: "a pull request's review guide on the fake forge (plan 01a2a1b0), written by the scripted driver as background text: Generate review guide on the Files tab (`prdguide`), its summary and ordered stops, Follow guide (`prdguidefollow`) bringing the first hunk into view with its Look closely flag, Next (`prdguidenext`) to the second file, the daemon restarted and the guide read back, then a push to the branch (`prdpush`) marking it stale with Regenerate, which writes it for the new head",
        open_task: false,
        open_plan: false,
        window: Some("1280x1000"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,propen:1,sleep:2500,prdtab:5,sleep:1000,shot:no-guide,\
                 prdguide,sleep:4000,shot:written,\
                 prdguidenext,sleep:1500,shot:second-stop,prdguidenext,sleep:1500,shot:third-stop,\
                 daemon:stop,connwait:offline,sleep:500,daemon:start,connwait:online,sleep:3500,\
                 prdrefresh,sleep:3000,shot:after-restart,prdguidestop,sleep:800,shot:stopped,prdguidefollow,sleep:1500,shot:following-again,\
                 prdtab:2,sleep:600,prdpush,sleep:2500,prdtab:5,sleep:1500,shot:stale,\
                 prdguide,sleep:4000,shot:regenerated",
    },
    Scenario {
        name: "pull-request-viewed",
        about: "a pull request's Files tab on the fake forge (plan 01a2a1b0): the first file marked viewed (`prdviewed`, key V) folding its diff with the Viewed count in the file list, the second file marked too, the daemon restarted and the marks read back, then a push to the branch (`prdpush`) that changes the second file's patch: it reopens unmarked while the first stays viewed",
        open_task: false,
        open_plan: false,
        window: Some("1280x1000"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,propen:1,sleep:2500,prdtab:5,sleep:1000,shot:files,\
                 prdviewed,sleep:1500,shot:first-viewed,\
                 prdfile:2,sleep:800,prdviewed,sleep:1500,shot:both-viewed,\
                 daemon:stop,connwait:offline,sleep:500,daemon:start,connwait:online,sleep:3500,\
                 prdrefresh,sleep:2500,shot:viewed-after-restart,\
                 prdtab:2,sleep:600,prdpush,sleep:2500,prdtab:5,sleep:1000,shot:after-push,\
                 prdfile:1,sleep:800,shot:first-still-viewed",
    },
    Scenario {
        name: "pull-request-merge",
        about: "a pull request's merge control on the fake forge (plan 01a2a1b0): the Overview tab's Merge section with only the methods the repository allows (the fake's repository has no rebase), the proposed squash message without the agent's Co-authored-by and Generated-with lines but with the human co-author and the Plan-Id and Task-Id footers, the title edited (`prdmergetitle`), another method picked (`prdmerge`), Auto-merge turned on (`prdautomerge:on`), then Settings › Threads' switch for leaving agent credits out (`settingspage:threads`) turned off and the message back with the credits",
        open_task: false,
        open_plan: false,
        window: Some("1280x1000"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,propen:1,sleep:2500,shot:merge-control,\
                 prdmergetitle:Fix the launch crash (#1),sleep:600,shot:title-edited,\
                 prdmerge:merge,sleep:600,shot:merge-commit,prdmerge:squash,sleep:600,\
                 prdautomerge:on,sleep:2500,shot:auto-merge-on,\
                 tab:settings,sleep:1500,settingspage:threads,sleep:1500,reveal:[data-row=threads-strip-agent-credits],sleep:500,shot:setting,stripcredits:off,sleep:600,shot:setting-off,\
                 tab:pullrequests,sleep:2000,propen:1,sleep:2500,shot:credits-kept",
    },
    Scenario {
        name: "pull-request-loading",
        about: "a pull request's page on a fake forge that takes seconds to answer: its placeholders on each tab and in a 520 px and a phone-sized window (`fitswide`), then the page loaded in the same layout, a slow refresh keeping it on screen with the spinner in the refresh button, a first load that fails with its reason, Try again loading it, and a pull request with no description, reviewers or labels saying so",
        open_task: false,
        open_plan: false,
        window: Some("1280x800"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,shot:list,propen:1,sleep:1000,shot:loading-overview,\
                 prdtab:2,sleep:500,shot:loading-conversation,prdtab:3,sleep:500,shot:loading-checks,\
                 prdtab:4,sleep:500,shot:loading-commits,prdtab:5,sleep:500,shot:loading-files,\
                 prdtab:1,window:520x800,sleep:1000,shot:loading-narrow,fitswide:.pr-page,\
                 window:390x844,sleep:1000,shot:loading-phone,fitswide:.pr-page,\
                 window:1280x800,sleep:14000,shot:loaded,prdnote:Looks right,sleep:1500,shot:refreshing,sleep:5000,\
                 window:520x800,sleep:1000,shot:loaded-narrow,fitswide:.pr-page,window:1280x800,sleep:500,\
                 tab:pullrequests,sleep:5500,shot:list-again,propen:2,sleep:3000,shot:failed,\
                 prdtryagain,sleep:3000,shot:tried-again",
    },
    Scenario {
        name: "pull-request-missing",
        about: "a pull request on a fake forge that refuses its diff as too large: its Overview, Conversation, Checks and Commits as always with no error, the Files tab with the files and why there is no diff, in a 520 px and a phone-sized window too (`fitswide`), Try again refused again and then answered; then one whose checks, approvals, threads, comments and commits could not be read, each shown as not known with a caution over Merge",
        open_task: false,
        open_plan: false,
        window: Some("1280x800"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,propen:1,sleep:2500,shot:overview,prdtab:2,sleep:600,shot:conversation,\
                 prdtab:3,sleep:600,shot:checks,prdtab:4,sleep:600,shot:commits,prdtab:5,sleep:1000,shot:files-no-diff,\
                 window:520x800,sleep:1000,shot:files-narrow,fitswide:.pr-page,\
                 window:390x844,sleep:1000,reveal:.pr-diff-missing,sleep:500,shot:files-phone,fitswide:.pr-page,\
                 window:1280x800,sleep:1000,shot:before-retry,prdtryagain,sleep:1000,shot:trying-again,sleep:5000,shot:refused-again,\
                 prdtryagain,sleep:2500,shot:diff-loaded,\
                 prdtab:1,sleep:800,shot:unknown-overview,prdtab:2,sleep:600,shot:unknown-conversation,\
                 prdtab:3,sleep:600,shot:unknown-checks,prdtab:4,sleep:600,shot:unknown-commits",
    },
    Scenario {
        name: "pull-request-large",
        about: "a pull request of 485 files on a fake forge: its details with the real count before any file is there, the Files tab's placeholders, the first 100 files with their patches and the \"100 of 485 files\" row; a file marked viewed and a draft comment kept while Load more files fails (the reason and Try again in that row), loads and adds files above the ones in view without moving them; every page loaded, a file the forge gives no patch of with why and the way to the forge, in a 520 px and a phone-sized window too (`fitswide`), then a push, which starts again from the first page and says so",
        open_task: false,
        open_plan: false,
        window: Some("1280x800"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,propen:1,sleep:2000,shot:details-before-files,prdtab:5,sleep:500,shot:files-loading,\
                 sleep:7000,shot:first-page,prdcomment:1:1:Why this line?,sleep:1000,prdviewed,sleep:1500,\
                 reveal:.review-more,sleep:500,shot:end-of-first-page,prdmorefiles,sleep:1500,reveal:.review-more,sleep:500,shot:page-failed,\
                 prdmorefiles,sleep:1000,reveal:.review-more,sleep:300,shot:loading-more,sleep:5000,shot:second-page,\
                 reveal:.review-more,prdmorefiles,sleep:1500,reveal:.review-more,prdmorefiles,sleep:1500,\
                 reveal:.review-more,sleep:500,shot:before-the-last,prdmorefiles,sleep:1500,shot:all-files,\
                 prdfile:3,sleep:800,shot:no-patch,\
                 window:520x800,sleep:1000,shot:no-patch-narrow,fitswide:.pr-page,window:390x844,sleep:1000,shot:phone,fitswide:.pr-page,\
                 window:1280x800,sleep:1000,prdpush,sleep:4000,shot:after-push,\
                 window:390x844,sleep:1000,reveal:.review-more,sleep:500,shot:more-phone,fitswide:.pr-page",
    },
    Scenario {
        name: "pull-request-wide",
        about: "a pull request on the fake forge with long branch, reviewer and label names, a wide table and a wide code block in its description and all three merge methods: nothing on its Overview sticks out sideways (`fitswide`) in the default 980 x 700 window, with the side column at its narrowest, in a 520 px and a phone-sized window or with larger text; a merge method picked with the arrow keys (`prdmergekey`), the ends of the table and the code reached, and the Files tab's review verdicts wrapping",
        open_task: false,
        open_plan: false,
        window: Some("980x700"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,propen:1,sleep:2500,shot:overview,fitswide:.pr-page,fitswide:.pr-side,\
                 reveal:.pr-merge,sleep:500,shot:merge,\
                 prdmergekey:right,sleep:600,prdmergekey:right,sleep:600,shot:rebase-by-keyboard,prdmergekey:right,sleep:600,\
                 reveal:.pr-overview td:last-child,sleep:500,shot:table-end,\
                 window:840x800,sleep:1000,reveal:.pr-merge,sleep:500,shot:narrowest-side,fitswide:.pr-page,fitswide:.pr-side,\
                 window:520x800,sleep:1000,reveal:.pr-merge,sleep:500,shot:narrow,fitswide:.pr-page,fitswide:.pr-side,\
                 prdtab:5,sleep:1000,prdcomment:1:1:Why this line?,sleep:1000,shot:verdicts,fitswide:.pr-review-bar,\
                 window:390x844,sleep:1000,shot:verdicts-phone,fitswide:.pr-review-bar,\
                 prdtab:1,sleep:1000,reveal:.pr-merge,sleep:500,shot:phone,fitswide:.pr-page,fitswide:.pr-side,\
                 window:980x700,sleep:1000,textlarger,sleep:300,textlarger,sleep:1000,reveal:.pr-merge,sleep:500,shot:larger-text,fitswide:.pr-page,fitswide:.pr-side,\
                 reveal:.pr-side [aria-label=Reviewers],sleep:500,shot:long-names,\
                 window:390x844,sleep:1000,prdtab:5,sleep:1000,reveal:.pr-review-bar,sleep:500,shot:verdicts-wrapped,fitswide:.pr-review-bar",
    },
    Scenario {
        name: "pull-request-stack",
        about: "a stacked pull request (plan 01a2a1b0) on the fake forge: #14 is stacked on #15's branch, so its Overview tab's Stack section lists both layers, bottom first, with Merge stack and Rebase stack; #14 is made to conflict (`prdconflict`) and Merge stack (`prdstack:merge`) lands #15 and stops at #14, naming it and why",
        open_task: false,
        open_plan: false,
        window: Some("1280x1000"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,propen:1,sleep:2500,shot:stack,\
                 prdconflict,sleep:2500,shot:conflicting,\
                 prdstack:merge,sleep:3500,shot:stopped",
    },
    Scenario {
        name: "pull-request-stack-merge",
        about: "the same stack with nothing in the way: Merge stack (`prdstack:merge`) lands #15, points #14 at the stack's base and lands it; every layer says Merged",
        open_task: false,
        open_plan: false,
        window: Some("1280x1000"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,propen:2,sleep:2500,shot:stack,\
                 prdstack:merge,sleep:3500,shot:merged",
    },
    Scenario {
        name: "pull-request-work",
        about: "Work on PR (plan 01a2a1b0) on the fake forge: from the Pull requests list's row menu (`prrowwork:1`), a draft thread whose chip names the pull request's branch and whose worktree is made on its head when sent; then from #11, a fork's pull request, which needs no remote of its own; and from a pull request's page (`prwork`) and a `#` chip (`chipwork`)",
        open_task: false,
        open_plan: false,
        window: Some("1280x760"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,shot:list,prrowwork:1,sleep:3500,shot:from-row,\
                 tab:pullrequests,sleep:2500,propen:1,sleep:2500,prwork,sleep:3500,shot:from-page,\
                 tab:chats,sleep:2500,chat:{visualchat},sleep:6000,type:See #,sleep:2000,mentionrow:1,sleep:1500,chipwork,sleep:3500,shot:from-chip",
    },
    Scenario {
        name: "pull-request-ci",
        about: "CI jobs on the Checks tab (plan 01a2a1b0), the fake forge standing in for GitLab's pipeline: the jobs by stage with status and duration, the failed unit job's log open (`prdcilog:901`, its tail only) and closed, the running job's log with its live note (`prdcilog:903`), then Retry on the failed job (`prdciretry:901`), whose new job shows running on the refreshed list",
        open_task: false,
        open_plan: false,
        window: Some("1280x1000"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,propen:1,sleep:2500,prdtab:3,sleep:1500,shot:jobs,\
                 prdcilog:901,sleep:1500,shot:failed-log,prdcilog:901,sleep:500,\
                 prdcilog:903,sleep:1500,shot:running-log,prdcilog:903,sleep:500,\
                 prdciretry:901,sleep:3000,shot:retried",
    },
    Scenario {
        name: "pull-request-revert",
        about: "Revert PRs and Approve and run (plan 01a2a1b0) on the fake forge: the fork's pull request #11 on the Checks tab with its waiting runs and Approve and run (`prdapproveruns`), which starts them; then #15 merged from its page (`prdmergesubmit`) and its Revert (`prdrevert`), which opens a new pull request whose page the app then shows, titled for the revert",
        open_task: false,
        open_plan: false,
        window: Some("1280x760"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,prquery:Translate,sleep:1000,propen:2,sleep:2500,prdtab:3,sleep:1000,shot:fork-checks,\
                 prdapproveruns,sleep:3000,shot:approved,\
                 tab:pullrequests,sleep:2500,prquery:Fix the crash,sleep:1000,propen:2,sleep:2500,shot:open,\
                 prdmergesubmit,sleep:3500,shot:merged,prdrevert,sleep:4000,shot:reverted",
    },
    Scenario {
        name: "pull-request-detail",
        about: "a pull request's page (plan 01a2a1b0) on the fake forge: opened from a row of the Pull requests list, then its Overview, Conversation (a reply typed and the thread resolved), Checks, Commits and Files tabs, the Files tab's second file in the split layout; then opened from a thread's Open pull request button, which its details card row shares (`{prchat}`, a thread that names pull request 15), from ⌘K, and from a `#` chip in the composer",
        open_task: false,
        open_plan: false,
        window: Some("1280x760"),
        remote: false,
        bundled: false,
        script: "tab:pullrequests,sleep:3000,shot:list,propen:1,sleep:2500,shot:overview,\
                 prdtab:2,sleep:800,shot:conversation,prdthread:reply:Because the next reader will not know,sleep:600,shot:replying,\
                 prdthread:resolve,sleep:2500,shot:resolved,prdtab:3,sleep:800,shot:checks,prdtab:4,sleep:800,shot:commits,\
                 prdtab:5,sleep:1000,shot:files,prdfile:2,sleep:800,shot:files-second,diffoptions:split,sleep:800,shot:files-split,\
                 tab:chats,sleep:2500,palettetype:Fix the crash,sleep:2500,shot:palette,palettekey:enter,sleep:2500,shot:from-palette,\
                 tab:chats,sleep:2500,chat:{prchat},sleep:6000,shot:thread-with-pull-request,proplink:1,sleep:2500,shot:from-details-card,\
                 tab:chats,sleep:2500,chat:{visualchat},sleep:6000,type:See #,sleep:2000,mentionrow:1,sleep:1500,shot:chip,chipopen,sleep:2500,shot:from-chip",
    },
    Scenario {
        name: "wake-on-pr",
        about: "the details column's Wake on PR activity switch on a thread with an open pull request (`{prchat}`): on, switched off (`wakeonpr`), on again, then disabled with the daemon stopped",
        open_task: false,
        open_plan: false,
        window: Some("1280x900"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:2500,chat:{prchat},sleep:6000,shot:on,wakeonpr,sleep:1500,shot:off,\
                 wakeonpr,sleep:1500,shot:on-again,daemon:stop,connwait:offline,sleep:1000,shot:offline",
    },
    Scenario {
        name: "composer-pull-requests",
        about: "the composer's `#` menu on the fake forge: the open pull requests, one found by number and a merged one by its title, its chip, a pasted pull request URL making the same chip, a Markdown heading opening nothing, and the sent message (run with OT_FAKE_ISSUES_UNREACHABLE=1 for the signed-out row)",
        open_task: false,
        open_plan: false,
        window: Some("1100x720"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,type:See #,sleep:2000,shot:menu,\
                 type:See #12,sleep:2000,shot:by-number,type:See #file index,sleep:2500,shot:by-title,\
                 mentionrow:1,sleep:1500,shot:chip,pastepull:15,sleep:2500,shot:pasted-url,\
                 sendtap,sleep:5000,scroll:bottom,sleep:1000,shot:sent,type:# Heading,sleep:2000,shot:heading",
    },
    Scenario {
        name: "composer-fork-skills",
        about: "`/fork` with its draft on an agent that forks, the fork opened and the `/` entry disabled on one that cannot; `:` offering the fixture's skill, its body inserted and taken out by undo, and `10:30 https://` opening nothing",
        open_task: false,
        open_plan: false,
        window: Some("1100x720"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,type:/fork,sleep:1500,shot:fork-disabled,\
                 type:at 10:30 see https://,sleep:1500,shot:no-menu,type:Please :verify,sleep:2500,\
                 shot:skill-menu,enterkey,sleep:2500,shot:skill-inserted,fieldundo,sleep:1500,shot:skill-undone,\
                 newthread,sleep:4000,agent:scripted-b,sleep:1000,send:scripted-reply parser,sleep:6000,\
                 type:/fork,sleep:1500,shot:fork-menu,type:/fork try it with X,sleep:800,enterkey,sleep:4000,\
                 shot:forked",
    },
    Scenario {
        name: "composer-agent-commands",
        about: "The `/` menu after a scripted turn reported its own commands: a section under the agent's name in that thread, one picked, and the same list in a new thread",
        open_task: false,
        open_plan: false,
        window: Some("1100x720"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,send:scripted-commands,sleep:5000,\
                 type:/,sleep:2000,shot:menu,type:/pro,sleep:1000,enterkey,sleep:1500,shot:picked,\
                 newthread,sleep:5000,agent:scripted,sleep:1500,type:/,sleep:2500,shot:new-thread",
    },
    Scenario {
        name: "composer-recall",
        about: "Up in a scripted thread's empty composer recalls the sent prompts and Down comes back to empty; a new thread recalls across threads",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,send:Explain the parser,sleep:5000,\
                 send:Add a test for it,sleep:5000,arrowkey:up,sleep:1500,shot:up,arrowkey:up,sleep:1500,\
                 shot:up-up,arrowkey:down,sleep:1500,shot:down,arrowkey:down,sleep:1500,shot:empty,\
                 newthread,sleep:6000,arrowkey:up,sleep:2000,shot:new-thread",
    },
    Scenario {
        name: "composer-stash",
        about: "⌘S stashes the fixture thread's draft with its attachments; the list of stashes, one restored over a new draft, one deleted",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:6000,attachfiles,sleep:3000,\
                 type:Refactor the parser,sleep:1500,shot:draft,stashkey,sleep:2000,shot:stashed,\
                 type:A second idea,sleep:1000,stashkey,sleep:2000,stashkey,sleep:1500,shot:list,\
                 type:Unrelated note,sleep:1000,stashpick:2,sleep:2000,shot:restored-over-a-draft,\
                 stashkey,sleep:2000,stashkey,sleep:1500,shot:list-after,stashdelete:2,sleep:1500,\
                 shot:deleted",
    },
    Scenario {
        name: "composer-long-messages",
        about: "a 300-line paste in the fixture thread's composer becomes a text attachment, Undo puts it in the draft, then the count near the limit and the refusal over it",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:8000,type:Why does this fail?,\
                 sleep:1500,pastetext:300,sleep:3000,shot:pasted-as-file,undopaste,sleep:2000,\
                 shot:undone,filldraft:119000,sleep:3000,shot:near-the-limit,filldraft:120001,\
                 sleep:3000,shot:over-the-limit",
    },
    Scenario {
        name: "page-chips",
        about: "the fixture thread's composer with a page element chip and a page region chip, each with its crop",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pagechip:element,\
                 pagechip:region,sleep:2500,shot:page-chips",
    },
    Scenario {
        name: "window-chip",
        about: "a scripted thread's composer with a captured window, its app text read in full, then stashed, brought back and sent; and one with no title or text",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{linkchat},sleep:6000,type:Why is the total wrong?,sleep:1000,\
                 windowchip:cut,windowchip:plain,sleep:2500,shot:window-chips,windowtext,sleep:1500,\
                 shot:app-text,previewescape,sleep:1000,stashkey,sleep:1500,stashkey,sleep:1500,\
                 stashpick:1,sleep:2500,shot:from-stash,sendtap,sleep:6000,shot:sent",
    },
    Scenario {
        name: "snap-shot",
        about: "Take SnapShot with a made-up window: two from the Plans list, which open one new thread, one in the thread on screen, one with the daemon stopped, whose upload fails and is retried, and the commander's row",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:plans,sleep:1500,snapshots:on,sleep:500,takesnapshot,takesnapshot,sleep:2500,shot:new-thread,\
                 tab:chats,sleep:1500,chat:Fixture thread,sleep:2000,takesnapshot,sleep:2000,shot:open-thread,\
                 daemon:stop,connwait:offline,takesnapshot,sleep:1500,shot:offline,\
                 daemon:start,connwait:online,sleep:3000,windowretry,sleep:2500,shot:retried,\
                 palettetype:snapshot,sleep:1000,shot:commander",
    },
    Scenario {
        name: "snap-shot-settings",
        about: "Settings › SnapShots on a Mac that allows nothing yet: off, Screen Recording missing, ready once it is reset and Accessibility asked for, the recorder with a refused chord, one another app holds, one that works and one cancelled, the app text and feedback switches, and a test capture",
        open_task: false,
        open_plan: false,
        window: Some("1100x1300"),
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:snap-shots,sleep:1500,shot:off,\
                 snapshot:enabled,sleep:1000,shot:needs-permission,\
                 snapshot:reset-ask,sleep:800,snapshot:ask,sleep:1000,shot:ready,\
                 snapshot:record,sleep:600,shot:recording,snapshotkeys:cmd+c,sleep:600,shot:refused,\
                 snapshotkeys:cmd+ctrl+u,sleep:800,shot:in-use,\
                 snapshot:record,sleep:600,snapshotkeys:alt+cmd+s,sleep:800,shot:recorded,\
                 snapshot:record,sleep:600,snapshotkeys:escape,sleep:600,shot:cancelled,\
                 reveal:[data-row=snap-shot-animation],sleep:600,shot:text-and-feedback,\
                 snapshot:test,sleep:1500,reveal:[data-row=snap-shot-test],sleep:600,shot:tested",
    },
    Scenario {
        name: "context-chips",
        about: "a scripted thread's composer with a terminal excerpt added from a selection (Add to chat), a review comment on a diff line and a page element chip; then stashed and brought back",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{pushchat},sleep:6000,newterm,sleep:6000,panel:260,\
                 termsend:clear && printf '\\033[31merror\\033[0m: build failed\\n  at src/main.rs:3\\n'\\n,sleep:3000,termdrag:0x0-99x30,sleep:1000,\
                 shot:selection,termadd,sleep:1500,shot:terminal-chip,pane:changes,sleep:4000,\
                 askline:Why is this empty?,sleep:1500,pagechip:element,sleep:2500,shot:all-chips,\
                 stashkey,sleep:1500,stashkey,sleep:1500,stashpick:1,sleep:2000,shot:from-stash",
    },
    Scenario {
        name: "browser-picker",
        about: "the element picker in the Browser pane beside the chat: on over the app's own webview, then on the page sent to the streamed profile, an element hovered with its overlay and picked into the composer",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pane:browsersplit,sleep:1000,\
                 browseropen:{page},sleep:4000,browserpick,sleep:1500,shot:picker-native,\
                 browserpick,sleep:500,browserstreamed,sleep:6000,browserpick,sleep:500,\
                 pickhover:120x250,sleep:2500,shot:picker-hover,pickclick:120x250,sleep:4000,\
                 shot:picker-picked,pane:chat,sleep:2500,shot:picker-chip",
    },
    Scenario {
        name: "browser-record",
        about: "a screen recording of the page sent to the streamed profile, in the Browser pane beside the chat: the Record button, the recording row counting, then the saved GIF in the composer as an @ mention",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pane:browsersplit,sleep:1000,\
                 browseropen:{page},sleep:4000,browserstreamed,sleep:6000,shot:record-ready,\
                 browserrecord:start,sleep:3500,shot:record-on,browserrecord:stop,\
                 browserrecord:saved,sleep:1000,shot:record-saved,pane:chat,sleep:2500,\
                 shot:record-mention",
    },
    Scenario {
        name: "browser-annotate",
        about: "region annotations in the Browser pane beside the chat, on the page sent to the streamed profile: a region dragged out with its note popover, a second added, both in the composer as page region chips",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pane:browsersplit,sleep:1000,\
                 browseropen:{page},sleep:4000,browserstreamed,sleep:6000,browserannotate,\
                 sleep:1000,shot:annotate-on,annotatedrag:16x16-300x80,sleep:1000,\
                 annotatenote:Make this heading bigger,sleep:1000,shot:annotate-note,annotateadd,\
                 sleep:2500,annotatedrag:16x120-260x200,sleep:500,annotatenote:Too much padding,\
                 annotateadd,sleep:2500,shot:annotate-added,browserannotate,sleep:1000,pane:chat,\
                 sleep:2500,shot:annotate-chips",
    },
    Scenario {
        name: "device-access",
        about: "Settings › Paired devices as a paired client of the daemon: the device listed with its access, and the New device access choice at Full, Read-only and Standard",
        open_task: false,
        open_plan: false,
        window: None,
        remote: true,
        bundled: false,
        script: "tab:settings,sleep:2000,settingspage:paired-devices,sleep:2500,shot:devices-full,\
                 pairaccess:1,sleep:600,shot:devices-new-read-only,\
                 pairaccess:2,sleep:600,shot:devices-new-standard",
    },
    Scenario {
        name: "device-approval",
        about: "Settings › Paired devices as a paired client while a device asks to be let in by a code: its \"wants access\" card with the code and certificate, then approved with Read-only access and listed",
        open_task: false,
        open_plan: false,
        window: None,
        remote: true,
        bundled: false,
        script: "{accessrequest}tab:settings,sleep:2000,settingspage:paired-devices,sleep:3500,shot:wants-access,\
                 approverequest:1,sleep:2500,shot:device-approved",
    },
    Scenario {
        name: "machines",
        about: "Settings › Machines as a paired client: empty, a machine linked by its pairing code (the sandbox daemon links itself, over its own address), renamed, then removed",
        open_task: false,
        open_plan: false,
        window: None,
        remote: true,
        bundled: false,
        script: "tab:settings,sleep:2000,settingspage:machines,sleep:2500,shot:machines-empty,\
                 {linkmachine}sleep:3500,shot:machines-linked,\
                 renamemachine:studio=mini,sleep:2500,shot:machines-renamed,\
                 unlinkmachine:mini,sleep:3500,shot:machines-removed",
    },
    Scenario {
        name: "ssh-hosts",
        about: "Settings › Machines › Add SSH host: Test connection on a host that refuses the connection, naming the step that failed and why",
        open_task: false,
        open_plan: false,
        window: None,
        remote: true,
        bundled: false,
        script: "tab:settings,sleep:2000,settingspage:machines,sleep:2500,shot:ssh-form,\
                 testssh:nobody@127.0.0.1:1,sleep:6000,shot:ssh-test-failed",
    },
    Scenario {
        name: "environments",
        about: "The sidebar over two environments (the sandbox daemon and a second one the app holds a token for): both daemons' threads in one list, the second's labelled, filtered to each, a favorite first, then the second stopped and its thread greyed out",
        open_task: false,
        open_plan: false,
        window: None,
        remote: true,
        bundled: false,
        script: "{environment}sleep:6000,shot:environments-merged,\
                 environmentpick:2,sleep:1500,shot:environments-studio,\
                 environmentall,environmentstar:2,sleep:1500,shot:environments-favorite,\
                 {stopenvironment}sleep:3000,shot:environments-offline",
    },
    Scenario {
        name: "continue-on",
        about: "Continue on another machine: an idle thread's menu entry offered (its More menu), the picker over the one linked machine (a second `otd` the sandbox daemon is linked to), the move under way, the new thread opened, then the old thread read-only with its \"Continued on\" banner and link",
        open_task: false,
        open_plan: false,
        window: None,
        remote: true,
        bundled: false,
        script: "{environment}{linkstudio}tab:chats,sleep:2000,chat:{continuechat},sleep:6000,\
                 moremenu,sleep:800,shot:continue-menu,moremenu,sleep:300,\
                 continueon,sleep:5000,shot:continue-picker,\
                 continuepick:1,sleep:600,shot:continue-moving,sleep:7000,shot:continue-new-thread,\
                 chat:{continuechat},sleep:3000,continued,shot:continue-banner",
    },
    Scenario {
        name: "host-picker",
        about: "Load-balanced new threads over two environments holding the same repository: the repository's Hosts card with a weight lowered, a new thread's host picker (Auto, this computer, the second one), the second picked and a message sent, then the thread running there and listed under its name",
        open_task: false,
        open_plan: false,
        window: None,
        remote: true,
        bundled: false,
        script: "{environment}sleep:6000,tab:repositories,sleep:2000,openrepo,sleep:3000,\
                 shot:host-weights,hostweight:down:2,sleep:1500,hostweight:down:2,sleep:2500,\
                 shot:host-weights-lowered,newthreadin,sleep:3500,shot:host-picker,\
                 pickhost:3,sleep:800,shot:host-picked,send:scripted-reply on the studio,\
                 sleep:6000,shot:host-thread-on-studio",
    },
    Scenario {
        name: "environment-names",
        about: "Settings › Paired devices as a paired client: This computer's name (the host's until renamed), renamed for every device, pinned as a favorite, and the device's own name beside its access",
        open_task: false,
        open_plan: false,
        window: None,
        remote: true,
        bundled: false,
        script: "tab:settings,sleep:2000,settingspage:paired-devices,sleep:2500,shot:environment-default,\
                 renameenvironment:Studio Mac,sleep:2500,shot:environment-renamed,\
                 favoriteenvironment,sleep:800,shot:environment-favorite",
    },
    Scenario {
        name: "connection-test",
        about: "Settings › Paired devices as a paired client: Test connection pressed, each address with its stages (resolve, connect, TLS, auth, API version) and their durations",
        open_task: false,
        open_plan: false,
        window: None,
        remote: true,
        bundled: false,
        script: "tab:settings,sleep:2000,settingspage:paired-devices,sleep:2500,shot:connection-test-idle,\
                 testconnection,sleep:3000,shot:connection-test-done",
    },
    Scenario {
        name: "source-switch",
        about: "Settings › Paired devices as a paired client: the Which computer section with Use another computer (and no Use this Mac in a remote-built app)",
        open_task: false,
        open_plan: false,
        window: None,
        remote: true,
        bundled: false,
        script: "tab:settings,sleep:2000,settingspage:paired-devices,sleep:2500,shot:source-switch",
    },
    Scenario {
        name: "port-forward",
        about: "Settings › Paired devices as a paired client: the Ports list, a host port forwarded to this device with its local URL, Copy and Stop, then stopped",
        open_task: false,
        open_plan: false,
        window: None,
        remote: true,
        bundled: false,
        script: "tab:settings,sleep:2000,settingspage:paired-devices,sleep:2500,shot:ports-empty,\
                 forwardport:5173,sleep:2500,shot:ports-forwarded,\
                 forwardstop:1,sleep:1500,shot:ports-stopped",
    },
    Scenario {
        name: "phone-access",
        about: "Settings › Paired devices on the Mac itself: phone access turned on, the Tailscale row (not installed in the sandbox, with its fix text) and the addresses a pairing code carries, each with its kind",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:2000,settingspage:paired-devices,sleep:2000,shot:phone-access-off,\
                 phoneaccess,sleep:3000,shot:phone-access-on",
    },
    Scenario {
        name: "relay-setting",
        about: "Settings › Paired devices on the Mac itself: \"Reach this Mac from anywhere\" off by default with its relay address field, then turned on with no address saved, which says to set one first",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:2000,settingspage:paired-devices,sleep:2000,\
                 shot:relay-off,relay,sleep:1500,shot:relay-needs-address",
    },
    Scenario {
        name: "browser-tunnel",
        about: "the app as a paired client of the daemon, as a phone is: a local page in the fixture thread's Browser pane drawn by the app's own webview through otd's preview tunnel, alone and beside the chat",
        open_task: false,
        open_plan: false,
        window: None,
        remote: true,
        bundled: false,
        script: "tab:chats,sleep:2500,chat:Fixture thread,sleep:1500,pane:browser,sleep:1000,\
                 browseropen:{page},sleep:5000,shot:tunnel-tab,pane:browsersplit,sleep:2500,\
                 shot:tunnel-split",
    },
    Scenario {
        name: "browser-viewport",
        about: "viewport presets in the Browser pane: the menu, a phone preset and rotated on a native tab, then the same tab streamed and a freeform size with its handles",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pane:browser,sleep:1000,\
                 browseropen:{page},sleep:4000,viewportmenu,sleep:800,shot:viewport-menu,\
                 viewportmenu,viewport:iphone-se,sleep:2000,shot:native-phone,viewportrotate,\
                 sleep:2000,shot:native-landscape,browserstreamed,sleep:10000,\
                 shot:streamed-landscape,viewport:freeform,sleep:1500,viewportsize:720x480,sleep:4000,\
                 shot:streamed-freeform",
    },
    Scenario {
        name: "browser-pages",
        about: "Settings › Browser › Pages: the defaults, then dark pages at 125%, and a local page opening at that zoom in the dark, zoomed once more with ⌘+, drawn natively and then streamed",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:browser,sleep:1500,reveal:#browser-pages,sleep:500,\
                 shot:pages-defaults,\
                 pagedefault:scheme:dark,sleep:800,pagedefault:zoom:125,sleep:800,\
                 pagedefault:search:custom,sleep:800,shot:pages-changed,\
                 tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pane:browser,sleep:1000,\
                 browseropen:{page},sleep:4000,shot:native-dark-zoomed,browserzoom:in,sleep:1500,\
                 shot:native-zoomed-in,browserstreamed,sleep:10000,shot:streamed-dark-zoomed",
    },
    Scenario {
        name: "browser-profiles",
        about: "Settings › Browser › Profiles: the one profile, then Work and Testing added, each with its folder and actions; the fixture thread's composer with its profile beside the Browser switch, its menu, and Work picked",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:browser,sleep:1500,reveal:#browser-profiles,sleep:500,\
                 shot:profiles-one,profileadd:Work,sleep:1500,profileadd:Testing,sleep:1500,\
                 reveal:#browser-profiles,sleep:500,shot:profiles,\
                 tab:chats,sleep:1500,chat:Fixture thread,sleep:1500,shot:composer-profile,\
                 profilemenu,sleep:600,shot:profile-menu,profilemenu,sleep:300,profile:Work,\
                 sleep:1000,shot:composer-work",
    },
    Scenario {
        name: "browser-import",
        about: "Settings › Browser › Import sign-ins on the Default profile: a seeded Firefox's sites, none ticked; searched with two ticked; imported into the profile's browser with how many were copied; then Safari without Full Disk Access saying how to grant it",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:settings,sleep:1500,settingspage:browser,sleep:1500,reveal:#browser-profiles,sleep:500,\
                 importopen:Default,sleep:2000,shot:import-sites,importsearch:sample,sleep:500,\
                 importtick:mail.sample.test,importtick:news.sample.test,sleep:500,shot:import-ticked,\
                 importrun,sleep:15000,shot:import-done,importsource:Safari,sleep:2000,\
                 shot:import-safari",
    },
    Scenario {
        name: "dev-servers",
        about: "a dev server started in the fixture thread's terminal: listed under Running dev servers, then opened in its Browser pane",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,newterm,sleep:6000,panel:180,\
                 termsend:python3 -m http.server 47613 --bind 0.0.0.0\\n,sleep:6000,\
                 shot:dev-servers,devserver:1,sleep:10000,shot:dev-server-open",
    },
    Scenario {
        name: "remote-terminal",
        about: "the app as a paired client with Full access: a shell opened in the fixture thread, a command typed into the terminal itself and its output, the shell closed, a project action saved and run, a shell opened and typed into at phone width; then the device lowered to Standard: New terminal and Run off with the reason",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: true,
        bundled: false,
        script: "tab:repositories,sleep:2000,openrepo:fixture,sleep:1500,newaction:Greet=echo hello from the action,\
                 sleep:1500,tab:chats,sleep:1500,chat:Fixture thread,sleep:1500,newterm,sleep:5000,\
                 termtype:echo typed on a paired device && stty size\\n,sleep:2000,shot:shell,\
                 panel:480,sleep:1500,termtype:stty size\\n,sleep:1500,shot:resized,\
                 termclose,sleep:2500,shot:closed,\
                 window:390x844,sleep:2000,termtoggle,sleep:1000,termtoggle,sleep:5000,\
                 termtype:clear && echo typed at phone width && stty size\\n,sleep:2000,shot:phone,\
                 window:1400x1000,sleep:1500,runaction:1,sleep:3000,shot:action-run,\
                 sleep:8000,shot:standard,palettetype:new terminal,sleep:1000,shot:standard-palette,\
                 palettekey:escape,sleep:500,termtoggle,sleep:500,reveal:.drawer-action,sleep:500,shot:standard-run,\
                 tab:repositories,sleep:2000,openrepo:fixture,sleep:2000,shot:standard-repository,\
                 tab:chats,sleep:1500,chat:Fixture thread,sleep:1500,window:390x844,sleep:2000,termtoggle,sleep:1000,shot:standard-phone",
    },
    Scenario {
        name: "terminal-phone",
        about: "the terminal in a phone-sized window of a paired client, with the key row of a touch screen: it fills the window under the header, Ctrl then c stops a command, Up works at the prompt and in vim, several tabs scroll sideways, hiding it returns to the chat; then the bottom panel of a wide window with the same row, as on an iPad",
        open_task: false,
        open_plan: false,
        window: Some("390x844"),
        remote: true,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1500,termtoggle,sleep:5000,termtouch,sleep:1000,\
                 termtype:clear; seq 1 60; stty size\\n,sleep:1500,shot:phone,\
                 termtype:clear; sleep 99\\n,sleep:1500,termkey:ctrl,sleep:500,shot:ctrl-pressed,\
                 termtype:c,sleep:1500,termkey:up,sleep:1000,shot:stopped-and-up,\
                 termkey:ctrl,termtype:u,sleep:500,termtype:vim -u NONE -N\\n,sleep:2000,\
                 termtype:ione\\ntwo\\nthree,termkey:esc,sleep:500,termkey:up,termkey:up,termtype:rX,sleep:1000,shot:vim,\
                 termtype::q!\\n,sleep:1000,newterm,sleep:3000,newterm,sleep:3500,shot:tabs,\
                 termtoggle,sleep:1000,shot:hidden,window:1400x1000,sleep:1500,termtoggle,sleep:2000,shot:wide",
    },
    Scenario {
        name: "terminal-long-press",
        about: "a finger on the terminal of a phone-sized paired client: a slow drag scrolls 5,000 lines and opens nothing, a long-press opens Paste and Select Text, whose sheet shows the text where the terminal was with a wrapped address in one line, unmoved by new output; with a selection the menu has Copy and Add to chat too; an action that has ended has Paste off with the reason",
        open_task: false,
        open_plan: false,
        window: Some("390x844"),
        remote: true,
        bundled: false,
        script: "tab:repositories,sleep:2000,openrepo:fixture,sleep:1500,newaction:Greet=echo hello from the action,\
                 sleep:1500,tab:chats,sleep:1500,chat:Fixture thread,sleep:1500,termtoggle,sleep:5000,termtouch,sleep:1000,\
                 termtype:clear; seq -f 'line %g' 1 5200; echo 'https://example.com/a/path/that/is/longer/than/the/phone/is/wide/without/end'\\n,\
                 sleep:3000,termhold,sleep:800,shot:menu,termmenu:text,sleep:1500,shot:sheet,termsheet:done,sleep:500,\
                 termswipe:300,sleep:800,shot:drag-scrolled,termhold,sleep:500,termmenu:text,sleep:1500,shot:sheet-scrolled,\
                 termsheet:done,sleep:500,termselectall,termhold,sleep:800,shot:menu-selection,\
                 termmenu:chat,sleep:1500,termtype:(sleep 3; echo printed later) &\\n,termhold,sleep:300,termmenu:text,\
                 sleep:4500,shot:sheet-keeps,termsheet:done,sleep:800,shot:printed-later,\
                 termtoggle,sleep:800,window:1400x1000,sleep:1500,runaction:1,sleep:4000,window:390x844,sleep:2000,\
                 termhold,sleep:800,shot:paste-off",
    },
    Scenario {
        name: "terminal-select-all",
        about: "a terminal with more output than its 5,000 lines of scrollback, all of it selected with ⌘A, still selected at the oldest line, then added to the chat as a chip",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,newterm,sleep:6000,panel:420,\
                 termsend:seq -f 'line %g of the output' 1 6000\\n,sleep:3000,termselectall,sleep:1000,\
                 shot:all-selected,termscrolltop,sleep:1000,shot:oldest-selected,\
                 termaddchat,sleep:2000,shot:added-to-chat",
    },
    Scenario {
        name: "terminal-pages",
        about: "pages that commands open: from the terminal of the thread on screen, in its Browser pane; from another thread's terminal, a toast whose Open goes there; then Settings › Terminal's Pages that commands open, switched",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: false,
        bundled: false,
        script: "openedlink:openthrottle://chat/{linkchat},sleep:2000,tab:chats,sleep:1500,\
                 chat:Fixture thread,sleep:1500,newterm,sleep:5000,panel:220,\
                 termsend:\"$BROWSER\" {page}\\n,sleep:7000,shot:thread-on-screen,\
                 termsend:sleep 6 && \"$BROWSER\" {page}docs\\n,sleep:500,\
                 openedlink:openthrottle://chat/{linkchat},sleep:7500,shot:another-thread,\
                 toastbutton:1,sleep:5000,shot:opened-from-toast,\
                 tab:settings,sleep:1500,settingspage:terminal,sleep:1500,\
                 reveal:[data-row=tm-pages],sleep:500,commandpages:computer,sleep:1000,shot:setting,\
                 commandpages:thread,sleep:1000",
    },
    Scenario {
        name: "terminal-pages-windows",
        about: "two windows, Plans in front and the fixture thread behind: a page its terminal opens shows in the thread's window only, and one opened with neither on the thread is a toast in the front window only",
        open_task: false,
        open_plan: false,
        window: Some("1100x760"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1500,newterm,sleep:5000,panel:180,\
                 termsend:sleep 8 && \"$BROWSER\" {page} && sleep 14 && \"$BROWSER\" {page}docs\\n,\
                 newwindow,inwindow:2,sleep:2500,tab:plans,sleep:8500,shot:front-window,\
                 inwindow:1,sleep:1000,shot:thread-window,tab:plans,sleep:500,inwindow:2,sleep:9500,\
                 shot:front-toast,inwindow:1,sleep:500,shot:other-window",
    },
    Scenario {
        name: "terminal-pages-remote",
        about: "the same in the app as a paired client: a page from the thread on screen in its Browser pane, one from another thread as a toast with Open, and at phone width a toast for the thread on screen",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: true,
        bundled: false,
        script: "openedlink:openthrottle://chat/{linkchat},sleep:2000,tab:chats,sleep:1500,\
                 chat:Fixture thread,sleep:1500,newterm,sleep:5000,panel:220,\
                 termsend:\"$BROWSER\" {page}\\n,sleep:8000,shot:thread-on-screen,\
                 termsend:sleep 6 && \"$BROWSER\" {page}docs\\n,sleep:500,\
                 openedlink:openthrottle://chat/{linkchat},sleep:7500,shot:another-thread,\
                 toastbutton:1,sleep:5000,shot:opened-from-toast,pane:chat,sleep:500,\
                 window:390x844,sleep:2000,termsend:\"$BROWSER\" {page}\\n,sleep:3000,shot:phone",
    },
    Scenario {
        name: "dev-server-stop",
        about: "two URLs printed by one terminal under Running dev servers, each with Stop; one Stop ends the terminal and both rows go",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,newterm,sleep:6000,panel:180,\
                 termsend:echo debugger at http://localhost:47614/ && python3 -m http.server 47613 --bind 0.0.0.0\\n,\
                 devservers:2,sleep:1000,shot:dev-server-stop,devserverstop:2,\
                 devservers:0,sleep:1000,shot:dev-server-stopped",
    },
    Scenario {
        name: "thread-details-rows",
        about: "the details column's Show in details menu: Context and Started hidden, the same in a second window, every row hidden with the header left, then Reset to default",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:3500,shot:details-default,\
                 detailsmenu,sleep:500,shot:show-in-details-menu,detailsitem:5,detailsitem:6,sleep:800,\
                 shot:context-started-hidden,tab:chats,sleep:1000,newwindow,inwindow:2,sleep:2500,\
                 window:1400x1000,tab:chats,sleep:2000,chat:Fixture thread,sleep:3000,shot:other-window,detailsmenu,sleep:500,\
                 detailsitem:1,detailsitem:2,detailsitem:3,detailsitem:4,detailsitem:7,detailsitem:8,detailsitem:9,detailsitem:10,detailsitem:11,detailsitem:12,detailsitem:13,detailsitem:14,sleep:800,shot:every-row-hidden,detailsitem:15,sleep:800,shot:reset-to-default",
    },
    Scenario {
        name: "machine-stats",
        about: "thread details' Machine section: CPU, memory and its pressure, load and each disk with the data-folder and worktree disks marked, read again while it is open",
        open_task: false,
        open_plan: false,
        window: Some("1400x1000"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:3500,detailsmenu,sleep:500,\
                 detailsitem:2,detailsitem:3,detailsitem:4,detailsitem:5,detailsitem:6,detailsitem:7,detailsitem:8,\
                 detailsitem:13,detailsmenu,sleep:1500,shot:machine,sleep:12000,shot:machine-later",
    },
    Scenario {
        name: "side-chat",
        about: "`/side` and `/btw` on a scripted thread (an agent that cannot fork itself) while its turn runs with a message queued: the `/` menu's entries, the fork beside its parent with the question as its first message and \"Side chat of\" naming the parent, the parent's pane back from that link with its turn and queue as they were, then `/btw` alone opening an empty fork beside",
        open_task: false,
        open_plan: false,
        window: Some("1400x900"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,send:scripted-steer,sleep:3000,\
                 send:scripted-reply queued while it works,sleep:1500,chatdrawer,sleep:1000,shot:parent-running,\
                 type:/side,sleep:1500,shot:side-menu,type:/side what does this function return?,sleep:800,\
                 enterkey,sleep:7000,shot:side-beside,sidechatparent,sleep:2500,shot:parent-back,\
                 type:/btw,sleep:1000,enterkey,sleep:500,enterkey,sleep:5000,shot:btw-empty",
    },
    Scenario {
        name: "add-to-chat",
        about: "Add to chat on a side chat beside its parent: the side chat's reply with Add to chat, its quote and link chips at the end of the parent's draft with the parent focused, a selected part of the reply added on its own, the sent message, then the parent archived and Add to chat disabled in the side chat's menu",
        open_task: false,
        open_plan: false,
        window: Some("1400x900"),
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:{visualchat},sleep:6000,send:scripted-reply parser,sleep:5000,\
                 chatdrawer,sleep:800,type:/side scripted-reply formatter,sleep:800,enterkey,sleep:9000,\
                 shot:side-reply,addtochat:1,sleep:2500,shot:added-to-parent,focuspane,sleep:2500,\
                 selectreply:2,sleep:1000,shot:part-selected,addtochat:1,sleep:2500,shot:part-added,\
                 sendtap,sleep:6000,scroll:bottom,sleep:1000,shot:sent,tab:chats,sleep:2000,\
                 archivechat:scripted-visual,sleep:3000,focuspane,sleep:2500,moremenu,sleep:1000,shot:parent-archived",
    },
    Scenario {
        name: "browser-find",
        about: "find on page in the Browser pane: matches in the page and its same-origin frame, stepped through",
        open_task: false,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "tab:chats,sleep:1500,chat:Fixture thread,sleep:1000,pane:browser,sleep:1000,\
                 browseropen:{page},sleep:3000,browserstreamed,sleep:6000,browserfind,sleep:500,\
                 findtype:frame,sleep:1500,\
                 shot:find-first,findnext,sleep:1500,shot:find-in-frame,findtype:framez,sleep:1500,\
                 shot:find-none",
    },
    Scenario {
        name: "review-round-trip",
        about: "comment on a diff line, send it, wait for the scripted fix turn, approve",
        open_task: true,
        open_plan: false,
        window: None,
        remote: false,
        bundled: false,
        script: "sleep:1500,shot:diff,comment:scripted.txt:1:Please say more here.,\
                 shot:comment,sendreview,reviewwait:requested,shot:requested,\
                 reviewwait:addressed,reviewwait:awaiting,shot:fixed,approve,shot:approved",
    },
];

/// The helper: `preflight` exits 0 when Screen Recording is allowed, `window <pid>` prints the id
/// of that process's front on-screen window (the list runs front to back), passing over any too
/// small to be one of the app's: with several windows, the one an `inwindow` step brought forward.
const HELPER: &str = r#"
import CoreGraphics
import Foundation

let args = CommandLine.arguments
if args.count >= 2, args[1] == "preflight" {
    exit(CGPreflightScreenCaptureAccess() ? 0 : 1)
}
if args.count >= 3, args[1] == "window", let pid = Int32(args[2]) {
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    for window in list {
        guard (window[kCGWindowOwnerPID as String] as? Int32) == pid,
              (window[kCGWindowLayer as String] as? Int) == 0,
              let number = window[kCGWindowNumber as String] as? Int,
              let bounds = window[kCGWindowBounds as String] as? [String: Double],
              (bounds["Width"] ?? 0) >= 200, (bounds["Height"] ?? 0) >= 200
        else { continue }
        print(number)
        exit(0)
    }
    exit(1)
}
exit(2)
"#;

/// The folder a loop run gives each task for its screenshots (OT plan 01a26879): the runner records
/// every image that lands there on the task.
const SCREENSHOT_DIR_ENV: &str = "OT_SCREENSHOT_DIR";

/// Where the screenshots go: `--out`, else the loop's `OT_SCREENSHOT_DIR` when it is set and not
/// empty, else nowhere (the caller errors).
fn out_dir(out: Option<&Path>, env: Option<std::ffi::OsString>) -> Option<PathBuf> {
    out.map(Path::to_path_buf)
        .or_else(|| env.filter(|dir| !dir.is_empty()).map(PathBuf::from))
}

pub(crate) struct Options {
    pub(crate) scenario: String,
    pub(crate) out: Option<PathBuf>,
    pub(crate) no_build: bool,
    /// Steps to run instead of the scenario's (to try a broken one).
    pub(crate) script: Option<String>,
}

pub(crate) fn run(root: &Path, options: &Options) -> anyhow::Result<()> {
    if options.scenario == "list" {
        for scenario in SCENARIOS {
            println!("{:<18} {}", scenario.name, scenario.about);
        }
        return Ok(());
    }
    let Some(scenario) = SCENARIOS.iter().find(|s| s.name == options.scenario) else {
        bail!(
            "no scenario `{}`; `cargo xtask verify-app list` lists them",
            options.scenario
        );
    };
    let Some(out) = out_dir(options.out.as_deref(), std::env::var_os(SCREENSHOT_DIR_ENV)) else {
        bail!("verify-app needs --out <dir> for the screenshots, or {SCREENSHOT_DIR_ENV} set");
    };
    let out = &out;
    if !cfg!(target_os = "macos") {
        bail!("verify-app captures the macOS app's window, so it runs on macOS only");
    }
    fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    let out = out.canonicalize()?;

    // Before the build: a missing grant is no reason to wait for one.
    // Not in the sandbox: starting it fresh below deletes that folder.
    let helper_dir = target_dir(root)?.join("verify-app");
    fs::create_dir_all(&helper_dir)?;
    let helper = build_helper(&helper_dir)?;
    check_screen_recording(&helper)?;

    if !options.no_build {
        // From the gate's build units: after the tests were built, this only links.
        workspace::run(
            workspace::cargo()
                .current_dir(root)
                .args(["build", "--workspace", "--bins"])
                .args(workspace::SHARED_UNITS),
        )?;
    }
    let binaries = verify_sandbox::binaries(root, false)?;
    let app = target_dir(root)?
        .join(BuildProfile::Dev.target_subdir())
        .join("ot-app");
    if !app.is_file() {
        bail!("{} is missing; run without --no-build", app.display());
    }
    // The same binary inside `OpenThrottle Dev.app`, so it has a bundle id.
    let app = if scenario.bundled {
        crate::dev_app::executable(&crate::dev_app::bundle(root)?)
    } else {
        app
    };

    // Each run starts from the seed: a scenario may approve the task.
    let mut sandbox = verify_sandbox::start(
        &binaries,
        true,
        match scenario.name {
            "plans-queued" => &["--queued"],
            "webhook-deliveries" => &["--webhook"],
            _ => &[],
        },
    )?;
    let result = remote_pairing(&binaries, &sandbox, scenario).and_then(|pairing| {
        drive(
            root,
            &mut sandbox,
            &app,
            &helper,
            scenario,
            options,
            pairing.as_deref(),
            &out,
        )
    });
    sandbox.stop();
    let shots = result?;
    for shot in &shots {
        println!("{}", shot.display());
    }
    Ok(())
}

/// What `--check-access` prints where Screen Recording does not exist.
const CHECK_NOT_APPLICABLE: &str = "verify-app --check-access: no Screen Recording permission off macOS, so the check does not apply";

/// `--check-access`: build the window helper and check Screen Recording for the process this runs
/// under. Needs no scenario, workspace build or sandbox. Passes off macOS.
pub(crate) fn check_access(root: &Path) -> anyhow::Result<()> {
    if !cfg!(target_os = "macos") {
        println!("{CHECK_NOT_APPLICABLE}");
        return Ok(());
    }
    let helper_dir = target_dir(root)?.join("verify-app");
    fs::create_dir_all(&helper_dir)?;
    let helper = build_helper(&helper_dir)?;
    check_screen_recording(&helper)?;
    println!("Screen Recording is allowed for {}", grant_process());
    Ok(())
}

fn build_helper(dir: &Path) -> anyhow::Result<PathBuf> {
    let source = dir.join("window.swift");
    let binary = dir.join("window-helper");
    if fs::read_to_string(&source).ok().as_deref() != Some(HELPER) || !binary.is_file() {
        fs::write(&source, HELPER)?;
        workspace::run(
            Command::new("swiftc")
                .arg("-O")
                .arg(&source)
                .arg("-o")
                .arg(&binary),
        )
        .context("compiling the window helper with swiftc (Xcode's command line tools)")?;
    }
    Ok(binary)
}

/// Fail, naming the process that needs the grant, when Screen Recording is not allowed.
fn check_screen_recording(helper: &Path) -> anyhow::Result<()> {
    let allowed = Command::new(helper)
        .arg("preflight")
        .status()
        .context("running the window helper")?
        .success();
    if allowed {
        return Ok(());
    }
    bail!(
        "Screen Recording is not allowed for {process}: a capture would be a blank image. Grant it, \
         then start the command again: use Reset and ask in OpenThrottle > Settings > Permissions \
         and approve the macOS prompt, or switch on OpenThrottle in System Settings > Privacy & \
         Security > Screen & System Audio Recording (a stale entry from an earlier signing \
         certificate needs Reset and ask). `tccutil reset ScreenCapture ai.openthrottle.apex.dioxus` \
         only clears the old entry: the permission must still be granted afterwards. If {process} is \
         otd and it still reports the permission as missing, restart it, because quitting the app \
         does not stop it: `launchctl kickstart -k gui/$(id -u)/{label}` (this interrupts running \
         loops and chats).",
        process = grant_process(),
        label = crate::package::AGENT_LABEL,
    );
}

/// The process macOS asks for the grant: the outermost app this command runs under (a terminal,
/// or `otd` for a loop run), found by walking up the parents. Names its full path and its
/// code-signing identifier.
fn grant_process() -> String {
    let mut pid = std::process::id();
    let mut paths = Vec::new();
    for _ in 0..16 {
        let Ok(line) = workspace::output(Command::new("ps").args([
            "-o",
            "ppid=,comm=",
            "-p",
            &pid.to_string(),
        ])) else {
            break;
        };
        let line = line.trim();
        let Some((ppid, comm)) = line.split_once(' ') else {
            break;
        };
        paths.push(comm.trim().to_owned());
        match ppid.trim().parse::<u32>() {
            Ok(parent) if parent > 1 => pid = parent,
            _ => break,
        }
    }
    let Some(outer) = paths.last() else {
        return "the process running this command".to_owned();
    };
    // `codesign -d` writes its report to stderr.
    let identifier = Command::new("codesign")
        .args(["-d", outer])
        .output()
        .ok()
        .and_then(|out| {
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .find_map(|l| l.strip_prefix("Identifier=").map(str::to_owned))
        });
    match identifier {
        Some(id) => format!("`{outer}` (code-signing identifier `{id}`)"),
        None => format!("`{outer}` (no code-signing identifier found)"),
    }
}

/// The page `{page}` opens: a fixed HTML document served from a loopback port until xtask exits.
const PAGE: &str = "<!doctype html><html><head><meta charset=utf-8><title>Fixture dev server</title>\
<style>body{font:16px/1.5 -apple-system,system-ui,sans-serif;margin:0;color:#1f2933;background:#f5f7fa}\
header{background:#3b5bdb;color:#fff;padding:24px 32px}main{padding:24px 32px}\
.card{background:#fff;border-radius:8px;padding:16px 20px;margin:0 0 16px;box-shadow:0 1px 3px #0002}\
button{font:inherit;padding:8px 16px;border-radius:6px;border:0;background:#3b5bdb;color:#fff}\
@media (prefers-color-scheme:dark){body{color:#e4e7eb;background:#111827}.card{background:#1f2937}header{background:#1e3a8a}}</style></head>\
<body><header><h1>Fixture dev server</h1><p>Served on this machine for cargo xtask verify-app.</p></header>\
<main><div class=card><h2>It works</h2><p>This page is served on this machine.</p>\
<button>A button</button></div><div class=card><label>Type here <input placeholder=Text></label></div>\
<div class=card><h2>A frame</h2><iframe title=Frame style='width:100%;height:120px;border:1px solid #d0d7de;border-radius:6px' \
srcdoc='<body style=\"font:16px system-ui;margin:12px\"><p>This card is inside a same-origin frame.</p></body>'></iframe></div></main>\
</body></html>";

/// A linked machine nothing answers on, for the `@` menu to say so.
fn unreachable_machine(dir: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join("attic.json");
    fs::write(
        &path,
        format!(
            r#"{{"token":"t","fingerprint":"{}","addresses":["127.0.0.1:1"]}}"#,
            "ab".repeat(32)
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Made-up subscriptions on this daemon and on `studio`, with stand-in CLIs. Claude Code's readings are
/// stored, new enough that it is not asked; Codex answers when it is allowed.
fn usage_limits_sandbox(root: &Path, sandbox: &mut Sandbox) -> anyhow::Result<()> {
    const ACCOUNTS: &str = "INSERT INTO agent_accounts (id, provider, external_account_id,
            credential_kind, email, plan, first_seen_at, last_seen_at) VALUES
        ('00000000-0000-7000-8000-000000000001', 'claude', 'org-own:dev@example.com',
            'subscription', 'dev@example.com', 'max', 0, 0),
        ('00000000-0000-7000-8000-000000000002', 'claude', 'org-team:dev@example.com',
            'subscription', 'dev@example.com', 'team', 0, 0);
        INSERT INTO usage_consent VALUES ('claude', 'limits', 1, 0);";
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("the clock")?
        .as_secs();
    let window = |id: &str, label: &str, kind: &str, minutes: u32, used: u32, hours: u64| {
        serde_json::json!({
            "id": id, "label": label, "kind": kind, "durationMinutes": minutes,
            "usedPercent": used, "resetsAt": (now + hours * 3600 + 1500) * 1000,
        })
    };
    let windows = |session: u32, weekly: u32| {
        serde_json::json!([
            window("five_hour", "5-hour", "session", 300, session, 2),
            window("seven_day", "Weekly", "weekly", 10_080, weekly, 76),
        ])
    };
    let reading =
        |account: u32, asked: u64, failure: &str, read: u64, windows: serde_json::Value| {
            format!(
                "INSERT INTO usage_limits (account_id, asked_at, failure, read_at, windows) VALUES
                 ('00000000-0000-7000-8000-00000000000{account}', {}, {failure}, {}, '{windows}');",
                asked * 1000,
                read * 1000
            )
        };
    let store = |dir: &Path, rows: String| {
        workspace::run(
            Command::new("sqlite3")
                .args(["-cmd", ".timeout 5000"])
                .arg(dir.join("data/otd.db"))
                .arg(format!("{ACCOUNTS}{rows}")),
        )
    };
    let limits = serde_json::json!({"id": "ot-limits", "result": {
        "rateLimits": {"limitId": "codex", "planType": "plus", "secondary": null, "primary":
            {"usedPercent": 6, "windowDurationMins": 43_200, "resetsAt": now + 20 * 86_400}},
        "rateLimitResetCredits": {"availableCount": 2, "credits": [
            {"status": "available", "expiresAt": now + 9 * 86_400},
            {"status": "available", "expiresAt": now + 30 * 86_400}]},
    }});
    let codex = format!(
        "#!/bin/sh\n[ \"$1\" = app-server ] || {{ echo 0.177.3; exit; }}\nwhile read -r line; do case \"$line\" in\n\
         *rateLimits*) echo '{limits}' ;;\n\
         *account/read*) echo '{{\"id\":1,\"result\":{{\"account\":{{\"type\":\"chatgpt\",\"email\":\"dev@example.com\",\"planType\":\"plus\"}}}}}}' ;;\n\
         esac; done\n"
    );
    let bin = sandbox.dir.join("agent-bin");
    for name in ["claude", "cline"] {
        stub_cli(&bin, name)?;
    }
    verify_sandbox::stub_script(&bin, "codex", &codex)?;
    let login = sandbox.dir.join("import-home/.codex");
    fs::create_dir_all(&login)?;
    fs::write(
        login.join("auth.json"),
        r#"{"auth_mode":"chatgpt","tokens":{"account_id":"made-up"}}"#,
    )?;
    sandbox.restart_on_made_up_usage(0, true)?;
    store(
        &sandbox.dir,
        reading(1, now - 60, "NULL", now - 60, windows(30, 41))
            + &reading(
                2,
                now - 30,
                "'Claude Code did not answer in time.'",
                now - 11_000,
                windows(100, 86),
            ),
    )?;
    let agents = [("claude", VERSION_ONLY), ("codex", codex.as_str())];
    sandbox.link_studio(&verify_sandbox::binaries(root, false)?, &agents)?;
    store(
        Path::new(verify_sandbox::STUDIO),
        reading(1, now, "NULL", now, windows(84, 55)),
    )?;
    unreachable_machine(&sandbox.dir.join("machines"))
}

/// Made-up usage on this daemon and on `studio`, which has a price for a model this one has none for.
fn usage_machines_sandbox(root: &Path, sandbox: &mut Sandbox) -> anyhow::Result<()> {
    stub_agent(&sandbox.dir.join("agent-bin"))?;
    sandbox.restart_on_made_up_usage(0, true)?;
    sandbox.link_studio(
        &verify_sandbox::binaries(root, false)?,
        &[("cline", VERSION_ONLY)],
    )?;
    workspace::run(
        Command::new("sqlite3")
            .args(["-cmd", ".timeout 5000"])
            .arg(Path::new(verify_sandbox::STUDIO).join("data/otd.db"))
            .arg(
                "INSERT INTO usage_consent VALUES ('claude', 'history', 1, 0);
                 WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n)
                 INSERT INTO usage_entries (provider, session_id, message_id, model, at, input,
                     output, cache_read, cache_write, cost_usd, cost_estimated)
                 SELECT CASE i % 3 WHEN 0 THEN 'codex' ELSE 'claude' END, 'studio-' || (i % 12),
                     'studio_' || i,
                     CASE i % 3 WHEN 0 THEN 'gpt-6-luna' WHEN 1 THEN 'claude-opus-5-5'
                         ELSE 'claude-unpriced-small' END,
                     (unixepoch() - (i % 20) * 86400 - 60) * 1000, 2000, 30000, 3000000, 0,
                     1.5, 1
                 FROM n LIMIT 120;",
            ),
    )?;
    unreachable_machine(&sandbox.dir.join("machines"))
}

/// Serve [`PAGE`] on a loopback port, on a thread of its own; its address.
fn serve_page() -> anyhow::Result<String> {
    use std::io::{Read, Write};
    let listener =
        std::net::TcpListener::bind("127.0.0.1:0").context("serving the fixture page")?;
    let address = format!("http://{}/", listener.local_addr()?);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request);
            // `/docs` is a second page, told apart by its title and heading.
            let page = if request.starts_with(b"GET /docs") {
                PAGE.replace("Fixture dev server", "Fixture docs")
            } else {
                PAGE.to_owned()
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                page.len()
            );
        }
    });
    Ok(address)
}

/// Serve an HTTP quota source on a loopback port, on a thread of its own; its address. It wants the
/// token the fake `op` gives, and one of its accounts cannot be read.
fn serve_quota() -> anyhow::Result<String> {
    use std::io::{Read, Write};
    const ACCOUNTS: &str = r#"{"version":1,"accounts":[
        {"id":"primary","label":"My coding plan","windows":[
            {"id":"monthly","kind":"monthly","label":"Monthly budget","usedPercent":35,"resetsAt":"2030-01-01T00:00:00Z"}]},
        {"id":"team","label":"Team plan","providerInstanceId":"codex","windows":[
            {"id":"week","kind":"weekly","label":"Weekly","usedPercent":72.4}]},
        {"id":"old","label":"Old plan","windows":[{"id":"week","kind":"weekly","label":"Weekly"}]}]}"#;
    let listener =
        std::net::TcpListener::bind("127.0.0.1:0").context("serving the quota source")?;
    let address = format!("http://{}/limits", listener.local_addr()?);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = [0_u8; 4096];
            let read = stream.read(&mut request).unwrap_or_default();
            let request = String::from_utf8_lossy(&request[..read]).to_lowercase();
            let (status, body) = if request.contains("authorization: bearer made-up-value") {
                ("200 OK", ACCOUNTS)
            } else {
                ("401 Unauthorized", "")
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Ok(address)
}

/// `{agentchat}`: a thread whose agent, the scripted driver with the browser on, opens `page` and
/// `page`'s `/docs` in tabs of its own and keeps them open (plan 01a27bad); its id.
fn agent_chat(root: &Path, sandbox: &Sandbox, page: &str) -> anyhow::Result<String> {
    scripted_chat(
        root,
        sandbox,
        true,
        &format!("scripted-browse {page} {page}docs"),
    )
}

/// `{devicechat}`: a thread whose agent, the scripted driver with devices on, opens the sandbox's
/// iPhone 17 and its phone and goes on using them (plan 01a2a1bd); its id.
fn device_chat(root: &Path, sandbox: &Sandbox) -> anyhow::Result<String> {
    workspace::run(
        Command::new(&verify_sandbox::binaries(root, false)?.ot)
            .args([
                "settings",
                "set",
                "devices.agentsAllowed",
                "true",
                "--socket",
            ])
            .arg(&sandbox.socket),
    )?;
    let repo = sandbox.dir.join("fixture/repo").canonicalize()?;
    scripted_chat_in(
        root,
        sandbox,
        &repo,
        &["--devices"],
        "scripted-devices ios:FAKE-IPHONE-17 adb:FAKEPHONE",
    )
}

/// `{visualchat}`: a thread whose agent (the scripted driver) drew one visual with `show_visual`
/// (plan 01a27cfe); its id.
fn visual_chat(root: &Path, sandbox: &Sandbox) -> anyhow::Result<String> {
    scripted_chat(root, sandbox, false, "scripted-visual")
}

/// Give the fixture's `main` an upstream in the sandbox that is three commits ahead of it (the
/// `auto-pull` scenario). Its `origin` stays the address that is never contacted.
fn put_fixture_behind(sandbox: &Path) -> anyhow::Result<()> {
    let repo = sandbox.join("fixture/repo");
    let upstream = sandbox.join("fixture/upstream.git");
    let ahead = sandbox.join("fixture/ahead");
    let git = |dir: &Path, args: &[&str]| {
        workspace::run(
            Command::new("git")
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(args),
        )
    };
    let upstream = upstream.display().to_string();
    git(&repo, &["clone", "--quiet", "--bare", ".", &upstream])?;
    git(&repo, &["remote", "add", "upstream", &upstream])?;
    git(&repo, &["fetch", "--quiet", "upstream"])?;
    git(
        &repo,
        &["branch", "--quiet", "--set-upstream-to=upstream/main"],
    )?;
    git(
        &repo,
        &["clone", "--quiet", &upstream, &ahead.display().to_string()],
    )?;
    for n in 1..=3 {
        fs::write(ahead.join(format!("note-{n}.md")), format!("note {n}\n"))?;
        git(&ahead, &["add", "."])?;
        git(
            &ahead,
            &[
                "-c",
                "user.name=OT Verify",
                "-c",
                "user.email=verify@example.invalid",
                "commit",
                "--quiet",
                "-m",
                &format!("docs: note {n}"),
            ],
        )?;
    }
    git(&ahead, &["push", "--quiet", "origin", "main"])
}

/// Worktrees of the fixture with the names real ones have, and a second repository, for the folder
/// picker's scenarios. The daemon reads them as it reads any other: they are in its database.
fn put_many_folders(sandbox: &Path, repository: &str) -> anyhow::Result<()> {
    const SECOND: &str = "01a2b000-0000-7000-8000-00000000f000";
    // The folder, and its branch; none is a folder whose branch is not known.
    const FOLDERS: &[(&str, Option<&str>)] = &[
        ("chat-session-drawer", None),
        (
            "openthrottle-apex-chat-built-in-browser-plans-01a27b97",
            Some("chat/built-in-browser-plans-01a27b97"),
        ),
        ("daemon-verified-start", None),
        ("deferred-agent-drivers", None),
        ("file-mentions", None),
        ("macos-uninstall", None),
        (
            "ot-apex-performance-profile-the-dioxus-app-01a25c16",
            Some("ot/fix-gate-timing-flakes-under-load-01a25777"),
        ),
        (
            "ot-actions-suggest-actions-from-the-reposit-01a24fee",
            Some("ot/actions-suggest-actions-from-the-reposit-01a24fee"),
        ),
        (
            "ot-allow-always-adds-schedule-command-01a2804e",
            Some("ot/allow-always-adds-schedule-command-01a2804e"),
        ),
        (
            "ot-browser-pane-native-tabs-presets-01a27bad",
            Some("ot/warm-worktree-pool-reuse-01a27d9d"),
        ),
        (
            "ot-fix-the-open-in-browser-button-on-the-re-01a27c72",
            Some("ot/attach-visual-to-plan-01a27cfe"),
        ),
        (
            "ot-signed-in-browser-agents-01a25310",
            Some("ot/signed-in-browser-agents-01a25310"),
        ),
        (
            "ot-windows-native-port-plan-01a291c5",
            Some("ot/windows-native-port-plan-01a291c5"),
        ),
    ];
    let mut sql = format!(
        "INSERT OR IGNORE INTO repositories (id, name, created_at, updated_at) \
         VALUES ('{SECOND}', 'OpenThrottle/monorepo', 1, 1);"
    );
    let second = [("monorepo", Some("main")), ("monorepo-docs", None)];
    let all = FOLDERS
        .iter()
        .map(|folder| (repository, "worktree", folder))
        .chain([
            (SECOND, "primary", &second[0]),
            (SECOND, "worktree", &second[1]),
        ]);
    for (n, (repository, kind, (folder, branch))) in all.enumerate() {
        let path = sandbox.join("wt").join(folder);
        fs::create_dir_all(&path)?;
        let branch = branch.map_or_else(|| "NULL".to_owned(), |branch| format!("'{branch}'"));
        sql.push_str(&format!(
            "INSERT OR IGNORE INTO repository_checkouts \
             (id, repository_id, kind, path, branch, display_name, created_at, updated_at) \
             VALUES ('01a2b000-0000-7000-8000-{n:012}', '{repository}', '{kind}', '{}', {branch}, '{folder}', 1, 1);",
            path.display()
        ));
    }
    sandbox_sql(sandbox, &sql).map(drop)
}

/// Run SQL on the sandbox's own database.
fn sandbox_sql(sandbox: &Path, text: &str) -> anyhow::Result<String> {
    let output = Command::new("sqlite3")
        .args(["-cmd", ".timeout 5000"])
        .arg(sandbox.join("data/otd.db"))
        .arg(text)
        .output()
        .context("running sqlite3")?;
    if !output.status.success() {
        bail!(
            "sqlite3: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Close the request `chat` waits on as an automation run's is when nobody answered it, without the
/// ten minutes: what the runner stores, so it hands the agent the refusal (`unanswered-request`).
fn leave_unanswered(sandbox: &Path, chat: &str, event: &str) -> anyhow::Result<()> {
    let open = format!(
        "decision IS NULL AND turn_id IN (SELECT id FROM chat_turns WHERE chat_id = '{chat}')"
    );
    let mut waited = 0;
    while sandbox_sql(
        sandbox,
        &format!("SELECT request_id FROM chat_permission_requests WHERE {open}"),
    )?
    .is_empty()
    {
        anyhow::ensure!(waited < 100, "the scripted agent asked nothing");
        waited += 1;
        sleep(Duration::from_millis(100));
    }
    sandbox_sql(
        sandbox,
        &format!(
            "BEGIN IMMEDIATE; \
             INSERT INTO chat_events (chat_id, turn_id, kind, payload, at) \
               SELECT '{chat}', turn_id, json_extract('{event}', '$.kind'), \
                      json_set('{event}', '$.requestId', request_id), requested_at \
               FROM chat_permission_requests WHERE {open}; \
             UPDATE chat_permission_requests SET decision = 'deny', deny_message = 'Nobody answered', \
                    decided_by = 'unanswered', decided_at = requested_at WHERE {open}; \
             COMMIT;"
        ),
    )?;
    Ok(())
}

/// The newest worktree otd made, as one left days ago with an edit, packages and a build in it
/// (the `slim-worktree` scenario).
fn fill_and_age_worktree(sandbox: &Path) -> anyhow::Result<()> {
    let sql = |text: &str| sandbox_sql(sandbox, text);
    let newest = "(SELECT id FROM repository_checkouts WHERE kind = 'worktree' AND managed = 1 \
                   ORDER BY created_at DESC LIMIT 1)";
    let path = PathBuf::from(sql(&format!(
        "SELECT path FROM repository_checkouts WHERE id = {newest}"
    ))?);
    anyhow::ensure!(path.is_dir(), "no worktree at {}", path.display());
    let days = 5 * 24 * 60 * 60 * 1000_i64;
    sql(&format!(
        "UPDATE chat_turns SET finished_at = finished_at - {days} WHERE chat_id IN \
           (SELECT ch.id FROM chats ch, json_each(ch.targets) j WHERE j.value = {newest}); \
         UPDATE repository_checkouts SET created_at = created_at - {days} WHERE id = {newest};"
    ))?;
    fs::write(path.join(".gitignore"), "node_modules/\ntarget/\n.env\n")?;
    fs::write(path.join(".env"), "TOKEN=kept\n")?;
    fs::create_dir_all(path.join("node_modules/left-pad"))?;
    fs::create_dir_all(path.join("target/debug"))?;
    fs::write(
        path.join("target/CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    )?;
    // Sparse files: the size without the disk space.
    fs::File::create(path.join("node_modules/left-pad/index.js"))?.set_len(312 << 20)?;
    fs::File::create(path.join("target/debug/app"))?.set_len(1480 << 20)?;
    Ok(())
}

/// `{threads}`: more threads than the seed has, for a list long enough to drag over. Their turns
/// end at once; the placeholder itself becomes nothing.
fn more_threads(root: &Path, sandbox: &Sandbox) -> anyhow::Result<()> {
    for title in [
        "Draft the release notes",
        "Fix the flaky login test",
        "Update the dependencies",
        "Tidy the settings page",
    ] {
        scripted_chat(root, sandbox, false, title)?;
    }
    Ok(())
}

/// `{findchat}`: a thread found by more than its title (OT plan 01a29ab9): it works in a copy of
/// the fixture repository on [`FIND_BRANCH`], and its scripted reply names [`FIND_PULL`], which
/// otd records as its pull request. Its id.
fn find_chat(root: &Path, sandbox: &Sandbox) -> anyhow::Result<String> {
    branch_chat(root, sandbox, &format!("scripted-reply {FIND_PULL}"), false)
}

/// `{branchchat}`: an edits turn in a copy of the fixture repository on [`FIND_BRANCH`] with three
/// commits of its own, for the Commits tab's heading and its `[` and `]` keys; its id.
fn branch_chat(
    root: &Path,
    sandbox: &Sandbox,
    prompt: &str,
    commits: bool,
) -> anyhow::Result<String> {
    // A copy of the fixture repository (a git worktree would resolve to the registered primary),
    // on its own branch, added to the fixture's project.
    let repo = sandbox.dir.join("fixture/repo");
    let worktree = sandbox.dir.join("fixture/quasar");
    let run = |command: &mut Command, what: &str| -> anyhow::Result<()> {
        let output = command
            .output()
            .with_context(|| format!("running {what}"))?;
        if !output.status.success() {
            bail!(
                "{what} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    };
    run(
        Command::new("cp").arg("-R").arg(&repo).arg(&worktree),
        "cp -R",
    )?;
    run(
        Command::new("git").arg("-C").arg(&worktree).args([
            "checkout",
            "--quiet",
            "-b",
            FIND_BRANCH,
        ]),
        "git checkout -b",
    )?;
    if commits {
        for n in 1..=3 {
            std::fs::write(
                worktree.join(format!("feature-{n}.txt")),
                format!("feature {n}\n"),
            )?;
            run(
                Command::new("git")
                    .arg("-C")
                    .arg(&worktree)
                    .args(["add", "."]),
                "git add",
            )?;
            run(
                Command::new("git").arg("-C").arg(&worktree).args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.com",
                    "commit",
                    "--quiet",
                    "-m",
                    &format!("feat: step {n} of the feature"),
                ]),
                "git commit",
            )?;
        }
    }
    let worktree = worktree.canonicalize()?;
    let binaries = verify_sandbox::binaries(root, false)?;
    run(
        Command::new(&binaries.ot)
            .args(["project", "folders", "add", "--socket"])
            .arg(&sandbox.socket)
            .arg(&sandbox.seeded.project)
            .arg(&worktree),
        "ot project folders add",
    )?;
    scripted_chat_in(root, sandbox, &worktree, &[], prompt)
}

/// The branch of `{findchat}`'s worktree.
const FIND_BRANCH: &str = "feat/quasar-filter";

/// The pull request `{findchat}`'s reply names.
const FIND_PULL: &str = "https://github.com/acme/fixture/pull/42";

/// A thread that names two recordings, one 40 days old and one new, and four days of otd's logs (the
/// `retention` scenario); its id.
fn recording_chat(root: &Path, sandbox: &Sandbox) -> anyhow::Result<String> {
    let day = Duration::from_secs(24 * 60 * 60);
    let data = sandbox.dir.join("data");
    // Any thread's folder will do: a message that names a recording is what links to it.
    let owner = scripted_chat(root, sandbox, false, "scripted-reply lexer")?;
    let folder = data.join("chats").join(owner.trim()).join("recordings");
    fs::create_dir_all(&folder)?;
    let old = folder.join("recording-20261119-101500.gif");
    let new = folder.join("recording-20261228-164200.gif");
    fs::write(&old, vec![0; 6_000_000])?;
    fs::write(&new, vec![0; 2_000_000])?;
    let file = fs::File::options().write(true).open(&old)?;
    file.set_modified(std::time::SystemTime::now() - day * 40)?;
    for back in 1..=4_u32 {
        let at = std::time::SystemTime::now() - day * back;
        let at = at
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs()
            .to_string();
        let out = Command::new("date")
            .args(["-u", "-r", &at, "+otd.%Y-%m-%d.log"])
            .output()?;
        let name = String::from_utf8(out.stdout)?;
        fs::write(data.join("logs").join(name.trim()), vec![b'.'; 700_000])?;
    }
    scripted_chat(
        root,
        sandbox,
        false,
        &format!(
            "scripted-reply `{}` next to @{} and @{}",
            old.display(),
            old.display(),
            new.display()
        ),
    )
}

/// Start a thread on the scripted driver in the fixture repository with `prompt`; its id.
fn scripted_chat(
    root: &Path,
    sandbox: &Sandbox,
    browser: bool,
    prompt: &str,
) -> anyhow::Result<String> {
    // As registered: `/tmp` is `/private/tmp` on macOS.
    let repo = sandbox.dir.join("fixture/repo").canonicalize()?;
    let with: &[&str] = if browser { &["--browser"] } else { &[] };
    scripted_chat_in(root, sandbox, &repo, with, prompt)
}

/// The title a [`real_chat`] thread gets, for `chat:<title prefix>`: the prompt's first words, up to
/// its first comma, colon or parenthesis (a script step ends at a comma) and at most 24 characters.
fn real_title() -> anyhow::Result<String> {
    let prompt = std::env::var("OT_VERIFY_PROMPT").context("set OT_VERIFY_PROMPT")?;
    let head = prompt.split([',', ':', '(']).next().unwrap_or_default();
    let title: String = head.chars().take(24).collect();
    let title = title.trim().to_owned();
    if title.is_empty() {
        bail!("OT_VERIFY_PROMPT must start with a word");
    }
    Ok(title)
}

/// A thread on a real agent CLI (`OT_VERIFY_DRIVER`, prompt `OT_VERIFY_PROMPT`) at full access, in
/// the fixture checkout: for the `real-subagents` scenario. The agent uses the user's own sign-in.
fn real_chat(root: &Path, sandbox: &Sandbox) -> anyhow::Result<String> {
    let driver = std::env::var("OT_VERIFY_DRIVER").context("set OT_VERIFY_DRIVER")?;
    let prompt = std::env::var("OT_VERIFY_PROMPT").context("set OT_VERIFY_PROMPT")?;
    let repo = sandbox.dir.join("fixture/repo").canonicalize()?;
    let binaries = verify_sandbox::binaries(root, false)?;
    let output = Command::new(&binaries.ot)
        .args([
            "thread",
            "start",
            "--json",
            "--access",
            "full-access",
            "--driver",
        ])
        .arg(&driver)
        .arg("--socket")
        .arg(&sandbox.socket)
        .arg("--path")
        .arg(&repo)
        .arg(&prompt)
        .output()
        .with_context(|| format!("running {}", binaries.ot.display()))?;
    if !output.status.success() {
        bail!(
            "ot thread start failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let sent: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    sent.get("chatId")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .context("ot thread start printed no chatId")
}

/// `ot feedback send`, as an agent's shell in `chat` runs it.
fn send_feedback(
    root: &Path,
    sandbox: &Sandbox,
    chat: Option<&str>,
    subject: &str,
    expected: &str,
    actual: &str,
) -> anyhow::Result<()> {
    let mut command = Command::new(verify_sandbox::binaries(root, false)?.ot);
    command
        .args([
            "feedback",
            "send",
            "--kind",
            "confusing",
            "--subject",
            subject,
        ])
        .args(["--expected", expected, "--actual", actual])
        .arg("--socket")
        .arg(&sandbox.socket)
        .stdout(Stdio::null());
    // The run this command was started from is not the report's.
    for name in [
        "OT_TURN_GRANT",
        "OT_CHAT_ID",
        "OT_CHAT_TURN_ID",
        "OT_RUN_ID",
    ] {
        command.env_remove(name);
    }
    if let Some(chat) = chat {
        command.env("OT_CHAT_ID", chat);
    }
    workspace::run(&mut command)
}

/// [`scripted_chat`] in the registered checkout at `path`.
fn scripted_chat_in(
    root: &Path,
    sandbox: &Sandbox,
    path: &Path,
    with: &[&str],
    prompt: &str,
) -> anyhow::Result<String> {
    let binaries = verify_sandbox::binaries(root, false)?;
    let mut start = Command::new(&binaries.ot);
    start.args(["thread", "start", "--json", "--driver", "scripted"]);
    let output = start
        .args(with)
        .arg("--socket")
        .arg(&sandbox.socket)
        .arg("--path")
        .arg(path)
        .arg(prompt)
        .output()
        .with_context(|| format!("running {}", binaries.ot.display()))?;
    if !output.status.success() {
        bail!(
            "ot thread start failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let sent: serde_json::Value =
        serde_json::from_slice(&output.stdout).context("ot thread start did not print JSON")?;
    sent.get("chatId")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .context("ot thread start printed no chatId")
}

/// Adds GitHub repositories of these names, never contacted, to the sandbox.
fn add_repositories(root: &Path, sandbox: &Sandbox, names: &[&str]) -> anyhow::Result<()> {
    for name in names {
        add_repository_at(root, &sandbox.dir, &sandbox.socket, name)?;
    }
    Ok(())
}

/// Make the repository `name` under `dir` and register it with the daemon at `socket`.
fn add_repository_at(root: &Path, dir: &Path, socket: &Path, name: &str) -> anyhow::Result<()> {
    let folder = dir.join("repositories").join(name);
    fs::create_dir_all(&folder)?;
    let remote = format!("https://github.com/ot-verify/{name}.git");
    for args in [
        &["init", "--quiet", "--initial-branch", "main"][..],
        &["remote", "add", "origin", &remote],
    ] {
        workspace::run(Command::new("git").current_dir(&folder).args(args))?;
    }
    workspace::run(
        Command::new(verify_sandbox::binaries(root, false)?.ot)
            .args(["repo", "add"])
            .arg(&folder)
            .arg("--socket")
            .arg(socket)
            .stdout(Stdio::null()),
    )
}

/// Three more GitHub repositories whose pull requests the fake forge cannot list, slow pages and
/// enough pull requests for a second one; then, after the shots named, every forge down and every
/// forge well again (the `pull-requests` scenario).
fn failing_repositories(root: &Path, sandbox: &mut Sandbox) -> anyhow::Result<()> {
    add_repositories(root, sandbox, &["monorepo", "native-apps", "nativeapps"])?;
    sandbox.script_pull_requests(
        r#"{"delayMs": 2000, "extra": 40, "failures": {
            "ot-verify/monorepo": "HTTP 504: 504 Gateway Timeout (https://api.github.com/graphql)",
            "ot-verify/native-apps": "HTTP 502: 502 Bad Gateway (https://api.github.com/graphql)",
            "ot-verify/nativeapps": "HTTP 502: 502 Bad Gateway (https://api.github.com/graphql)"
        }}"#,
    )?;
    sandbox.forge_after = vec![
        (
            "second-page",
            r#"{"delayMs": 2000, "outage": "HTTP 502: 502 Bad Gateway (https://api.github.com/graphql)"}"#,
        ),
        ("refresh-failed", "{}"),
    ];
    Ok(())
}

/// A second `otd` on its own data, a thread on it that needs the user, and the app's token for it
/// in `environments.json` beside the app's credentials (plan 01a2a1cb, R12): the token comes from
/// the same request-and-approve a headless host uses, so the app holds exactly what
/// Settings › Paired devices' "Other machines" would have saved. Also a working thread on the app's own
/// daemon, so both sides of the sidebar have one.
fn second_environment(root: &Path, sandbox: &Sandbox) -> anyhow::Result<Child> {
    let binaries = verify_sandbox::binaries(root, false)?;
    let dir = PathBuf::from("/tmp/ot-verify-env");
    if dir.exists() {
        fs::remove_dir_all(&dir).context("clearing the second environment")?;
    }
    fs::create_dir_all(dir.join("data"))?;
    let socket = dir.join("data/otd.sock");
    let daemon = crate::profile_app::start_daemon(
        &binaries.otd,
        &dir,
        &socket,
        &dir.join("otd.log"),
        "fake",
        &["--scripted-driver", "--tcp", "127.0.0.1:0"],
        &[],
        true,
    )?;
    let run = |args: &[&str]| -> anyhow::Result<String> {
        let output = Command::new(&binaries.ot)
            .args(args)
            .arg("--socket")
            .arg(&socket)
            .output()
            .with_context(|| format!("running {}", binaries.ot.display()))?;
        if !output.status.success() {
            bail!(
                "ot {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    // A thread on each daemon: one working here, one asking there.
    scripted_chat(root, sandbox, false, "scripted-steer")?;
    // As registered: `/tmp` is `/private/tmp` on macOS.
    let repo = sandbox.dir.join("fixture/repo").canonicalize()?;
    let repo = repo.to_string_lossy();
    run(&["repo", "add", &repo])?;
    run(&[
        "thread",
        "start",
        "--json",
        "--driver",
        "scripted",
        "--path",
        &repo,
        "scripted-ask",
    ])?;

    let payload = run(&["pair", "--payload-only"])?;
    let host = payload
        .split("addr=")
        .nth(1)
        .map(|rest| rest.split(['&', ' ']).next().unwrap_or_default().to_owned())
        .context("the second daemon printed no address")?;
    let saved = dir.join("machines");
    let mut asking = Command::new(&binaries.ot)
        .args([
            "pair",
            "--request",
            "--name",
            "Verify client",
            "--save-as",
            "studio",
            "--host",
        ])
        .arg(&host)
        .env("OT_MACHINES_DIR", &saved)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("starting `ot pair --request`")?;
    let stdout = asking.stdout.take().context("no stdout")?;
    let code = {
        use std::io::{BufRead as _, BufReader};
        BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
            .find_map(|line| line.trim().strip_prefix("code: ").map(str::to_owned))
            .context("the request printed no code")?
    };
    run(&["devices", "approve", &code])?;
    asking.wait().context("waiting for the approved request")?;
    let file: serde_json::Value =
        serde_json::from_slice(&fs::read(saved.join("studio.json")).context("the saved token")?)?;
    let environments = serde_json::json!({ "environments": [{
        "name": "Studio",
        "deviceId": file["deviceId"],
        "fingerprint": file["fingerprint"],
        "addresses": file["addresses"],
        "token": file["token"],
    }]});
    fs::write(
        sandbox.dir.join("environments.json"),
        serde_json::to_vec_pretty(&environments)?,
    )?;
    Ok(daemon)
}

/// The fixture repository with the same servers in `.mcp.json`, Cursor's and VS Code's config
/// (and one that differs by its env): its id.
fn mcp_import_repository(root: &Path, sandbox: &Sandbox) -> anyhow::Result<String> {
    let repo = sandbox.dir.join("fixture/repo");
    let shared = r#""datadog": {"command": "npx", "args": ["-y", "datadog-mcp"]}"#;
    fs::create_dir_all(repo.join(".cursor"))?;
    fs::create_dir_all(repo.join(".vscode"))?;
    fs::write(
        repo.join(".mcp.json"),
        format!(
            r#"{{"mcpServers": {{{shared}, "expo": {{"command": "npx", "args": ["expo-mcp"]}}, "plain": {{"command": "plain-mcp", "env": {{"MODE": "a"}}}}}}}}"#
        ),
    )?;
    fs::write(
        repo.join(".cursor/mcp.json"),
        format!(
            r#"{{"mcpServers": {{{shared}, "expo": {{"command": "npx", "args": ["expo-mcp"]}}, "plain": {{"command": "plain-mcp", "env": {{"MODE": "b"}}}}}}}}"#
        ),
    )?;
    fs::write(
        repo.join(".vscode/mcp.json"),
        format!(
            r#"{{"servers": {{{shared}, "expo": {{"command": "npx", "args": ["expo-mcp"]}}}}}}"#
        ),
    )?;
    listed_repository(root, sandbox, None)
}

/// The id of the sandbox's repository of this name, or of the first one listed.
fn listed_repository(root: &Path, sandbox: &Sandbox, name: Option<&str>) -> anyhow::Result<String> {
    let binaries = verify_sandbox::binaries(root, false)?;
    let output = Command::new(&binaries.ot)
        .args(["repo", "list", "--json", "--socket"])
        .arg(&sandbox.socket)
        .output()
        .context("running ot repo list")?;
    let list: serde_json::Value =
        serde_json::from_slice(&output.stdout).context("ot repo list did not print JSON")?;
    list.as_array()
        .and_then(|all| {
            all.iter()
                .find(|repository| name.is_none_or(|name| repository["name"] == name))
        })
        .and_then(|first| first.get("id"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .context("ot repo list printed no repository id")
}

/// `{agentautomation}`: an automation that runs a long command, made as an agent makes one: through
/// `ot-mcp`'s `create_automation`, over stdio. It waits for the user's approval (plan 735b50a9).
fn agent_command_automation(root: &Path, sandbox: &Sandbox, no_build: bool) -> anyhow::Result<()> {
    if !no_build {
        workspace::run(workspace::cargo().current_dir(root).args([
            "build",
            "--package",
            "ot-mcp",
        ]))?;
    }
    let binary = target_dir(root)?
        .join(BuildProfile::Dev.target_subdir())
        .join("ot-mcp");
    let repository = listed_repository(root, sandbox, Some("fixture"))?;
    let mut server = Command::new(&binary)
        .arg("--socket")
        .arg(&sandbox.socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("starting {}", binary.display()))?;
    let answer = ask_ot_mcp(
        &mut server,
        "create_automation",
        &serde_json::json!({
            "idempotencyKey": "verify-agent-command",
            "name": "Triage new issues",
            "command": AGENT_COMMAND,
            "workspace": { "kind": "newWorktree", "repositoryId": repository },
            "spec": { "kind": "atTime", "time": "07:30", "weekdays": ["mon", "wed", "fri"] },
            "timezone": "Europe/London",
        }),
    );
    let _ = server.kill();
    let _ = server.wait();
    let answer = answer?;
    if answer["result"]["isError"] == true || !answer["error"].is_null() {
        bail!("create_automation failed: {answer}");
    }
    Ok(())
}

/// `{pullautomation}`: an automation that new pull requests start, with every setting it has. A
/// paired client cannot make one.
fn pull_request_automation(root: &Path, sandbox: &Sandbox) -> anyhow::Result<()> {
    let binaries = verify_sandbox::binaries(root, false)?;
    let output = Command::new(&binaries.ot)
        .args(["verify-command", "--pull-requests", "--socket"])
        .arg(&sandbox.socket)
        .args([
            "Review new pull requests",
            "Review {{item.key}}: {{item.title}}",
        ])
        .output()
        .context("running ot verify-command")?;
    if !output.status.success() {
        bail!(
            "ot verify-command failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// `{itemruns}`: what `ot verify-items` makes, with Label new issues at its hourly limit: twenty runs
/// in the last hour, the newest about the issue a scenario opens, and three more issues waiting.
fn item_run_automations(root: &Path, sandbox: &Sandbox) -> anyhow::Result<()> {
    let binaries = verify_sandbox::binaries(root, false)?;
    let output = Command::new(&binaries.ot)
        .args(["verify-items", "--socket"])
        .arg(&sandbox.socket)
        .output()
        .context("running ot verify-items")?;
    if !output.status.success() {
        bail!(
            "ot verify-items failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let repository = &sandbox.seeded.repository;
    let now = "CAST(unixepoch('subsec') * 1000 AS INTEGER)";
    let automation = "(SELECT id FROM automations WHERE name = 'Label new issues')";
    let mut made = String::new();
    for n in 0..20 {
        let id = format!("00000000-0000-4000-8000-0000000001{n:02}");
        let (key, title) = match n {
            0 => (1, "The importer drops the last row".to_owned()),
            _ => (100 + n, format!("Imported report {n}")),
        };
        let at = format!("{now} - {}", (n + 1) * 120_000);
        made.push_str(&format!(
            "INSERT INTO automation_runs (id, automation_id, trigger, status, scheduled_for, created_at, \
                 started_at, finished_at, subject, subject_ref, item_ref) \
               VALUES ('{id}', {automation}, 'issue', 'COMPLETED', {at}, {at}, {at}, {at} + 45000, \
                 json_object('kind', 'issue', 'repositoryId', '{repository}', 'tracker', 'github', \
                   'key', '{key}', 'title', '{title}', \
                   'url', 'https://github.com/ot-verify/fixture/issues/{key}'), \
                 'issue:{repository}:{key}', 'issue:{repository}:{key}'); \
             INSERT INTO automation_run_tags (run_id, tag) VALUES ('{id}', 'triage'); \
             INSERT OR REPLACE INTO automation_items \
                 (automation_id, kind, item_key, opened_at, first_seen_at, state, run_id) \
               VALUES ({automation}, 'issue', '{key}', {at}, {at}, 'started', '{id}'); "
        ));
    }
    for key in 130..133 {
        made.push_str(&format!(
            "INSERT INTO automation_items (automation_id, kind, item_key, opened_at, first_seen_at, state) \
               VALUES ({automation}, 'issue', '{key}', {now}, {now}, 'waiting'); "
        ));
    }
    sandbox_sql(&sandbox.dir, &format!("BEGIN IMMEDIATE; {made}COMMIT;"))?;
    Ok(())
}

/// `{limitruns}`: the overall limit set to 1 with `ot settings`, then two automations due now: the
/// first runs for ten minutes, and the second waits for it.
fn limited_automations(root: &Path, sandbox: &Sandbox) -> anyhow::Result<()> {
    let binaries = verify_sandbox::binaries(root, false)?;
    let ot = |args: &[&str]| {
        let output = Command::new(&binaries.ot)
            .args(args)
            .arg("--socket")
            .arg(&sandbox.socket)
            .output()
            .with_context(|| format!("running ot {}", args.join(" ")))?;
        if !output.status.success() {
            bail!(
                "ot {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    let limit = "automations.maxConcurrent";
    ot(&["settings", "set", limit, "1"])?;
    let shown = ot(&["settings", "get", limit])?;
    if !shown.starts_with(&format!("{limit} = 1 ")) {
        bail!("ot settings get {limit} printed {shown:?}");
    }
    let names = ["Nightly compute audit", "Nightly slow tool call audit"];
    for name in names {
        ot(&["verify-command", "--new-worktree", name, "sleep 600"])?;
    }
    for (name, ago) in names.into_iter().zip([2_000, 1_000]) {
        sandbox_sql(
            &sandbox.dir,
            &format!(
                "UPDATE automations SET next_fire_at = CAST(unixepoch('subsec') * 1000 AS INTEGER) - {ago} \
                   WHERE name = '{name}'"
            ),
        )?;
    }
    // A change of the limit has the scheduler look again at once.
    ot(&["settings", "set", limit, "1"])?;
    Ok(())
}

/// `{savedstate}`: an automation named Triage new issues with three saved keys. Its script sets
/// `cursor` and a new key with `ot state`, and then goes on for a minute. The first keys are written
/// into the sandbox's database, as `ot state` refuses in the shell of an agent that runs this.
fn saved_state_automation(root: &Path, sandbox: &Sandbox) -> anyhow::Result<()> {
    let binaries = verify_sandbox::binaries(root, false)?;
    let line = format!(
        "ot='{}'; \"$ot\" state set cursor 1207; \"$ot\" state set started \"$(date)\"; sleep 60",
        binaries.ot.display()
    );
    let output = Command::new(&binaries.ot)
        .args(["verify-command", "--socket"])
        .arg(&sandbox.socket)
        .args(["Triage new issues", &line])
        .output()
        .context("running ot verify-command")?;
    if !output.status.success() {
        bail!(
            "ot verify-command failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let rows = [
        ("cursor", "1042", 26 * 60),
        (
            "last-report",
            "<h1 style=\"color: red\">3 new issues</h1>\n<img src=x onerror=\"alert(1)\">\n**#1041** and <b>#1042</b>",
            26 * 60,
        ),
        ("seen/labels", "bug\ndocs\nneeds-triage", 50),
    ]
    .map(|(key, value, minutes)| {
        format!(
            "INSERT INTO automation_state (automation_id, key, value, updated_at) \
               SELECT id, '{key}', '{value}', \
                      CAST(unixepoch('subsec') * 1000 AS INTEGER) - {minutes} * 60000 \
               FROM automations WHERE name = 'Triage new issues'; "
        )
    });
    sandbox_sql(&sandbox.dir, &rows.concat())?;
    Ok(())
}

/// `{commandrun}`: an automation named Nightly build that runs `nightly.sh` in the fixture's checkout
/// (plan 735b50a9). The script asks one question, fails its `test` step, and the next time around
/// has another command for its `build` step, so a resume is stopped by it.
fn command_run_automation(root: &Path, sandbox: &Sandbox) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let repo = sandbox.dir.join("fixture/repo");
    let _ = fs::remove_file(repo.join(".build-flags"));
    let script = repo.join("nightly.sh");
    let binaries = verify_sandbox::binaries(root, false)?;
    // An older `ot` installed on this machine comes before the daemon's own on a command's PATH.
    let folder = binaries.ot.parent().context("ot's folder")?;
    let body = NIGHTLY.replace("{ot}", &folder.display().to_string());
    fs::write(&script, body)?;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;
    let output = Command::new(&binaries.ot)
        .args(["verify-command", "--socket"])
        .arg(&sandbox.socket)
        .args(["Nightly build", "./nightly.sh"])
        .output()
        .context("running ot verify-command")?;
    if !output.status.success() {
        bail!(
            "ot verify-command failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// `{refusedrun}`: an automation named Nightly audit with a thread's prompt, whose newest run was refused
/// four commands because nobody answered, and an older one that timed out waiting for a fifth. The
/// runs are written into the sandbox's database: real ones take ten minutes and more.
fn refused_run_automation(root: &Path, sandbox: &Sandbox) -> anyhow::Result<()> {
    let binaries = verify_sandbox::binaries(root, false)?;
    let output = Command::new(&binaries.ot)
        .args(["verify-command", "--socket"])
        .arg(&sandbox.socket)
        .args(["Nightly audit", "true"])
        .output()
        .context("running ot verify-command")?;
    if !output.status.success() {
        bail!(
            "ot verify-command failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let chat = scripted_chat(root, sandbox, false, "scripted-ask")?;
    leave_unanswered(
        &sandbox.dir,
        &chat,
        r#"{"kind":"permissionResolved","decision":{"behavior":"deny"},"by":"unanswered"}"#,
    )?;
    let commands = [
        "git fetch --quiet origin; git log --oneline origin/main -20; gh pr list --state open --limit 50 --json number,title",
        "gh run list --limit 20",
        "rm -rf /tmp/audit",
    ]
    .iter()
    .enumerate()
    .map(|(n, command)| {
        format!(
            "INSERT INTO chat_permission_requests (turn_id, request_id, tool, input_json, \
                 requested_at, decision, decided_by, decided_at) \
               SELECT id, 'more-{n}', 'Bash', json_object('command', '{command}'), \
                      started_at + 60000 + {n}, 'deny', 'unanswered', started_at + 60000 + {n} \
               FROM chat_turns WHERE chat_id = '{chat}'; "
        )
    })
    .collect::<String>();
    let run = |id: &str, status: &str, outcome: &str, turn: &str, denials: u32, ago: u32| {
        format!(
            "INSERT INTO automation_runs (id, automation_id, trigger, status, chat_id, turn_id, \
                 scheduled_for, outcome, created_at, started_at, finished_at, permission_denials) \
               SELECT '{id}', s.id, 'schedule', '{status}', t.chat_id, {turn}, t.started_at - {ago}, \
                      {outcome}, t.started_at - {ago}, t.started_at - {ago}, \
                      t.started_at - {ago} + 1200000, {denials} \
               FROM automations s, chat_turns t \
               WHERE s.name = 'Nightly audit' AND t.chat_id = '{chat}'; "
        )
    };
    let hour = 3_600_000;
    let refused = run(
        "00000000-0000-4000-8000-0000000000a2",
        "COMPLETED",
        "NULL",
        "t.id",
        4,
        hour,
    );
    let timed_out = run(
        "00000000-0000-4000-8000-0000000000a1",
        "FAILED",
        "'timed out after 240 minutes, waiting for permission to run `git fetch origin`'",
        "NULL",
        0,
        24 * hour,
    );
    sandbox_sql(
        &sandbox.dir,
        &format!(
            "BEGIN IMMEDIATE; \
             UPDATE automations SET action = 'prompt', command = NULL, driver = 'scripted', \
                    prompt = 'Audit last night''s compute' WHERE name = 'Nightly audit'; \
             {commands}{timed_out}{refused}COMMIT;"
        ),
    )?;
    Ok(())
}

/// The script [`command_run_automation`] runs, with `{ot}` for the folder of the `ot` to use.
const NIGHTLY: &str = r#"#!/bin/sh
set -e
PATH="{ot}:$PATH"
flags=$(cat .build-flags 2>/dev/null || echo --debug)
ot step fetch -- echo "Fetched 3 branches"
ot step build -- sh -c "echo Built 4 crates $1" build "$flags"
i=1
while [ $i -le 60 ]; do
  echo "Packing file $i of 60"
  i=$((i + 1))
  sleep 0.2
done
answer=$(ot ask ship "Ship this build to staging?" --choices "Ship it,Not tonight")
echo "Answer: $answer"
echo "--release" > .build-flags
ot step test -- sh -c 'echo "2 tests failed" >&2; exit 2'
"#;

/// The command [`agent_command_automation`] proposes: long enough to wrap over several lines.
const AGENT_COMMAND: &str = "python3 scripts/triage.py --since yesterday --label needs-triage --label customer --skip-drafts --max 50 && ot step report -- ./scripts/report.sh --channel triage --format markdown && ot step close -- gh issue list --state open --label stale --json number --jq '.[].number'";

/// Call one tool of a running `ot-mcp` over stdio, and give its whole JSON-RPC answer.
fn ask_ot_mcp(
    server: &mut Child,
    tool: &str,
    arguments: &serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    use std::io::{BufRead, BufReader, Write};

    let mut stdin = server.stdin.take().context("ot-mcp's stdin")?;
    let stdout = BufReader::new(server.stdout.take().context("ot-mcp's stdout")?);
    for message in [
        serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "verify-app", "version": "0" },
            },
        }),
        serde_json::json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        }),
    ] {
        writeln!(stdin, "{message}")?;
    }
    stdin.flush()?;
    for line in stdout.lines() {
        let answer: serde_json::Value = serde_json::from_str(&line?)?;
        if answer["id"] == 2 {
            return Ok(answer);
        }
    }
    bail!("ot-mcp ended without answering {tool}")
}

/// Copies of one MCP server, as earlier imports left them, through `ot mcp`: `datadog`,
/// `datadog-2` and `datadog-3` identical (the second on for the first repository), and `expo`
/// and `expo-2` that differ in their env. Returns the repository's id.
fn mcp_duplicate_servers(root: &Path, sandbox: &Sandbox) -> anyhow::Result<String> {
    let binaries = verify_sandbox::binaries(root, false)?;
    let ot = |args: &[&str]| -> anyhow::Result<std::process::Output> {
        let output = Command::new(&binaries.ot)
            .args(args)
            .arg("--socket")
            .arg(&sandbox.socket)
            .output()
            .with_context(|| format!("running ot {}", args.join(" ")))?;
        anyhow::ensure!(
            output.status.success(),
            "ot {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(output)
    };
    let list: serde_json::Value = serde_json::from_slice(&ot(&["repo", "list", "--json"])?.stdout)
        .context("ot repo list did not print JSON")?;
    let id = list
        .as_array()
        .and_then(|all| all.first())
        .and_then(|first| first.get("id"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .context("ot repo list printed no repository id")?;
    for (name, package, env) in [
        ("datadog", "datadog-mcp", "SITE=eu"),
        ("datadog-2", "datadog-mcp", "SITE=eu"),
        ("datadog-3", "datadog-mcp", "SITE=eu"),
        ("expo", "expo-mcp", "SITE=eu"),
        ("expo-2", "expo-mcp", "SITE=us"),
    ] {
        ot(&[
            "mcp",
            "add",
            "--custom",
            "--name",
            name,
            "--command",
            "npx",
            "--arg",
            "-y",
            "--arg",
            package,
            "--env",
            env,
        ])?;
    }
    ot(&["mcp", "enable", "datadog-2", "--repo", &id])?;
    Ok(id)
}

/// A fake `op`, first on the sandbox daemon's PATH: 1Password is locked for the vault `Locked`,
/// has no item `Missing`, and gives a made-up value for everything else.
fn fake_op(sandbox: &mut Sandbox) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = sandbox.dir.join(verify_sandbox::FAKE_OP);
    fs::create_dir_all(&bin)?;
    let op = bin.join("op");
    fs::write(
        &op,
        "#!/bin/sh\n\
         [ \"$1\" = --version ] && { echo 2.30.3; exit; }\n\
         case \"$*\" in\n\
         *op://Locked/*) echo '[ERROR] You are not currently signed in.' >&2; exit 1;;\n\
         */Missing/*) echo '[ERROR] \"Missing\" is not an item: no item found' >&2; exit 1;;\n\
         esac\n\
         printf made-up-value\n",
    )?;
    fs::set_permissions(&op, fs::Permissions::from_mode(0o755))?;
    sandbox.stop_daemon();
    sandbox.start_daemon()
}

/// A thread started with a server on whose token is a reference in a vault that is locked.
fn locked_mcp_chat(root: &Path, sandbox: &Sandbox) -> anyhow::Result<String> {
    let binaries = verify_sandbox::binaries(root, false)?;
    let ot = |args: &[&str]| {
        let mut command = Command::new(&binaries.ot);
        command.args(args).arg("--socket").arg(&sandbox.socket);
        command
    };
    workspace::run(&mut ot(&[
        "mcp",
        "add",
        "--custom",
        "--name",
        "tickets",
        "--url",
        "http://127.0.0.1:9/mcp",
        "--secret-header",
        "Authorization",
    ]))?;
    // The reference is read from stdin, as a secret is.
    let reference = sandbox.dir.join("reference.txt");
    fs::write(&reference, "op://Locked/Tickets/token")?;
    workspace::run(
        ot(&["mcp", "set-secret", "tickets", "header:Authorization"])
            .stdin(fs::File::open(&reference)?),
    )?;
    workspace::run(&mut ot(&["mcp", "enable", "tickets"]))?;
    scripted_chat(root, sandbox, false, "scripted-steps")
}

/// A thread started with five servers on that cannot run: `github`, `github-2` and `github-3`
/// need a program that is not installed, `maestro` and `maestro-2` another.
fn mcp_skipped_chat(root: &Path, sandbox: &Sandbox) -> anyhow::Result<String> {
    let binaries = verify_sandbox::binaries(root, false)?;
    for (name, program) in [
        ("github", "ot-missing-github-mcp"),
        ("github-2", "ot-missing-github-mcp"),
        ("github-3", "ot-missing-github-mcp"),
        ("maestro", "ot-missing-maestro"),
        ("maestro-2", "ot-missing-maestro"),
    ] {
        for args in [
            vec![
                "mcp",
                "add",
                "--custom",
                "--name",
                name,
                "--command",
                program,
            ],
            vec!["mcp", "enable", name],
        ] {
            let output = Command::new(&binaries.ot)
                .args(&args)
                .arg("--socket")
                .arg(&sandbox.socket)
                .output()
                .with_context(|| format!("running ot {}", args.join(" ")))?;
            anyhow::ensure!(
                output.status.success(),
                "ot {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
    scripted_chat(root, sandbox, false, "scripted-steps")
}

/// A thread whose agent asks to `git push`, in the fixture repository with a `pre-push` hook and
/// a change to ship.
fn push_chat(root: &Path, sandbox: &Sandbox) -> anyhow::Result<String> {
    let repo = sandbox.dir.join("fixture/repo");
    let hook = repo.join(".git/hooks/pre-push");
    fs::create_dir_all(repo.join(".git/hooks"))?;
    fs::write(&hook, "#!/bin/sh\nexit 0\n").context("writing the pre-push hook")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
    }
    fs::write(repo.join("src/push.txt"), "a change to ship\n")?;
    scripted_chat(root, sandbox, false, "scripted-push")
}

/// For a [`Scenario::remote`] scenario, a pairing code for the app, from `ot pair` on the sandbox
/// daemon (which serves TCP+TLS on a loopback port).
fn remote_pairing(
    binaries: &verify_sandbox::Binaries,
    sandbox: &Sandbox,
    scenario: &Scenario,
) -> anyhow::Result<Option<String>> {
    if !scenario.remote {
        return Ok(None);
    }
    let output = Command::new(&binaries.ot)
        .args(["pair", "--payload-only", "--socket"])
        .arg(&sandbox.socket)
        .output()
        .with_context(|| format!("running {}", binaries.ot.display()))?;
    if !output.status.success() {
        bail!(
            "ot pair failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let payload = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if payload.is_empty() {
        bail!("ot pair printed no pairing code");
    }
    Ok(Some(payload))
}

/// Give every paired device of the sandbox daemon (the app itself, as a paired client) this access.
fn set_device_access(root: &Path, sandbox: &Sandbox, access: &str) -> anyhow::Result<()> {
    let ot = verify_sandbox::binaries(root, false)?.ot;
    let run = |args: &[&str]| -> anyhow::Result<String> {
        let output = Command::new(&ot)
            .arg("devices")
            .args(args)
            .arg("--socket")
            .arg(&sandbox.socket)
            .output()
            .with_context(|| format!("running {}", ot.display()))?;
        if !output.status.success() {
            bail!(
                "ot devices {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let listed = run(&["list"])?;
    let ids: Vec<&str> = listed
        .split_whitespace()
        .filter(|word| word.len() == 36 && word.matches('-').count() == 4)
        .collect();
    if ids.is_empty() {
        bail!("no paired device in `ot devices list`: {listed}");
    }
    for id in ids {
        run(&["access", id, access])?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn drive(
    root: &Path,
    sandbox: &mut Sandbox,
    app: &Path,
    helper: &Path,
    scenario: &Scenario,
    options: &Options,
    pairing: Option<&str>,
    out: &Path,
) -> anyhow::Result<Vec<PathBuf>> {
    let mut second: Option<Child> = None;
    let markers = sandbox.dir.join("shots");
    let _ = fs::remove_dir_all(&markers);
    fs::create_dir_all(&markers)?;
    let log_path = sandbox.dir.join("app.log");
    let log = fs::File::create(&log_path).context("creating the app's log")?;
    // `{root}` is this worktree, for a fixture file a scenario hands to the app; `{page}` a page
    // served on this machine, for the Browser pane to open without the network.
    let mut script = options
        .script
        .as_deref()
        .unwrap_or(scenario.script)
        .replace("{root}", &root.to_string_lossy());
    if script.contains("{threads}") {
        more_threads(root, sandbox)?;
        script = script.replace("{threads}", "");
    }
    if script.contains("{accessrequest}") {
        // A device asking to be let in, as `ot pair --request` on a headless host does; it keeps
        // waiting in the background, so the app's Devices page has a card to show.
        let binaries = verify_sandbox::binaries(root, false)?;
        let host = pairing
            .and_then(|payload| payload.split("addr=").nth(1))
            .map(|rest| rest.split(['&', ' ']).next().unwrap_or_default().to_owned())
            .context("the scenario needs a paired client to know the daemon's address")?;
        Command::new(&binaries.ot)
            .args([
                "pair",
                "--request",
                "--name",
                "Kitchen iPad",
                "--save-as",
                "kitchen",
                "--host",
            ])
            .arg(&host)
            .env("OT_MACHINES_DIR", sandbox.dir.join("requested-machines"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .context("starting `ot pair --request`")?;
        script = script.replace("{accessrequest}", "");
    }
    if script.contains("{environment}") {
        second = Some(second_environment(root, sandbox)?);
        script = script.replace("{environment}", "");
    }
    if script.contains("{linkstudio}") {
        // The sandbox daemon is linked to the second one the way `ot pair --request` saved it
        // (the daemon imports the file when it lists its machines).
        let machines = sandbox.dir.join("machines");
        fs::create_dir_all(&machines)?;
        fs::copy(
            "/tmp/ot-verify-env/machines/studio.json",
            machines.join("studio.json"),
        )
        .context("linking the second environment")?;
        script = script.replace("{linkstudio}", "");
    }
    if script.contains("{continuechat}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-reply a thread to move")?;
        script = script.replace("{continuechat}", &chat);
    }
    if script.contains("{stopenvironment}") {
        // The app is told through its script when to take the second daemon away.
        script = script.replace("{stopenvironment}", "daemon:stop,");
    }
    if script.contains("{linkmachine}") {
        // A second pairing code from the same daemon: the app links the daemon to itself, which
        // is enough to show a linked machine without a second `otd`.
        let binaries = verify_sandbox::binaries(root, false)?;
        let output = Command::new(&binaries.ot)
            .args(["pair", "--payload-only", "--socket"])
            .arg(&sandbox.socket)
            .output()
            .context("minting a second pairing code")?;
        if !output.status.success() {
            bail!(
                "ot pair failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let code = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        script = script.replace("{linkmachine}", &format!("linkmachine:studio={code},"));
    }
    if script.contains("{mcpdupes}") {
        let id = mcp_duplicate_servers(root, sandbox)?;
        script = script.replace("{mcpdupes}", &format!("mcpdupes:{id}"));
    }
    if script.contains("{mcpskipchat}") {
        let chat = mcp_skipped_chat(root, sandbox)?;
        script = script.replace("{mcpskipchat}", &chat);
    }
    if script.contains("{lockedmcpchat}") {
        // Before any reference is saved: the daemon must never read one with a real `op`.
        fake_op(sandbox)?;
        let chat = locked_mcp_chat(root, sandbox)?;
        script = script.replace("{lockedmcpchat}", &chat);
    }
    if script.contains("{mcpimport}") {
        let id = mcp_import_repository(root, sandbox)?;
        script = script.replace("{mcpimport}", &format!("mcpimport:{id}"));
    }
    if script.contains("{askchat}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-ask")?;
        script = script.replace("{askchat}", &chat);
    }
    if script.contains("{secretaskchat}") {
        // The daemon must never read a reference with a real `op`. It restarts for the fake one, which
        // would end a paired client's address, so only a script that types a reference gets it.
        if script.contains("op://") {
            fake_op(sandbox)?;
        }
        let chat = scripted_chat(
            root,
            sandbox,
            false,
            "scripted-ask-secret STRIPE_KEY SENTRY_TOKEN MAIL_PASSWORD DEPLOY_KEY",
        )?;
        script = script.replace("{secretaskchat}", &chat);
    }
    if script.contains("{feedbackchat}") {
        let chat = scripted_chat(root, sandbox, false, "Check the run command")?;
        send_feedback(
            root,
            sandbox,
            Some(&chat),
            "ot run",
            "the run's id",
            "nothing was printed",
        )?;
        send_feedback(
            root,
            sandbox,
            Some(&chat),
            "get_plan",
            "the plan's tasks",
            "only their count",
        )?;
        send_feedback(root, sandbox, None, "ot plan", "a list", "an error")?;
        script = script.replace("{feedbackchat}", &chat);
    }
    if script.contains("{unansweredchat}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-ask")?;
        leave_unanswered(
            &sandbox.dir,
            &chat,
            r#"{"kind":"permissionResolved","decision":{"behavior":"deny"},"by":"unanswered"}"#,
        )?;
        script = script.replace("{unansweredchat}", &chat);
    }
    if script.contains("{unansweredquestion}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-question")?;
        leave_unanswered(
            &sandbox.dir,
            &chat,
            r#"{"kind":"questionAnswered","answers":null,"by":"unanswered"}"#,
        )?;
        script = script.replace("{unansweredquestion}", &chat);
    }
    if script.contains("{questionchat}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-question")?;
        script = script.replace("{questionchat}", &chat);
    }
    if script.contains("{pushchat}") {
        let chat = push_chat(root, sandbox)?;
        script = script.replace("{pushchat}", &chat);
    }
    // The real agent's thread starts only once the app is open (its `shot:start`), so its first
    // seconds are on screen; the script opens it by its title, the prompt's first words.
    sandbox.real_chat_from = None;
    if script.contains("{realtitle}") {
        script = script.replace("{realtitle}", &real_title()?);
        sandbox.real_chat_from = Some(root.to_owned());
    }
    if script.contains("{subagentchat}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-subagents")?;
        script = script.replace("{subagentchat}", &chat);
    }
    if script.contains("{agentautomation}") {
        agent_command_automation(root, sandbox, options.no_build)?;
        script = script.replace("{agentautomation}", "");
    }
    if script.contains("{pullautomation}") {
        pull_request_automation(root, sandbox)?;
        script = script.replace("{pullautomation}", "");
    }
    if script.contains("{itemruns}") {
        item_run_automations(root, sandbox)?;
        script = script.replace("{itemruns}", "");
    }
    if script.contains("{limitruns}") {
        limited_automations(root, sandbox)?;
        script = script.replace("{limitruns}", "");
    }
    if script.contains("{savedstate}") {
        saved_state_automation(root, sandbox)?;
        script = script.replace("{savedstate}", "");
    }
    if script.contains("{commandrun}") {
        command_run_automation(root, sandbox)?;
        script = script.replace("{commandrun}", "");
    }
    if script.contains("{refusedrun}") {
        refused_run_automation(root, sandbox)?;
        script = script.replace("{refusedrun}", "");
    }
    if script.contains("{stepschat}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-steps")?;
        script = script.replace("{stepschat}", &chat);
    }
    if script.contains("{slowchat}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-slow")?;
        script = script.replace("{slowchat}", &chat);
    }
    if script.contains("{tableschat}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-tables")?;
        script = script.replace("{tableschat}", &chat);
    }
    if script.contains("{mathchat}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-math")?;
        script = script.replace("{mathchat}", &chat);
    }
    if script.contains("{secretschat}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-secrets for ada@example.com")?;
        script = script.replace("{secretschat}", &chat);
    }
    if script.contains("{editschat}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-edits")?;
        script = script.replace("{editschat}", &chat);
    }
    if script.contains("{limitchat}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-limit 90")?;
        script = script.replace("{limitchat}", &chat);
    }
    if script.contains("{unknownlimitchat}") {
        let chat = scripted_chat(root, sandbox, false, "scripted-limit unknown")?;
        script = script.replace("{unknownlimitchat}", &chat);
    }
    if script.contains("{archivedchat}") {
        // Its reply says "buffering the whole input", which its title does not.
        scripted_chat(root, sandbox, false, "scripted-reply lexer")?;
        script = script.replace("{archivedchat}", "");
    }
    if script.contains("{recordingchat}") {
        let chat = recording_chat(root, sandbox)?;
        script = script.replace("{recordingchat}", &chat);
    }
    if script.contains("{prchat}") {
        // Its reply names pull request 15 of the fake forge, which otd records as its pull request.
        let chat = scripted_chat(
            root,
            sandbox,
            false,
            "scripted-reply https://github.com/acme/fixture/pull/15",
        )?;
        script = script.replace("{prchat}", &chat);
    }
    if script.contains("{findchat}") {
        find_chat(root, sandbox)?;
        script = script.replace("{findchat}", "");
    }
    if script.contains("{branchchat}") {
        branch_chat(root, sandbox, "scripted-edits", true)?;
        script = script.replace("{branchchat}", "");
    }
    if script.contains("{linkchat}") {
        let chat = scripted_chat(
            root,
            sandbox,
            false,
            "scripted-links https://example.com/docs/setup",
        )?;
        script = script.replace("{linkchat}", &chat);
    }
    if script.contains("secretsheet:") && script.contains("op://") {
        // Before any reference is typed: the daemon must never read one with a real `op`.
        fake_op(sandbox)?;
    }
    if script.contains("{quota}") {
        // The page lists the agents with their logins: a stub, never the user's own.
        stub_agent(&sandbox.dir.join("agent-bin"))?;
        sandbox.stub_agents_on_restart = true;
        // Its token is a reference: never the user's own Keychain, nor a real `op`.
        fake_op(sandbox)?;
        script = script.replace("{quota}", &serve_quota()?);
    }
    if script.contains("{visualchat}") {
        let chat = visual_chat(root, sandbox)?;
        script = script.replace("{visualchat}", &chat);
    }
    if script.contains("{devicechat}") {
        let chat = device_chat(root, sandbox)?;
        script = script.replace("{devicechat}", &chat);
    }
    if script.contains("{page}") || script.contains("{agentchat}") {
        let page = serve_page()?;
        if script.contains("{agentchat}") {
            let chat = agent_chat(root, sandbox, &page)?;
            script = script.replace("{agentchat}", &chat);
        }
        script = script.replace("{page}", &page);
    }
    if scenario.name == "composer-fork-skills" {
        let folder = sandbox
            .dir
            .join("fixture/repo/.agents/skills/verify-review");
        fs::create_dir_all(&folder)?;
        fs::write(
            folder.join("SKILL.md"),
            "---\nname: verify-review\ndescription: Review a change before it is sent\n---\n\n\
             Review the change in three passes:\n\n1. Correctness\n2. Tests\n3. Naming\n",
        )?;
    }
    if matches!(
        scenario.name,
        "branch-naming" | "composer-suggest" | "pull-request-guide" | "pull-request-offline"
    ) {
        // Background text from the scripted driver: the sandbox starts with it off.
        fs::write(
            sandbox.dir.join("data/textgen.json"),
            r#"{"mode":"agent","driver":"scripted"}"#,
        )?;
        sandbox.stop_daemon();
        sandbox.start_daemon()?;
    }
    if matches!(scenario.name, "storage-measuring" | "storage-errors") {
        // macOS's own folder stands in for a huge cache: it is on every Mac and nothing can write
        // to it.
        std::os::unix::fs::symlink("/System", sandbox.dir.join("data/worktree-cache"))?;
        sandbox.storage_errors = scenario.name == "storage-errors";
    }
    if scenario.name == "slim-worktree" {
        sandbox.fill_worktree_after = Some("thread-before");
    }
    if scenario.name == "auto-pull" {
        put_fixture_behind(&sandbox.dir)?;
        sandbox.untracked_file_after = Some("updated");
    }
    if scenario.name.starts_with("folder-picker") {
        put_many_folders(&sandbox.dir, &sandbox.seeded.repository)?;
    }
    if scenario.name == "sparse-checkout" {
        let repo = sandbox.dir.join("fixture/repo");
        fs::write(repo.join(".sparse-checkout"), "# the sources only\n/src/\n")?;
        for args in [
            &["add", ".sparse-checkout"][..],
            &["commit", "--quiet", "-m", "chore: sparse patterns"],
        ] {
            workspace::run(Command::new("git").current_dir(&repo).args(args))?;
        }
    }
    if matches!(scenario.name, "devices-settings" | "devices-pane") {
        sandbox.no_android_on_restart = true;
    }
    if scenario.name == "context-overflow" {
        // The local models driver at a second Ollama whose window is 2048 tokens.
        fs::write(
            sandbox.dir.join("data/local-models.json"),
            r#"{"kind":"custom","baseUrl":"http://127.0.0.1:11500/v1"}"#,
        )?;
        sandbox.stop_daemon();
        sandbox.start_daemon()?;
    }
    if scenario.name == "shared-actions" {
        sandbox.write_project_config(SHARED_ACTIONS)?;
        sandbox.project_config_after = vec![("ask", SHARED_ACTIONS_CHANGED)];
    }
    if scenario.name == "project-icon" {
        sandbox.write_project_config(ICON_FILE)?;
        sandbox.write_icon(ICON)?;
        sandbox.icon_after = vec![
            ("editor-from-file", ICON_CHANGED),
            ("upload-removed", ICON_SVG),
        ];
    }
    if scenario.name == "action-preview" {
        sandbox.write_project_config(PREVIEW_ACTIONS)?;
    }
    if scenario.name == "settle-script" {
        sandbox.write_project_config(SETTLE_SCRIPT_FILE)?;
    }
    if scenario.name == "default-thread-mode" {
        sandbox.write_project_config(THREAD_MODE_FILE)?;
    }
    if scenario.name == "remote-terminal" {
        sandbox.access_after = vec![("action-run", "standard")];
    }
    if scenario.name.starts_with("run-status") {
        sandbox_sql(&sandbox.dir, RUN_STATUS_START)?;
        sandbox.sql_after = RUN_STATUS;
    }
    if scenario.name == "theme-publish-light" {
        sandbox.themes_after = PUBLISHED_THEMES;
    }
    if scenario.name == "themes-phone" {
        // Published once the cards were looked at, and never made the default.
        sandbox.themes_after = &PUBLISHED_THEMES_ONCE;
    }
    if scenario.name == "pull-requests" {
        failing_repositories(root, sandbox)?;
    }
    if scenario.name == "pull-request-filters" {
        add_repositories(root, sandbox, &["a-repository-with-quite-a-long-name"])?;
        sandbox.script_pull_requests(
            r#"{"extra": 5, "extraAuthor": "a-contributor-with-quite-a-long-login"}"#,
        )?;
    }
    if scenario.name == "issue-people" {
        const DOWN: &str = r#"{"peopleOutage": "Linear: Query too complex"}"#;
        sandbox.script_pull_requests(DOWN)?;
        sandbox.forge_after = vec![
            (
                "failed",
                r#"{"peopleDelayMs": 3000, "people": ["dora", "erin"]}"#,
            ),
            ("people", DOWN),
        ];
    }
    if scenario.name == "pull-request-loading" {
        sandbox.forge_after = vec![
            ("list", r#"{"delayMs": 24000}"#),
            ("loading-phone", r#"{"delayMs": 4000}"#),
            (
                "list-again",
                r#"{"outage": "HTTP 502: 502 Bad Gateway (https://api.github.com/graphql)"}"#,
            ),
            ("failed", r#"{"bare": true}"#),
        ];
    }
    if scenario.name == "pull-request-missing" {
        sandbox.script_pull_requests(&format!(r#"{{"missing": {{"diff": "{TOO_LARGE}"}}}}"#))?;
        sandbox.forge_after = vec![
            (
                "before-retry",
                r#"{"delayMs": 4000, "missing": {"diff": "HTTP 406: too_large"}}"#,
            ),
            (
                "refused-again",
                r#"{"missing": {"checks": "HTTP 502: Bad Gateway", "approvals": "HTTP 403: Forbidden", "reviewThreads": "HTTP 502: Bad Gateway", "comments": "HTTP 502: Bad Gateway", "commits": "unexpected EOF"}}"#,
            ),
        ];
    }
    if scenario.name == "pull-request-large" {
        sandbox.script_pull_requests(r#"{"files": 485, "filesDelayMs": 7000}"#)?;
        sandbox.forge_after = vec![
            ("first-page", r#"{"files": 485, "filesFailPage": 2}"#),
            ("page-failed", r#"{"files": 485, "filesDelayMs": 3000}"#),
            ("second-page", r#"{"files": 485}"#),
        ];
    }
    if scenario.name == "pull-request-wide" {
        sandbox.script_pull_requests(r#"{"wide": true}"#)?;
    }
    if scenario.name == "pull-request-shared" {
        // This Mac loses its forge sign-in on the daemon's restart; `studio` keeps its own.
        sandbox.link_studio(&verify_sandbox::binaries(root, false)?, &[])?;
        sandbox.signed_out_on_restart = true;
    }
    if matches!(
        scenario.name,
        "agent-feedback" | "automation-items-signed-out" | "automation-item-runs"
    ) {
        sandbox.signed_out_on_restart = true;
    }
    if scenario.name == "settings-environments" {
        sandbox.link_studio(&verify_sandbox::binaries(root, false)?, &[])?;
        let studio = Path::new(verify_sandbox::STUDIO);
        // One the app's own daemon does not have.
        add_repository_at(root, studio, &studio.join("data/otd.sock"), "studio-notes")?;
        unreachable_machine(&sandbox.dir.join("machines"))?;
    }
    if scenario.name == "update-everything" {
        // Stub agents only, on both daemons: the button must never update the user's own CLIs.
        stub_agent(&sandbox.dir.join("agent-bin"))?;
        sandbox.stub_agents_on_restart = true;
        sandbox.stop_daemon();
        sandbox.start_daemon()?;
        sandbox.link_studio(&verify_sandbox::binaries(root, false)?, &[])?;
        unreachable_machine(&sandbox.dir.join("machines"))?;
    }
    if scenario.name == "composer-mentions" {
        unreachable_machine(&sandbox.dir.join("machines"))?;
    }
    if scenario.name == "welcome" {
        // Undo the seed: this scenario starts as a new data folder does.
        workspace::run(
            Command::new(&verify_sandbox::binaries(root, false)?.ot)
                .args(["settings", "clear", "app.welcomeDone", "--socket"])
                .arg(&sandbox.socket),
        )?;
        stub_agent(&sandbox.dir.join("agent-bin"))?;
        sandbox.stub_agents_on_restart = true;
        sandbox.stop_daemon();
        sandbox.start_daemon()?;
    }
    if scenario.name == "usage-consent" {
        let bin = sandbox.dir.join("agent-bin");
        for agent in ["claude", "codex"] {
            stub_cli(&bin, agent)?;
        }
        sandbox.restart_on_made_up_usage(0, false)?;
    }
    if matches!(
        scenario.name,
        "usage-unpriced" | "usage-prices" | "usage-hover-dark"
    ) {
        stub_agent(&sandbox.dir.join("agent-bin"))?;
        sandbox.restart_on_made_up_usage(0, true)?;
    }
    if scenario.name == "usage-limits" {
        usage_limits_sandbox(root, sandbox)?;
    }
    if scenario.name == "usage-machines" {
        usage_machines_sandbox(root, sandbox)?;
    }
    if scenario.name == "usage-approximate" {
        stub_agent(&sandbox.dir.join("agent-bin"))?;
        sandbox.restart_on_made_up_usage(48, true)?;
    }
    if scenario.name == "host-notice" {
        // No disk has this share free, so the notice is up as soon as the app asks.
        workspace::run(
            Command::new(&verify_sandbox::binaries(root, false)?.ot)
                .args([
                    "settings",
                    "set",
                    "host.noticeThresholds",
                    r#"{"diskFreePercent":100}"#,
                    "--socket",
                ])
                .arg(&sandbox.socket),
        )?;
    }
    let Seeded { plan, task, .. } = &sandbox.seeded;

    let mut launch = Command::new(app);
    launch
        .env("OT_SOURCE", "daemon")
        .env("OTD_SOCKET", &sandbox.socket)
        .env("OT_APP_CACHE_DIR", sandbox.dir.join("app-cache"))
        .env("OT_APP_SHOT_DIR", &markers)
        // Never the user's own linked machines: the sandbox's, empty unless a scenario adds one.
        .env("OT_MACHINES_DIR", sandbox.dir.join("machines"))
        .env("OT_APP_SCRIPT", &script)
        .env_remove("OT_APP_WINDOW_SIZE")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    if matches!(scenario.name, "theme-editor-light" | "themes-phone") {
        // As a launch after a theme was saved: its file, the choice of it, and a file that broke.
        let themes = sandbox.dir.join("app-themes");
        fs::create_dir_all(&themes)?;
        fs::write(
            themes.join("paper.json"),
            r##"{"name":"Paper","appearance":"light","canvas":"#F4F1EA","accent":"#8A3B12"}"##,
        )?;
        fs::write(themes.join("half-written.json"), r#"{"name": "Half wr"#)?;
        fs::write(
            sandbox.dir.join("app-prefs.json"),
            r#"{"appearance": {"lightTheme": "paper"}}"#,
        )?;
    }
    if scenario.name.starts_with("backdrops-") {
        let themes = sandbox.dir.join("app-themes");
        fs::create_dir_all(&themes)?;
        fs::write(
            themes.join("dusk.json"),
            r##"{"name":"Dusk","light":{"colors":{"surface":"#FDE9C8","tone-active":"#8A3B12"}},
                "dark":{"colors":{"surface":"#241038","tone-active":"#F0A070"}}}"##,
        )?;
    }
    if scenario.name == "theme-image-light" {
        let themes = sandbox.dir.join("app-themes");
        fs::create_dir_all(&themes)?;
        fs::write(
            themes.join("paper.json"),
            r##"{"name":"Paper","light":{"colors":{"surface":"#F4F1EA","tone-active":"#8A3B12"}},
                "dark":{"colors":{"surface":"#1B1714","tone-active":"#F0A070"}}}"##,
        )?;
        fs::write(
            sandbox.dir.join("app-prefs.json"),
            r#"{"appearance": {"lightTheme": "paper", "darkTheme": "paper"}}"#,
        )?;
    }
    if scenario.name == "theme-css-light" {
        let themes = sandbox.dir.join("app-themes");
        fs::create_dir_all(&themes)?;
        fs::write(
            themes.join("ruled.json"),
            r##"{"name":"Ruled","light":{"colors":{"surface":"#F4F1EA","tone-active":"#8A3B12"}},
                "dark":{"colors":{"surface":"#1B1714","tone-active":"#F0A070"}},
                "css":"[data-slot=\"header\"] { border-bottom: 4px double var(--ot-color-tone-active); }\n[data-slot=\"button\"] { border-radius: 0; }\n[data-slot=\"composer\"] { outline: 2px dashed var(--ot-color-tone-active); }\n[data-appearance=\"dark\"] [data-slot=\"message\"][data-from=\"user\"] { font-style: italic; text-decoration: underline; }"}"##,
        )?;
        fs::write(
            themes.join("blackout.json"),
            r##"{"name":"Blackout","appearance":"light","canvas":"#FFFFFF","accent":"#0000FF",
                "css":"html { display: none !important }"}"##,
        )?;
        fs::write(
            sandbox.dir.join("app-prefs.json"),
            r#"{"appearance": {"lightTheme": "ruled", "darkTheme": "ruled"}}"#,
        )?;
    }
    if matches!(
        scenario.name,
        "file-download" | "theme-editor-light" | "themes-phone"
    ) {
        launch.env("OT_APP_SAVE_DIR", sandbox.dir.join("saved"));
    }
    if scenario.name == "welcome" {
        // Never the user's own PATH folders or agent configuration.
        launch.env("OT_APP_CLI_DIR", sandbox.dir.join("cli-bin"));
    }
    if scenario.name == "snap-shot" {
        // Made-up windows: a real capture would hold whatever is on this Mac's screen.
        launch.env("OT_APP_SNAP_SHOTS", "sample");
    }
    if scenario.name == "snap-shot-settings" {
        // The same, with permissions still to be given: this Mac's own are never asked for.
        launch.env("OT_APP_SNAP_SHOTS", "asking");
    }
    if scenario.name == "updates-waiting" {
        // The app's demo: the sandbox's otd has no release to install.
        launch
            .env("OT_SOURCE", "demo")
            .env("OT_DEMO_UPDATE", "waiting");
    }
    if let Some(size) = scenario.window {
        launch.env("OT_APP_WINDOW_SIZE", size);
    }
    // A scenario named `…-dark` runs with the dark scheme, `…-light` with the light one.
    launch.env_remove("OT_APP_SCHEME");
    for scheme in ["dark", "light"] {
        if scenario.name.ends_with(&format!("-{scheme}")) {
            launch.env("OT_APP_SCHEME", scheme);
        }
    }
    // A paired client: it pairs with the code, saves its credentials in the sandbox, and reaches
    // the daemon over TCP+TLS only.
    if let Some(payload) = pairing {
        let credentials = sandbox.dir.join("remote.json");
        let _ = fs::remove_file(&credentials);
        launch
            .env("OT_SOURCE", "remote")
            .env("OT_PAIRING_PAYLOAD", payload)
            .env("OT_REMOTE_CREDENTIALS", &credentials)
            .env("OT_DEVICE_NAME", "Verify client")
            .env_remove("OTD_SOCKET");
    }
    if scenario.open_plan {
        launch.env("OT_APP_OPEN_PLAN", plan);
    }
    if scenario.open_task {
        launch
            .env("OT_APP_OPEN_PLAN", plan)
            .env("OT_APP_OPEN_TASK", task)
            .env("OT_APP_TASK_TAB", "changes");
    }
    crate::process_group::own_group(&mut launch);
    let mut child = launch.spawn().context("launching the app")?;
    crate::process_group::register(&child);
    let result = watch(
        root,
        &mut child,
        sandbox,
        &mut second,
        &log_path,
        helper,
        &markers,
        out,
    );
    crate::process_group::kill_group(&mut child);
    if let Some(mut other) = second {
        crate::process_group::kill_group(&mut other);
    }
    result
}

/// Capture each shot the app asks for until the script is done; fail with the step that failed.
#[allow(clippy::too_many_arguments)]
fn watch(
    root: &Path,
    child: &mut Child,
    sandbox: &mut Sandbox,
    second: &mut Option<Child>,
    log: &Path,
    helper: &Path,
    markers: &Path,
    out: &Path,
) -> anyhow::Result<Vec<PathBuf>> {
    let started = Instant::now();
    let mut shots: Vec<PathBuf> = Vec::new();
    let mut daemon_steps = 0;
    loop {
        let text = fs::read_to_string(log).unwrap_or_default();
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| line.starts_with("ot-app"))
            .collect();
        // `daemon:stop` and `daemon:start`, in order.
        let asked = lines
            .iter()
            .filter_map(|line| line.strip_prefix("ot-app script: daemon "))
            .map(str::trim);
        for what in asked.skip(daemon_steps) {
            if what == "stop" && second.is_some() {
                // The `environments` scenario takes its second daemon away, not the app's own.
                if let Some(mut other) = second.take() {
                    crate::process_group::kill_group(&mut other);
                }
            } else if what == "stop" {
                sandbox.stop_daemon();
            } else {
                sandbox.start_daemon().context("step `daemon:start`")?;
            }
            fs::write(markers.join(format!("daemon-{what}.done")), "")?;
            daemon_steps += 1;
        }
        let names = shot_names(&lines);
        for name in &names[shots.len()..] {
            let file = out.join(format!("{}-{name}.png", shots.len() + 1));
            capture(child.id(), helper, &file).with_context(|| format!("step `shot:{name}`"))?;
            if *name == "start"
                && let Some(root) = sandbox.real_chat_from.clone()
            {
                real_chat(&root, sandbox).context("starting the real agent's thread")?;
            }
            if sandbox.fill_worktree_after == Some(*name) {
                fill_and_age_worktree(&sandbox.dir).context("filling the thread's worktree")?;
            }
            if sandbox.storage_errors {
                // The sizes are read from this table, so without it they cannot be.
                let renamed = match *name {
                    "before" | "measured" => Some(("chat_turn_snapshots", "snapshots_away")),
                    "failed" | "both-errors" => Some(("snapshots_away", "chat_turn_snapshots")),
                    _ => None,
                };
                if let Some((from, to)) = renamed {
                    sandbox_sql(
                        &sandbox.dir,
                        &format!(
                            "PRAGMA legacy_alter_table=ON; ALTER TABLE {from} RENAME TO {to};"
                        ),
                    )?;
                }
            }
            if let Some((_, sql)) = sandbox.sql_after.iter().find(|(shot, _)| shot == name) {
                sandbox_sql(&sandbox.dir, sql)?;
            }
            if sandbox.untracked_file_after == Some(*name) {
                fs::write(
                    sandbox.dir.join("fixture/repo/notes.txt"),
                    "not committed\n",
                )?;
            }
            if let Some((_, script)) = sandbox.forge_after.iter().find(|(shot, _)| shot == name) {
                sandbox.script_pull_requests(script)?;
            }
            if let Some((_, text)) = sandbox
                .project_config_after
                .iter()
                .find(|(shot, _)| shot == name)
            {
                sandbox.write_project_config(text)?;
            }
            if let Some((_, icon)) = sandbox.icon_after.iter().find(|(shot, _)| shot == name) {
                sandbox.write_icon(icon)?;
            }
            if let Some((_, change)) = sandbox.themes_after.iter().find(|(shot, _)| shot == name) {
                sandbox.change_themes(*change)?;
            }
            if let Some((_, access)) = sandbox.access_after.iter().find(|(shot, _)| shot == name) {
                set_device_access(root, sandbox, access)?;
            }
            fs::write(markers.join(format!("{name}.done")), "")?;
            shots.push(file);
        }
        if let Some(failed) = lines
            .iter()
            .find_map(|line| line.strip_prefix("ot-app script: FAILED "))
        {
            bail!("step failed: {failed}\n{}", tail(&lines));
        }
        if lines.iter().any(|line| line.contains("script: done at"))
            && shots.len() >= shot_names(&lines).len()
        {
            return Ok(shots);
        }
        if let Some(status) = child.try_wait()? {
            bail!(
                "the app exited ({status}) before its script was done:\n{}",
                tail(&lines)
            );
        }
        if started.elapsed() > Duration::from_secs(2400) {
            bail!("the script took over 2400 s:\n{}", tail(&lines));
        }
        sleep(Duration::from_millis(100));
    }
}

/// The names of the shots the app has asked for, in order.
fn shot_names<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    lines
        .iter()
        .filter_map(|line| line.strip_prefix("ot-app script: shot "))
        .map(str::trim)
        .collect()
}

fn tail(lines: &[&str]) -> String {
    lines[lines.len().saturating_sub(10)..].join("\n")
}

/// Capture the app's front window (not the screen) to `file`.
fn capture(pid: u32, helper: &Path, file: &Path) -> anyhow::Result<()> {
    let started = Instant::now();
    let id = loop {
        let output = Command::new(helper)
            .args(["window", &pid.to_string()])
            .output()
            .context("running the window helper")?;
        if output.status.success() {
            break String::from_utf8_lossy(&output.stdout).trim().to_owned();
        }
        if started.elapsed() > Duration::from_secs(15) {
            bail!("the app has no window on screen");
        }
        sleep(Duration::from_millis(200));
    };
    // A beat for the frame the step waited for to be on screen.
    sleep(Duration::from_millis(300));
    workspace::run(
        Command::new("screencapture")
            .args(["-x", "-o", "-l"])
            .arg(&id)
            .arg(file),
    )?;
    if fs::metadata(file).map_or(true, |meta| meta.len() == 0) {
        bail!("screencapture wrote no image to {}", file.display());
    }
    Ok(())
}

/// A `cline` that only says its version, for the `welcome` scenario's one installed agent.
fn stub_agent(bin: &Path) -> anyhow::Result<()> {
    stub_cli(bin, "cline")
}

/// A CLI that only answers with a version.
const VERSION_ONLY: &str = "#!/bin/sh\necho 3.0.0\n";

/// A CLI called `name` that only answers with a version.
fn stub_cli(bin: &Path, name: &str) -> anyhow::Result<()> {
    verify_sandbox::stub_script(bin, name, VERSION_ONLY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shots_are_read_in_order_from_the_app_log() {
        let lines = [
            "ot-app script: first view at 0 ms",
            "ot-app script: shot diff",
            "ot-app: something else",
            "ot-app script: shot fixed ",
        ];
        assert_eq!(shot_names(&lines), ["diff", "fixed"]);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn check_access_passes_off_macos() {
        // Off macOS it returns before touching the root.
        assert!(check_access(Path::new("/nonexistent")).is_ok());
    }

    #[test]
    fn out_wins_over_the_loop_screenshot_dir() {
        let env = || Some(std::ffi::OsString::from("/wt/.openthrottle/screenshots/t"));
        assert_eq!(
            out_dir(Some(Path::new("/tmp/shots")), env()),
            Some(PathBuf::from("/tmp/shots"))
        );
        assert_eq!(
            out_dir(None, env()),
            Some(PathBuf::from("/wt/.openthrottle/screenshots/t"))
        );
        assert_eq!(out_dir(None, Some(std::ffi::OsString::new())), None);
        assert_eq!(out_dir(None, None), None);
    }

    #[test]
    fn every_scenario_name_is_unique() {
        let mut names: Vec<_> = SCENARIOS.iter().map(|s| s.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), SCENARIOS.len());
    }
}
