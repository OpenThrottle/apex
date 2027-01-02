//! The status item (ADR-12): an icon in the macOS menu bar (the notification area on Windows and
//! Linux) whose menu holds the daemon's health and the quick actions, a port of the frozen SwiftUI
//! app's `MenuBarContent.swift`.
//!
//! Dioxus's own `init_tray_icon` opens the menu on a right click only and panics when the build
//! fails, so [`use_status_item`] builds the icon itself: the menu opens on a left click, as a macOS
//! status item's does, and a failed build is reported and leaves the app without one. Dioxus would
//! also show the window on a left click; `main` turns that off
//! (`with_tray_icon_show_window_on_click(false)`), since a click opens the menu here.
//!
//! The menu: the health line (disabled, `daemon_health`), the registration error under it when
//! registering the login item failed, what needs you (only while something does; it opens Threads,
//! whose panel answers it), New Thread, New Repository ▸ Add Folder… / Clone… / New
//! Project…, New Automation…, Open Login Items Settings… (only while the login item waits for
//! approval; on Windows Open Startup Apps Settings…, while the user has it turned off there), Claude Code not found (only while the bundled `ot doctor` says the daemon cannot find
//! it: `claude_code`), Open OpenThrottle, Restart Daemon (only in the packaged macOS and Windows apps, which
//! run the daemon: `daemon_agent`), Quit OpenThrottle. Every quick action brings the window
//! forward first, so its result is on screen. The ones that change something (New Repository, New
//! Automation) are disabled while the daemon is offline, as the same buttons in the window are.
//! With no agent (`cargo run`, `dx serve`, Linux) the health line is the connection's alone.
//!
//! Clicks: the app menu and the status item's menu share muda's one global event handler, and the
//! first to set it wins. Dioxus sets the app menu's first, so today a status item click arrives as a
//! `MudaMenuEvent`, not the `TrayMenuEvent` `use_tray_menu_event_handler` waits for. Both are
//! listened to; each click comes down exactly one of them.
//!
//! On macOS closing the first window hides it and the app stays in the menu bar (`main`): Open
//! OpenThrottle or a Dock click brings back the window used last (the first one only when no
//! window is open, `windows`), and only Quit (here or Cmd+Q) ends the app.

use dioxus::desktop::muda::accelerator::Accelerator;
use dioxus::desktop::trayicon::menu::{
    Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu, SubmenuBuilder,
};
use dioxus::desktop::trayicon::{Icon, TrayIcon, TrayIconBuilder};
use dioxus::prelude::*;
use ot_ui::{AddAction, AddRepositoryInput, ConnectionState, Intent, SettingsPage, Tab};

use crate::daemon_health::{AgentState, ClaudeCode, Health, Registration, registration_error};

const NEW_THREAD: &str = "ot-tray-new-thread";
const ADD_FOLDER: &str = "ot-tray-add-folder";
const CLONE: &str = "ot-tray-clone";
const NEW_PROJECT: &str = "ot-tray-new-project";
const NEW_AUTOMATION: &str = "ot-tray-new-automation";
const OPEN: &str = "ot-tray-open";
const LOGIN_ITEMS: &str = "ot-tray-login-items";
const LOGIN_ITEMS_LABEL: &str = if cfg!(windows) {
    "Open Startup Apps Settings…"
} else {
    "Open Login Items Settings…"
};
const RESTART: &str = "ot-tray-restart-daemon";
const CLAUDE_CODE: &str = "ot-tray-claude-code";
const UPDATE: &str = "ot-tray-update";
const NEEDS_YOU: &str = "ot-tray-needs-you";

/// Where the error line goes: under the health line.
const ERROR_AT: usize = 1;
/// Where Open Login Items Settings… goes, before the error line is counted: above Open
/// OpenThrottle, after the health line, a divider, the three quick actions and a divider.
const LOGIN_ITEMS_AT: usize = 6;
/// Where Claude Code not found goes, before the error and Login Items lines are counted: right
/// after where Open Login Items Settings… goes, so above Open OpenThrottle too.
const CLAUDE_CODE_AT: usize = LOGIN_ITEMS_AT;

/// Where Update available goes: under the health line, and under the error line when it shows.
const UPDATE_AT: usize = 1;
/// Where "2 need you" goes: as Update available, and above it.
const NEEDS_YOU_AT: usize = 1;

