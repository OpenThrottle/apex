//! The desktop and mobile app shell: launches the Dioxus UI.
//!
//! Environment (desktop):
//! - `OT_SOURCE=daemon` (with `OTD_SOCKET`, default `~/.openthrottle/apex/otd.sock`) shows a real
//!   daemon on this machine; `OT_SOURCE=remote` connects to a paired daemon over TCP+TLS (a
//!   Linux or Windows desktop reaching a Mac, say) with the credentials in
//!   `OT_REMOTE_CREDENTIALS` (default `~/.openthrottle/apex/remote.json`, mode 0600). Pair the
//!   first time by also setting `OT_PAIRING_PAYLOAD` to the code `ot pair --payload-only` prints
//!   on the daemon's machine (phone access must be on there): the credentials are saved and the
//!   code is not needed again. `OT_DEVICE_NAME` names this machine. Anything else shows demo
//!   data, and always does on iOS for now. See `docs/remote-access.md`.
//! - `OT_APP_START_TAB=plans|chats|automations|projects|repositories|skills|search|usage|settings`, `OT_APP_OPEN_PLAN=<id>` (plus `OT_APP_OPEN_RUN=1`
//!   for its live run) and `OT_APP_QUERY=<text>` open that first (screenshots, demos).
//! - `OT_APP_OPEN_TASK=<task id>` (with `OT_APP_OPEN_PLAN`) opens one of the plan's tasks, and
//!   `OT_APP_TASK_TAB=changes` shows its commits' diff (`…006c` has a draft comment) and
//!   `OT_APP_TASK_TAB=summary` its summary and screenshots (`…006c` has one), and
//!   `OT_APP_DOCK=expanded` expands the plan chat dock (screenshots; the demo's first plan,
//!   `…0002`, has tasks `00000000-0000-7000-8000-00000000006c` to `…006f`).
//! - `OT_APP_START_TAB=issues` opens the Issues tab and `OT_APP_OPEN_ISSUE=<key>` also opens that issue
//!   (screenshots; the demo's are `101` to `106`); `OT_APP_ISSUES_STAGE=edit|delete|assignees|labels|type|
//!   milestone|new-issue|new-issue-labels|duplicate` then stages that state (with `OT_APP_STEP_DELAY_MS`).
//! - `OT_APP_ISSUES_TRACKER=linear|jira` binds the demo's apex repository to a demo Linear team (`ENG`) or Jira
//!   project (`OPS`) with a made-up login before the Issues tab opens (screenshots; use with
//!   `OT_APP_OPEN_ISSUE=<key>` as `ENG-1` or `OPS-1`, and `OT_APP_STEP_DELAY_MS`).
//! - `OT_APP_USAGE_PROVIDER=<provider>` filters the Usage tab to one provider, such as `codex`
//!   (screenshots, demos).
//! - `OT_APP_OPEN_CHAT=<chat id>` (or `new`) opens a chat as its own screen (screenshots,
//!   demos; the demo's seeded ids run `00000000-0000-7000-8000-0000000103e9` upward).
//! - `OT_APP_OPEN_AUTOMATION=<id>` opens an automation and `OT_APP_OPEN_AUTOMATION_EDITOR=<id>|new` its editor
//!   (screenshots; the demo's automations are `00000000-0000-7000-8000-000000001770` upward).
//! - `OT_APP_WINDOW_SIZE=980x700` sets the window's size in points (screenshots); without it the
//!   windows of the last launch come back, with their tabs, places and sizes
//!   (`app-cache/window-tabs.json`), or one window opens maximized. With it, or with
//!   `OT_APP_SCRIPT`, one window opens and nothing is restored or saved.
//! - `OT_APP_LOOK=windows|linux` makes a debug build offer and say what it does there, to look at from a
//!   Mac (`ot_app_core::host_os`).
//! - The text size (View menu, Cmd/Ctrl +, −, 0) is kept in `~/.openthrottle/apex/app-prefs.json`.
//! - On macOS 26 the chat composer dictates on device (Cmd+Shift+M), through the SwiftUI app's
//!   SpeechAnalyzer engine linked in as a static library (`build.rs`, `src/dictation.rs`).
//! - `OT_APP_DICTATION=settings|install` opens Settings at Dictation, as the composer's mic does
//!   while the speech model is missing; `install` also presses Download (screenshots).
//! - `OT_DICTATION_FAKE_MODEL=missing|fail|stuck` pretends the speech model is missing, to show its
//!   download in Settings › Dictation (screenshots; see `SpeechDictationEngine.swift`).
//! - On an iPhone with a camera the pairing screen scans the QR code `ot pair` shows, through the
//!   SwiftUI app's scanner linked in as a static library (`build.rs`, `src/qr_scan.rs`).
//! - `OT_APP_TERMINAL=new` opens a shell terminal in the terminal panel (screenshots);
//!   `OT_APP_TERMINAL=close` opens the panel and closes the newest terminal's tab as Cmd+W does,
//!   which asks first while its shell runs a job (screenshots of the close confirm; use with
//!   `OT_APP_STEP_DELAY_MS`).
//! - `OT_APP_SETTINGS_SECTION=mcp` opens Settings on its MCP Servers page (screenshots;
//!   the demo has the built-in server, GitHub, Postgres and Linear); `general`, `appearance`,
//!   `agents`, `worktrees`, `source-control`, `connected-agents` and `devices` open the other pages, and
//!   `local-models` the Agents page scrolled to Local models.
//! - `OT_APP_OPEN_REPOSITORY=<id>` opens a repository's screen, and `OT_APP_MCP_IMPORT=1` also
//!   opens its "Import from .mcp.json" list (screenshots; the demo's apex repository is
//!   `00000000-0000-7000-8000-000000001389`), and `OT_APP_START_THREAD=1` then presses its "Start a
//!   thread", opening a new thread with that repository preselected (screenshots).
//! - `OT_APP_BROWSER_SITES=<repository id>` opens that repository's page at its Browser sites
//!   block (screenshots; the demo's apex repository has an unapproved list).
//! - `OT_APP_REPOSITORY_TAB=skills|plans|threads|checkouts` opens that tab of the repository `OT_APP_OPEN_REPOSITORY` opened,
//!   `OT_APP_OPEN_SKILL=<skill folder>` opens a skill's screen (the demo's first is
//!   `/Users/demo/code/apex/.claude/skills/github-pull-request`) and `OT_APP_SKILL_FILE=<path>` shows one of its
//!   files, such as `scripts/check.sh` (screenshots; use with `OT_APP_STEP_DELAY_MS`).
//! - `OT_APP_OPEN_SKILL_PAGE=<skill name>` opens that skill's page from the Skills tab, such as `ot-plans`
//!   (screenshots; use with `OT_APP_START_TAB=skills` and `OT_APP_STEP_DELAY_MS`).
//! - `OT_APP_ACTIONS_FORM=new` opens the actions editor's form on that repository, `OT_APP_RUN_ACTION=<id>`
//!   runs an action (a terminal opens), and `OT_APP_PALETTE=<query>` opens the palette on it (screenshots).
//! - `OT_APP_CHAT_DRIVER=<driver id>` picks the agent in that chat's composer, such as `local`
//!   (screenshots).
//! - `OT_APP_CHAT_IMAGE=<path>` attaches that image to the chat's composer, and
//!   `OT_APP_CHAT_DRAFT=<text>` types a draft with the caret at its end, such as `@src` or `/` to
//!   open the composer's `@` or `/` menu (screenshots).
//! - `OT_APP_DRAWER=1` also opens the session details beside the chat `OT_APP_OPEN_CHAT` opened.
//! - `OT_APP_REPOSITORY_FLOW`, `OT_APP_STEP_DELAY_MS` and `OT_DEMO_ONBOARDING` stage the Repositories
//!   screen's Add and Publish sheets (screenshots; see `repository_flow`).
//! - `OT_APP_OPEN_PROJECT=<id>` opens a project's screen (the demo's first is
//!   `00000000-0000-7000-8000-000000001451`, with a root and an external folder and plans in every
//!   state; `…001457` has no repository and a folder gone from disk: the needs-setup state);
//!   `OT_APP_PROJECT_TAB=threads|context` opens that project's Threads or Context tab (screenshots);
//!   `OT_APP_WORKTREE_APPROVAL=<repository id>` opens Settings on that repository's worktree commands;
//!   `OT_APP_NEW_CHAT_WORKTREE=<id>,<id>` ticks repositories in a new chat's worktree picker (with
//!   `OT_APP_OPEN_CHAT=new`); `OT_APP_ADD_REPOSITORIES=1` opens a running thread's add-repositories
//!   dialog; `OT_APP_REWIND_TURN=<turn id>` opens the rewind confirmation; `OT_APP_CHANGES=open` opens
//!   the changes panel and a new chat's worktree popover (screenshots; the demo's multi-repository thread is `…0107d0`, its turns `…010834`
//!   and `…010835`).
//! - `OT_APP_TOASTS=sample` raises one toast of each kind, two of them waiting behind the rest
//!   (screenshots).
//! - `OT_DEMO_MODEL=missing|downloading|failed` stages the embedding model's download in the demo: search
//!   answers keyword-only, and the palette notice and Settings › General › Search offer the download
//!   (screenshots).
//! - `OT_APP_SNAP_SHOTS=sample` answers each SnapShot with a made-up window, in a debug build only
//!   (`verify-app`). `asking` does so on a Mac that allows nothing yet: Screen Recording comes only
//!   with Reset and ask, and ⌃⌘U is another app's.
//! - `OT_DEMO_UPDATE=waiting` shows an update that waits for running commands in Settings › Updates.
//! - `OT_DEMO_AUTOSTART`, `OT_DEMO_LINES_PER_SECOND`, `OT_DEMO_START_ON_RUN` shape the demo.
//! - `OT_APP_SCRIPT=<step>,<step>…` drives the app step by step once it starts (profiling:
//!   `cargo xtask profile-app`; the steps are in `ot_app_core::script`). Each finished step is
//!   logged to stderr; a step that cannot find its target ends the app with exit status 3, and a
//!   step that does not parse stops it from starting (status 2).

