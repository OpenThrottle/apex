//! Opening something in a new tab (plan 01a2785b, board 02), for every row, breadcrumb, sidebar
//! row and reference that navigates.
//!
//! A plain click still sends the element's own intent and navigates in place. An element that can
//! also open in a tab carries `data-tab` ([`tab_attr`]): the [`TabTarget`] of its intent, written
//! as a short JSON array. One listener on the window ([`TAB_LISTENER`], in the capture phase, so it
//! runs before the element's own click handler) then reads it:
//!
//! - ⌘-click (Ctrl-click off macOS) and middle-click open it in a tab behind the current one, and
//!   the element's own click never runs.
//! - ⇧⌘-click (Ctrl+Shift-click off macOS) opens it in a new window, in an app with several
//!   (a launcher's [`crate::AppWindow`]); this window stays as it was.
//! - Right-click opens the shared row menu ([`RowMenuHost`]) at the pointer: Open, Open in New
//!   Tab and, with several windows, Open in New Window. A row that draws its own menu says
//!   `data-tab-menu="own"` and puts [`OpenItems`] at the top of it.
//! - The context-menu key, or ⇧F10, on a focused element inside such a row opens the same menu,
//!   under the focused element.
//!
//! [`ContextMenu`] is the menu itself.

use dioxus::prelude::*;
use ot_app_core::issues::IssuesInput;
use ot_app_core::loops::LoopsInput;
use ot_app_core::skill_library::SkillLibraryInput;
use ot_app_core::{Intent, Tab, TabTarget, WindowTabInput};

use crate::common::send;

/// The window's listener for the gestures above. It sends `[kind, target, x, y]`: `tab` to open
/// `target` in a background tab, `window` to open it in a new window, `menu` to open the row menu
/// at (`x`, `y`).
const TAB_LISTENER: &str = r#"
const mac = /Mac|iPhone|iPad/.test(navigator.platform);
// A menu drawn inside a row is not the row.
const row = (el) => (el && el.closest && !el.closest('.menu, .menu-backdrop')
  ? el.closest('[data-tab]:not([data-tab=""])') : null);
const newTab = (event) => mac ? (event.metaKey && !event.ctrlKey) : (event.ctrlKey && !event.metaKey);
const open = (event, el, kind = 'tab') => {
  event.preventDefault();
  event.stopImmediatePropagation();
  dioxus.send([kind, el.dataset.tab, 0, 0]);
};
window.addEventListener('click', (event) => {
  if (event.button !== 0 || !newTab(event) || event.altKey) return;
  const el = row(event.target);
  if (el) open(event, el, event.shiftKey ? 'window' : 'tab');
}, true);
// The middle button: no autoscroll on press, and the click opens a tab.
window.addEventListener('mousedown', (event) => {
  if (event.button === 1 && row(event.target)) event.preventDefault();
}, true);
window.addEventListener('auxclick', (event) => {
  if (event.button !== 1) return;
  const el = row(event.target);
  if (el) open(event, el);
}, true);
window.addEventListener('contextmenu', (event) => {
  const el = row(event.target);
  if (!el) return;
  window.__otMenuReturn = document.activeElement && document.activeElement !== document.body
    ? document.activeElement : (el.matches('button, [tabindex]') ? el : el.querySelector('button, [tabindex]'));
  if (el.dataset.tabMenu === 'own') return;
  event.preventDefault();
  event.stopImmediatePropagation();
  dioxus.send(['menu', el.dataset.tab, event.clientX, event.clientY]);
}, true);
// The keyboard's way to the menu: a right-click under the focused element.
window.addEventListener('keydown', (event) => {
  const key = event.key === 'ContextMenu'
    || (event.key === 'F10' && event.shiftKey && !event.metaKey && !event.ctrlKey && !event.altKey);
  if (!key) return;
  const focused = document.activeElement;
  const el = row(focused);
  if (!el) return;
  event.preventDefault();
  event.stopImmediatePropagation();
  // A focused control drawn with no box (a row's hidden checkbox) places the menu by the row.
  let r = focused.getBoundingClientRect();
  if (r.width === 0 || r.height === 0) r = el.getBoundingClientRect();
  focused.dispatchEvent(new MouseEvent('contextmenu', {
    bubbles: true, cancelable: true, view: window,
    clientX: r.left + Math.min(16, r.width / 2), clientY: r.bottom,
  }));
}, true);
await new Promise(() => {});
"#;