/// The macOS menu bar glyph: the SwiftUI app's `MenuBarIcon.svg` drawn black on clear at 2x the
/// 18 pt the status item is drawn at. It is a template image, so macOS tints it for light and dark
/// menu bars.
#[cfg(target_os = "macos")]
const TEMPLATE_ICON: &[u8] = include_bytes!("../assets/menu-bar-icon.png");

/// The status item and the entries whose text, enabled state or presence follow the daemon. Kept
/// in context: the icon leaves the menu bar when the last clone is dropped.
#[derive(Clone)]
pub(crate) struct StatusItem {
    _icon: TrayIcon,
    menu: Menu,
    health: MenuItem,
    /// Why registering the login item failed; in the menu only while it has.
    error: MenuItem,
    new_repository: Submenu,
    new_automation: MenuItem,
    /// Open Login Items Settings…; in the menu only while approval is needed.
    login_items: MenuItem,
    /// Claude Code not found; in the menu only while the daemon cannot find it.
    claude_code: MenuItem,
    /// "Update available"; in the menu only while otd has one to offer. Opens Settings › Updates.
    update: MenuItem,
    /// "2 need you"; in the menu only while something waits on the user. Opens Threads.
    needs_you: MenuItem,
    /// Which of the entries that come and go are in the menu now.
    shown: std::rc::Rc<std::cell::Cell<Shown>>,
}

/// The entries that come and go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Shown {
    error: bool,
    login_items: bool,
    claude_code: bool,
    update: bool,
    needs_you: bool,
}

impl StatusItem {
    /// Show the daemon: the health line and the error under it, the Login Items entry, Claude Code
    /// not found, and the entries that need the daemon. `agent` is `None` without one.
    fn sync(&self, connection: &ConnectionState, agent: Option<&AgentState>, claude: &ClaudeCode) {
        let registration = agent.map(|agent| &agent.registration);
        let health = Health::resolve(registration, connection.status);
        // A machine in trouble says so in place of "Daemon running".
        let warning = connection
            .host_warning
            .as_deref()
            .filter(|_| health == Health::Connected);
        self.health.set_text(warning.unwrap_or(health.label()));
        let error = registration_error(registration);
        if let Some(reason) = error {
            self.error.set_text(reason);
        }
        self.new_repository.set_enabled(connection.online);
        self.new_automation.set_enabled(connection.online);
        let want = Shown {
            error: error.is_some(),
            login_items: health == Health::NeedsApproval
                || registration == Some(&Registration::TurnedOff),
            claude_code: matches!(claude, ClaudeCode::Missing { .. }),
            update: connection.update_available.is_some(),
            needs_you: connection.needs_you.is_some(),
        };
        let mut now = self.shown.get();
        if want.error != now.error && self.toggle(&self.error, want.error, ERROR_AT) {
            now.error = want.error;
        }
        let login_items_at = LOGIN_ITEMS_AT
            + usize::from(now.error)
            + usize::from(now.update)
            + usize::from(now.needs_you);
        if want.login_items != now.login_items
            && self.toggle(&self.login_items, want.login_items, login_items_at)
        {
            now.login_items = want.login_items;
        }
        let claude_code_at = CLAUDE_CODE_AT
            + usize::from(now.error)
            + usize::from(now.update)
            + usize::from(now.needs_you)
            + usize::from(now.login_items);
        if want.claude_code != now.claude_code
            && self.toggle(&self.claude_code, want.claude_code, claude_code_at)
        {
            now.claude_code = want.claude_code;
        }
        if let Some(label) = &connection.needs_you {
            self.needs_you.set_text(label);
        }
        if want.needs_you != now.needs_you
            && self.toggle(
                &self.needs_you,
                want.needs_you,
                NEEDS_YOU_AT + usize::from(now.error),
            )
        {
            now.needs_you = want.needs_you;
        }
        let want_update = want.update;
        if let Some(version) = &connection.update_available {
            self.update.set_text(format!("Update available: {version}"));
        }
        if want_update != now.update
            && self.toggle(
                &self.update,
                want_update,
                UPDATE_AT + usize::from(now.error) + usize::from(now.needs_you),
            )
        {
            now.update = want_update;
        }
        self.shown.set(now);
    }

