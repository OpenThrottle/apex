//! The chrome around every screen: tabs (sidebar wide, bottom bar narrow), header, banners.

use dioxus::prelude::*;
use ot_app_core::{
    AppView, ChangesInput, ConnectionAction, ConnectionView, Control, Intent, LivePlanView,
    LiveThreadView, PrimaryActionView, RouteToolbarView, ScreenProblem, ScreenView,
    SettingsPageEntry, StepDirection, Tab, TabEntry, Tone, ToolbarActionView, ToolbarMenuView,
    WidthClass,
};

use crate::chat::ChatScreen;
use crate::chat_list::{ChatListScreen, open_chat};
use crate::common::{Banner, Dot, Icon, Pill, Wide, control_tooltip, send};
use crate::drawer::{Drawer, DrawerSheet};
use crate::scheduled::ScheduledLayout;
use crate::stepper::Stepper;
use crate::{
    commander, detail, issues, plans, projects, repositories, run, search, settings, task, usage,
};
use ot_app_core::{ChatListView, ChatView};

/// Tells the page's width class (the `700px` breakpoint of `app.css`) to Rust.
const WIDE_LISTENER: &str = r"
const query = window.matchMedia('(min-width: 701px)');
dioxus.send(query.matches);
query.addEventListener('change', (event) => dioxus.send(event.matches));
await new Promise(() => {});
";

/// Tells the page when it has room for three columns (the `Roomy` context).
const ROOMY_LISTENER: &str = r"
const query = window.matchMedia('(min-width: 1100px)');
dioxus.send(query.matches);
query.addEventListener('change', (event) => dioxus.send(event.matches));
await new Promise(() => {});
";

/// Cmd/Ctrl+N, Cmd/Ctrl+Shift+M, Esc, the history keys (Cmd+Left/Right on macOS,
/// Alt+Left/Right elsewhere) and, on the task screen, the plain left and right arrows (and K and J),
/// which the
/// page reports and `Hotkeys` acts on. The history keys are left alone in text fields and the
/// palette, where they move the caret, and when the history has nowhere to go (`window.otHistory`,
/// which `Hotkeys` keeps current). The task screen's keys are plain presses outside any text field,
/// with the commander closed; the screen's `data-step-*` attributes say whether an arrow has
/// somewhere to go, so a key that does nothing keeps its default (scrolling). The changes review's
/// K and J (and V, Mark looked at) follow the same rule (`data-review-keys`); Esc then closes the review before it would
/// stop a turn. The same script recognises a two-finger horizontal trackpad swipe and reports it as
/// `history-back` / `history-forward`, drawing the edge indicator while it is pulled; it leaves the
/// scroll alone while a modal surface is open, when the history cannot move that way, or when
/// something under the pointer can still scroll in that direction. On touch (iOS) a swipe in from
/// the left or right edge does the same, committing on release past the same distance.
const KEY_LISTENER: &str = r"
const mac = /Mac|iPhone|iPad/.test(navigator.platform);
const editing = (target) => target && (target.isContentEditable ||
  (target.closest && target.closest('input, textarea, select, [contenteditable]:not([contenteditable=false]), .cmd-panel')));
const typing = (target) => target && target.closest
  && target.closest('input, textarea, select, [contenteditable]:not([contenteditable=false])');