/// Keeps a menu that was opened at the pointer inside the window, and gives its first item the
/// keyboard. An item that opens a submenu inside it makes it taller, so it moves up again then.
const FIT_MENU: &str = r"
requestAnimationFrame(() => {
  const menu = document.querySelector('.context-menu:not([data-fit])');
  if (!menu) return;
  menu.dataset.fit = '1';
  const r = menu.getBoundingClientRect();
  const margin = 8;
  // An on-screen keyboard covers the page without resizing it.
  const view = window.visualViewport;
  const floor = () => Math.min(window.innerHeight, view ? view.height * view.scale : Infinity) - margin;
  if (r.right > window.innerWidth - margin) {
    menu.style.left = Math.max(margin, window.innerWidth - margin - r.width) + 'px';
  }
  // No room below: above the point when it fits there, else as low as the window allows.
  if (r.bottom > floor()) {
    const above = r.top - r.height;
    const top = above >= margin ? above : Math.max(margin, floor() - r.height);
    menu.style.top = top + 'px';
  }
  if (!menu.dataset.keepFocus) menu.querySelector('[role=menuitem]:not(:disabled)')?.focus();
  new ResizeObserver(() => {
    const now = menu.getBoundingClientRect();
    if (now.bottom > floor()) {
      menu.style.top = Math.max(margin, floor() - now.height) + 'px';
    }
  }).observe(menu);
});
";

/// Moves the keyboard to the next (`1`) or previous (`-1`) item of the open menu, wrapping.
fn step_focus(delta: i32) {
    document::eval(&format!(
        "const items = [...document.querySelectorAll('.context-menu [role^=menuitem]:not(:disabled)')];
         if (items.length) {{
           const at = items.indexOf(document.activeElement);
           const next = at < 0 ? 0 : (at + ({delta}) + items.length) % items.length;
           items[next].focus();
         }}"
    ));
}

/// Gives the keyboard back to what had it before the menu opened.
pub(crate) fn return_focus() {
    document::eval(
        "requestAnimationFrame(() => { const el = window.__otMenuReturn; window.__otMenuReturn = null; if (el && el.isConnected) el.focus(); });",
    );
}

/// The `data-tab` value of an element that sends `intent`: empty when the intent opens nothing a
/// tab can be on.
pub(crate) fn tab_attr(intent: &Intent) -> String {
    intent.tab_target().map(|t| encode(&t)).unwrap_or_default()
}

fn section_name(tab: Tab) -> &'static str {
    match tab {
        Tab::Plans => "plans",
        Tab::Loops => "loops",
        Tab::Chats => "chats",
        Tab::Automations => "automations",
        Tab::Projects => "projects",
        Tab::Repositories => "repositories",
        Tab::Skills => "skills",
        Tab::Issues => "issues",
        Tab::PullRequests => "pull-requests",
        Tab::Search => "search",
        Tab::Usage => "usage",
        Tab::Settings => "settings",
    }
}

fn encode(target: &TabTarget) -> String {
    let number_text = match target {
        TabTarget::PullRequest { number, .. } => number.to_string(),
        _ => String::new(),
    };
    let parts: Vec<&str> = match target {
        TabTarget::Section { tab } => vec!["section", section_name(*tab)],
        TabTarget::Plan { plan_id } => vec!["plan", plan_id],
        TabTarget::Task { plan_id, task_id } => vec!["task", plan_id, task_id],
        TabTarget::Run { plan_id, run_id } => {
            let mut parts = vec!["run", plan_id.as_str()];
            parts.extend(run_id.as_deref());
            parts
        }
        TabTarget::Thread { chat_id } => {
            let mut parts = vec!["thread"];
            parts.extend(chat_id.as_deref());
            parts
        }
        TabTarget::Automation { automation_id } => vec!["automation", automation_id],
        TabTarget::AutomationRun {
            automation_id,
            run_id,
        } => vec!["automation-run", automation_id, run_id],
        TabTarget::Loop { stack_id } => vec!["loop", stack_id],
        TabTarget::Project { project_id } => vec!["project", project_id],
        TabTarget::Repository { repository_id } => vec!["repository", repository_id],
        TabTarget::Skill { name } => vec!["skill", name],
        TabTarget::Issue { repository_id, key } => vec!["issue", repository_id, key],
        TabTarget::PullRequest { repository_id, .. } => {
            vec!["pull-request", repository_id, number_text.as_str()]
        }
        TabTarget::ListedIssue { key } => vec!["listed-issue", key],
        TabTarget::Reference { id } => vec!["reference", id],
        TabTarget::Link { url } => vec!["link", url],
        TabTarget::Browser { page_id } => vec!["browser", page_id],
    };
    serde_json::to_string(&parts).unwrap_or_default()
}