// An app, not a console program: no console window opens beside it. A debug build keeps one, for
// what it prints.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(all(
    feature = "desktop",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
mod menu;

#[cfg(all(
    feature = "desktop",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
mod tray;

#[cfg(all(
    feature = "desktop",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
mod daemon_health;

mod dictation;

mod qr_scan;

#[cfg(all(
    feature = "desktop",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
mod windows;

#[cfg(all(
    feature = "desktop",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
mod notifier;

#[cfg(any(
    all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ),
    all(feature = "mobile", target_os = "ios")
))]
mod native_browser;

#[cfg(all(feature = "desktop", target_os = "macos"))]
mod chords;
#[cfg(all(feature = "desktop", any(target_os = "macos", windows)))]
mod daemon_agent;
#[cfg(all(feature = "desktop", target_os = "macos"))]
mod landing;
#[cfg(feature = "desktop")]
mod source_switch;

#[cfg(all(feature = "desktop", target_os = "macos"))]
mod image_clipboard;

#[cfg(all(feature = "desktop", target_os = "macos"))]
mod default_browser;

#[cfg(all(feature = "desktop", any(target_os = "macos", windows)))]
mod claude_code;
#[cfg(any(unix, windows))]
mod cli_tools;

#[cfg(all(feature = "desktop", windows))]
mod links;

#[cfg(target_os = "ios")]
mod keychain;

use std::path::PathBuf;

use dioxus::prelude::*;
use ot_ui::driver::Source;
use ot_ui::{
    App, Credentials, Dictation, FolderPanel, ImageClipboard, Intent, Launch, NARROW_MAX_WIDTH,
    OptionsSpec, PairingScreen, SavePanel, Tab, WidthClass, WorkspacePanel,
};

/// Whether a desktop portal can be reached: Linux panels need the session bus. Without one the
/// panels are absent, so Save a copy falls back to the downloads folder and says where.
#[cfg(target_os = "linux")]
fn portal_available() -> bool {
    std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
        || std::env::var_os("XDG_RUNTIME_DIR")
            .is_some_and(|dir| std::path::Path::new(&dir).join("bus").exists())
}

#[cfg(not(target_os = "linux"))]
fn portal_available() -> bool {
    true
}

/// The native folder panel behind Add folder, where the platform has one.
fn folder_panel() -> Option<FolderPanel> {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    {
        if !portal_available() {
            return None;
        }
        Some(FolderPanel(std::sync::Arc::new(|| {
            Box::pin(async {
                let picked = rfd::AsyncFileDialog::new().pick_folder().await?;
                Some(picked.path().to_string_lossy().into_owned())
            })
        })))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        None
    }
}

/// The native file panel behind a project's Import workspace: one `.code-workspace` file.
fn workspace_panel() -> Option<WorkspacePanel> {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    {
        if !portal_available() {
            return None;
        }
        Some(WorkspacePanel(std::sync::Arc::new(|| {
            Box::pin(async {
                let picked = rfd::AsyncFileDialog::new()
                    .add_filter("VS Code workspace", &["code-workspace"])
                    .pick_file()
                    .await?;
                Some(picked.path().to_string_lossy().into_owned())
            })
        })))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        None
    }
}