document.addEventListener('keydown', (event) => {
  // Keys typed into a terminal are the terminal's (Esc, the arrows, Cmd/Alt chords included).
  if (event.target.closest && event.target.closest('.xterm')) return;
  // Esc in a dialog (the rewind dialog among them) closes that dialog, nothing else: not the
  // changes review, the inspector, the dock, a turn. The dialog's own handler does the closing.
  if (event.key === 'Escape' && document.querySelector('.modal-overlay')) return;
  // Esc on a toast's button dismisses that toast (the toast's own handler), nothing else.
  if (event.key === 'Escape' && event.target.closest && event.target.closest('.toasts')) return;
  const plain = !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey;
  // The inspector's sheet is over the plan or task: Esc closes it before anything else.
  if (plain && event.key === 'Escape' && document.querySelector('.drawer.inspector.sheet')
      && !document.querySelector('.cmd-panel')) {
    event.preventDefault();
    dioxus.send('inspector');
    return;
  }
  // Esc in the plan chat dock (or with its sheet open) folds the dock, never leaves the screen.
  if (plain && event.key === 'Escape' && !document.querySelector('.cmd-panel')
      && ((event.target.closest && event.target.closest('.dock')) || document.querySelector('.dock.sheet'))) {
    event.preventDefault();
    dioxus.send('dock');
    return;
  }
  const task = document.querySelector('[data-task-keys]');
  if (task && plain && !typing(event.target) && !document.querySelector('.cmd-panel')) {
    // K and J step like the arrows (the inspector lists them), unless a field has the keyboard.
    const step = { ArrowLeft: 'previous', ArrowRight: 'next', k: 'previous', j: 'next' }[event.key];
    if (step && task.dataset['step' + step[0].toUpperCase() + step.slice(1)] === 'true') {
      event.preventDefault();
      dioxus.send(step);
      return;
    }
    if (event.key === 'Escape') {
      event.preventDefault();
      dioxus.send('back');
      return;
    }
  }
  // The changes review (wide): K and J step to the previous and next file, unless a field has the
  // keyboard. `data-step-*` say whether there is a file that way.
  const review = document.querySelector('[data-review-keys]');
  if (review && plain && !typing(event.target) && !document.querySelector('.cmd-panel')) {
    if (event.key.toLowerCase() === 'v' && review.dataset.canMark === 'true') {
      event.preventDefault();
      dioxus.send('file-mark');
      return;
    }
    const step = { k: 'previous', j: 'next' }[event.key];
    if (step && review.dataset['step' + step[0].toUpperCase() + step.slice(1)] === 'true') {
      event.preventDefault();
      dioxus.send('file-' + step);
      return;
    }
  }
  const arrow = event.key === 'ArrowLeft' ? 'back' : event.key === 'ArrowRight' ? 'forward' : null;
  const history = mac
    ? event.metaKey && !event.ctrlKey && !event.altKey
    : event.altKey && !event.ctrlKey && !event.metaKey;
  if (arrow && history && !event.shiftKey) {
    const can = window.otHistory || {};
    if (can[arrow] && !editing(event.target)) {
      event.preventDefault();
      dioxus.send('history-' + arrow);
    }
  } else if ((event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'n') {
    event.preventDefault();
    dioxus.send('new');
  } else if ((event.metaKey || event.ctrlKey) && !event.altKey && event.shiftKey && event.key.toLowerCase() === 'm') {
    event.preventDefault();
    dioxus.send('dictate');
  } else if (event.key === 'Escape' && !(event.target.closest && event.target.closest('.rename-input, .cmd-panel, .perm-card'))) {
    dioxus.send('stop');
  }
});

// Two-finger horizontal swipe walks the history, like Cmd+Left/Right: fingers moving right go back,
// moving left go forward. Thresholds (kept equal by hand with the macOS app's recogniser):
const SWIPE_LOCK_DISTANCE = 8; // px of travel before the gesture's axis is decided
const SWIPE_AXIS_RATIO = 1.5; // horizontal only when |dx| > ratio * |dy| at the lock
const SWIPE_COMMIT_DISTANCE = 120; // px of horizontal travel that commits the step
const SWIPE_GESTURE_GAP_MS = 180; // a pause this long in wheel events ends the gesture
// A modal surface (the commander, a dialog, a sheet, an open menu) takes no swipe.
const modalOpen = () => document.querySelector(
  '.cmd-panel, .modal-overlay, .drawer-backdrop, .menu-backdrop, .dock.sheet');
// Whether something under the pointer can still scroll that way (a code block, a table, the diff),
// so the swipe leaves the scroll alone. The terminal keeps its wheel events, like its keys.
const scrollsToward = (target, back) => {
  for (let el = target instanceof Element ? target : target && target.parentElement; el; el = el.parentElement) {
    if (el.classList.contains('xterm')) return true;
    const max = el.scrollWidth - el.clientWidth;
    if (max < 1) continue;
    const overflow = getComputedStyle(el).overflowX;
    if (el !== document.scrollingElement && overflow !== 'auto' && overflow !== 'scroll' && overflow !== 'overlay') continue;
    if (back ? el.scrollLeft > 0 : el.scrollLeft < max - 1) return true;
  }
  return false;
};
// The edge indicator: a chevron that slides in from the edge being pulled from and fills with the
// swipe's progress (`.swipe-edge` in app.css). Made on first use.
let swipeEdge = null;
const showSwipeEdge = (back) => {
  if (!swipeEdge) {
    swipeEdge = document.createElement('div');
    swipeEdge.className = 'swipe-edge';
    swipeEdge.setAttribute('aria-hidden', 'true');
    swipeEdge.innerHTML = `<svg viewBox='0 0 24 24'><path d='M15 6l-6 6 6 6'/></svg>`;
    document.body.appendChild(swipeEdge);
  }
  swipeEdge.style.setProperty('--swipe-progress', '0');
  swipeEdge.classList.remove('armed');
  swipeEdge.classList.toggle('forward', !back);
  swipeEdge.classList.add('shown');
};
// One gesture: 'pending' until its axis locks, then 'ignored', 'swiping' or (once it has sent its
// one step) 'done'. It lasts until the wheel events pause, so the momentum tail after the fingers
// lift stays part of it and never starts a second step.
let swipe = null;
let swipeTimer = 0;
const endSwipe = () => {
  swipe = null;
  if (swipeEdge) swipeEdge.classList.remove('shown', 'armed');
};
document.addEventListener('wheel', (event) => {
  clearTimeout(swipeTimer);
  swipeTimer = setTimeout(endSwipe, SWIPE_GESTURE_GAP_MS);
  if (!swipe) swipe = { state: 'pending', dx: 0, dy: 0, back: false };
  if (swipe.state === 'ignored') return;
  if (swipe.state === 'done') {
    event.preventDefault();
    return;
  }
  // Pinch (ctrlKey) and line- or page-based wheels (a mouse) are never a swipe.
  if (event.ctrlKey || event.deltaMode !== 0) {
    swipe.state = 'ignored';
    return;
  }
  swipe.dx += event.deltaX;
  swipe.dy += event.deltaY;
  if (swipe.state === 'pending') {
    if (Math.abs(swipe.dx) + Math.abs(swipe.dy) < SWIPE_LOCK_DISTANCE) return;
    const back = swipe.dx < 0;
    const can = window.otHistory || {};
    if (Math.abs(swipe.dx) <= SWIPE_AXIS_RATIO * Math.abs(swipe.dy) || !can[back ? 'back' : 'forward']
        || modalOpen() || scrollsToward(event.target, back)) {
      swipe.state = 'ignored';
      return;
    }
    swipe.state = 'swiping';
    swipe.back = back;
    showSwipeEdge(back);
  }
  event.preventDefault();
  const pulled = Math.max(0, swipe.back ? -swipe.dx : swipe.dx);
  const progress = Math.min(1, pulled / SWIPE_COMMIT_DISTANCE);
  swipeEdge.style.setProperty('--swipe-progress', String(progress));
  if (progress >= 1) {
    swipe.state = 'done';
    swipeEdge.classList.add('armed');
    dioxus.send('history-' + (swipe.back ? 'back' : 'forward'));
  }
}, { passive: false });

// Touch (the iOS app): a one-finger swipe in from the left edge goes back, from the right edge
// forward. Unlike the trackpad it commits on release, past the same commit distance, and cancels
// short of it. It starts only inside the edge strip, so drags elsewhere (and the terminal's) are
// the content's; a vertical drag that starts in the strip locks vertical and scrolls as before.
const SWIPE_EDGE_STRIP = 20; // px from the screen edge a touch swipe must start within
let edgeSwipe = null;
const endEdgeSwipe = () => {
  edgeSwipe = null;
  if (swipeEdge) swipeEdge.classList.remove('shown', 'armed');
};
document.addEventListener('touchstart', (event) => {
  edgeSwipe = null;
  if (event.touches.length !== 1) return;
  const touch = event.touches[0];
  const back = touch.clientX <= SWIPE_EDGE_STRIP;
  if (!back && touch.clientX < window.innerWidth - SWIPE_EDGE_STRIP) return;
  const can = window.otHistory || {};
  if (!can[back ? 'back' : 'forward'] || modalOpen()
      || (event.target.closest && event.target.closest('.xterm'))) return;
  edgeSwipe = { state: 'pending', back, x: touch.clientX, y: touch.clientY, progress: 0 };
}, { passive: true });
document.addEventListener('touchmove', (event) => {
  if (!edgeSwipe) return;
  if (event.touches.length !== 1) {
    endEdgeSwipe();
    return;
  }
  const touch = event.touches[0];
  const dx = touch.clientX - edgeSwipe.x;
  const dy = touch.clientY - edgeSwipe.y;
  if (edgeSwipe.state === 'pending') {
    if (Math.abs(dx) + Math.abs(dy) < SWIPE_LOCK_DISTANCE) return;
    // Horizontal, and inward from the edge it started at; anything else is the content's.
    if (Math.abs(dx) <= SWIPE_AXIS_RATIO * Math.abs(dy) || (edgeSwipe.back ? dx <= 0 : dx >= 0)) {
      edgeSwipe = null;
      return;
    }
    edgeSwipe.state = 'swiping';
    showSwipeEdge(edgeSwipe.back);
  }
  event.preventDefault();
  const pulled = Math.max(0, edgeSwipe.back ? dx : -dx);
  edgeSwipe.progress = Math.min(1, pulled / SWIPE_COMMIT_DISTANCE);
  swipeEdge.style.setProperty('--swipe-progress', String(edgeSwipe.progress));
  swipeEdge.classList.toggle('armed', edgeSwipe.progress >= 1);
}, { passive: false });
document.addEventListener('touchend', () => {
  if (edgeSwipe && edgeSwipe.state === 'swiping' && edgeSwipe.progress >= 1) {
    dioxus.send('history-' + (edgeSwipe.back ? 'back' : 'forward'));
  }
  endEdgeSwipe();
});
document.addEventListener('touchcancel', endEdgeSwipe);
await new Promise(() => {});
";

const ICON_SIDEBAR: &str = "M3 5h18v14H3zM9 5v14";
const ICON_DRAWER: &str = "M3 5h18v14H3zM15 5v14";

#[derive(Clone, Default)]
struct HotkeyFlags {
    /// The history keys go back and forward.
    can_history_back: bool,
    can_history_forward: bool,
    /// Cmd/Ctrl+N starts a chat.
    can_new: bool,
    /// Esc stops the running turn.
    can_stop: bool,
    /// The drawer is a sheet over the chat, so Esc closes it instead of stopping the turn.
    sheet_open: bool,
    /// The task screen is showing: ← / → step along its plan (app-core resolves where to, from the
    /// task on screen) and Esc goes back to the plan.
    on_task: bool,
    /// Cmd/Ctrl+Shift+M starts or finishes dictation into the composer.
    can_dictate: bool,
    /// The changes review is showing beside the conversation: K and J step through its files and
    /// Esc closes it, before it would stop a running turn (the toolbar's Stop still does).
    review_open: bool,
    /// The plan chat dock is expanded: Esc in it collapses it.
    dock_expanded: bool,
}

/// Keyboard shortcuts, app-wide: the history keys everywhere, the chat keys on the Chats tab and
/// the arrows and Esc on the task screen. Draws nothing; the view says whether each applies.
#[component]
fn Hotkeys(
    can_history_back: bool,
    can_history_forward: bool,
    can_new: bool,
    can_stop: bool,
    sheet_open: bool,
    on_task: bool,
    can_dictate: bool,
    review_open: bool,
    dock_expanded: bool,
) -> Element {
    let flags = use_hook(|| std::rc::Rc::new(std::cell::RefCell::new(HotkeyFlags::default())));
    flags.replace(HotkeyFlags {
        can_history_back,
        can_history_forward,
        can_new,
        can_stop,
        sheet_open,
        on_task,
        can_dictate,
        review_open,
        dock_expanded,
    });
    // The page only takes the history keys from the caret when they would do something.
    use_effect(use_reactive!(|(can_history_back, can_history_forward)| {
        document::eval(&format!(
            "window.otHistory = {{ back: {can_history_back}, forward: {can_history_forward} }};"
        ));
    }));
    use_future(move || {
        let flags = flags.clone();
        async move {
            let mut listener = document::eval(KEY_LISTENER);
            while let Ok(key) = listener.recv::<String>().await {
                let flags = flags.borrow().clone();
                match key.as_str() {
                    "history-back" if flags.can_history_back => send(Intent::HistoryBack),
                    "history-forward" if flags.can_history_forward => {
                        send(Intent::HistoryForward);
                    }
                    "new" if flags.can_new => open_chat(None),
                    "stop" if flags.sheet_open => send(Intent::ToggleChatDrawer),
                    "stop" if flags.review_open => send(Intent::Changes {
                        input: ChangesInput::SetOpen { open: false },
                    }),
                    "stop" if flags.can_stop => send(Intent::StopChat),
                    "file-previous" if flags.review_open => send(Intent::Changes {
                        input: ChangesInput::StepFile {
                            direction: StepDirection::Previous,
                        },
                    }),
                    "file-mark" if flags.review_open => send(Intent::Changes {
                        input: ChangesInput::ToggleSelectedLookedAt,
                    }),
                    "file-next" if flags.review_open => send(Intent::Changes {
                        input: ChangesInput::StepFile {
                            direction: StepDirection::Next,
                        },
                    }),
                    "previous" if flags.on_task => send(Intent::StepTask {
                        direction: StepDirection::Previous,
                    }),
                    "next" if flags.on_task => send(Intent::StepTask {
                        direction: StepDirection::Next,
                    }),
                    "back" if flags.on_task => send(Intent::Back),
                    "inspector" => send(Intent::ToggleInspector),
                    "dock" if flags.dock_expanded => {
                        send(Intent::SetChatDockExpanded { expanded: false });
                    }
                    "dictate" if flags.can_dictate => send(Intent::ToggleDictation),
                    _ => {}
                }
            }
        }
    });
    rsx! {}
}

/// The Chats tab: the list as a page of its own, or one conversation on its own screen (Back
/// returns to the list). The row `.chats` leaves room for a right-hand panel beside either.
#[component]
fn ChatsLayout(list: Option<ChatListView>, chat: Option<ChatView>, online: bool) -> Element {
    let wide: Wide = use_context();
    let wide = wide.0();
    rsx! {
        div { class: if wide { "chats wide" } else { "chats" },
            if let Some(list) = list {
                ChatListScreen { view: list }
            } else if let Some(view) = chat {
                div { class: "chat-pane",
                    ChatScreen { view: view.clone(), online }
                }
                if view.drawer_open && let Some(drawer) = view.drawer {
                    if wide {
                        aside { class: "drawer", aria_label: "Session details",
                            Drawer { view: drawer, sheet: false, copy: view.copy_actions.clone() }
                        }
                    } else {
                        DrawerSheet { view: drawer, copy: view.copy_actions.clone() }
                    }
                }
            }
        }
    }
}

#[component]
pub fn Shell(view: AppView) -> Element {
    let on_schedules = matches!(
        view.screen,
        ScreenView::Scheduled { .. }
            | ScreenView::ScheduleDetail { .. }
            | ScreenView::ScheduleEditor { .. }
    );
    let mut wide = use_signal(|| true);
    use_context_provider(|| Wide(wide));
    let mut roomy = use_signal(|| true);
    use_context_provider(|| crate::common::Roomy(roomy));
    use_future(move || async move {
        let mut listener = document::eval(ROOMY_LISTENER);
        while let Ok(now) = listener.recv::<bool>().await {
            roomy.set(now);
        }
    });
    use_effect(|| {
        document::eval(crate::common::PAN_SCRIPT);
    });
    use_future(move || async move {
        let mut listener = document::eval(WIDE_LISTENER);
        while let Ok(now) = listener.recv::<bool>().await {
            wide.set(now);
            send(Intent::SetWidthClass {
                width: if now {
                    WidthClass::Wide
                } else {
                    WidthClass::Narrow
                },
            });
        }
    });
    // The chat on screen, if any: a narrow window shows it only once opened.
    let shown = match &view.screen {
        ScreenView::Chat { view, .. } => Some(view),
        _ => None,
    };
    let (can_new, can_stop) = match &view.screen {
        ScreenView::ChatList { view, .. } => (view.can_write, false),
        ScreenView::Chat { view, list } => (list.can_write, view.can_stop),
        _ => (false, false),
    };
    let can_drawer = shown.is_some();
    let can_dictate = shown.is_some_and(|chat| {
        let dictation = &chat.composer.dictation;
        dictation.can_start || dictation.can_stop
    });
    let drawer_open = shown.is_some_and(|chat| chat.drawer_open);
    // A thread's toolbar rides on its chat view (the chat list and the other screens carry
    // theirs on the app view).
    let toolbar = view
        .toolbar
        .clone()
        .or_else(|| {
            shown
                .map(|chat| chat.toolbar.clone())
                .filter(|toolbar| !toolbar.is_empty())
        })
        // The open issue's title bar rides on the Issues view, with its status menu.
        .or_else(|| match &view.screen {
            ScreenView::Issues { view } => view.detail.as_ref().map(|_| view.toolbar.clone()),
            _ => None,
        });
    let toolbar_extra = match &view.screen {
        ScreenView::Issues { view } => view
            .detail
            .as_ref()
            .map(|detail| rsx! { issues::StatusMenu { menu: detail.status_menu.clone() } }),
        _ => None,
    };
    let review_open = wide() && shown.is_some_and(|chat| chat.changes.review.is_some());
    let sheet_open = !wide() && shown.is_some_and(|chat| chat.drawer_open && chat.drawer.is_some());
    let on_chats = matches!(
        view.screen,
        ScreenView::ChatList { .. } | ScreenView::Chat { .. }
    );
    let on_task = matches!(view.screen, ScreenView::TaskDetail { .. });
    let dock_expanded = match &view.screen {
        ScreenView::PlanDetail { view } => view.dock.expanded,
        ScreenView::TaskDetail { view } => view.dock.expanded,
        _ => false,
    };
    // A plan or task detail has an inspector: its own scroll column, so the content does not scroll.
    let inspector = match &view.screen {
        ScreenView::PlanDetail { view } => Some(view.inspector_open),
        ScreenView::TaskDetail { view } => Some(view.inspector_open),
        _ => None,
    };
    let on_issues = matches!(view.screen, ScreenView::Issues { .. });
    let on_projects = matches!(
        view.screen,
        ScreenView::Projects { .. } | ScreenView::ProjectDetail { .. }
    );
    let on_usage = matches!(view.screen, ScreenView::Usage { .. });
    let content_class = if on_chats
        || on_schedules
        || on_issues
        || on_projects
        || on_usage
        || inspector.is_some()
    {
        "content fill"
    } else {
        "content"
    };
    let online = view.connection.online;
    let loops = view.loops.clone();
    let commander = view.commander.clone();
    let toasts = view.toasts.clone();
    let toast_overflow = view.toast_overflow;
    // Which dock the page shows (and how tall it is by mode), so the toast inset is re-measured
    // when it changes and not on every push.
    let dock_key = match &view.screen {
        ScreenView::PlanDetail { view } => format!("plan:{}", view.dock.expanded),
        ScreenView::TaskDetail { view } => format!("task:{}", view.dock.expanded),
        _ => String::new(),
    };
    let terminal_panel = view.terminal_panel.clone();
    let app_class = if view.sidebar_hidden {
        "app sidebar-hidden"
    } else {
        "app"
    };
    rsx! {
        div { class: "{app_class}",
            commander::CommanderHotkey {}
            crate::shortcuts::ShortcutKeys { chords: view.action_chords.clone() }
            Hotkeys {
                can_history_back: view.can_go_history_back,
                can_history_forward: view.can_go_forward,
                can_new,
                can_stop,
                sheet_open,
                on_task,
                can_dictate,
                review_open,
                dock_expanded,
            }
            TabBar {
                selected: view.sidebar_tab,
                tabs: view.tabs.clone(),
                live_plans: view.live_plans.clone(),
                live_threads: view.live_threads.clone(),
                connection: view.connection.clone(),
                settings_pages: view.settings_pages.clone(),
                settings_expanded: view.settings_expanded,
            }
            div { class: "main",
                Header {
                    sidebar_hidden: view.sidebar_hidden,
                    title: view.title.clone(),
                    can_go_back: view.can_go_back,
                    connection: view.connection.clone(),
                    drawer: can_drawer.then_some(drawer_open),
                    inspector,
                    terminal_open: view.terminal_panel.open,
                    terminal_running: view.terminal_panel.running_count,
                    toolbar,
                    toolbar_extra,
                }
                ConnectionRow { problem: view.problem.clone(), connection: view.connection.clone() }
                div { class: "{content_class}", "data-pan": "",
                    match view.screen {
                        ScreenView::Plans { view } => rsx! { plans::PlansScreen { view, loops } },
                        ScreenView::PlanDetail { view } => rsx! { detail::DetailScreen { view, online, loops: loops.clone() } },
                        ScreenView::TaskDetail { view } => rsx! { task::TaskScreen { view, online } },
                        ScreenView::Run { view } => rsx! { run::RunScreen { view } },
                        ScreenView::Projects { view } => rsx! { projects::ProjectsScreen { view } },
                        ScreenView::ProjectDetail { view } => rsx! { projects::ProjectDetailScreen { view } },
                        ScreenView::ProjectEditor { view } => rsx! { projects::ProjectEditorScreen { view } },
                        ScreenView::Repositories { view } => rsx! { repositories::RepositoriesScreen { view } },
                        ScreenView::RepositoryDetail { view } => rsx! { repositories::RepositoryDetailScreen { view } },
                        ScreenView::Issues { view } => rsx! { issues::IssuesScreen { view } },
                        ScreenView::Search { view } => rsx! { search::SearchScreen { view } },
                        ScreenView::Usage { view } => rsx! { usage::UsageScreen { view } },
                        ScreenView::Loops => rsx! { crate::loops::LoopsScreen { view: loops.clone() } },
                        ScreenView::Settings { view } => rsx! { settings::SettingsScreen { view, loops: loops.clone() } },
                        ScreenView::ChatList { view, .. } => rsx! {
                            ChatsLayout { list: Some(view), chat: None, online }
                        },
                        ScreenView::Chat { view, .. } => rsx! {
                            ChatsLayout { list: None, chat: Some(view), online }
                        },
                        ScreenView::Scheduled { view } => rsx! {
                            ScheduledLayout {
                                list: view,
                                detail: None,
                                editor: None,
                                online,
                            }
                        },
                        ScreenView::ScheduleDetail { view, list } => rsx! {
                            ScheduledLayout {
                                list,
                                detail: Some(view),
                                editor: None,
                                online,
                            }
                        },
                        ScreenView::ScheduleEditor { view, list, detail } => rsx! {
                            ScheduledLayout { list, detail, editor: Some(view), online }
                        },
                    }
                }
                crate::terminal::TerminalPanel { panel: terminal_panel }
            }
            if let Some(view) = commander {
                commander::Commander { view }
            }
            crate::toasts::Toasts { toasts: toasts, overflow: toast_overflow, dock_key }
        }
    }
}

#[component]
fn Header(
    sidebar_hidden: bool,
    title: String,
    can_go_back: bool,
    connection: ConnectionView,
    drawer: Option<bool>,
    inspector: Option<bool>,
    terminal_open: bool,
    terminal_running: u32,
    /// A screen's route toolbar: breadcrumb, secondary actions and the primary action. The
    /// breadcrumb replaces the plain `title`; the plan detail supplies one.
    toolbar: Option<RouteToolbarView>,
    // A menu the screen draws in the toolbar, after its menus and before the primary action.
    toolbar_extra: Option<Element>,
) -> Element {
    let sidebar = if sidebar_hidden {
        Control::ShowSidebar
    } else {
        Control::HideSidebar
    };
    // A thread's toolbar has its own Terminal button, with the running count.
    let terminal_in_toolbar = toolbar.as_ref().is_some_and(|t| {
        t.secondary
            .iter()
            .any(|a| a.intent == Intent::ToggleTerminalPanel)
    });
    let details = if drawer == Some(true) {
        Control::HideSessionDetails
    } else {
        Control::ShowSessionDetails
    };
    rsx! {
        header { class: "header",
            button {
                class: "icon-btn sidebar-toggle",
                aria_label: sidebar.label(),
                aria_pressed: "{!sidebar_hidden}",
                title: control_tooltip(sidebar),
                onclick: move |_| crate::shortcuts::toggle_sidebar(),
                Icon { d: ICON_SIDEBAR }
            }
            if can_go_back {
                button { class: "back", aria_label: "Back", onclick: move |_| send(Intent::Back), "‹" }
            }
            if let Some(toolbar) = toolbar {
                RouteToolbar { toolbar, title, extra: toolbar_extra }
            } else {
                h1 { class: "title", "{title}" }
            }
            if let Some(open) = drawer {
                button {
                    class: if open { "icon-btn pressed" } else { "icon-btn" },
                    aria_label: details.label(),
                    aria_pressed: "{open}",
                    title: control_tooltip(details),
                    onclick: move |_| send(Intent::ToggleChatDrawer),
                    Icon { d: ICON_DRAWER }
                }
            }
            if let Some(open) = inspector {
                button {
                    class: if open { "icon-btn pressed" } else { "icon-btn" },
                    aria_label: if open { "Hide details" } else { "Show details" },
                    aria_pressed: "{open}",
                    title: if open { "Hide details" } else { "Show details" },
                    onclick: move |_| send(Intent::ToggleInspector),
                    Icon { d: ICON_DRAWER }
                }
            }
            if !terminal_in_toolbar {
              button {
                class: if terminal_open { "icon-btn pressed" } else { "icon-btn" },
                aria_label: if terminal_open { "Hide terminal" } else { "Show terminal" },
                aria_pressed: "{terminal_open}",
                title: if terminal_open { "Hide terminal (Cmd+J)" } else { "Show terminal (Cmd+J)" },
                onclick: move |_| send(Intent::ToggleTerminalPanel),
                Icon { d: crate::terminal::ICON_TERMINAL }
                if terminal_running > 0 {
                    span { class: "term-badge", "{terminal_running}" }
                }
              }
            }
            button {
                class: "icon-btn",
                aria_label: "Refresh",
                title: "Refresh",
                onclick: move |_| send(Intent::Refresh),
                "↻"
            }
            // The tone's dot alone; the label shows beside it on hover, the tooltip carries the
            // detail, and a screen reader hears the whole status.
            span {
                class: "conn",
                role: "status",
                title: connection.detail.clone().unwrap_or_else(|| connection.label.clone()),
                aria_label: [Some(connection.label.clone()), connection.detail.clone()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(", "),
                span { class: "conn-label", aria_hidden: "true", "{connection.label}" }
                Dot { tone: connection.tone, active: false }
            }
        }
    }
}

/// The route toolbar: the breadcrumb (or the plain title when the screen has none), then the
/// secondary actions and the primary action, which may be split into an action and a menu. Every
/// click sends the [`Intent`] the view carries.
#[component]
fn RouteToolbar(toolbar: RouteToolbarView, title: String, extra: Option<Element>) -> Element {
    rsx! {
        if let Some(crumbs) = &toolbar.breadcrumb {
            nav { class: "breadcrumb", aria_label: "Breadcrumb",
                ol {
                    for (at , crumb) in crumbs.ancestors.iter().enumerate() {
                        li { key: "{at}",
                            button {
                                class: "crumb",
                                onclick: {
                                    let intent = crumb.intent.clone();
                                    move |_| send(intent.clone())
                                },
                                "{crumb.label}"
                            }
                            span { class: "crumb-sep", aria_hidden: "true", "/" }
                        }
                    }
                    li { class: "crumb-current", aria_current: "page",
                        h1 { class: "title", "{crumbs.current}" }
                    }
                }
            }
        } else {
            h1 { class: "title", "{title}" }
        }
        if let Some(status) = &toolbar.status {
            Pill { label: status.label.clone(), tone: status.tone }
        }
        if let Some(stepper) = toolbar.stepper.clone() {
            Stepper { stepper }
        }
        for (at , action) in toolbar.secondary.iter().enumerate() {
            button {
                key: "{at}",
                // Past the first, they fold into the more menu on a narrow toolbar; on a tighter
                // one (a stepper beside them) the first folds too.
                class: if at == 0 { "btn toolbar-btn toolbar-fold-first" } else { "btn toolbar-btn toolbar-fold" },
                disabled: !action.enabled(),
                title: action.disabled_reason.clone().unwrap_or_default(),
                onclick: {
                    let intent = action.intent.clone();
                    move |_| send(intent.clone())
                },
                "{action.label}"
                if let Some(stat) = action.stat {
                    span { class: "diff-add", "+{stat.additions}" }
                    span { class: "diff-del", "\u{2212}{stat.deletions}" }
                }
                if let Some(count) = action.count {
                    span { class: "term-badge", "{count}" }
                }
            }
        }
        for (at , menu) in toolbar.menus.iter().enumerate() {
            ChoiceMenu { key: "{at}", menu: menu.clone() }
        }
        if let Some(extra) = extra {
            {extra}
        }
        if !toolbar.more.is_empty() || !toolbar.secondary.is_empty() {
            MoreMenu {
                folded: toolbar.secondary.clone(),
                entries: toolbar.more.clone(),
            }
        }
        if let Some(primary) = toolbar.primary {
            PrimaryButton { primary }
        }
    }
}

/// A button that shows the current choice (a task's status, in its tone) and opens a menu of the
/// others. Closes like the other toolbar menus.
#[component]
fn ChoiceMenu(menu: ToolbarMenuView) -> Element {
    let mut open = use_signal(|| false);
    let blocked = menu.disabled_reason.is_some();
    rsx! {
        div {
            class: "split-btn",
            onkeydown: move |event| {
                if *open.peek() && event.key() == Key::Escape {
                    event.prevent_default();
                    open.set(false);
                }
            },
            button {
                class: "btn toolbar-btn choice-btn",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                disabled: blocked,
                title: menu.disabled_reason.clone().unwrap_or_default(),
                onclick: move |_| open.toggle(),
                Dot { tone: menu.tone, active: false }
                "{menu.label}"
                span { aria_hidden: "true", "\u{25be}" }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div { class: "menu split-menu", role: "menu",
                    for (at , entry) in menu.entries.iter().enumerate() {
                        button {
                            key: "{at}",
                            role: "menuitem",
                            disabled: !entry.enabled(),
                            title: entry.disabled_reason.clone().unwrap_or_default(),
                            onclick: {
                                let intent = entry.intent.clone();
                                move |_| {
                                    open.set(false);
                                    send(intent.clone());
                                }
                            },
                            "{entry.label}"
                        }
                    }
                }
            }
        }
    }
}

/// The ⋯ button after the secondary actions: a menu of the less common actions, each with its
/// disabled reason as the tooltip. It closes on Escape, on a click outside and after a pick.
/// `folded` are the secondary actions after the first: they lead the menu only while the toolbar
/// is too narrow to show them as buttons, and with no `entries` the button shows only then.
#[component]
fn MoreMenu(folded: Vec<ToolbarActionView>, entries: Vec<ToolbarActionView>) -> Element {
    let mut open = use_signal(|| false);
    // With one folded action and no menu entries, the button has nothing to show until the
    // tighter tier folds that first action too.
    let tight_only = entries.is_empty() && folded.len() <= 1;
    let rows = folded
        .into_iter()
        .map(|entry| (true, entry))
        .chain(entries.iter().cloned().map(|entry| (false, entry)))
        .collect::<Vec<_>>();
    rsx! {
        div {
            class: if tight_only {
                "split-btn more-fold-only more-fold-tight"
            } else if entries.is_empty() {
                "split-btn more-fold-only"
            } else {
                "split-btn"
            },
            onkeydown: move |event| {
                if *open.peek() && event.key() == Key::Escape {
                    event.prevent_default();
                    open.set(false);
                }
            },
            button {
                class: "btn toolbar-btn",
                aria_label: "More actions",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                onclick: move |_| open.toggle(),
                span { aria_hidden: "true", "\u{22ef}" }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div { class: "menu split-menu", role: "menu",
                    for (at , (fold , entry)) in rows.iter().enumerate() {
                        button {
                            key: "{at}",
                            class: if *fold && at == 0 { "fold-entry fold-entry-first" } else if *fold { "fold-entry" } else { "" },
                            role: "menuitem",
                            disabled: !entry.enabled(),
                            title: entry.disabled_reason.clone().unwrap_or_default(),
                            onclick: {
                                let intent = entry.intent.clone();
                                move |_| {
                                    open.set(false);
                                    send(intent.clone());
                                }
                            },
                            "{entry.label}"
                        }
                    }
                }
            }
        }
    }
}

/// The primary action; with a menu, a split button whose chevron opens the alternatives. The menu
/// closes on Escape, on a click outside and after a pick; Up and Down move between its entries.
#[component]
fn PrimaryButton(primary: PrimaryActionView) -> Element {
    let mut open = use_signal(|| false);
    let split = primary.is_split();
    let action = primary.action.clone();
    rsx! {
        div {
            class: if split { "split-btn" } else { "split-btn single" },
            onkeydown: move |event| {
                if *open.peek() && event.key() == Key::Escape {
                    event.prevent_default();
                    open.set(false);
                }
            },
            button {
                class: "btn primary toolbar-btn",
                disabled: !action.enabled(),
                title: action.disabled_reason.clone().unwrap_or_default(),
                onclick: {
                    let intent = action.intent.clone();
                    move |_| send(intent.clone())
                },
                "{action.label}"
            }
            if split {
                button {
                    class: "btn primary toolbar-btn split-more",
                    aria_label: "More {action.label} options",
                    aria_haspopup: "menu",
                    aria_expanded: "{open()}",
                    onclick: move |_| open.toggle(),
                    span { aria_hidden: "true", "\u{25be}" }
                }
            }
            if split && open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div {
                    class: "menu split-menu",
                    role: "menu",
                    onkeydown: move |event| {
                        let step = match event.key() {
                            Key::ArrowDown => "nextElementSibling",
                            Key::ArrowUp => "previousElementSibling",
                            _ => return,
                        };
                        event.prevent_default();
                        document::eval(&format!("document.activeElement?.{step}?.focus();"));
                    },
                    for (at , entry) in primary.menu.iter().enumerate() {
                        button {
                            key: "{at}",
                            role: "menuitem",
                            disabled: !entry.enabled(),
                            title: entry.disabled_reason.clone().unwrap_or_default(),
                            onmounted: move |event| async move {
                                if at == 0 {
                                    let _ = event.set_focus(true).await;
                                }
                            },
                            onclick: {
                                let intent = entry.intent.clone();
                                move |_| {
                                    open.set(false);
                                    send(intent.clone());
                                }
                            },
                            "{entry.label}"
                        }
                    }
                }
            }
        }
    }
}

/// The tabs under the "Work" heading, in order.
const WORK_TABS: [Tab; 3] = [Tab::Chats, Tab::Scheduled, Tab::Issues];
/// The tabs under the "Library" heading, in order.
const LIBRARY_TABS: [Tab; 4] = [Tab::Projects, Tab::Repositories, Tab::Search, Tab::Usage];

/// The key that opens the commander, as the sidebar's jump field shows it.
const fn jump_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘K"
    } else {
        "Ctrl K"
    }
}