fn decode(text: &str) -> Option<TabTarget> {
    let parts: Vec<String> = serde_json::from_str(text).ok()?;
    let mut parts = parts.into_iter();
    let kind = parts.next()?;
    let mut next = || parts.next();
    Some(match kind.as_str() {
        "section" => {
            let name = next()?;
            let tab = Tab::ORDER
                .into_iter()
                .find(|tab| section_name(*tab) == name)?;
            TabTarget::Section { tab }
        }
        "plan" => TabTarget::Plan { plan_id: next()? },
        "task" => TabTarget::Task {
            plan_id: next()?,
            task_id: next()?,
        },
        "run" => TabTarget::Run {
            plan_id: next()?,
            run_id: next(),
        },
        "thread" => TabTarget::Thread { chat_id: next() },
        "automation" => TabTarget::Automation {
            automation_id: next()?,
        },
        "automation-run" => TabTarget::AutomationRun {
            automation_id: next()?,
            run_id: next()?,
        },
        "loop" => TabTarget::Loop { stack_id: next()? },
        "project" => TabTarget::Project {
            project_id: next()?,
        },
        "repository" => TabTarget::Repository {
            repository_id: next()?,
        },
        "skill" => TabTarget::Skill { name: next()? },
        "issue" => TabTarget::Issue {
            repository_id: next()?,
            key: next()?,
        },
        "pull-request" => TabTarget::PullRequest {
            repository_id: next()?,
            number: next()?.parse().ok()?,
        },
        "listed-issue" => TabTarget::ListedIssue { key: next()? },
        "reference" => TabTarget::Reference { id: next()? },
        "link" => TabTarget::Link { url: next()? },
        "browser" => TabTarget::Browser { page_id: next()? },
        _ => return None,
    })
}

/// The intent that opens `target` in place (the menu's Open): what the element itself sends on
/// a plain click.
fn open_here(target: &TabTarget) -> Option<Intent> {
    Some(match target.clone() {
        TabTarget::Section { tab } => Intent::OpenTab { tab },
        TabTarget::Plan { plan_id } => Intent::OpenPlan { plan_id },
        TabTarget::Task { plan_id, task_id } => Intent::OpenTask { plan_id, task_id },
        TabTarget::Run { plan_id, run_id } => Intent::OpenRun { plan_id, run_id },
        TabTarget::Thread { chat_id } => Intent::OpenChat { chat_id },
        TabTarget::Automation { automation_id } => Intent::OpenAutomation { automation_id },
        TabTarget::AutomationRun {
            automation_id,
            run_id,
        } => Intent::OpenAutomationRun {
            automation_id,
            run_id,
        },
        TabTarget::Loop { stack_id } => Intent::Loops {
            input: LoopsInput::SelectStack { stack_id },
        },
        TabTarget::Project { project_id } => Intent::OpenProject { project_id },
        TabTarget::Repository { repository_id } => Intent::OpenRepository { repository_id },
        TabTarget::Skill { name } => Intent::SkillLibrary {
            input: SkillLibraryInput::Open { name },
        },
        TabTarget::Issue { repository_id, key } => Intent::OpenLinkedIssue { repository_id, key },
        TabTarget::PullRequest {
            repository_id,
            number,
        } => Intent::OpenPullRequest {
            repository_id,
            number,
        },
        TabTarget::ListedIssue { key } => Intent::Issues {
            input: IssuesInput::OpenIssue { key },
        },
        TabTarget::Reference { id } => Intent::OpenReference { id },
        TabTarget::Link { url } => Intent::OpenChat {
            chat_id: Some(ot_app_core::chat_ref::parse_chat_link(&url)?.to_string()),
        },
        // A Browser page opens only as a tab of its own.
        TabTarget::Browser { .. } => return None,
    })
}