/// The native save panel behind Save a copy. `OT_APP_SAVE_DIR=<folder>` stands in for it
/// (screenshots, tests): every copy goes into that folder, with no panel.
fn save_panel() -> Option<SavePanel> {
    if let Some(dir) = std::env::var_os("OT_APP_SAVE_DIR") {
        let dir = PathBuf::from(dir);
        return Some(SavePanel(std::sync::Arc::new(move |name: String| {
            let path = dir.join(name);
            Box::pin(async move { Some(path) })
        })));
    }
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    {
        if !portal_available() {
            return None;
        }
        Some(SavePanel(std::sync::Arc::new(|name: String| {
            Box::pin(async move {
                let picked = rfd::AsyncFileDialog::new()
                    .set_file_name(name)
                    .save_file()
                    .await?;
                Some(picked.path().to_path_buf())
            })
        })))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        None
    }
}

/// The native image clipboard behind a table's "Copy as image": macOS only for now.
fn image_clipboard() -> Option<ImageClipboard> {
    #[cfg(all(feature = "desktop", target_os = "macos"))]
    {
        Some(ImageClipboard(std::sync::Arc::new(image_clipboard::copy)))
    }
    #[cfg(not(all(feature = "desktop", target_os = "macos")))]
    {
        None
    }
}

fn home() -> PathBuf {
    ot_platform::home_dir().unwrap_or_default()
}

/// The data source a packaged build defaults to, baked in by `cargo xtask package-dioxus` (`daemon`
/// on macOS, `remote` elsewhere) and `package-dioxus-mobile` (`remote`, or `daemon` for the
/// simulator), so the app shows real data with no environment. `OT_SOURCE` still wins.
const BUILT_SOURCE: Option<&str> = option_env!("OT_APP_SOURCE");
/// The daemon socket a simulator build reaches: the Mac's own, since the simulator's home folder is
/// the app's sandbox. `OTD_SOCKET` still wins.
const BUILT_SOCKET: Option<&str> = option_env!("OT_APP_SOCKET");

/// An environment variable, falling back to what the build baked in.
fn env_var(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| match name {
            // The choice made in Settings › Paired devices, else what the build baked in.
            "OT_SOURCE" => ot_ui::default_source(
                BUILT_SOURCE,
                ot_ui::saved_source(&credentials_path_in_use()).as_deref(),
            ),
            "OTD_SOCKET" => BUILT_SOCKET.map(str::to_owned),
            "OT_REMOTE_CREDENTIALS" => Some(credentials_path().to_string_lossy().into_owned()),
            _ => None,
        })
}

/// The paired daemon's credentials: in the app sandbox on iOS (all but the token, which is in the
/// Keychain: see [`token_store`]), under `~/.openthrottle` elsewhere.
fn credentials_path() -> PathBuf {
    if cfg!(target_os = "ios") {
        home().join("Library/Application Support/remote.json")
    } else {
        home().join(".openthrottle/apex/remote.json")
    }
}

/// Where the device token is kept instead of the credentials file: the Keychain on iOS. Elsewhere
/// the token stays in the 0600 file.
fn token_store() -> Option<&'static dyn ot_ui::TokenStore> {
    #[cfg(target_os = "ios")]
    {
        Some(&keychain::Keychain)
    }
    #[cfg(not(target_os = "ios"))]
    {
        None
    }
}

/// What the app starts on.
#[derive(Clone, PartialEq)]
struct Boot {
    launch: Launch,
    /// The build or `OT_SOURCE` asks for a paired daemon and none is paired yet: show the pairing
    /// screen first, then start on what it pairs with.
    pair: bool,
    /// Which window this is (`windows`): 0 for the first, the primary.
    window: u64,
}

/// Whether to ask for a pairing code before starting: a remote source with no saved credentials
/// and no code given in the environment. With a token store (iOS), credentials that do not load,
/// such as a file whose token is missing from the Keychain, also ask for a code.
fn needs_pairing() -> bool {
    env_var("OT_SOURCE").as_deref() == Some("remote")
        && env_var("OT_PAIRING_PAYLOAD").is_none()
        && env_var("OT_REMOTE_CREDENTIALS").is_some_and(|path| {
            let path = std::path::Path::new(&path);
            !path.exists()
                || token_store()
                    .is_some_and(|tokens| ot_ui::load_credentials_with(path, Some(tokens)).is_err())
        })
}

/// What this device is called on the daemon's Devices list until the user renames it there (Settings › Paired devices, `device.rename`).
fn device_name() -> String {
    env_var("OT_DEVICE_NAME").unwrap_or_else(|| {
        if cfg!(target_os = "ios") {
            "iPhone".to_owned()
        } else {
            "Desktop".to_owned()
        }
    })
}

/// Where the data comes from; a source that cannot be chosen (no credentials, a refused pairing
/// code) is reported and ends the launch rather than silently showing demo data.
fn source() -> Source {
    let env = |name: &str| env_var(name);
    // Where the tokens of the daemon's linked machines go once a device accepts them.
    ot_ui::configure_environments(
        credentials_path_in_use().with_file_name("environments.json"),
        token_store(),
    );
    match ot_ui::source_from_env_with(&env, &home(), token_store()) {
        Ok(source) => source,
        Err(err) => {
            eprintln!("ot-app: {err}");
            std::process::exit(2);
        }
    }
}

/// `OT_APP_SCRIPT`, parsed; a step that does not parse ends the launch rather than running a
/// different scenario than asked.
fn script() -> Option<ot_ui::Script> {
    let text = std::env::var("OT_APP_SCRIPT").ok()?;
    match ot_ui::Script::parse(&text) {
        Ok(script) if script.is_empty() => None,
        Ok(script) => Some(script),
        Err(err) => {
            eprintln!("ot-app: OT_APP_SCRIPT: {err}");
            std::process::exit(2);
        }
    }
}

/// The offline cache: `OT_APP_CACHE_DIR` when set (`cargo xtask daemon-repro` gives its copy of
/// the app its own), else the app sandbox's caches folder on iOS, `~/.openthrottle/apex/app-cache`
/// elsewhere.
fn cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("OT_APP_CACHE_DIR").filter(|dir| !dir.is_empty()) {
        PathBuf::from(dir)
    } else if cfg!(target_os = "ios") {
        home().join("Library/Caches/app-cache")
    } else {
        home().join(".openthrottle/apex/app-cache")
    }
}

/// The per-device prefs file (the text size): in the app sandbox on iOS, next to the cache
/// elsewhere, so a run with a cache of its own never changes the user's text size.
fn prefs_path() -> PathBuf {
    if std::env::var_os("OT_APP_CACHE_DIR").is_some_and(|dir| !dir.is_empty()) {
        return cache_dir().with_file_name("app-prefs.json");
    }
    if cfg!(target_os = "ios") {
        home().join("Library/Application Support/app-prefs.json")
    } else {
        home().join(".openthrottle/apex/app-prefs.json")
    }
}

