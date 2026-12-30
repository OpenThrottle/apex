//! The chrome around every screen: tabs (sidebar wide, bottom bar narrow), header, banners.

use dioxus::prelude::*;
use ot_app_core::{
    AppView, BannerAction, ChangesInput, ConnectionAction, ConnectionView, Control,
    EnvironmentSwitcherView, Intent, LivePlanView, LiveThreadView, PrimaryActionView,
    PullRequestInput, RouteToolbarView, ScreenProblem, ScreenView, StepDirection, Tab, TabEntry,
    ToolbarActionView, ToolbarMenuView, WidthClass,
};

use crate::chat::ChatScreen;
use crate::chat_list::{ChatListScreen, open_chat};
use crate::common::{
    Banner, Dot, ICON_CHEVRON_DOWN, ICON_REFRESH, Icon, Pill, Wide, control_tip, send,
};
use crate::drawer::{Drawer, DrawerSheet};
use crate::drop_zone::{attach_to_chat, use_drop_zone};
use crate::open_in_tab::tab_attr;
use crate::scheduled::ScheduledLayout;
use crate::stepper::Stepper;
use crate::tooltip::{Tooltip, use_tip_host};
use crate::{
    commander, detail, issues, plans, projects, repositories, run, search, settings, task, usage,
};
use ot_app_core::{ChatListView, ChatView};

/// The widest window, in CSS pixels, that is always [`WidthClass::Narrow`]: one pixel more is wide,
/// except on a touch screen. CSS cannot read it, so `app.css` and `WIDE_LISTENER` repeat the number
/// and a test below checks that they agree.
pub const NARROW_MAX_WIDTH: f64 = 700.0;

/// Tells the page's width class to Rust: the opposite of `app.css`'s narrow query (700px or less, or a
/// touch screen under 1024px, so a phone either way up and an upright iPad are narrow).
const WIDE_LISTENER: &str = r"
const query = window.matchMedia('(min-width: 1024px), (min-width: 701px) and (pointer: fine), (min-width: 701px) and (pointer: none)');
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
/// On the plan and task screens, Esc folds an expanded chat dock, takes the keyboard off a collapsed
/// one, and outside any field or menu goes back.
/// In Settings, Esc outside a text field and any open menu goes back to the app.
const KEY_LISTENER: &str = r"
const mac = /Mac|iPhone|iPad/.test(navigator.platform);
const editing = (target) => target && (target.isContentEditable ||
  (target.closest && target.closest('input, textarea, select, [contenteditable]:not([contenteditable=false]), .cmd-panel')));
const typing = (target) => target && target.closest
  && target.closest('input, textarea, select, [contenteditable]:not([contenteditable=false])');