/// Opens `target` in a tab behind the active one.
fn open_in_new_tab(target: TabTarget) {
    send(Intent::WindowTab {
        input: WindowTabInput::Open {
            target,
            background: true,
        },
    });
}

/// Opens `target` in a new window (alone, a background tab).
fn open_in_new_window(target: TabTarget) {
    send(Intent::OpenInNewWindow { target });
}

/// The shared row menu, open at a point.
#[derive(Clone, PartialEq)]
struct OpenMenu {
    target: TabTarget,
    x: f64,
    y: f64,
}

/// Installs the window listener and draws the shared row menu while one is open. Mounted once, in
/// the shell.
#[component]
pub(crate) fn RowMenuHost() -> Element {
    let mut menu = use_signal(|| None::<OpenMenu>);
    use_future(move || async move {
        let mut listener = document::eval(TAB_LISTENER);
        while let Ok((kind, target, x, y)) = listener.recv::<(String, String, f64, f64)>().await {
            let Some(target) = decode(&target) else {
                continue;
            };
            match kind.as_str() {
                "tab" => open_in_new_tab(target),
                "window" => open_in_new_window(target),
                "menu" => menu.set(Some(OpenMenu { target, x, y })),
                _ => {}
            }
        }
    });
    let Some(open) = menu() else {
        return rsx! {};
    };
    let close = move |()| {
        menu.set(None);
        return_focus();
    };
    rsx! {
        ContextMenu {
            key: "{open.x},{open.y}",
            x: open.x,
            y: open.y,
            on_close: close,
            OpenItems { target: open.target.clone(), on_done: close }
        }
    }
}

/// A menu at a point of the window (a right-click's pointer), over a backdrop that closes it on a
/// click. Escape and Tab close it too; the arrow keys, Home and End move between its items.
/// With `keep_focus` the keyboard stays where it is, so a phone's on-screen one stays up.
#[component]
pub(crate) fn ContextMenu(
    x: f64,
    y: f64,
    on_close: EventHandler<()>,
    #[props(default)] keep_focus: bool,
    children: Element,
) -> Element {
    let hold = move |event: MouseEvent| {
        if keep_focus {
            event.prevent_default();
        }
    };
    rsx! {
        div {
            class: "menu-backdrop",
            onmousedown: hold,
            onclick: move |event: MouseEvent| {
                event.stop_propagation();
                on_close.call(());
            },
            oncontextmenu: move |event: MouseEvent| {
                event.prevent_default();
                event.stop_propagation();
                on_close.call(());
            },
        }
        div {
            class: "menu context-menu",
            role: "menu",
            style: "left: {x}px; top: {y}px;",
            "data-keep-focus": keep_focus.then_some("1"),
            onmousedown: hold,
            onmounted: move |_| {
                document::eval(FIT_MENU);
            },
            onclick: move |event: MouseEvent| event.stop_propagation(),
            oncontextmenu: move |event: MouseEvent| {
                event.prevent_default();
                event.stop_propagation();
            },
            onkeydown: move |event: KeyboardEvent| {
                match event.key() {
                    Key::Escape | Key::Tab => {
                        event.prevent_default();
                        event.stop_propagation();
                        on_close.call(());
                    }
                    Key::ArrowDown => {
                        event.prevent_default();
                        step_focus(1);
                    }
                    Key::ArrowUp => {
                        event.prevent_default();
                        step_focus(-1);
                    }
                    Key::Home => {
                        event.prevent_default();
                        document::eval(
                            "document.querySelector('.context-menu [role^=menuitem]:not(:disabled)')?.focus();",
                        );
                    }
                    Key::End => {
                        event.prevent_default();
                        document::eval(
                            "[...document.querySelectorAll('.context-menu [role^=menuitem]:not(:disabled)')].pop()?.focus();",
                        );
                    }
                    _ => {}
                }
            },
            {children}
        }
    }
}