fn start_intents() -> Vec<Intent> {
    let var = |name: &str| std::env::var(name).ok();
    let mut intents = Vec::new();
    if let Some(tracker) = var("OT_APP_ISSUES_TRACKER") {
        intents.extend(ot_ui::demo_tracker_intents(&tracker));
    }
    if let Some(tab) = var("OT_APP_START_TAB") {
        let tab = match tab.as_str() {
            "projects" => Tab::Projects,
            "repositories" => Tab::Repositories,
            "skills" => Tab::Skills,
            "search" => Tab::Search,
            "settings" => Tab::Settings,
            "chats" => Tab::Chats,
            "automations" | "scheduled" => Tab::Automations,
            "usage" => Tab::Usage,
            "loops" => Tab::Loops,
            "issues" => Tab::Issues,
            "pullrequests" => Tab::PullRequests,
            _ => Tab::Plans,
        };
        intents.push(Intent::OpenTab { tab });
    }
    if let Some(key) = var("OT_APP_OPEN_ISSUE") {
        use ot_ui::IssuesInput;
        let issues = |input| Intent::Issues { input };
        // Read the list first, so the issue is there to open (use with `OT_APP_STEP_DELAY_MS`).
        intents.push(issues(IssuesInput::Refresh));
        intents.push(issues(IssuesInput::OpenIssue { key }));
        let picker = |kind| issues(IssuesInput::OpenPicker { kind });
        use ot_ui::IssuePickerKind as Kind;
        match var("OT_APP_ISSUES_STAGE").as_deref() {
            Some("edit") => intents.push(issues(IssuesInput::StartEdit { comment_id: None })),
            Some("delete") => intents.push(issues(IssuesInput::RequestDelete { comment_id: None })),
            Some("assignees") => intents.push(picker(Kind::Assignees)),
            Some("labels") => intents.push(picker(Kind::Labels)),
            Some("type") => intents.push(picker(Kind::IssueType)),
            Some("milestone") => intents.push(picker(Kind::Milestone)),
            Some("new-issue") => intents.push(issues(IssuesInput::StartNewIssue)),
            Some("new-issue-labels") => {
                intents.push(issues(IssuesInput::StartNewIssue));
                intents.push(picker(Kind::NewIssueLabels));
            }
            Some("duplicate") => intents.push(issues(IssuesInput::Transition {
                transition_id: "close:duplicate".to_owned(),
            })),
            _ => {}
        }
    }
    if let Some(plan_id) = var("OT_APP_OPEN_PLAN") {
        intents.push(Intent::OpenPlan {
            plan_id: plan_id.clone(),
        });
        if let Some(task_id) = var("OT_APP_OPEN_TASK") {
            intents.push(Intent::OpenTask {
                plan_id: plan_id.clone(),
                task_id,
            });
        }
        let task_tab = match var("OT_APP_TASK_TAB").as_deref() {
            Some("changes") => Some(ot_ui::TaskTab::Changes),
            Some("summary") => Some(ot_ui::TaskTab::Summary),
            _ => None,
        };
        if let Some(tab) = task_tab {
            intents.push(Intent::SetTaskTab { tab });
        }
        if var("OT_APP_DOCK").as_deref() == Some("expanded") {
            // The page reports its width class only after these run, and the dock remembers
            // expanded per width class: say it first, or a narrow window opens collapsed.
            let narrow = var("OT_APP_WINDOW_SIZE")
                .and_then(|size| size.split_once('x')?.0.parse::<f64>().ok())
                .is_some_and(|width| width <= NARROW_MAX_WIDTH);
            if narrow {
                intents.push(Intent::SetWidthClass {
                    width: WidthClass::Narrow,
                });
            }
            intents.push(Intent::SetChatDockExpanded { expanded: true });
        }
        if var("OT_APP_OPEN_RUN").is_some() {
            intents.push(Intent::OpenRun {
                plan_id,
                run_id: None,
            });
        }
    }
    if let Some(chat) = var("OT_APP_OPEN_CHAT") {
        intents.push(Intent::OpenChat {
            chat_id: (chat != "new").then_some(chat),
        });
    }
    if let Some(driver) = var("OT_APP_CHAT_DRIVER") {
        intents.push(Intent::SetChatDriver { driver });
    }
    if let Some(path) = var("OT_APP_CHAT_IMAGE")
        && let Ok(bytes) = std::fs::read(&path)
    {
        let file_name = std::path::Path::new(&path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        intents.push(Intent::AttachChatFiles {
            files: vec![ot_ui::FileInput {
                file_name,
                mime: String::new(),
                bytes,
            }],
            paste_has_text: false,
        });
    }
    if let Some(text) = var("OT_APP_CHAT_DRAFT") {
        let position = u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX);
        intents.push(Intent::SetChatDraft { text });
        intents.push(Intent::SetChatCaret { position });
    }
    if var("OT_APP_DRAWER").is_some() {
        intents.push(Intent::ToggleChatDrawer);
    }
    if let Some(provider) = var("OT_APP_USAGE_PROVIDER") {
        intents.push(Intent::SetUsageProvider {
            provider: Some(provider),
        });
    }
    if let Some(automation_id) = var("OT_APP_OPEN_AUTOMATION") {
        intents.push(Intent::OpenAutomation { automation_id });
    }
    if let Some(editor) = var("OT_APP_OPEN_AUTOMATION_EDITOR") {
        intents.push(Intent::OpenAutomationEditor {
            automation_id: (editor != "new").then_some(editor),
        });
    }
    if let Some(dictation) = var("OT_APP_DICTATION") {
        // What the composer's mic does while the speech model is missing; `install` then presses
        // Download.
        intents.push(Intent::OpenDictationSettings);
        if dictation == "install" {
            intents.push(Intent::InstallDictationModel);
        }
    }
    if let Some(section) = var("OT_APP_SETTINGS_SECTION") {
        // `from_id` also takes the names from before the 14-page regrouping (`agents`, …).
        let page = ot_ui::SettingsPage::from_id(&section);
        match (section.as_str(), page) {
            ("local-models", _) => intents.push(Intent::OpenLocalModelsSettings),
            (_, Some(page)) => {
                intents.push(Intent::OpenTab { tab: Tab::Settings });
                intents.push(Intent::OpenSettingsPage { page });
            }
            (other, None) => eprintln!(
                "ot-app: unknown OT_APP_SETTINGS_SECTION {other:?}; try general, appearance, terminal, dictation, snap-shots, import, agent-clis, models, local-models, mcp, browser, devices, connected-agents, worktrees, source-control, issues, automations or paired-devices"
            ),
        }
    }
    match var("OT_APP_TERMINAL").as_deref() {
        Some("new") => intents.push(Intent::NewTerminal),
        Some("close") => {
            intents.push(Intent::ToggleTerminalPanel);
            intents.push(Intent::CloseFocusedTerminal);
        }
        _ => {}
    }
    if let Some(repository_id) = var("OT_APP_OPEN_REPOSITORY") {
        intents.push(Intent::OpenRepository {
            repository_id: repository_id.clone(),
        });
        if var("OT_APP_START_THREAD").is_some() {
            intents.push(Intent::NewThreadIn {
                repository_id: Some(repository_id.clone()),
                project_id: None,
            });
        }
        if var("OT_APP_MCP_IMPORT").is_some() {
            intents.push(Intent::Mcp {
                input: ot_ui::McpInput::Import(ot_ui::McpImportInput::Open { repository_id }),
            });
        }
    }
    if let Some(repository_id) = var("OT_APP_BROWSER_SITES") {
        intents.push(Intent::OpenBrowserSites { repository_id });
    }
    if let Some(tab) = var("OT_APP_REPOSITORY_TAB") {
        let tab = match tab.as_str() {
            "skills" => Some(ot_ui::RepositoryTab::Skills),
            "plans" => Some(ot_ui::RepositoryTab::Plans),
            "threads" => Some(ot_ui::RepositoryTab::Threads),
            "checkouts" => Some(ot_ui::RepositoryTab::Checkouts),
            _ => None,
        };
        if let Some(tab) = tab {
            intents.push(Intent::RepositoryDetail {
                input: ot_ui::RepositoryDetailInput::SetTab { tab },
            });
        }
    }
    if let Some(path) = var("OT_APP_OPEN_SKILL") {
        use ot_ui::RepositorySkillsInput;
        let skills = |input| Intent::RepositorySkills { input };
        intents.push(skills(RepositorySkillsInput::Open { path }));
        if let Some(path) = var("OT_APP_SKILL_FILE") {
            intents.push(skills(RepositorySkillsInput::SelectFile { path }));
        }
    }
    if let Some(name) = var("OT_APP_OPEN_SKILL_PAGE") {
        intents.push(Intent::SkillLibrary {
            input: ot_ui::SkillLibraryInput::Open { name },
        });
    }
    if var("OT_APP_ACTIONS_FORM").is_some()
        && let Some(repository_id) = var("OT_APP_OPEN_REPOSITORY")
    {
        intents.push(Intent::Actions {
            repository_id,
            input: ot_ui::ActionsInput::New,
        });
    }
    if let Some(action_id) = var("OT_APP_RUN_ACTION") {
        intents.push(Intent::RunAction { action_id });
    }
    if let Some(query) = var("OT_APP_PALETTE") {
        intents.push(Intent::OpenCommander);
        intents.push(Intent::SetCommanderQuery { query });
    }
    if let Some(script) = var("OT_APP_REPOSITORY_FLOW") {
        intents.extend(repository_flow(&script));
    }
    if var("OT_APP_TOASTS").as_deref() == Some("sample") {
        intents.push(Intent::ShowSampleToasts);
    }
    if let Some(project_id) = var("OT_APP_OPEN_PROJECT") {
        intents.push(Intent::OpenProject { project_id });
    }
    let project_tab = match var("OT_APP_PROJECT_TAB").as_deref() {
        Some("threads") => Some(ot_ui::ProjectTab::Threads),
        Some("context") => Some(ot_ui::ProjectTab::Context),
        _ => None,
    };
    if let Some(tab) = project_tab {
        intents.push(Intent::ProjectDetail {
            input: ot_ui::ProjectDetailInput::SetTab { tab },
        });
    }
    if let Some(repository_id) = var("OT_APP_WORKTREE_APPROVAL") {
        intents.push(Intent::OpenWorktreeApproval { repository_id });
    }
    if let Some(repositories) = var("OT_APP_NEW_CHAT_WORKTREE") {
        for repository_id in repositories.split(',').filter(|id| !id.is_empty()) {
            intents.push(Intent::ToggleWorktreeRepository {
                repository_id: repository_id.to_owned(),
            });
        }
    }
    if var("OT_APP_ADD_REPOSITORIES").is_some() {
        intents.push(Intent::ThreadRepositories {
            input: ot_ui::ThreadRepositoriesInput::OpenPicker,
        });
    }
    if let Some(turn_id) = var("OT_APP_REWIND_TURN") {
        intents.push(Intent::Rewind {
            input: ot_ui::RewindInput::Start { turn_id },
        });
        if var("OT_APP_REWIND_CONFIRM").is_some() {
            // Rewind, then close its result: the thread shows the marker turn.
            for input in [ot_ui::RewindInput::Confirm, ot_ui::RewindInput::Cancel] {
                intents.push(Intent::Rewind { input });
            }
        }
    }
    if let Some(query) = var("OT_APP_QUERY") {
        intents.push(Intent::SetQuery { query });
        intents.push(Intent::SubmitQuery);
    }
    intents
}