/// The sidebar: a jump field that opens the commander, Plans first with the live plans nested
/// under it, then the Work and Library sections, and Settings with the connection state at the
/// foot. On a narrow window the same buttons are the bottom bar, without the extras.
#[component]
fn TabBar(
    selected: Tab,
    tabs: Vec<TabEntry>,
    live_plans: Vec<LivePlanView>,
    live_threads: Vec<LiveThreadView>,
    connection: ConnectionView,
    settings_pages: Vec<SettingsPageEntry>,
    settings_expanded: bool,
) -> Element {
    let button = |tab: Tab| {
        let entry = tabs.iter().find(|e| e.tab == tab);
        let count = entry.and_then(|e| e.count);
        let alert = entry.and_then(|e| e.alert.clone());
        rsx! {
            TabButton {
                key: "{tab_label(tab)}",
                tab,
                selected,
                label: tab_label(tab),
                icon: tab_icon(tab),
                count,
                alert,
            }
        }
    };
    rsx! {
        nav { class: "tabs", aria_label: "Primary",
            div { class: "brand", "OpenThrottle" }
            button {
                class: "tab-jump",
                title: "Jump to a plan, a thread or a command",
                onclick: move |_| send(Intent::OpenCommander),
                svg {
                    class: "tab-icon",
                    view_box: "0 0 24 24",
                    fill: "none",
                    stroke: "currentColor",
                    stroke_width: "2",
                    stroke_linecap: "round",
                    path { d: "{tab_icon(Tab::Search)}" }
                }
                span { class: "tab-jump-label", "Jump to…" }
                span { class: "tab-jump-key mono", "{jump_hint()}" }
            }
            // The middle scrolls; the brand and jump field above and the foot below stay put.
            div { class: "tab-scroll",
                div { class: "tab-section",
                    {button(Tab::Plans)}
                    if !live_plans.is_empty() {
                        div { class: "live-plans", role: "group", aria_label: "Live plans",
                            for plan in live_plans {
                                LivePlanButton { key: "{plan.id}", plan }
                            }
                        }
                    }
                    {button(Tab::Loops)}
                }
                div { class: "tab-section", role: "group", aria_label: "Work",
                    div { class: "tab-heading", "Work" }
                    for tab in WORK_TABS {
                        {button(tab)}
                        if tab == Tab::Chats && !live_threads.is_empty() {
                            div { class: "live-plans", role: "group", aria_label: "Live threads",
                                for thread in live_threads.clone() {
                                    LiveThreadButton { key: "{thread.id}", thread }
                                }
                            }
                        }
                    }
                }
                div { class: "tab-section", role: "group", aria_label: "Library",
                    div { class: "tab-heading", "Library" }
                    for tab in LIBRARY_TABS {
                        {button(tab)}
                    }
                }
            }
            div { class: "tab-foot",
                // Settings heads its group and stays on top of its pages; the foot is anchored
                // to the bottom, so opening the pages grows it upward. While the pages show they
                // carry the selection, not this row (a narrow bar still marks it).
                {
                    let on_settings = selected == Tab::Settings;
                    let class = match (on_settings, settings_expanded) {
                        (true, true) => "tab selected group-open",
                        (true, false) => "tab selected",
                        _ => "tab",
                    };
                    let entry = tabs.iter().find(|e| e.tab == Tab::Settings);
                    let expanded = if settings_expanded { "true" } else { "false" };
                    rsx! {
                        button {
                            class: "{class}",
                            aria_expanded: "{expanded}",
                            onclick: move |_| {
                                if on_settings {
                                    send(Intent::ToggleSettingsGroup);
                                } else {
                                    send(Intent::OpenTab { tab: Tab::Settings });
                                }
                            },
                            svg {
                                class: "tab-icon",
                                view_box: "0 0 24 24",
                                fill: "none",
                                stroke: "currentColor",
                                stroke_width: "2",
                                stroke_linecap: "round",
                                stroke_linejoin: "round",
                                path { d: "{tab_icon(Tab::Settings)}" }
                            }
                            span { class: "tab-label", "{tab_label(Tab::Settings)}" }
                            if let Some(count) = entry.and_then(|e| e.count) {
                                span { class: "tab-count", "{count}" }
                            }
                            // Right while collapsed, down while open: the same in both apps.
                            svg {
                                class: if settings_expanded { "tab-chevron open" } else { "tab-chevron" },
                                view_box: "0 0 24 24",
                                fill: "none",
                                stroke: "currentColor",
                                stroke_width: "2",
                                stroke_linecap: "round",
                                stroke_linejoin: "round",
                                path { d: "m9 6 6 6-6 6" }
                            }
                        }
                    }
                }
                // Settings' pages, always drawn so the group can slide; hidden while collapsed.
                div {
                    class: if settings_expanded { "tab-subitems-wrap open" } else { "tab-subitems-wrap" },
                    div { class: "tab-subitems", role: "group", aria_label: "Settings pages",
                        for entry in settings_pages {
                            {
                                let page = entry.page;
                                rsx! {
                                    button {
                                        key: "{entry.label}",
                                        class: if entry.selected { "tab-sub selected" } else { "tab-sub" },
                                        aria_current: if entry.selected { "page" } else { "false" },
                                        onclick: move |_| send(Intent::OpenSettingsPage { page }),
                                        "{entry.label}"
                                    }
                                }
                            }
                        }
                    }
                }
                div { class: "tab-connection", title: connection.detail.clone().unwrap_or_default(),
                    Dot { tone: connection.tone, active: false }
                    span { "{connection.label}" }
                }
            }
        }
    }
}