/// The menu's Open, Open in New Tab and, in an app with several windows, Open in New Window items
/// for `target`. `on_done` closes the menu.
#[component]
pub(crate) fn OpenItems(target: TabTarget, on_done: EventHandler<()>) -> Element {
    let here = open_here(&target);
    let new_tab = crate::shortcuts::tab_key_hint("Click");
    let new_window = crate::shortcuts::window_key_hint("Click");
    let windows = try_use_context::<crate::AppWindow>().is_some();
    let window_target = target.clone();
    rsx! {
        button {
            role: "menuitem",
            disabled: here.is_none(),
            onclick: move |_| {
                on_done.call(());
                if let Some(intent) = here.clone() {
                    send(intent);
                }
            },
            span { class: "menu-label", "Open" }
        }
        button {
            role: "menuitem",
            onclick: move |_| {
                on_done.call(());
                open_in_new_tab(target.clone());
            },
            span { class: "menu-label", "Open in New Tab" }
            span { class: "menu-shortcut", "{new_tab}" }
        }
        if windows {
            button {
                role: "menuitem",
                onclick: move |_| {
                    on_done.call(());
                    open_in_new_window(window_target.clone());
                },
                span { class: "menu-label", "Open in New Window" }
                span { class: "menu-shortcut", "{new_window}" }
            }
        }
    }
}

/// Open and Open in New Tab for `intent`, when it can open in a tab; nothing otherwise. For a row
/// that draws its own menu (`data-tab-menu="own"`).
#[component]
pub(crate) fn OpenItemsFor(intent: Intent, on_done: EventHandler<()>) -> Element {
    match intent.tab_target() {
        Some(target) => rsx! {
            OpenItems { target, on_done }
            hr {}
        },
        None => rsx! {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_target_survives_the_attribute() {
        let targets = [
            TabTarget::Section { tab: Tab::Loops },
            TabTarget::Plan {
                plan_id: "p".into(),
            },
            TabTarget::Task {
                plan_id: "p".into(),
                task_id: "t".into(),
            },
            TabTarget::Run {
                plan_id: "p".into(),
                run_id: None,
            },
            TabTarget::Run {
                plan_id: "p".into(),
                run_id: Some("r".into()),
            },
            TabTarget::Thread { chat_id: None },
            TabTarget::Thread {
                chat_id: Some("c".into()),
            },
            TabTarget::Automation {
                automation_id: "s".into(),
            },
            TabTarget::Loop {
                stack_id: "l:1".into(),
            },
            TabTarget::Project {
                project_id: "p".into(),
            },
            TabTarget::Repository {
                repository_id: "r".into(),
            },
            TabTarget::Skill {
                name: "a \"quoted\" name".into(),
            },
            TabTarget::Issue {
                repository_id: "r".into(),
                key: "ABC-1".into(),
            },
            TabTarget::ListedIssue { key: "#4".into() },
            TabTarget::Reference { id: "x".into() },
            TabTarget::Link {
                url: "openthrottle://chat/x".into(),
            },
        ];
        for target in targets {
            assert_eq!(decode(&encode(&target)), Some(target));
        }
    }

    #[test]
    fn open_here_sends_what_the_row_sends() {
        let intents = [
            Intent::OpenTab { tab: Tab::Plans },
            Intent::OpenPlan {
                plan_id: "p".into(),
            },
            Intent::OpenChat {
                chat_id: Some("c".into()),
            },
            Intent::Loops {
                input: LoopsInput::SelectStack {
                    stack_id: "s".into(),
                },
            },
            Intent::Issues {
                input: IssuesInput::OpenIssue { key: "k".into() },
            },
        ];
        for intent in intents {
            let target = intent.tab_target().expect("a target");
            assert_eq!(open_here(&target), Some(intent));
        }
    }

    #[test]
    fn an_intent_with_no_target_has_an_empty_attribute() {
        assert_eq!(tab_attr(&Intent::OpenTab { tab: Tab::Settings }), "");
        assert_eq!(decode("[\"nope\"]"), None);
        assert_eq!(decode("garbage"), None);
    }
}