/// `OT_APP_REPOSITORY_FLOW=<step>;<step>…` drives the Repositories screen's Add flows and the
/// Publish sheet for screenshots (with `OT_APP_STEP_DELAY_MS` to let each step load, and
/// `OT_DEMO_ONBOARDING` to stage the demo). Steps: `folder`, `browse:<path>`, `choose:<path>`,
/// `clone`, `new`, `forge:<id>`, `owner:<id>`, `url:<text>`, `name:<text>`, `start-clone`,
/// `create`, `publish`.
fn repository_flow(script: &str) -> Vec<Intent> {
    use ot_ui::{AddAction, AddRepositoryInput as Add, PublishInput};
    let add = |input| Intent::AddRepository { input };
    script
        .split(';')
        .filter_map(|step| {
            let (verb, arg) = step.split_once(':').unwrap_or((step, ""));
            let arg = arg.to_owned();
            Some(match verb.trim() {
                "folder" => add(Add::Open {
                    action: AddAction::AddFolder,
                }),
                "browse" => add(Add::BrowseTo { path: Some(arg) }),
                "choose" => add(Add::FolderChosen { path: arg }),
                "clone" => add(Add::Open {
                    action: AddAction::Clone,
                }),
                "new" => add(Add::Open {
                    action: AddAction::NewProject,
                }),
                "forge" => add(Add::SelectForge { forge: Some(arg) }),
                "owner" => add(Add::SelectOwner { owner: Some(arg) }),
                "url" => add(Add::SetUrl { text: arg }),
                "name" => add(Add::SetName { text: arg }),
                "start-clone" => add(Add::StartClone),
                "create" => add(Add::CreateProject),
                "publish" => Intent::Publish {
                    input: PublishInput::Open,
                },
                other => {
                    eprintln!("ot-app: unknown OT_APP_REPOSITORY_FLOW step {other:?}");
                    return None;
                }
            })
        })
        .collect()
}

/// `OT_APP_WINDOW_SIZE=<width>x<height>` in points, when it is set and parses (screenshots of what
/// is below the fold). `None` opens the window maximized.
#[cfg(feature = "desktop")]
fn window_size() -> Option<dioxus::desktop::LogicalSize<f64>> {
    parse_window_size(&std::env::var("OT_APP_WINDOW_SIZE").ok()?)
}