document.addEventListener('keydown', (event) => {
  // Keys typed into a terminal are the terminal's (Esc, the arrows, Cmd/Alt chords included).
  if (event.target.closest && event.target.closest('.xterm')) return;
  // The Welcome page covers the app: none of its keys reach what is under it.
  if (document.querySelector('.welcome')) return;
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
  // Esc in the plan chat dock (or with its sheet open) folds the dock; in a collapsed one it only
  // gives up the keyboard, unless an open menu has it. The next Esc, with no field focused, goes back.
  if (plain && event.key === 'Escape' && !document.querySelector('.cmd-panel')
      && ((event.target.closest && event.target.closest('.dock')) || document.querySelector('.dock.sheet'))) {
    event.preventDefault();
    if (document.querySelector('.dock.expanded')) dioxus.send('dock');
    else if (!event.isComposing && !document.querySelector('.menu-backdrop')) event.target.blur();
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
  }
  // Esc on the plan and task screens (the ones with the dock) goes back, unless a field, an open
  // menu or the palette has it.
  if (plain && event.key === 'Escape' && document.querySelector('.dock')
      && !typing(event.target) && !document.querySelector('.cmd-panel, .menu-backdrop')) {
    event.preventDefault();
    dioxus.send('back');
    return;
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
    // The Commits tab: [ and ] open the previous (newer) and next (older) commit.
    const commit = { '[': 'previous', ']': 'next' }[event.key];
    if (commit && review.dataset['commit' + commit[0].toUpperCase() + commit.slice(1)] === 'true') {
      event.preventDefault();
      dioxus.send('commit-' + commit);
      return;
    }
  }
  // A pull request's Files tab: V marks the file on show viewed.
  const prReview = document.querySelector('[data-pr-review-keys]');
  if (prReview && plain && !typing(event.target) && !document.querySelector('.cmd-panel')
      && event.key.toLowerCase() === 'v' && prReview.dataset.canMark === 'true') {
    event.preventDefault();
    dioxus.send('pr-file-mark');
    return;
  }
  // Esc in Settings goes back to the app, unless a field, a menu or the palette has it.
  if (plain && event.key === 'Escape' && document.querySelector('.settings-nav')
      && !typing(event.target) && !document.querySelector('.cmd-panel, .menu-backdrop')) {
    event.preventDefault();
    dioxus.send('leave-settings');
    return;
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
    /// task on screen).
    on_task: bool,
    /// A plan or task screen (the ones with the chat dock) is showing: Esc goes back.
    on_detail: bool,
    /// Cmd/Ctrl+Shift+M starts or finishes dictation into the composer.
    can_dictate: bool,
    /// The changes review is showing beside the conversation: K and J step through its files and
    /// Esc closes it, before it would stop a running turn (the toolbar's Stop still does).
    review_open: bool,
    /// The plan chat dock is expanded: Esc in it collapses it (the page blurs a collapsed one's field).
    dock_expanded: bool,
}

/// Keyboard shortcuts, app-wide: the history keys everywhere, the chat keys on the Chats tab and
/// the arrows on the task screen and Esc on the plan and task screens. Draws nothing; the view says
/// whether each applies.
#[component]
fn Hotkeys(
    can_history_back: bool,
    can_history_forward: bool,
    can_new: bool,
    can_stop: bool,
    sheet_open: bool,
    on_task: bool,
    on_detail: bool,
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
        on_detail,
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
                    "commit-previous" if flags.review_open => send(Intent::Changes {
                        input: ChangesInput::StepCommit {
                            direction: StepDirection::Previous,
                        },
                    }),
                    "commit-next" if flags.review_open => send(Intent::Changes {
                        input: ChangesInput::StepCommit {
                            direction: StepDirection::Next,
                        },
                    }),
                    "file-mark" if flags.review_open => send(Intent::Changes {
                        input: ChangesInput::ToggleSelectedLookedAt,
                    }),
                    "pr-file-mark" => send(Intent::PullRequest {
                        input: PullRequestInput::Review {
                            input: ChangesInput::ToggleSelectedLookedAt,
                        },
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
                    "back" if flags.on_detail => send(Intent::Back),
                    "inspector" => send(Intent::ToggleInspector),
                    "leave-settings" => send(Intent::LeaveSettings),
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
    let drawer = chat
        .as_ref()
        .filter(|chat| chat.drawer_open)
        .and_then(|chat| Some((chat.drawer.clone()?, chat.copy_actions.clone())));
    rsx! {
        div { class: if wide { "chats wide" } else { "chats" },
            if let Some(list) = list {
                ChatListScreen { view: list }
            } else if let Some(view) = chat {
                div { class: "chat-pane",
                    ChatScreen { view, online }
                }
                if let Some((drawer, copy)) = drawer {
                    if wide {
                        aside { class: "drawer", aria_label: "Session details",
                            Drawer { view: drawer, sheet: false, copy }
                        }
                    } else {
                        DrawerSheet { view: drawer, copy }
                    }
                }
            }
        }
    }
}

/// One page: its header and its screen. A split draws two (plan 01a2785b); each is built from
/// its own tab's view, with the window's tabs from the focused one's.
#[component]
fn Pane(
    view: AppView,
    open_tabs: ot_app_core::OpenTabsView,
    /// The split's beside pane (its right one, plan 01a29ab9): its tab's id, for the header's
    /// Promote and Close.
    #[props(default)]
    pane_actions: Option<String>,
    /// The pane is maximized (⌥⌘E, plan 01a29ab9): its actions offer the split back.
    #[props(default)]
    pane_maximized: bool,
) -> Element {
    let on_schedules = matches!(
        view.screen,
        ScreenView::Scheduled { .. }
            | ScreenView::ScheduleDetail { .. }
            | ScreenView::ScheduleEditor { .. }
    );
    // The chat on screen, if any: a narrow window shows it only once opened.
    let shown = match &view.screen {
        ScreenView::Chat { view, .. } => Some(view),
        _ => None,
    };
    let can_drawer = shown.is_some();
    let drawer_open = shown.is_some_and(|chat| chat.drawer_open);
    // A thread's toolbar rides on its chat view (the chat list and the other screens carry
    // theirs on the app view).
    let toolbar = view
        .toolbar
        .clone()
        .or_else(|| {
            // The status strip above the composer is the thread's one status and holds Stop.
            // The header's switch reaches the changes and the terminal.
            shown
                .map(|chat| {
                    let toolbar = ot_app_core::thread_chrome::without_run_status(&chat.toolbar);
                    if chat.changes.visible {
                        ot_app_core::thread_chrome::without_pane_actions(&toolbar)
                    } else {
                        toolbar
                    }
                })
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
        // A started thread's Chat / Changes / Terminal switch and its split button.
        ScreenView::Chat { view: chat, .. } if chat.changes.visible => Some(rsx! {
            ThreadFindButton { shown: chat.chat_id.is_some() }
            crate::changes::PaneSwitch {
                view: chat.changes.clone(),
                terminal_open: view.terminal_panel.open,
                terminal_running: view.terminal_panel.running_count,
            }
        }),
        // A thread without the switch still has the search button on iOS.
        ScreenView::Chat { view: chat, .. } if cfg!(target_os = "ios") => Some(rsx! {
            ThreadFindButton { shown: chat.chat_id.is_some() }
        }),
        _ => None,
    };
    // The switch carries the terminal's toggle, so the header leaves its own out.
    let terminal_in_switch = shown.is_some_and(|chat| chat.changes.visible);
    let on_chats = matches!(
        view.screen,
        ScreenView::ChatList { .. } | ScreenView::Chat { .. }
    );
    // A plan, task or schedule detail has an inspector: its own scroll column, so the content
    // does not scroll.
    let inspector = match &view.screen {
        ScreenView::PlanDetail { view } => Some(view.inspector_open),
        ScreenView::TaskDetail { view } => Some(view.inspector_open),
        ScreenView::ScheduleDetail { view, .. } => Some(view.inspector_open),
        _ => None,
    };
    let on_issues = matches!(
        view.screen,
        ScreenView::Issues { .. }
            | ScreenView::PullRequests { .. }
            | ScreenView::PullRequest { .. }
    );
    let on_projects = matches!(
        view.screen,
        ScreenView::Projects { .. } | ScreenView::ProjectDetail { .. }
    );
    let on_usage = matches!(view.screen, ScreenView::Usage { .. });
    let on_skills = matches!(
        view.screen,
        ScreenView::Skills { .. } | ScreenView::SkillPage { .. }
    );
    let on_loops = matches!(view.screen, ScreenView::Loops | ScreenView::LoopDetail);
    let on_browser = matches!(view.screen, ScreenView::Browser { .. });
    let content_class = if on_chats
        || on_browser
        || on_schedules
        || on_issues
        || on_projects
        || on_usage
        || on_skills
        || on_loops
        || inspector.is_some()
    {
        "content fill"
    } else {
        "content"
    };
    let online = view.connection.online;
    let loops = view.loops.clone();
    rsx! {
        Header {
            sidebar_hidden: view.sidebar_hidden,
            title: view.title.clone(),
            can_go_back: view.can_go_back,
            can_go_history_back: view.can_go_history_back,
            can_go_forward: view.can_go_forward,
            connection: view.connection.clone(),
            drawer: can_drawer.then_some(drawer_open),
            inspector,
            terminal_open: view.terminal_panel.open,
            terminal_running: view.terminal_panel.running_count,
            refreshing: view.refreshing,
            terminal_in_switch,
            toolbar,
            toolbar_extra,
            open_tabs,
            pane_actions,
            pane_maximized,
        }
        ConnectionRow { problem: view.problem.clone(), connection: view.connection.clone() }
        if let Some(card) = view.import_card.clone().filter(|_| !matches!(view.screen, ScreenView::Settings { .. })) {
            crate::session_import::SessionImportCard { card }
        }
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
                ScreenView::Skills { view } => rsx! { crate::skill_library::SkillsScreen { view } },
                ScreenView::SkillPage { view } => rsx! { crate::skill_library::SkillPageScreen { view } },
                ScreenView::Issues { view } => rsx! { issues::IssuesScreen { view } },
                ScreenView::PullRequests { view } => rsx! { crate::pull_requests::PullRequestsScreen { view } },
                ScreenView::PullRequest { view } => rsx! { crate::pull_request::PullRequestScreen { view } },
                ScreenView::Search { view } => rsx! { search::SearchScreen { view } },
                ScreenView::Usage { view } => rsx! { usage::UsageScreen { view } },
                ScreenView::Loops => rsx! { crate::loops::LoopsScreen { view: loops.clone() } },
                ScreenView::LoopDetail => rsx! { crate::loops::LoopDetailScreen { view: loops.clone() } },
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
                ScreenView::Browser { page_id, view } => rsx! {
                    div { class: "review browser-page",
                        crate::browser_pane::BrowserPane {
                            key: "{page_id}",
                            view,
                            chat_id: page_id.clone(),
                            agent: None,
                            standalone: true,
                        }
                    }
                },
            }
        }
    }
}

/// A split (plan 01a2785b): the window's two chosen tabs side by side, below the one strip, each
/// with its own header. The focused pane is the live one (the app's active tab); the other is its
/// tab as it stands, under a shield that focuses it on a click. A thread beside the focused one
/// cannot be drawn (the app has one conversation), so it shows a card to click instead.
/// The split's other pane as a whole app view: the window's, with that pane's page and header.
fn beside_view(view: &AppView, beside: ot_app_core::BesidePaneView) -> AppView {
    let mut other = view.clone();
    other.screen = beside.screen;
    other.title = beside.title;
    other.can_go_back = beside.can_go_back;
    other.can_go_history_back = beside.can_go_history_back;
    other.can_go_forward = beside.can_go_forward;
    other.problem = beside.problem;
    other.toolbar = beside.toolbar;
    // A refresh reads the focused pane's page again, never this one.
    other.refreshing = false;
    other.beside = None;
    other
}

#[component]
fn SplitPanes(view: AppView, split: ot_app_core::SplitView) -> Element {
    let first_focused = split.focused == split.first;
    let other_id = if first_focused {
        split.second.clone()
    } else {
        split.first.clone()
    };
    let other_title = view
        .open_tabs
        .tabs
        .iter()
        .find(|tab| tab.id == other_id)
        .map(|tab| tab.title.clone())
        .unwrap_or_default();
    // The right pane is the one shown beside: a subagent or side chat opens there.
    let actions_on = |id: &String| (*id == split.second).then(|| id.clone());
    let focused_actions = actions_on(&split.focused);
    let other_actions = actions_on(&other_id);
    let focused = rsx! {
        div { class: "pane focused", "data-pane": "{split.focused}",
            Pane { view: view.clone(), open_tabs: view.open_tabs.clone(), pane_actions: focused_actions }
        }
    };
    let focus_id = other_id.clone();
    let other = rsx! {
        div { class: "pane", "data-pane": "{other_id}",
            if let Some(beside) = view.beside.clone() {
                Pane {
                    view: beside_view(&view, *beside),
                    open_tabs: view.open_tabs.clone(),
                    pane_actions: other_actions,
                }
            } else {
                div { class: "pane-card",
                    div { class: "pane-card-head",
                        h1 { class: "title", "{other_title}" }
                        if let Some(id) = other_actions {
                            crate::window_tabs::PaneActions { id }
                        }
                    }
                    p { class: "muted", "Click to show this thread." }
                }
            }
            button {
                class: "pane-shield",
                aria_label: "Focus {other_title}",
                onclick: move |_| {
                    send(Intent::WindowTab {
                        input: ot_app_core::WindowTabInput::FocusPane { id: focus_id.clone() },
                    });
                },
            }
        }
    };
    rsx! {
        div { class: "split",
            if first_focused {
                {focused}
                div { class: "split-divider", role: "separator", aria_orientation: "vertical" }
                {other}
            } else {
                {other}
                div { class: "split-divider", role: "separator", aria_orientation: "vertical" }
                {focused}
            }
        }
    }
}

#[component]
pub fn Shell(view: AppView) -> Element {
    use_tip_host();
    let mut wide = use_signal(|| true);
    use_context_provider(|| Wide(wide));
    let mut roomy = use_signal(|| true);
    use_context_provider(|| crate::common::Roomy(roomy));
    use_context_provider(|| crate::common::InspectorFold {
        folded: Signal::new(false),
        width: Signal::new(crate::inspector::INSPECTOR_WIDTH),
    });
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
    let can_dictate = shown.is_some_and(|chat| {
        let dictation = &chat.composer.dictation;
        dictation.can_start || dictation.can_stop
    });
    let review_open = shown.is_some_and(|chat| chat.changes.review.is_some());
    let sheet_open = !wide() && shown.is_some_and(|chat| chat.drawer_open && chat.drawer.is_some());
    let on_task = matches!(view.screen, ScreenView::TaskDetail { .. });
    let on_detail = on_task || matches!(view.screen, ScreenView::PlanDetail { .. });
    let dock_expanded = match &view.screen {
        ScreenView::PlanDetail { view } => view.dock.expanded,
        ScreenView::TaskDetail { view } => view.dock.expanded,
        _ => false,
    };
    let commander = view.commander.clone();
    let context_attach = view.context_attach.clone();
    let feedback = view.feedback.clone();
    let host_stop = view.host_stop.clone();
    let shared_action = view.shared_action.clone();
    let welcome = view.welcome.clone();
    let preview = view.attachment_preview.clone();
    let markup = view.markup.clone();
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
    // In Settings, a wide window swaps the app sidebar for Settings' own (`settings_nav`); a
    // narrow one keeps its bottom tab bar and the page picker.
    let on_settings = matches!(view.screen, ScreenView::Settings { .. });
    let app_class = match (
        view.sidebar_hidden,
        on_settings,
        view.sidebar_width.is_some(),
    ) {
        (true, true, false) => "app sidebar-hidden in-settings",
        (true, false, false) => "app sidebar-hidden",
        (false, true, false) => "app in-settings",
        (false, false, false) => "app",
        (true, true, true) => "app sidebar-hidden in-settings sized",
        (true, false, true) => "app sidebar-hidden sized",
        (false, true, true) => "app in-settings sized",
        (false, false, true) => "app sized",
    };
    // Stored unscaled; the token scale makes it follow the text size.
    let app_style = view
        .sidebar_width
        .map(|width| format!("--sidebar-width: calc({width}px * var(--ot-text-scale));"))
        .unwrap_or_default();
    rsx! {
        div { class: "{app_class}", style: "{app_style}",
            crate::sidebar_resize::SidebarResizeHost {}
            if view.sidebar_hidden {
                crate::sidebar_resize::SidebarRestore {}
            }
            commander::CommanderHotkey {}
            crate::shortcuts::ShortcutKeys { chords: view.action_chords.clone() }
            crate::page_scroll::PageScroll { request: view.page_scroll }
            Hotkeys {
                can_history_back: view.can_go_history_back,
                can_history_forward: view.can_go_forward,
                can_new,
                can_stop,
                sheet_open,
                on_task,
                on_detail,
                can_dictate,
                review_open,
                dock_expanded,
            }
            TabBar {
                selected: view.sidebar_tab,
                tabs: view.tabs.clone(),
                live_plans: view.live_plans.clone(),
                live_threads: view.live_threads.clone(),
                environments: view.environments.clone(),
                connection: view.connection.clone(),
                sidebar_width: view.sidebar_width,
            }
            if let ScreenView::Settings { view: settings } = &view.screen {
                crate::settings_nav::SettingsSidebar {
                    groups: settings.groups.clone(),
                    sidebar_width: view.sidebar_width,
                }
            }
            div { class: "main",
                crate::window_tabs::WindowTabStrip { view: view.open_tabs.clone() }
                if let (true, Some(split)) = (wide(), view.open_tabs.split.clone()) {
                    if split.maximized {
                        // ⌥⌘E: the beside pane alone, the split kept (plan 01a29ab9).
                        div { class: "split maximized",
                            div { class: "pane focused", "data-pane": "{split.focused}",
                                Pane {
                                    view: view.clone(),
                                    open_tabs: view.open_tabs.clone(),
                                    pane_actions: Some(split.focused.clone()),
                                    pane_maximized: true,
                                }
                            }
                        }
                    } else {
                        SplitPanes { view: view.clone(), split }
                    }
                } else {
                    Pane { view: view.clone(), open_tabs: view.open_tabs.clone() }
                }
                crate::terminal::TerminalPanel { panel: terminal_panel }
            }
            if let Some(view) = welcome {
                crate::welcome::WelcomePage { view: *view }
            }
            if let Some(view) = context_attach {
                crate::project_context::ContextAttach { view }
            }
            if let Some(view) = commander {
                commander::Commander { view }
            }
            if let Some(view) = shared_action {
                crate::shared_actions::SharedActionDialog { view }
            }
            if let Some(view) = host_stop {
                crate::host_stop::HostStopDialog { view }
            }
            if let Some(sheet) = feedback {
                crate::feedback::FeedbackSheet { sheet }
            }
            if let Some(preview) = preview {
                crate::attachment_preview::AttachmentPreviewDialog { view: preview }
            }
            if let Some(markup) = markup {
                crate::markup::MarkupDialog { view: markup }
            }
            crate::open_in_tab::RowMenuHost {}
            crate::text_menu::TextMenuHost {}
            crate::toasts::Toasts { toasts: toasts, overflow: toast_overflow, dock_key }
            crate::tooltip::TipLayer {}
        }
    }
}

#[component]
fn Header(
    sidebar_hidden: bool,
    title: String,
    /// The stack has a page under this one (`Intent::Back`).
    can_go_back: bool,
    /// The active tab's history has somewhere to go back or forward to.
    can_go_history_back: bool,
    can_go_forward: bool,
    connection: ConnectionView,
    drawer: Option<bool>,
    inspector: Option<bool>,
    terminal_open: bool,
    terminal_running: u32,
    /// An `Intent::Refresh` is still reading: the refresh icon spins.
    refreshing: bool,
    /// The thread header's switch has Terminal: the header draws no button of its own.
    terminal_in_switch: bool,
    /// A screen's route toolbar: breadcrumb, secondary actions and the primary action. The
    /// breadcrumb replaces the plain `title`; the plan detail supplies one.
    toolbar: Option<RouteToolbarView>,
    // A menu the screen draws in the toolbar, after its menus and before the primary action.
    toolbar_extra: Option<Element>,
    /// The window's tabs: a narrow window, which draws no strip, shows their count here.
    open_tabs: ot_app_core::OpenTabsView,
    /// The split's beside pane: its tab's id, for Promote and Close (plan 01a29ab9).
    pane_actions: Option<String>,
    /// That pane is maximized (⌥⌘E): its actions offer the split back.
    #[props(default)]
    pane_maximized: bool,
) -> Element {
    let Wide(wide) = use_context::<Wide>();
    let sidebar = if sidebar_hidden {
        Control::ShowSidebar
    } else {
        Control::HideSidebar
    };
    // A thread's toolbar has its own Terminal button, with the running count.
    let terminal_in_toolbar = terminal_in_switch
        || toolbar.as_ref().is_some_and(|t| {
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
            Tooltip { tip: control_tip(sidebar),
                button {
                    class: "icon-btn sidebar-toggle",
                    aria_label: sidebar.label(),
                    aria_pressed: "{!sidebar_hidden}",
                    onclick: move |_| crate::shortcuts::toggle_sidebar(),
                    Icon { d: ICON_SIDEBAR }
                }
            }
            // Back and forward through the active tab's history. Back falls back to the page under
            // this one when the history is empty (a tab just opened on a plan goes up to Plans).
            if can_go_back || can_go_history_back || can_go_forward {
                button {
                    class: "back",
                    aria_label: "Back",
                    "data-tip": "Back ({crate::shortcuts::tab_key_hint(\"[\")})",
                    disabled: !(can_go_back || can_go_history_back),
                    onclick: move |_| send(if can_go_history_back { Intent::HistoryBack } else { Intent::Back }),
                    "‹"
                }
                button {
                    class: "back forward",
                    aria_label: "Forward",
                    "data-tip": "Forward ({crate::shortcuts::tab_key_hint(\"]\")})",
                    disabled: !can_go_forward,
                    onclick: move |_| send(Intent::HistoryForward),
                    "›"
                }
            }
            if let Some(toolbar) = toolbar {
                RouteToolbar { toolbar, title, extra: toolbar_extra }
            } else {
                h1 { class: "title", "{title}" }
            }
            if !wide() {
                if open_tabs.split.is_some() {
                    crate::window_tabs::SplitSwitch { view: open_tabs.clone() }
                }
                crate::window_tabs::NarrowTabsButton { view: open_tabs }
            }
            if let Some(open) = drawer {
                Tooltip { tip: control_tip(details),
                    button {
                        class: if open { "icon-btn pressed" } else { "icon-btn" },
                        aria_label: details.label(),
                        aria_pressed: "{open}",
                        onclick: move |_| send(Intent::ToggleChatDrawer),
                        Icon { d: ICON_DRAWER }
                    }
                }
            }
            if let Some(open) = inspector {
                button {
                    class: if open { "icon-btn pressed" } else { "icon-btn" },
                    aria_label: if open { "Hide details" } else { "Show details" },
                    aria_pressed: "{open}",
                    "data-tip": if open { "Hide details" } else { "Show details" },
                    onclick: move |_| send(Intent::ToggleInspector),
                    Icon { d: ICON_DRAWER }
                }
            }
            if !terminal_in_toolbar {
              button {
                class: if terminal_open { "icon-btn pressed" } else { "icon-btn" },
                "data-toggle": "terminal",
                aria_label: if terminal_open { "Hide terminal" } else { "Show terminal" },
                aria_pressed: "{terminal_open}",
                "data-tip": if terminal_open { "Hide terminal (Cmd+J)" } else { "Show terminal (Cmd+J)" },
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
                aria_busy: "{refreshing}",
                "data-tip": if refreshing { "Refreshing…" } else { "Refresh" },
                onclick: move |_| send(Intent::Refresh),
                Icon { d: ICON_REFRESH, class: refreshing.then_some("spinning") }
            }
            // The tone's dot alone; the label shows beside it on hover, the tooltip carries the
            // detail, and a screen reader hears the whole status.
            span {
                class: "conn",
                role: "status",
                "data-tip": connection.detail.clone().unwrap_or_else(|| connection.label.clone()),
                aria_label: [Some(connection.label.clone()), connection.detail.clone()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(", "),
                span { class: "conn-label", aria_hidden: "true", "{connection.label}" }
                Dot { tone: connection.tone, active: false }
            }
            if let Some(id) = pane_actions {
                crate::window_tabs::PaneActions { id, maximized: pane_maximized }
            }
        }
    }
}

/// The thread header's search button (iOS, where there is no ⌘F): opens the find bar over the
/// thread (plan 01a29e9f). Nothing elsewhere.
#[component]
fn ThreadFindButton(shown: bool) -> Element {
    if !shown || !cfg!(target_os = "ios") {
        return rsx! {};
    }
    rsx! {
        button {
            class: "icon-btn thread-find-button",
            aria_label: "Find in thread",
            "data-tip": "Find in thread",
            onclick: move |_| send(Intent::OpenThreadFind),
            crate::common::Icon { d: crate::thread_find::ICON_SEARCH }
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
                                "data-tab": tab_attr(&crumb.intent),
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
                "data-tip": action.disabled_reason.clone().unwrap_or_default(),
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
    // A menu of checked choices (the thread's View) is not a status: no dot.
    let choices = menu.entries.iter().any(|e| e.checked.is_some());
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
                class: if choices { "btn toolbar-btn choice-btn view-menu" } else { "btn toolbar-btn choice-btn" },
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                disabled: blocked,
                "data-tip": menu.disabled_reason.clone().unwrap_or_default(),
                onclick: move |_| open.toggle(),
                if !choices {
                    Dot { tone: menu.tone, active: false }
                }
                "{menu.label}"
                span { aria_hidden: "true", "\u{25be}" }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div { class: "menu split-menu", role: "menu",
                    for (at , entry) in menu.entries.iter().enumerate() {
                        button {
                            key: "{at}",
                            role: if entry.checked.is_some() { "menuitemradio" } else { "menuitem" },
                            aria_checked: entry.checked.map(|c| c.to_string()),
                            disabled: !entry.enabled(),
                            "data-tip": entry.disabled_reason.clone().unwrap_or_default(),
                            onclick: {
                                let intent = entry.intent.clone();
                                move |_| {
                                    open.set(false);
                                    send(intent.clone());
                                }
                            },
                            if let Some(checked) = entry.checked {
                                span { class: "menu-check", aria_hidden: "true",
                                    if checked { "\u{2713}" }
                                }
                            }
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
                            "data-tip": entry.disabled_reason.clone().unwrap_or_default(),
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
                "data-tip": action.disabled_reason.clone().or_else(|| action.tooltip.clone()).unwrap_or_default(),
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
                    Icon { d: ICON_CHEVRON_DOWN, class: "split-more-icon" }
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
                            "data-tip": entry.disabled_reason.clone().unwrap_or_default(),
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
const WORK_TABS: [Tab; 4] = [Tab::Chats, Tab::Scheduled, Tab::Issues, Tab::PullRequests];
/// The tabs under the "Library" heading, in order. Search is not one (plan 01a25804): the sidebar's
/// search field opens the commander instead, and the Search screen stays reachable from there, by
/// deep link, and from the bottom bar of a narrow window, which has no search field.
const LIBRARY_TABS: [Tab; 4] = [Tab::Projects, Tab::Repositories, Tab::Skills, Tab::Usage];

/// The key that opens the commander, as the sidebar's search field shows it.
const fn jump_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘K"
    } else {
        "Ctrl K"
    }
}

/// The sidebar: a search field that opens the commander, Plans first with the live plans nested
/// under it, then the Work and Library sections, and Settings with the connection state at the
/// foot. Settings' pages are in its own sidebar (`settings_nav`), not here. On a narrow window the same buttons are the bottom bar, without the extras.
#[component]
fn TabBar(
    selected: Tab,
    tabs: Vec<TabEntry>,
    live_plans: Vec<LivePlanView>,
    live_threads: Vec<LiveThreadView>,
    environments: Option<EnvironmentSwitcherView>,
    connection: ConnectionView,
    sidebar_width: Option<u32>,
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
            crate::sidebar_resize::SidebarGrip { width: sidebar_width }
            div { class: "brand",
                // Decorative: the wordmark beside it names the app.
                img { class: "brand-logo", src: crate::logo_src(), alt: "" }
                "OpenThrottle"
            }
            button {
                class: "tab-jump",
                "data-tip": "Search plans, threads and commands",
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
                span { class: "tab-jump-label", "Search" }
                span { class: "tab-jump-key mono", "{jump_hint()}" }
            }
            if let Some(switcher) = environments {
                EnvironmentSwitcher { view: switcher }
            }
            // The middle scrolls; the brand and search field above and the foot below stay put.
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
                                    LiveThreadButton { key: "{thread.id}", thread, online: connection.online }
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
                    // Only the bottom bar draws it: a narrow window hides the search field.
                    div { class: "tab-narrow-only", {button(Tab::Search)} }
                }
            }
            div { class: "tab-foot",
                {button(Tab::Settings)}
                div { class: "tab-connection", title: connection.detail.clone().unwrap_or_default(),
                    Dot { tone: connection.tone, active: false }
                    span {
                        if let Some(environment) = &connection.environment {
                            span { class: "tab-environment", title: "This computer's name", "{environment} · " }
                        }
                        "{connection.label}"
                    }
                }
            }
            MoreTab { selected, tabs: tabs.clone() }
        }
    }
}

/// Keeps Tab inside the More sheet, closes it on a swipe down from its top, and sizes it to sit
/// above the bottom bar. Runs once per sheet (`data-trapped`).
const MORE_SHEET_KEYS: &str = r#"
const sheet = document.querySelector('.more-sheet');
if (sheet && !sheet.dataset.trapped) {
  sheet.dataset.trapped = '1';
  const bar = document.querySelector('.tabs');
  const height = bar ? bar.getBoundingClientRect().height : 0;
  document.documentElement.style.setProperty('--more-bar-h', height + 'px');
  sheet.addEventListener('keydown', (event) => {
    if (event.key !== 'Tab') return;
    const items = [...sheet.querySelectorAll('button')].filter((el) => !el.disabled);
    if (!items.length) { event.preventDefault(); return; }
    const first = items[0];
    const last = items[items.length - 1];
    const active = document.activeElement;
    const inside = sheet.contains(active) && active !== sheet;
    if (event.shiftKey && (!inside || active === first)) { event.preventDefault(); last.focus(); }
    else if (!event.shiftKey && (!inside || active === last)) { event.preventDefault(); first.focus(); }
  });
  let startY = null;
  sheet.addEventListener('touchstart', (event) => {
    startY = sheet.scrollTop <= 0 ? event.touches[0].clientY : null;
  }, { passive: true });
  sheet.addEventListener('touchend', (event) => {
    if (startY !== null && event.changedTouches[0].clientY - startY > 60) {
      document.querySelector('.more-backdrop')?.click();
    }
    startY = null;
  }, { passive: true });
}
"#;

/// The compact bottom bar's last slot: More. It opens a sheet with every tab the bar has no slot
/// for, and while the open tab is one of them it takes that tab's label and icon. A wide window
/// hides it (and the sheet) in CSS.
#[component]
fn MoreTab(selected: Tab, tabs: Vec<TabEntry>) -> Element {
    let mut open = use_signal(|| false);
    let in_overflow = Tab::overflow().contains(&selected);
    let (label, icon) = if in_overflow {
        (tab_label(selected), tab_icon(selected))
    } else {
        ("More", "M5 12h.01M12 12h.01M19 12h.01")
    };
    let urgent = tabs
        .iter()
        .any(|e| Tab::overflow().contains(&e.tab) && e.alert.is_some());
    let class = if in_overflow {
        "tab tab-more selected"
    } else {
        "tab tab-more"
    };
    let mut close = move || {
        open.set(false);
        document::eval("document.querySelector('.tab-more')?.focus();");
    };
    rsx! {
        button {
            class: "{class}",
            aria_haspopup: "dialog",
            aria_expanded: "{open()}",
            aria_controls: "more-sheet",
            onclick: move |_| {
                if open() {
                    close();
                } else {
                    open.set(true);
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
                path { d: "{icon}" }
            }
            span { class: "tab-label",
                "{label}"
                if in_overflow {
                    svg {
                        class: "tab-chevron",
                        view_box: "0 0 24 24",
                        fill: "none",
                        stroke: "currentColor",
                        stroke_width: "3",
                        stroke_linecap: "round",
                        stroke_linejoin: "round",
                        path { d: "M6 15l6-6l6 6" }
                    }
                }
            }
            if urgent {
                span { class: "tab-more-dot", role: "img", aria_label: "Needs attention" }
            }
        }
        if open() {
            div { class: "more-backdrop", onclick: move |_| close() }
            div {
                id: "more-sheet",
                class: "more-sheet",
                role: "dialog",
                aria_modal: "true",
                aria_label: "More tabs",
                tabindex: "-1",
                onkeydown: move |event| {
                    if event.key() == Key::Escape {
                        close();
                    }
                },
                onmounted: move |event| async move {
                    let _ = event.set_focus(true).await;
                    document::eval(MORE_SHEET_KEYS);
                },
                div { class: "more-grip", aria_hidden: "true" }
                for tab in Tab::overflow() {
                    {
                        let tab = *tab;
                        let entry = tabs.iter().find(|e| e.tab == tab);
                        let count = entry.and_then(|e| e.count);
                        let alert = entry.and_then(|e| e.alert.clone());
                        let row = if tab == selected { "more-row selected" } else { "more-row" };
                        rsx! {
                            button {
                                key: "{tab_label(tab)}",
                                class: "{row}",
                                "data-tab": tab_attr(&Intent::OpenTab { tab }),
                                aria_current: if tab == selected { "page" } else { "false" },
                                onclick: move |_| {
                                    open.set(false);
                                    send(Intent::OpenTab { tab });
                                },
                                svg {
                                    class: "tab-icon",
                                    view_box: "0 0 24 24",
                                    fill: "none",
                                    stroke: "currentColor",
                                    stroke_width: "2",
                                    stroke_linecap: "round",
                                    stroke_linejoin: "round",
                                    path { d: "{tab_icon(tab)}" }
                                }
                                span { class: "more-row-label", "{tab_label(tab)}" }
                                if let Some(alert) = alert {
                                    span { class: "tab-count alert", "{alert}" }
                                } else if let Some(count) = count {
                                    span { class: "tab-count", "{count}" }
                                }
                            }
                        }
                    }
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
    let tab = tab_attr(&if opens_run {
        Intent::OpenRun {
            plan_id: id.clone(),
            run_id: None,
        }
    } else {
        Intent::OpenPlan {
            plan_id: id.clone(),
        }
    });
    rsx! {
        button {
            class: "live-plan two-line {tone_class}{selected}",
            "data-tip": "{plan.title}: {plan.detail}",
            "data-tab": "{tab}",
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

/// The environments this window shows together: All, then each one (favorites first) with a dot
/// for whether it answers and a star to pin it. Choosing one lists only its threads.
#[component]
fn EnvironmentSwitcher(view: EnvironmentSwitcherView) -> Element {
    rsx! {
        div { class: "env-switcher", role: "group", aria_label: "Environments",
            button {
                class: if view.all_selected { "env-choice selected" } else { "env-choice" },
                "data-row": "environment-all",
                aria_pressed: "{view.all_selected}",
                onclick: move |_| send(Intent::SelectEnvironment { id: None }),
                span { class: "env-name", "All" }
            }
            for choice in view.choices {
                {
                    let (pick, star) = (choice.id.clone(), choice.id.clone());
                    let tone = if choice.online { ot_app_core::Tone::Success } else { ot_app_core::Tone::Warning };
                    rsx! {
                        div { key: "{choice.id}", class: "env-row", "data-row": "environment-choice",
                            button {
                                class: if choice.selected { "env-choice selected" } else { "env-choice" },
                                "data-tip": "{choice.status}",
                                aria_pressed: "{choice.selected}",
                                onclick: move |_| send(Intent::SelectEnvironment { id: Some(pick.clone()) }),
                                Dot { tone, active: false }
                                span { class: "env-name", "{choice.name}" }
                                span { class: "env-count", "{choice.threads}" }
                            }
                            button {
                                class: if choice.favorite { "env-star on" } else { "env-star" },
                                "data-row": "environment-star",
                                "data-tip": if choice.favorite { "Unpin" } else { "Pin to the top" },
                                aria_label: if choice.favorite { "Unpin {choice.name}" } else { "Pin {choice.name}" },
                                aria_pressed: "{choice.favorite}",
                                onclick: move |_| send(Intent::FavoriteEnvironment { id: star.clone() }),
                                if choice.favorite { "★" } else { "☆" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One live thread under Threads: a tone dot, the title and a short note. It opens the thread.
#[component]
fn LiveThreadButton(thread: LiveThreadView, online: bool) -> Element {
    let zone = use_drop_zone();
    let note_class = if thread.needs_you {
        "live-note needs-you"
    } else {
        "live-note"
    };
    let class = zone.class(match (thread.selected, thread.offline.is_some()) {
        (true, true) => "live-plan selected offline",
        (true, false) => "live-plan selected",
        (false, true) => "live-plan offline",
        (false, false) => "live-plan",
    });
    let tip = match &thread.offline {
        Some(reason) => format!("{}: {reason}", thread.title),
        None => format!("{}: {}", thread.title, thread.detail),
    };
    let id = thread.id.clone();
    rsx! {
        button {
            class: "{class}",
            ondragover: move |event| zone.over(&event, online),
            ondragleave: move |_| zone.leave(),
            ondrop: {
                let id = id.clone();
                move |event| {
                    if let Some(files) = zone.dropped(&event, online) {
                        attach_to_chat(id.clone(), files);
                    }
                }
            },
            "data-tip": "{tip}",
            "data-tab": tab_attr(&Intent::OpenChat { chat_id: Some(id.clone()) }),
            aria_current: if thread.selected { "page" } else { "false" },
            onclick: move |_| send(Intent::OpenChat { chat_id: Some(id.clone()) }),
            Dot { tone: thread.tone, active: false }
            span { class: "live-title", "{thread.title}" }
            if let Some(environment) = &thread.environment {
                span { class: "live-env", "data-row": "live-environment", "{environment}" }
            }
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
        Tab::Skills => "Skills",
        Tab::Issues => "Issues",
        Tab::PullRequests => "Pull requests",
        Tab::Search => "Search",
        Tab::Usage => "Usage",
        Tab::Loops => "Loops",
        Tab::Settings => "Settings",
    }
}

/// One 24-unit stroke path per tab. The Threads bubble spans x 4..20, as Plans does.
pub(crate) const fn tab_icon(tab: Tab) -> &'static str {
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
        // A sparkle: a skill.
        Tab::Skills => "M12 3l2 7l7 2l-7 2l-2 7l-2-7l-7-2l7-2z",
        // A circle holding an exclamation mark: an issue.
        Tab::Issues => "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM12 8v5M12 16h.01",
        // A branch merging back: a pull request.
        Tab::PullRequests => {
            "M6 3v12M6 21a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM18 21a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM18 15V9a3 3 0 0 0-3-3h-3M14 3l-2 3l2 3"
        }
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
    // The compact bottom bar keeps the first slots of `Tab::ORDER` in that order and hides the
    // rest behind More (their buttons stay for the sidebar).
    let slot = match Tab::bar().iter().position(|t| *t == tab) {
        Some(at) => format!(" bar-slot-{at}"),
        None => " tab-overflow".to_owned(),
    };
    let class = if tab == selected {
        format!("tab selected{slot}")
    } else {
        format!("tab{slot}")
    };
    rsx! {
        button {
            class: "{class}",
            "data-tab": tab_attr(&Intent::OpenTab { tab }),
            onclick: move |_| send(Intent::OpenTab { tab }),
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
    let class = if banner.quiet {
        "conn-banner quiet".to_owned()
    } else {
        format!("conn-banner {}", crate::common::tone(banner.tone))
    };
    let diagnostics = connection.diagnostics.clone();
    let host = crate::connection_state::daemon_host();
    rsx! {
        div { class: "{class}", role: "status",
            if banner.busy {
                span { class: "conn-spinner", aria_hidden: "true" }
            }
            span { class: "conn-banner-text", "{banner.text}" }
            for BannerAction { action, label } in banner.actions.iter().cloned() {
                // Only a host that runs the daemon can open its Login Items: the packaged Mac app.
                if action != ConnectionAction::OpenLoginItems || host.is_some() {
                    button {
                        key: "{action:?}",
                        class: "btn conn-banner-action",
                        onclick: {
                            let diagnostics = diagnostics.clone();
                            move |_| match action {
                                ConnectionAction::TryAgain => {
                                    send(Intent::RetryConnection);
                                    // And a host that runs the daemon starts it again.
                                    if let Some(host) = host {
                                        (host.try_again)();
                                    }
                                }
                                ConnectionAction::CopyDiagnostics => {
                                    crate::common::copy(&diagnostics, "Diagnostics");
                                }
                                ConnectionAction::OpenLoginItems => {
                                    if let Some(host) = host {
                                        (host.open_login_items)();
                                    }
                                }
                            }
                        },
                        {label}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{NARROW_MAX_WIDTH, WIDE_LISTENER};
    use crate::APP_CSS_INLINE;

    #[test]
    fn the_narrow_breakpoint_matches_the_page() {
        let wide_from = NARROW_MAX_WIDTH + 1.0;
        let wide = format!(
            "(min-width: 1024px), (min-width: {wide_from}px) and (pointer: fine), \
             (min-width: {wide_from}px) and (pointer: none)"
        );
        let narrow =
            format!("(max-width: {NARROW_MAX_WIDTH}px), (max-width: 1023px) and (pointer: coarse)");

        assert!(WIDE_LISTENER.contains(&format!("matchMedia('{wide}')")));
        assert!(APP_CSS_INLINE.contains(&format!("@media {wide} {{")));
        assert!(APP_CSS_INLINE.contains(&format!("@media {narrow} {{")));
    }
}