    /// Put `item` in the menu at `at`, or take it out. Whether that worked.
    fn toggle(&self, item: &MenuItem, show: bool, at: usize) -> bool {
        let done = if show {
            self.menu.insert(item, at)
        } else {
            self.menu.remove(item)
        };
        if let Err(err) = &done {
            eprintln!("ot-app: status item: {err}");
        }
        done.is_ok()
    }
}

/// Why the status item could not be built.
#[derive(Debug)]
enum BuildError {
    Menu(dioxus::desktop::muda::Error),
    Icon(String),
    Tray(dioxus::desktop::trayicon::Error),
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Menu(err) => write!(f, "cannot build its menu: {err}"),
            Self::Icon(err) => write!(f, "cannot decode its icon: {err}"),
            Self::Tray(err) => write!(f, "cannot add it: {err}"),
        }
    }
}

impl From<dioxus::desktop::muda::Error> for BuildError {
    fn from(err: dioxus::desktop::muda::Error) -> Self {
        Self::Menu(err)
    }
}

fn item(id: &str, label: &str, accelerator: Option<&str>) -> MenuItem {
    let accelerator = accelerator.and_then(|key| key.parse::<Accelerator>().ok());
    MenuItem::with_id(id, label, true, accelerator)
}

/// The icon: the template glyph on macOS; elsewhere the app icon, since a black template would
/// vanish on a dark taskbar and only macOS tints it.
fn icon(app_icon: &[u8]) -> Result<(Icon, bool), BuildError> {
    #[cfg(target_os = "macos")]
    let (bytes, template) = {
        let _ = app_icon;
        (TEMPLATE_ICON, true)
    };
    #[cfg(not(target_os = "macos"))]
    let (bytes, template) = (app_icon, false);
    let icon = dioxus::desktop::icon_from_memory::<Icon>(bytes)
        .map_err(|err| BuildError::Icon(err.to_string()))?;
    Ok((icon, template))
}

/// `restart`: offer Restart Daemon, for an app that runs the daemon as its login item.
fn build(app_icon: &[u8], restart: bool) -> Result<StatusItem, BuildError> {
    let health = MenuItem::new(Health::Connecting.label(), false, None);
    let error = MenuItem::new("", false, None);
    let login_items = item(LOGIN_ITEMS, LOGIN_ITEMS_LABEL, None);
    let claude_code = item(CLAUDE_CODE, "Claude Code not found", None);
    let update = item(UPDATE, "Update available", None);
    let needs_you = item(NEEDS_YOU, "", None);
    let new_repository = SubmenuBuilder::new()
        .text("New Repository")
        .items(&[
            &item(ADD_FOLDER, "Add Folder…", None),
            &item(CLONE, "Clone…", None),
            &item(NEW_PROJECT, "New Project…", None),
        ])
        .build()?;
    let new_automation = item(NEW_AUTOMATION, "New Automation…", None);
    let menu = Menu::with_items(&[
        &health,
        &PredefinedMenuItem::separator(),
        &item(NEW_THREAD, "New Thread", Some("CmdOrCtrl+KeyN")),
        &new_repository,
        &new_automation,
        &PredefinedMenuItem::separator(),
        &item(OPEN, "Open OpenThrottle", None),
    ])?;
    if restart {
        menu.append(&item(RESTART, "Restart Daemon", None))?;
    }
    menu.append_items(&[
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::quit(Some("Quit OpenThrottle")),
    ])?;
    let (icon, template) = icon(app_icon)?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu.clone()))
        .with_menu_on_left_click(true)
        .with_icon(icon)
        .with_icon_as_template(template)
        .with_tooltip("OpenThrottle")
        .build()
        .map_err(BuildError::Tray)?;
    Ok(StatusItem {
        _icon: tray,
        menu,
        health,
        error,
        new_repository,
        new_automation,
        login_items,
        claude_code,
        update,
        needs_you,
        shown: std::rc::Rc::default(),
    })
}

/// Bring the window used last forward: shown, restored and focused (which activates the app on
/// macOS). With several windows open it is the one used last, and none is made: the hidden first
/// window comes back only when no window is open (`windows`).
fn show_window() {
    crate::windows::show_last_used();
}