#[cfg(feature = "desktop")]
fn parse_window_size(size: &str) -> Option<dioxus::desktop::LogicalSize<f64>> {
    let (width, height) = size.split_once('x')?;
    Some(dioxus::desktop::LogicalSize::new(
        width.trim().parse().ok()?,
        height.trim().parse().ok()?,
    ))
}

/// The size a maximized window returns to when the user un-zooms it, and a new window's when the
/// front one is maximized.
#[cfg(feature = "desktop")]
const RESTORED_WINDOW_SIZE: (f64, f64) = (980.0, 700.0);

/// Whether this launch brings back the windows of the last one, and keeps them for the next: not
/// when `OT_APP_WINDOW_SIZE` or `OT_APP_SCRIPT` ask for one window of their own (screenshots,
/// `cargo xtask verify-app`).
#[cfg(feature = "desktop")]
fn keeps_windows() -> bool {
    window_size().is_none() && std::env::var_os("OT_APP_SCRIPT").is_none()
}

/// The main window: where the first restored window was (`restored`), else maximized, filling
/// the screen's visible frame (not full screen), unless `OT_APP_WINDOW_SIZE` asks for a fixed
/// size.
#[cfg(feature = "desktop")]
fn main_window(restored: Option<&ot_ui::SavedWindow>) -> dioxus::desktop::WindowBuilder {
    let window = dioxus::desktop::WindowBuilder::new().with_title("OpenThrottle");
    if let Some(restored) = restored
        && let Some(frame) = restored.frame
    {
        // Moved fully on screen once up, should its display be gone (`windows`).
        return window
            .with_position(dioxus::desktop::LogicalPosition::new(
                f64::from(frame.x),
                f64::from(frame.y),
            ))
            .with_inner_size(dioxus::desktop::LogicalSize::new(
                f64::from(frame.width),
                f64::from(frame.height),
            ))
            .with_maximized(restored.maximized);
    }
    match window_size() {
        Some(size) => window.with_inner_size(size),
        None => {
            let (width, height) = RESTORED_WINDOW_SIZE;
            window
                .with_inner_size(dioxus::desktop::LogicalSize::new(width, height))
                .with_maximized(true)
        }
    }
}

/// The app icon, the same hand-supplied PNG the SwiftUI app's asset catalog compiles.
#[cfg(feature = "desktop")]
const APP_ICON: &[u8] =
    include_bytes!("../../../native/apple/Assets.xcassets/AppIcon.appiconset/AppIcon.png");

/// How SnapShots register a global chord; none where they have no engine.
fn snap_shot_chords() -> Option<std::sync::Arc<dyn ot_snap_shot::Chords>> {
    #[cfg(all(feature = "desktop", target_os = "macos"))]
    {
        Some(std::sync::Arc::new(chords::AppChords))
    }
    #[cfg(not(all(feature = "desktop", target_os = "macos")))]
    {
        None
    }
}

/// Where a capture's picture flies to; nowhere without an engine.
fn snap_shot_landing() -> Option<std::sync::Arc<dyn ot_snap_shot::Landing>> {
    #[cfg(all(feature = "desktop", target_os = "macos"))]
    {
        Some(std::sync::Arc::new(landing::AppLanding))
    }
    #[cfg(not(all(feature = "desktop", target_os = "macos")))]
    {
        None
    }
}

/// The app's one SnapShots engine: the platform's, or the sample one a debug build can be asked
/// for. With none, SnapShots stay hidden.
fn snap_shots() -> Option<ot_ui::SnapShotsHandle> {
    static ENGINE: std::sync::OnceLock<Option<ot_ui::SnapShotsHandle>> = std::sync::OnceLock::new();
    ENGINE
        .get_or_init(|| {
            let made_up = env_var("OT_APP_SNAP_SHOTS").filter(|_| cfg!(debug_assertions));
            let made_up = match made_up.as_deref() {
                Some("sample") => Some(ot_ui::snap_shot::FakeSnapShotEngine::sampling()),
                Some("asking") => Some(ot_ui::snap_shot::FakeSnapShotEngine::asking()),
                _ => None,
            };
            if let Some(engine) = made_up {
                return Some(ot_ui::SnapShotsHandle(std::sync::Arc::new(engine)));
            }
            // Read by running this executable again: see the top of `main`.
            let permissions = std::env::current_exe()
                .map_or_else(|_| ot_permissions::system(), ot_permissions::from_app);
            ot_snap_shot::engine(permissions, snap_shot_chords(), snap_shot_landing())
                .map(ot_ui::SnapShotsHandle)
        })
        .clone()
}