/// One live plan under Plans, on two lines. Line one is a tone dot and the title; line two is the
/// status in the plan's tone, the done/total count and a small progress bar, the count and bar in
/// fixed columns so their right edge holds between rows. It opens the plan, or its run when
/// contact was lost.
#[component]
fn LivePlanButton(plan: LivePlanView) -> Element {
    let tone_class = crate::common::tone(plan.tone);
    let (id, opens_run) = (plan.id.clone(), plan.opens_run);
    let count = if plan.total > 0 {
        format!("{}/{}", plan.done, plan.total)
    } else {
        String::new()
    };
    let selected = if plan.selected { " selected" } else { "" };
    rsx! {
        button {
            class: "live-plan two-line {tone_class}{selected}",
            title: "{plan.title}: {plan.detail}",
            aria_current: if plan.selected { "page" } else { "false" },
            onclick: move |_| {
                if opens_run {
                    send(Intent::OpenRun { plan_id: id.clone(), run_id: None });
                } else {
                    send(Intent::OpenPlan { plan_id: id.clone() });
                }
            },
            span { class: "live-line",
                Dot { tone: plan.tone, active: false }
                span { class: "live-title", "{plan.title}" }
            }
            span { class: "live-line live-meta",
                span { class: "live-status", "{plan.status}" }
                span { class: "live-count", "{count}" }
                span { class: "live-bar",
                    if plan.total > 0 {
                        crate::common::Progress { value: plan.progress as f32, tone: Some(plan.tone) }
                    }
                }
            }
        }
    }
}