/// What a status item entry sends, in order; `None` if the event is not one of ours.
fn intents_for(id: &str) -> Option<Vec<Intent>> {
    // An add flow opens over the repositories list only, so go there first.
    let add = |action| {
        vec![
            Intent::OpenTab {
                tab: Tab::Repositories,
            },
            Intent::AddRepository {
                input: AddRepositoryInput::Open { action },
            },
        ]
    };
    Some(match id {
        NEW_THREAD => vec![Intent::OpenChat { chat_id: None }],
        ADD_FOLDER => add(AddAction::AddFolder),
        CLONE => add(AddAction::Clone),
        NEW_PROJECT => add(AddAction::NewProject),
        // The editor is drawn over the Automations tab, which carries the list beside it.
        NEW_AUTOMATION => vec![
            Intent::OpenTab {
                tab: Tab::Automations,
            },
            Intent::OpenAutomationEditor {
                automation_id: None,
            },
        ],
        OPEN => Vec::new(),
        NEEDS_YOU => vec![Intent::OpenTab { tab: Tab::Chats }],
        UPDATE => vec![Intent::OpenSettingsPage {
            page: SettingsPage::Updates,
        }],
        _ => return None,
    })
}

/// Handle a click on one of the status item's entries; others are left alone.
fn handle(event: &MenuEvent) {
    let id = event.id().as_ref();
    // The daemon's entries happen outside the window, so they leave it where it is.
    #[cfg(any(target_os = "macos", windows))]
    match id {
        RESTART => return crate::daemon_agent::restart(),
        LOGIN_ITEMS => return crate::daemon_agent::open_login_settings(),
        _ => {}
    }
    if let Some(intents) = intents_for(id) {
        show_window();
        for intent in intents {
            ot_ui::send_intent(intent);
        }
    }
}