/// The entry point on every platform: iOS starts the binary here too.
fn main() {
    // The app runs itself to read its own privacy permissions: answered before anything else, so
    // no window opens and nothing is touched.
    if let Some(status) = ot_permissions::answer_probe(std::env::args_os().skip(1)) {
        println!("{status}");
        return;
    }
    ot_api::version::stamp(option_env!("OT_VERSION"), option_env!("OT_TRACK"));
    // Beside otd's logs: opened from the Dock, the app has no stderr anyone can read.
    ot_ui::log_panics(prefs_path().with_file_name("logs").join("app-panics.log"));
    // A launch for a link, while the app runs: the running one opens it.
    #[cfg(all(feature = "desktop", windows))]
    if links::hand_over() {
        return;
    }
    #[cfg(all(feature = "desktop", any(target_os = "macos", windows)))]
    {
        // Another computer's data needs no login item of this one's: leave it as it was.
        if env_var("OT_SOURCE").as_deref() != Some("remote") {
            daemon_agent::start(&home());
        }
        // Settings › Browser's Make OpenThrottle the default browser.
        #[cfg(target_os = "macos")]
        ot_ui::set_default_browser_host(default_browser::HOST);
        // Only an installed app: a build from a checkout would leave links that open nothing.
        #[cfg(windows)]
        if ot_api::version::track() != ot_api::version::Track::Dev
            || daemon_agent::handle().is_some()
        {
            links::register(APP_ICON);
            links::listen();
            ot_ui::set_default_browser_host(links::HOST);
        }
        // The banner's Open Login Items… and Try Again reach the agent, when there is one.
        if daemon_agent::handle().is_some() {
            ot_ui::set_daemon_host(ot_ui::DaemonHost {
                open_login_items: daemon_agent::open_login_settings,
                try_again: daemon_agent::try_again,
                restart: daemon_agent::restart,
            });
        }
    }
    // A script's `window:<w>x<h>` step (verify-app: a window widened past the narrow breakpoint).
    #[cfg(feature = "desktop")]
    ot_ui::set_window_sizer(|width, height| {
        dioxus::desktop::window().set_inner_size(dioxus::desktop::LogicalSize::new(width, height));
    });
    // Local pages in the Browser pane, drawn by the system webview: on the phone, the host's
    // through otd's preview tunnel.
    #[cfg(any(
        all(
            feature = "desktop",
            any(target_os = "macos", target_os = "windows", target_os = "linux")
        ),
        all(feature = "mobile", target_os = "ios")
    ))]
    ot_ui::set_native_browser_host(native_browser::host());
    // A script's `newwindow` step: what New Window does.
    #[cfg(all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    ot_ui::set_window_opener(windows::open_new_window);
    // A script's `inwindow:<n>` step: that window to the front, where the script goes on.
    #[cfg(all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    ot_ui::set_window_focuser(windows::show);
    #[cfg(feature = "desktop")]
    ot_ui::set_source_host(source_switch::host());
    let pair = needs_pairing();
    // The windows of the last launch: the first opens here, the others once it is up.
    #[cfg(all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    let restored = keeps_windows()
        .then(|| {
            ot_ui::window_group().keep_windows_in(cache_dir());
            ot_ui::load_saved_windows(&cache_dir())
        })
        .flatten();
    #[cfg(all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    if let Some(saved) = &restored {
        windows::restore(saved);
    }
    #[cfg(not(all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    )))]
    let restored: Option<ot_ui::SavedWindows> = None;
    let first_window = restored.as_ref().and_then(|saved| saved.windows.first());
    let launch = Launch {
        // Replaced by the paired daemon once the pairing screen is done.
        source: if pair {
            Source::Demo(ot_ui::driver::Demo::default())
        } else {
            source()
        },
        options: OptionsSpec {
            cache_dir: Some(cache_dir()),
            dictation: dictation::engine().map(Dictation),
            snap_shots: snap_shots(),
            folder_panel: folder_panel(),
            workspace_panel: workspace_panel(),
            image_clipboard: image_clipboard(),
            save_panel: save_panel(),
            notifier: notifier(),
            welcome: cfg!(not(target_os = "ios")),
            cli_tools: cli_tools(),
        },
        changes_open: std::env::var("OT_APP_CHANGES").as_deref() == Ok("open"),
        script: script(),
        start_window: first_window.cloned(),
        start_intents: start_intents(),
        start_intent_delay: std::env::var("OT_APP_STEP_DELAY_MS")
            .ok()
            .and_then(|ms| ms.parse().ok())
            .map(std::time::Duration::from_millis)
            .unwrap_or_default(),
    };
    let builder = dioxus::LaunchBuilder::new().with_context(Boot {
        launch,
        pair,
        window: 0,
    });
    #[cfg(feature = "desktop")]
    let config = window_config(main_window(first_window));
    // Quitting writes the open windows one last time, before they close (`windows`).
    #[cfg(all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    let config = config.with_custom_event_handler(|event, _| match event {
        dioxus::desktop::tao::event::Event::LoopDestroyed => ot_ui::window_group().save_at_quit(),
        // Links macOS opens with the app (it is the default browser, and the app for
        // `openthrottle:` thread links), at launch too: those wait until a window's app and otd
        // are up (`ot_ui::open_opened_links`).
        #[cfg(target_os = "macos")]
        dioxus::desktop::tao::event::Event::Opened { urls } => {
            windows::show_last_used();
            ot_ui::open_opened_links(urls.iter().map(ToString::to_string));
        }
        _ => {}
    });
    #[cfg(all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    let config = config.with_menu(menu::menu_bar(snap_shots().is_some()));
    // macOS: closing the first window (its button or Cmd+W) hides it and the app stays in the menu
    // bar, as an app with a status item does there; Cmd+Q and the status item's Quit end it.
    // Windows and Linux keep quitting on close, once no other window is open (`windows`).
    #[cfg(all(feature = "desktop", target_os = "macos"))]
    let config = config.with_close_behaviour(dioxus::desktop::WindowCloseBehaviour::WindowHides);
    #[cfg(feature = "desktop")]
    let builder = builder.with_cfg(config);
    // iOS: a thread link (`openthrottle://chat/<id>`) tapped in another app, at launch too, opens
    // the paired host's thread once the app and its connection are up.
    #[cfg(all(feature = "mobile", target_os = "ios"))]
    let builder = builder.with_cfg(
        dioxus::mobile::Config::new()
            // xterm.js, as `window_config` does for the desktop: without it no terminal is drawn.
            .with_custom_head(ot_ui::terminal_head())
            .with_custom_event_handler(|event, _| {
                if let dioxus::mobile::tao::event::Event::Opened { urls } = event {
                    ot_ui::open_opened_links(urls.iter().map(ToString::to_string));
                }
            }),
    );
    builder.launch(Root);
}

/// What every window is built with: the page's head, the icon, and the platform's drag and drop
/// and status item settings. The menu bar and close behaviour are added per window.
#[cfg(feature = "desktop")]
fn window_config(window: dioxus::desktop::WindowBuilder) -> dioxus::desktop::Config {
    let config = dioxus::desktop::Config::new().with_window(window);
    // xterm.js, as text the page evaluates when it is idle, so the first terminal waits for nothing.
    let config = config.with_custom_head(ot_ui::terminal_head());
    // The window icon on Windows and Linux; macOS has none, and a bundle takes the Dock icon from
    // `Dioxus.toml`. A PNG that fails to decode keeps the default rather than stopping launch.
    let config = match dioxus::desktop::icon_from_memory(APP_ICON) {
        Ok(icon) => config.with_icon(icon),
        Err(_) => config,
    };
    // On Windows the webview's own file-drop handler swallows HTML drag and drop, which the chat
    // sidebar uses to move threads into groups.
    #[cfg(target_os = "windows")]
    let config = config.with_disable_drag_drop_handler(true);
    // A left click on the status item opens its menu (`tray`), not the window.
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    let config = config.with_tray_icon_show_window_on_click(false);
    config
}