/// One live thread under Threads: a tone dot, the title and a short note. It opens the thread.
#[component]
fn LiveThreadButton(thread: LiveThreadView) -> Element {
    let note_class = if thread.needs_you {
        "live-note needs-you"
    } else {
        "live-note"
    };
    let class = if thread.selected {
        "live-plan selected"
    } else {
        "live-plan"
    };
    let id = thread.id.clone();
    rsx! {
        button {
            class: "{class}",
            title: "{thread.title}: {thread.detail}",
            aria_current: if thread.selected { "page" } else { "false" },
            onclick: move |_| send(Intent::OpenChat { chat_id: Some(id.clone()) }),
            Dot { tone: thread.tone, active: false }
            span { class: "live-title", "{thread.title}" }
            span { class: "{note_class}", "{thread.note}" }
        }
    }
}

const fn tab_label(tab: Tab) -> &'static str {
    match tab {
        Tab::Plans => "Plans",
        Tab::Chats => "Threads",
        Tab::Scheduled => "Scheduled",
        Tab::Projects => "Projects",
        Tab::Repositories => "Repositories",
        Tab::Issues => "Issues",
        Tab::Search => "Search",
        Tab::Usage => "Usage",
        Tab::Loops => "Loops",
        Tab::Settings => "Settings",
    }
}