/// The daemon agent's state as it changes, or `None` for good without an agent.
fn use_agent_state() -> Signal<Option<AgentState>> {
    #[cfg(any(target_os = "macos", windows))]
    {
        let handle = crate::daemon_agent::handle();
        let mut state = use_signal(|| handle.map(|handle| handle.state().borrow().clone()));
        use_hook(move || {
            if let Some(handle) = handle {
                let mut changes = handle.state();
                spawn(async move {
                    while changes.changed().await.is_ok() {
                        let now = changes.borrow_and_update().clone();
                        state.set(Some(now));
                    }
                });
            }
        });
        state
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    use_signal(|| None)
}

/// What the bundled `ot doctor` says about Claude Code, looked up again each time the daemon comes
/// online (which a restart or a PATH change causes). Stays `Unknown` without a bundled `ot`.
fn use_claude_code(connection: Signal<ConnectionState>) -> Signal<ClaudeCode> {
    #[cfg(any(target_os = "macos", windows))]
    {
        let ot = use_hook(crate::claude_code::bundled_ot);
        let mut claude = use_signal(ClaudeCode::default);
        // Whether the daemon was online at the last look, and whether a look is under way.
        let was_online = use_hook(|| std::rc::Rc::new(std::cell::Cell::new(false)));
        let looking = use_hook(|| std::rc::Rc::new(std::cell::Cell::new(false)));
        use_effect(move || {
            let online = connection.read().online;
            let came_online = online && !was_online.replace(online);
            let Some(ot) = ot.clone().filter(|_| came_online && !looking.get()) else {
                return;
            };
            looking.set(true);
            let (tx, rx) = tokio::sync::oneshot::channel();
            let spawned = std::thread::Builder::new()
                .name("claude-code".to_owned())
                .spawn(move || {
                    let _ = tx.send(crate::claude_code::look(&ot));
                });
            if let Err(err) = spawned {
                eprintln!("ot-app: could not run ot doctor: {err}");
                looking.set(false);
                return;
            }
            let looking = looking.clone();
            spawn(async move {
                if let Ok(now) = rx.await {
                    claude.set(now);
                }
                looking.set(false);
            });
        });
        claude
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = connection;
        use_signal(ClaudeCode::default)
    }
}

/// The click on Claude Code not found: why, from the PATH source, then the fix, with Restart
/// Daemon. Over the window, brought forward first, as the SwiftUI app's alert activated the app.
#[cfg(any(target_os = "macos", windows))]
fn explain_claude_code(claude: &ClaudeCode) {
    let ClaudeCode::Missing { source } = claude else {
        return;
    };
    let text = crate::claude_code::explanation(source.as_deref());
    show_window();
    let window = crate::windows::front_window().unwrap_or_else(dioxus::desktop::window);
    let dialog = rfd::AsyncMessageDialog::new()
        .set_level(rfd::MessageLevel::Warning)
        .set_title("Claude Code not found")
        .set_description(text)
        .set_buttons(rfd::MessageButtons::OkCancelCustom(
            "Restart Daemon".to_owned(),
            "Close".to_owned(),
        ))
        .set_parent(&window.window);
    spawn(async move {
        if let rfd::MessageDialogResult::Custom(choice) = dialog.show().await
            && choice == "Restart Daemon"
        {
            crate::daemon_agent::restart();
        }
    });
}

/// Whether this app runs the daemon as its login item, and so can restart it.
fn has_agent() -> bool {
    #[cfg(any(target_os = "macos", windows))]
    return crate::daemon_agent::handle().is_some();
    #[cfg(not(any(target_os = "macos", windows)))]
    false
}

/// Put the status item in the menu bar for as long as the calling component lives, handle its
/// clicks, and keep its health line and entries in step with `connection` and the daemon agent.
/// `app_icon` is the PNG drawn where there is no template glyph (Windows, Linux).
pub(crate) fn use_status_item(connection: Signal<ConnectionState>, app_icon: &'static [u8]) {
    let agent = use_agent_state();
    let claude = use_claude_code(connection);
    let status = use_hook(|| match build(app_icon, has_agent()) {
        Ok(status) => Some(provide_context(status)),
        Err(err) => {
            eprintln!("ot-app: no status item: {err}");
            None
        }
    });
    let on_click = move |event: &MenuEvent| {
        #[cfg(any(target_os = "macos", windows))]
        if event.id().as_ref() == CLAUDE_CODE {
            return explain_claude_code(&claude.peek());
        }
        handle(event);
    };
    dioxus::desktop::use_muda_event_handler(on_click);
    dioxus::desktop::use_tray_menu_event_handler(on_click);
    use_effect(move || {
        let connection = connection.read();
        let agent = agent.read();
        let claude = claude.read();
        if let Some(status) = &status {
            status.sync(&connection, agent.as_ref(), &claude);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_thread_accelerator_parses() {
        assert!("CmdOrCtrl+KeyN".parse::<Accelerator>().is_ok());
    }

    #[test]
    fn every_entry_brings_the_window_forward_and_sends_the_swiftui_intents() {
        assert_eq!(
            intents_for(NEW_THREAD),
            Some(vec![Intent::OpenChat { chat_id: None }])
        );
        for (id, action) in [
            (ADD_FOLDER, AddAction::AddFolder),
            (CLONE, AddAction::Clone),
            (NEW_PROJECT, AddAction::NewProject),
        ] {
            assert_eq!(
                intents_for(id),
                Some(vec![
                    Intent::OpenTab {
                        tab: Tab::Repositories
                    },
                    Intent::AddRepository {
                        input: AddRepositoryInput::Open { action }
                    },
                ])
            );
        }
        assert_eq!(
            intents_for(NEW_AUTOMATION),
            Some(vec![
                Intent::OpenTab {
                    tab: Tab::Automations
                },
                Intent::OpenAutomationEditor {
                    automation_id: None
                },
            ])
        );
        assert_eq!(intents_for(OPEN), Some(Vec::new()));
        assert_eq!(
            intents_for(NEEDS_YOU),
            Some(vec![Intent::OpenTab { tab: Tab::Chats }])
        );
        // The app menu's ids are not ours, and the daemon's entries send none.
        assert_eq!(intents_for("ot-text-increase"), None);
        assert_eq!(intents_for(RESTART), None);
        assert_eq!(intents_for(LOGIN_ITEMS), None);
        assert_eq!(intents_for(CLAUDE_CODE), None);
        assert_eq!(
            intents_for(UPDATE),
            Some(vec![Intent::OpenSettingsPage {
                page: SettingsPage::Updates
            }])
        );
    }
}