#[component]
pub(crate) fn Root() -> Element {
    let boot: Boot = use_context();
    let mut paired = use_signal(|| None::<Source>);
    let scale = ot_ui::use_text_scale(Some(prefs_path()));
    let _appearance = ot_ui::use_appearance(Some(prefs_path()));
    let history = ot_ui::use_history_state();
    let connection = ot_ui::use_connection_state();
    #[cfg(all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    {
        let key = boot.window;
        windows::use_window(key);
        // One status item for the app: the primary window's, which never closes on macOS.
        if key == windows::PRIMARY {
            tray::use_status_item(connection, APP_ICON);
        }
        // A notification, a toast's link or a commander result for something open in a window
        // behind brings that window forward; Open in New Window opens one. The primary listens,
        // as it outlives every other window.
        use_hook(move || {
            if key == windows::PRIMARY {
                spawn(ot_ui::window_requests(|request| match request {
                    ot_ui::WindowRequest::Focus(window) => windows::show(window),
                    ot_ui::WindowRequest::ComeForward => windows::show_last_used(),
                    ot_ui::WindowRequest::Open { tab, at } => windows::open_window_on(tab, at),
                    ot_ui::WindowRequest::Close(window) => windows::close(window),
                }));
            }
        });
        let on_menu = move |event: &dioxus::desktop::muda::MenuEvent| {
            // Every window sees each menu event: only the front one acts on it.
            if !windows::is_front(key) {
                return;
            }
            if menu::is_new_window(event) {
                windows::open_new_window();
            } else if let Some(key) = menu::window_for(event) {
                windows::show(key);
            } else if let Some(step) = menu::zoom_for(event) {
                // The Browser pane's page while the keyboard is in it, else the app's text.
                spawn(ot_ui::zoom_text_or_page(scale, step));
            } else if let Some(back) = menu::history_for(event) {
                if back {
                    ot_ui::history_back();
                } else {
                    ot_ui::history_forward();
                }
            } else if menu::is_commander(event) {
                // Cmd+K on macOS: clears the terminal that has the keyboard, else opens the
                // commander. Elsewhere the item has no accelerator (Ctrl+K is the shell's), so
                // this is a click and always opens the commander.
                if cfg!(target_os = "macos") {
                    spawn(async move {
                        if !ot_ui::terminal_takes_commander_key().await {
                            ot_ui::toggle_commander();
                        }
                    });
                } else {
                    ot_ui::toggle_commander();
                }
            } else if menu::is_welcome(event) {
                ot_ui::open_welcome();
            } else if menu::is_sidebar(event) {
                ot_ui::toggle_sidebar();
            } else if menu::is_session_details(event) {
                ot_ui::toggle_session_details();
            } else if menu::is_terminal(event) {
                ot_ui::toggle_terminal();
            } else if menu::is_new_terminal(event) {
                ot_ui::new_terminal();
            } else if let Some(action) = menu::tab_action(event) {
                action();
            } else if menu::is_close_tab(event) {
                // Cmd+W: the focused terminal's tab while a terminal has the keyboard, the Browser
                // pane's tab while it has the keyboard, else the
                // window's active tab, or the window on its last tab (hidden, for the first window
                // on macOS). Nothing while a busy shell's close asks.
                spawn(async move {
                    if ot_ui::terminal_close_confirm_open().await {
                        return;
                    }
                    if ot_ui::terminal_has_focus().await {
                        ot_ui::close_focused_terminal();
                    } else if ot_ui::browser_pane_has_focus().await {
                        ot_ui::close_browser_tab();
                    } else {
                        windows::close_tab_or_window(key);
                    }
                });
            } else if menu::is_close(event) {
                // Shift+Cmd+W: the window (the first one hides on macOS: the app stays in the
                // menu bar).
                dioxus::desktop::window().close();
            }
        };
        dioxus::desktop::use_muda_event_handler(on_menu);
        #[cfg(windows)]
        menu::use_page_keys(on_menu);
        // Only the window in front speaks a thread to a screen reader.
        use_context_provider(|| ot_ui::InFront::new(move || windows::is_front(key)));
        dioxus::desktop::use_wry_event_handler(move |event, _| {
            use dioxus::desktop::tao::event::{Event, WindowEvent};
            match event {
                // Only this window's own events arrive here (Dioxus filters them by window).
                Event::WindowEvent {
                    event: WindowEvent::Focused(false),
                    ..
                } => notifier::window_focused(false),
                Event::WindowEvent {
                    event: WindowEvent::Focused(true),
                    ..
                } => {
                    notifier::window_focused(true);
                    windows::focused(key);
                    // The menus follow the window in front.
                    menu::sync_items(*scale.peek());
                    menu::sync_history(*history.peek());
                    // The OS can install or remove the speech model while the window is away:
                    // ask again.
                    ot_ui::check_dictation_model();
                    ot_ui::check_permissions();
                }
                // Its place is kept for the next launch.
                Event::WindowEvent {
                    event: WindowEvent::Moved(_) | WindowEvent::Resized(_),
                    ..
                } => windows::moved(key),
                Event::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                } => windows::closing(key),
                // A Dock click with no window showing (the first one hidden, on macOS) brings the
                // one used last back. Every window sees it: the first one answers.
                Event::Reopen {
                    has_visible_windows: false,
                    ..
                } if key == windows::PRIMARY => windows::show_last_used(),
                _ => {}
            }
        });
        use_effect(move || {
            let scale = scale();
            if windows::is_front(key) {
                menu::sync_items(scale);
            }
        });
        use_effect(move || {
            let history = history();
            if windows::is_front(key) {
                menu::sync_history(history);
            }
        });
    }
    #[cfg(not(all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    )))]
    let _ = (scale, history, connection);
    if !boot.pair {
        let launch = boot.launch;
        remember_launch(boot.window, &launch);
        return rsx! { App { launch } };
    }
    match paired() {
        Some(source) => {
            let launch = Launch {
                source,
                ..boot.launch
            };
            remember_launch(boot.window, &launch);
            rsx! { App { launch } }
        }
        None => rsx! {
            PairingScreen {
                device_name: device_name(),
                scanner: qr_scan::scanner(),
                on_paired: move |credentials: Credentials| {
                    let path = credentials_path_in_use();
                    match ot_ui::save_credentials_with(&path, &credentials, token_store()) {
                        Ok(()) => paired.set(Some(ot_ui::with_credentials_path(
                            ot_ui::remote_source(&credentials),
                            &path,
                        ))),
                        // Connect anyway; the next launch asks for a code again.
                        Err(err) => {
                            eprintln!("ot-app: {err}");
                            paired.set(Some(ot_ui::remote_source(&credentials)));
                        }
                    }
                },
            }
        },
    }
}

/// The first window's launch is what New Window starts from (`windows`).
fn remember_launch(window: u64, launch: &Launch) {
    #[cfg(all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    if window == windows::PRIMARY {
        windows::set_base_launch(launch);
    }
    #[cfg(not(all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    )))]
    let _ = (window, launch);
}

/// The credentials file this launch reads and writes: `OT_REMOTE_CREDENTIALS`, else the default.
fn credentials_path_in_use() -> PathBuf {
    env_var("OT_REMOTE_CREDENTIALS").map_or_else(credentials_path, PathBuf::from)
}

/// The Welcome page's command-line tools installer; desktops only.
fn cli_tools() -> Option<ot_ui::CliToolsHandle> {
    #[cfg(all(any(unix, windows), not(target_os = "ios")))]
    {
        Some(ot_ui::CliToolsHandle(std::sync::Arc::new(
            cli_tools::BundledOt,
        )))
    }
    #[cfg(not(all(any(unix, windows), not(target_os = "ios"))))]
    {
        None
    }
}

/// The platform's desktop notifications (`notifier.rs`); none where the app has no desktop shell.
fn notifier() -> Option<ot_ui::NotifierHandle> {
    #[cfg(all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    {
        notifier::notifier().map(ot_ui::NotifierHandle)
    }
    #[cfg(not(all(
        feature = "desktop",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    )))]
    {
        None
    }
}