/// One 24-unit stroke path per tab. The Threads bubble spans x 4..20, as Plans does.
const fn tab_icon(tab: Tab) -> &'static str {
    match tab {
        Tab::Plans => "M4 6h16M4 12h16M4 18h10",
        Tab::Chats => {
            "M12 4.5c4.1 0 7.5 2.8 7.5 6.3s-3.4 6.3-7.5 6.3c-1 0-1.9-.2-2.8-.5L5 18.5l1.2-3.4C5.1 14 4.5 12.5 4.5 10.8c0-3.5 3.4-6.3 7.5-6.3z"
        }
        Tab::Scheduled => "M12 7v5l3 2M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18z",
        Tab::Projects => "M3 7h6l2 2h10v10H3zM3 7V5h6l2 2",
        Tab::Repositories => {
            "M6 3v12M18 9a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM6 21a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM18 9a9 9 0 0 1-9 9"
        }
        // A circle holding an exclamation mark: an issue.
        Tab::Issues => "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM12 8v5M12 16h.01",
        Tab::Search => "M11 4a7 7 0 1 0 0 14a7 7 0 0 0 0-14zM20 20l-4-4",
        Tab::Usage => "M4 20V10M10 20V4M16 20v-8M22 20H2",
        // Two arrows chasing round a circle: work that goes round until it is done.
        Tab::Loops => "M20 12a8 8 0 0 1-13.7 5.7M4 12a8 8 0 0 1 13.7-5.7M18 2.5v4h-4M6 21.5v-4h4",
        Tab::Settings => {
            "M12 8a4 4 0 1 0 0 8a4 4 0 0 0 0-8zM12 2v3M12 19v3M2 12h3M19 12h3M5 5l2 2M17 17l2 2M19 5l-2 2M7 17l-2 2"
        }
    }
}

#[component]
fn TabButton(
    tab: Tab,
    selected: Tab,
    label: String,
    icon: String,
    count: Option<u32>,
    alert: Option<String>,
) -> Element {
    let class = if tab == selected {
        "tab selected"
    } else {
        "tab"
    };
    rsx! {
        button { class: "{class}", onclick: move |_| send(Intent::OpenTab { tab }),
            svg {
                class: "tab-icon",
                view_box: "0 0 24 24",
                fill: "none",
                stroke: "currentColor",
                stroke_width: "2",
                stroke_linecap: "round",
                stroke_linejoin: "round",
                path { d: "{icon}" }
            }
            span { class: "tab-label", "{label}" }
            if let Some(alert) = alert {
                span { class: "tab-count alert", "{alert}" }
            } else if let Some(count) = count {
                span { class: "tab-count", "{count}" }
            }
        }
    }
}

/// A banner for a screen's optional message.
#[component]
pub fn ScreenBanner(banner: Option<String>, tone: ot_app_core::Tone) -> Element {
    match banner {
        Some(text) => rsx! { Banner { text, tone } },
        None => rsx! {},
    }
}

/// The banner over a screen (OT plan 1859ca43), the same one the SwiftUI app
/// draws (`ConnectionBanner.swift`). app-core decides the words, the tone, the spinner and the
/// buttons: a daemon that is starting gets a quiet line with a spinner, one that is down a warning
/// with a way out.
#[component]
fn ConnectionRow(problem: Option<ScreenProblem>, connection: ConnectionView) -> Element {
    let Some(banner) = connection.banner.clone() else {
        // Loading is no banner. The one thing besides an unreachable daemon: a failed refresh.
        return rsx! {
            if let Some(problem) = problem {
                div { class: "conn-banner {crate::common::tone(problem.tone)}", role: "status",
                    span { class: "conn-banner-text", "{problem.text}" }
                    if problem.can_retry {
                        button {
                            class: "btn conn-banner-action",
                            onclick: move |_| send(Intent::Refresh),
                            "Retry"
                        }
                    }
                }
            }
        };
    };
    // Starting is news, not a problem: no warning colour until there is something to do.
    let quiet = !matches!(banner.tone, Tone::Warning | Tone::Danger);
    let class = if quiet {
        "conn-banner quiet".to_owned()
    } else {
        format!("conn-banner {}", crate::common::tone(banner.tone))
    };
    let diagnostics = connection.diagnostics.clone();
    rsx! {
        div { class: "{class}", role: "status",
            if banner.busy {
                span { class: "conn-spinner", aria_hidden: "true" }
            }
            span { class: "conn-banner-text", "{banner.text}" }
            for action in banner.actions.iter().copied() {
                // Only a host that runs the daemon can open its Login Items: the Mac app.
                if action != ConnectionAction::OpenLoginItems {
                    button {
                        key: "{action:?}",
                        class: "btn conn-banner-action",
                        onclick: {
                            let diagnostics = diagnostics.clone();
                            move |_| match action {
                                ConnectionAction::TryAgain => send(Intent::RetryConnection),
                                ConnectionAction::CopyDiagnostics => {
                                    crate::common::copy(&diagnostics, "Diagnostics");
                                }
                                ConnectionAction::OpenLoginItems => {}
                            }
                        },
                        {action_label(action)}
                    }
                }
            }
        }
    }
}

fn action_label(action: ConnectionAction) -> &'static str {
    match action {
        ConnectionAction::TryAgain => "Try Again",
        ConnectionAction::OpenLoginItems => "Open Login Items…",
        ConnectionAction::CopyDiagnostics => "Copy Diagnostics",
    }
}
