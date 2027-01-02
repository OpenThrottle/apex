//! App-wide window shortcuts that the desktop menu also carries: Cmd+B (Ctrl+B off macOS) shows
//! or hides the sidebar, Cmd+I (Ctrl+I) the session details beside a thread, Cmd+J (Ctrl+J) the
//! terminal panel, and Cmd+F (Ctrl+F) focuses the chat list's filter field when it is showing
//! (done in the page, no intent), and `/` focuses the plans list's title filter the same way. Cmd plus another modifier and a key is a project action's chord
//! (plan 69db36ec): the page sends `RunActionShortcut` in the canonical form and app-core runs
//! the current repository's action that has it; a chord no action has passes through. [`ShortcutKeys`]
//! catches the key in the page, in the capture phase so a focused text field cannot swallow it;
//! the menu item calls the same function. Both can fire for one press (a menu accelerator may or
//! may not consume the key before the page sees it), so each shortcut ignores a second call in
//! quick succession, as the commander's toggle does.
//!
//! N (no modifier) steps the threads list's Needs-you panel to the next thread that needs the user,
//! while that panel is on the page; it stays out of text fields and the terminal like the keys
//! below.
//!
//! Queued messages (plan 01a29437): Shift+Cmd+S steers the oldest one into the running turn and
//! Shift+Cmd+E edits the latest, from anywhere but a terminal, by pressing that row's button; with
//! nothing queued the keys pass through. In the composer Cmd+Enter does what Enter does not while
//! a turn runs (queue or steer, Settings > Composer).
//!
//! Shift+Cmd+P pins a project, or unpins it (plan 01a2bf4f): the selected one in the commander, the
//! highlighted one in an open project picker, else the row of the Projects list with the keyboard
//! or the pointer on it. An element says which project it is with `data-project`; with none to pin
//! the key passes through, so an action can still have the chord.
//!
//! E (no modifier) opens or folds every activity group in the thread; it stays out of text fields,
//! the terminal, permission and question cards and the chat list.
//!
//! The terminal's keys (plan 74423800): Ctrl+Shift+` opens a new terminal from anywhere (also a
//! View menu item); Cmd+W closes the focused terminal's tab while a terminal has the keyboard (the
//! Window menu's Close asks [`terminal_has_focus`] first, else closes the window); Cmd+Shift+[ and
//! Cmd+Shift+] move between terminal tabs while the panel has the focus. Cmd+F (Ctrl+Shift+F off
//! macOS, where Ctrl+F belongs to the shell) opens the terminal's find bar while the panel has the
//! focus, ahead of the chat filter's Cmd+F.
//!
//! A thread's Browser pane (plan 01a27bad): Cmd+L focuses its address bar while the pane is on
//! screen, and Cmd+T and Cmd+W open and close one of its tabs while the keyboard is in the pane
//! (the menu's New Tab and Close ask [`crate::browser_pane_has_focus`] first); elsewhere they stay
//! the window's. Cmd+F while the keyboard is in the pane opens its find bar over the page, ahead
//! of the chat filter's Cmd+F.
//!
//! Find in diff (plan 01a29eaa): Cmd+F while the keyboard is in a thread's Changes view or a
//! task's review (an element with `data-find-scope`) opens that view's find bar, ahead of the
//! Browser pane's and the chat's.
//!
//! The window's tabs (plan 01a2785b): Cmd+T opens a tab on a new thread, Cmd+W closes it
//! (anywhere but a terminal, a text field included, typing nothing), Shift+Cmd+T reopens the last
//! one closed, Cmd+Option+O moves focus to a split view's other pane, Cmd+Option+E maximizes the
//! split's beside pane and back (with no split it brings back the tab last shown beside,
//! maximized; plan 01a29ab9), Cmd+1…Cmd+9 select by position (9 is the last), and Ctrl+Tab / Ctrl+Shift+Tab and
//! Cmd+Option+Left / Right step to the next and previous. Off macOS Ctrl stands for Cmd, and a
//! focused terminal keeps those Ctrl keys for its shell, as it keeps Ctrl+K.
//!
//! Change theme is Cmd+Option+A and Change appearance Cmd+Option+Shift+A (Ctrl+Alt elsewhere, plan
//! 01a2c5ba): from anywhere, a text field and the terminal included, and off macOS too, since the first
//! is the way out of a theme that hides the app.
//!
//! A number key (no modifier) presses the button of the newest permission or question card that
//! carries it as `data-key` (app-core words the keys: 1 allows once, 2 always allows in the thread, 3 denies, 4 allows on
//! every run of the automation that started the turn, an option is its number), and stays out of text fields and the
//! terminal. A choice that cannot be made now (a full automation list) carries no key. A pending card
//! that is scrolled out of the thread's view takes no number key, and Enter on it only brings it back:
//! nobody approves what they cannot see.
//!
//! The text fields here are plain (`input`, `textarea`): Cmd+B and Cmd+I are not bold or italic
//! in any of them.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use dioxus::prelude::*;
use ot_app_core::{Intent, WindowTabInput};

use crate::commander::send_outside;

/// Cmd+B, Cmd+I and Cmd+J on macOS, Ctrl elsewhere, with no other modifier; and the action
/// chords, which `__RESERVED__` (the chords the app and system own) keeps clear of.
const KEY_LISTENER: &str = r"
const mac = /Mac|iPhone|iPad/.test(navigator.platform);
const reserved = new Set(__RESERVED__);
const NAMED = { ArrowUp: 'up', ArrowDown: 'down', ArrowLeft: 'left', ArrowRight: 'right', Space: 'space',
  Enter: 'enter', Tab: 'tab', Minus: 'minus', Equal: 'equal', Comma: 'comma', Period: 'period',
  Slash: 'slash', Semicolon: 'semicolon', Quote: 'quote', Backslash: 'backslash',
  BracketLeft: 'bracketleft', BracketRight: 'bracketright', Backquote: 'backquote', Escape: 'escape' };
// The physical key, so Option's alternate characters do not change the chord.
const chordKey = (event) => {
  const code = event.code || '';
  if (/^Key[A-Z]$/.test(code)) return code.slice(3).toLowerCase();
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  if (/^F([1-9]|1[0-9]|20)$/.test(code)) return code.toLowerCase();
  return NAMED[code] || null;
};
const EDITING = new Set(['left', 'right', 'up', 'down']);
const within = (selector) => {
  const active = document.activeElement;
  return !!(active && active.closest && active.closest(selector));
};
// Whether enough of a pending card is in its thread's view to answer it by key: what `data-away` says
// (request_card.rs), measured now. A card anywhere else is always shown whole.
const cardShown = (card) => {
  const thread = card.closest('.asks') && card.closest('.thread');
  if (!thread) return true;
  const a = card.getBoundingClientRect();
  const b = thread.getBoundingClientRect();
  return Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) >= 24;
};
const claim = (event, message) => {
  event.preventDefault();
  event.stopPropagation();
  dioxus.send(message);
};
// A click on a diff's text focuses nothing (the keyboard stays on the page), so the find scope
// the pointer last pressed in stands in for the focused element until the focus moves elsewhere.
let pressedScope = null;
window.addEventListener('pointerdown', (event) => {
  pressedScope = event.target && event.target.closest ? event.target.closest('[data-find-scope]') : null;
}, true);
const activeFindScope = () => {
  const active = document.activeElement;
  const focused = active && active.closest && active.closest('[data-find-scope]');
  if (focused) return focused;
  const idle = !active || active === document.body || active === document.documentElement;
  return idle && pressedScope && pressedScope.isConnected ? pressedScope : null;
};
// The project Cmd+Shift+P pins. An open commander or popover has the keyboard, so nothing behind it
// is looked at.
const projectToPin = () => {
  if (document.querySelector('.cmd-panel')) return document.querySelector('.cmd-row.selected[data-project]');
  if (document.querySelector('.popover-list')) return document.querySelector('.popover-row.highlighted[data-project]');
  if (document.querySelector('.modal-overlay')) return null;
  const active = document.activeElement;
  const focused = active && active.closest && active.closest('.pg-row[data-project]');
  return focused || document.querySelector('.pg-row[data-project]:hover');
};
// A pinned row moves to another group, which draws it anew: give the new row the focus.
const keepFocusOn = (row, id, tries = 40) => {
  if (row.isConnected) {
    if (tries > 0) setTimeout(() => keepFocusOn(row, id, tries - 1), 50);
    return;
  }
  const moved = document.querySelector(`.pg-row[data-project='${id}']`);
  if (moved && document.activeElement === document.body) moved.focus();
};
window.addEventListener('keydown', (event) => {
  const cmd = mac ? event.metaKey : (event.ctrlKey && !event.metaKey);
  const ctrl = mac && event.ctrlKey;
  // Ctrl+Shift+` on every platform: a new terminal, before the terminal itself sees the key.
  if (event.ctrlKey && event.shiftKey && !event.metaKey && !event.altKey && event.code === 'Backquote') {
    if (!event.repeat) claim(event, 'new-terminal');
    return;
  }
  // Cmd+Option+A opens the theme picker, with Shift the next appearance, wherever the keyboard is.
  // By the key's code: Option changes the character. AltGr is Ctrl+Alt off macOS, and types.
  if (cmd && !ctrl && event.altKey && event.code === 'KeyA'
      && (mac || !event.getModifierState('AltGraph'))) {
    if (!event.repeat) claim(event, event.shiftKey ? 'change-appearance' : 'change-theme');
    else event.preventDefault();
    return;
  }
  // The slash key focuses the plans, threads, issues or automations list filter, unless a field already has the keyboard.
  if (event.key === '/' && !event.metaKey && !event.ctrlKey && !event.altKey && !event.repeat) {
    const active = document.activeElement;
    const typing = active && active.closest
      && active.closest('input, textarea, select, [contenteditable]:not([contenteditable=false])');
    const field = document.getElementById('plans-filter') || document.getElementById('chat-filter')
      || document.getElementById('issues-filter') || document.getElementById('projects-filter') || document.getElementById('repositories-filter') || document.getElementById('skills-filter') || document.getElementById('skill-library-filter') || document.getElementById('automations-filter') || document.getElementById('loops-filter');
    if (!typing && field) {
      event.preventDefault();
      event.stopPropagation();
      field.focus();
      field.select();
    }
    return;
  }
  // E folds or opens every activity group in the thread, unless a field, the terminal, a card
  // waiting on an answer or the chat list (its own letter keys) has the keyboard.
  if (event.key.toLowerCase() === 'e' && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) {
    if (!event.repeat && document.querySelector('.thread .act-group')
        && !within('input, textarea, select, [contenteditable]:not([contenteditable=false]), .term-host, .perm-card, .chat-list-scroll')) {
      claim(event, 'toggle-activity');
    }
    return;
  }
  // N steps the threads list's Needs-you panel to the next thread, while it is on the page and
  // no field, the terminal or a card's reason field has the keyboard.
  if (event.key.toLowerCase() === 'n' && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) {
    if (!event.repeat && document.querySelector('.ny-panel')
        && !within('input, textarea, select, [contenteditable]:not([contenteditable=false]), .term-host')) {
      claim(event, 'needs-you-next');
    }
    return;
  }
  // Enter on a pending card that is out of view shows it, and answers nothing.
  if (event.key === 'Enter' && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) {
    const card = document.activeElement;
    if (card && card.matches('.asks .perm-card') && !cardShown(card)) {
      event.preventDefault();
      event.stopPropagation();
      card.scrollIntoView({ block: 'end' });
      return;
    }
  }
  // A number key presses the button of the card waiting on an answer that carries it
  // (`data-key`: the permission card's Allow once, Always allow, Deny and Allow on every run, a question's numbered options), unless
  // a field or the terminal has the keyboard. The newest card in view with that key wins.
  if (/^[1-9]$/.test(event.key) && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) {
    if (!event.repeat
        && !within('input, textarea, select, [contenteditable]:not([contenteditable=false]), .term-host')) {
      const cards = document.querySelectorAll('.perm-card');
      for (let i = cards.length - 1; i >= 0; i--) {
        if (!cardShown(cards[i])) continue;
        const button = cards[i].querySelector(`[data-key='${event.key}']:not(:disabled)`);
        if (button) {
          event.preventDefault();
          event.stopPropagation();
          button.click();
          break;
        }
      }
    }
    return;
  }
  // The window's tabs (plan 01a2785b). Off macOS a focused terminal keeps its Ctrl keys for the
  // shell (Ctrl+T, Ctrl+1…); on macOS Cmd is never the shell's.
  const shellKeys = !mac && within('.term-host');
  if (event.ctrlKey && !event.metaKey && !event.altKey && event.code === 'Tab' && !shellKeys) {
    claim(event, event.shiftKey ? 'tab-previous' : 'tab-next');
    return;
  }
  // Cmd+Option+Left/Right step to the previous and next tab too, like Safari and Chrome: wherever
  // the keyboard is, a text field included (the chord edits nothing there).
  if (cmd && !ctrl && event.altKey && !event.shiftKey && !shellKeys
      && (event.code === 'ArrowLeft' || event.code === 'ArrowRight')) {
    claim(event, event.code === 'ArrowLeft' ? 'tab-previous' : 'tab-next');
    return;
  }
  // Cmd+Option+O moves focus to the split view's other pane (plan 01a2785b); nothing without a split.
  if (cmd && !ctrl && event.altKey && !event.shiftKey && event.code === 'KeyO' && !shellKeys) {
    if (!event.repeat) claim(event, 'pane-other');
    else event.preventDefault();
    return;
  }
  // Cmd+Option+E maximizes the split's beside pane, and back (plan 01a29ab9).
  if (cmd && !ctrl && event.altKey && !event.shiftKey && event.code === 'KeyE' && !shellKeys) {
    if (!event.repeat) claim(event, 'pane-maximize');
    else event.preventDefault();
    return;
  }
  // Cmd+Shift+S steers the oldest queued message and Cmd+Shift+E edits the latest, through
  // that row's button; with none to press the key passes through.
  if (cmd && !ctrl && !event.altKey && event.shiftKey
      && (event.code === 'KeyS' || event.code === 'KeyE') && !within('.term-host')) {
    const steer = event.code === 'KeyS';
    const buttons = document.querySelectorAll(
      `.queue [data-queue='${steer ? 'steer' : 'edit'}']:not(:disabled)`);
    const button = buttons[steer ? 0 : buttons.length - 1];
    if (button) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) button.click();
    }
    return;
  }
  // Cmd+Shift+P pins the highlighted project: in the commander, in a picker, else in the list.
  if (cmd && !ctrl && !event.altKey && event.shiftKey && event.code === 'KeyP' && !within('.term-host')) {
    const row = projectToPin();
    if (row) {
      const id = row.getAttribute('data-project');
      if (event.repeat) event.preventDefault();
      else claim(event, 'pin-project:' + id);
      if (!event.repeat && row === document.activeElement) keepFocusOn(row, id);
      return;
    }
  }
  // Cmd+Shift+C picks an element of the Browser pane's page while the keyboard is in the pane,
  // as a browser's inspector does (plan 01a27bad).
  if (cmd && !ctrl && !event.altKey && event.shiftKey && event.code === 'KeyC'
      && within('.browser-pane')) {
    if (!event.repeat) claim(event, 'browser-pick');
    else event.preventDefault();
    return;
  }
  // A thread's Browser pane (plan 01a27bad): Cmd+L focuses its address bar while it is on screen;
  // Cmd+T and Cmd+W open and close its tabs while the keyboard is in it, and the window's otherwise.
  if (cmd && !ctrl && !event.altKey && !event.shiftKey) {
    const code = event.code || '';
    const address = document.getElementById('browser-address');
    if (code === 'KeyL' && address && !within('.term-host')) {
      event.preventDefault();
      event.stopPropagation();
      address.focus();
      address.select();
      return;
    }
    // The Changes view or a task's review (plan 01a29eaa): ⌘F opens its find bar over the diff
    // while the keyboard is anywhere in it, ahead of the thread's and the Browser pane's.
    const findScope = activeFindScope();
    if (code === 'KeyF' && findScope) {
      if (!event.repeat) claim(event, 'changes-find:' + findScope.getAttribute('data-find-scope'));
      else event.preventDefault();
      return;
    }
    if (code === 'KeyF' && within('.browser-pane')) {
      if (!event.repeat) claim(event, 'browser-find');
      else event.preventDefault();
      return;
    }
    if ((code === 'KeyT' || code === 'KeyW') && within('.browser-pane')) {
      if (!event.repeat) claim(event, code === 'KeyT' ? 'browser-new-tab' : 'browser-close-tab');
      else event.preventDefault();
      return;
    }
  }
  if (cmd && !ctrl && !event.altKey) {
    const code = event.code || '';
    if (!event.shiftKey && code === 'KeyW' && within('.term-host')) {
      if (!event.repeat) claim(event, 'close-terminal');
      return;
    }
    // Cmd+W anywhere else closes the tab, a text field and the rest of the terminal panel
    // included, and types nothing; not while a busy shell's close asks (that dialog has it).
    if (!event.shiftKey && code === 'KeyW') {
      if (document.querySelector('.term-close-terminate')) event.preventDefault();
      else if (!event.repeat) claim(event, 'tab-close');
      else event.preventDefault();
      return;
    }
    if (code === 'KeyT' && !shellKeys) {
      if (!event.repeat) claim(event, event.shiftKey ? 'tab-reopen' : 'tab-new');
      else event.preventDefault();
      return;
    }
    if (!event.shiftKey && /^Digit[1-9]$/.test(code) && !shellKeys) {
      claim(event, 'tab-select:' + code.slice(5));
      return;
    }
    if (event.shiftKey && (code === 'BracketLeft' || code === 'BracketRight') && within('#term-panel')) {
      claim(event, code === 'BracketLeft' ? 'terminal-previous' : 'terminal-next');
      return;
    }
    if (code === 'KeyF' && event.shiftKey !== mac && within('#term-panel')) {
      if (!event.repeat) claim(event, 'terminal-find');
      return;
    }
    // A thread (plan 01a29e9f): ⌘F opens its find bar while the keyboard is in the thread, its
    // composer or nowhere in particular; the Browser pane, the terminal and the Changes view took
    // theirs above.
    if (!event.shiftKey && code === 'KeyF' && document.querySelector('[data-thread-find]')
        && !within('.browser-pane') && !within('#term-panel') && !activeFindScope()
        && (within('.chat, .dock, .plan-chat, .thread-find-scope') || !within('input, textarea, [contenteditable], aside, nav'))) {
      if (!event.repeat) claim(event, 'thread-find');
      else event.preventDefault();
      return;
    }
  }
  if (cmd && (ctrl || event.altKey || event.shiftKey)) {
    const key = chordKey(event);
    const chord = key && ['cmd', ctrl && 'ctrl', event.altKey && 'alt', event.shiftKey && 'shift', key]
      .filter(Boolean).join('+');
    // Only a chord one of the current repository's actions has (`window.__otActionChords`, kept
    // by [`ShortcutKeys`]); any other passes through untouched.
    const ours = window.__otActionChords || new Set();
    if (chord && !reserved.has(chord) && ours.has(chord)) {
      // Arrows with Shift or Option move or select by word and line in a text field: leave those
      // to the field, and still let an action have the chord.
      const typing = event.target && event.target.closest
        && event.target.closest('input, textarea, select, [contenteditable]:not([contenteditable=false])');
      if (!(typing && EDITING.has(key))) event.preventDefault();
      event.stopPropagation();
      dioxus.send('chord:' + chord);
    }
    return;
  }
  const modifier = mac ? (event.metaKey && !event.ctrlKey) : (event.ctrlKey && !event.metaKey);
  // A held key repeats: one press is one toggle.
  if (!modifier || event.altKey || event.shiftKey || event.repeat) return;
  if (event.key.toLowerCase() === 'f') {
    // Focus the chat sidebar's filter when it is on screen; otherwise leave the key alone.
    const field = document.getElementById('chat-filter');
    if (field) {
      event.preventDefault();
      event.stopPropagation();
      field.focus();
      field.select();
    }
    return;
  }
  const key = { b: 'sidebar', i: 'details', j: 'terminal' }[event.key.toLowerCase()];
  if (key) {
    event.preventDefault();
    event.stopPropagation();
    dioxus.send(key);
  }
}, true);
await new Promise(() => {});
";

/// Two presses of one shortcut closer than this are one press seen twice.
const DEBOUNCE: Duration = Duration::from_millis(250);

static LAST: Mutex<Option<HashMap<&'static str, Instant>>> = Mutex::new(None);

/// Sends `intent` unless the same shortcut fired within [`DEBOUNCE`].
fn send_once(shortcut: &'static str, intent: Intent) {
    let now = Instant::now();
    if let Ok(mut last) = LAST.lock() {
        let last = last.get_or_insert_with(HashMap::new);
        if last
            .get(shortcut)
            .is_some_and(|at| now.duration_since(*at) < DEBOUNCE)
        {
            return;
        }
        last.insert(shortcut, now);
    }
    send_outside(intent);
}

/// Shows the sidebar, or hides it. Safe to call from the menu handler and the page's key handler
/// for the same press.
pub fn toggle_sidebar() {
    send_once("sidebar", Intent::ToggleSidebar);
}

/// Opens the theme picker, or closes it, putting the theme back (Cmd+Option+A, View › Change
/// Theme…). Safe to call twice for one press, like [`toggle_sidebar`].
pub fn change_theme() {
    send_once("change-theme", Intent::ToggleThemePicker);
}

/// Changes the color scheme to the next of System, Light and Dark (Cmd+Option+Shift+A, View ›
/// Change Appearance). Safe to call twice for one press, like [`toggle_sidebar`].
pub fn change_appearance() {
    send_once("change-appearance", Intent::CycleAppearance);
}

/// Captures the window behind OpenThrottle into the draft (File › Take SnapShot).
pub fn take_snap_shot() {
    send_once("take-snapshot", Intent::TakeSnapShot);
}

/// Shows the Welcome page again (Help › Welcome); app-core ignores it where there is none.
pub fn open_welcome() {
    send_once(
        "welcome",
        Intent::Welcome {
            input: ot_app_core::WelcomeInput::Open,
        },
    );
}

/// Shows the session details beside the thread on screen, or hides them; app-core ignores it
/// anywhere else. Safe to call twice for one press, like [`toggle_sidebar`].
pub fn toggle_session_details() {
    send_once("details", Intent::ToggleChatDrawer);
}

/// Shows the terminal panel at the bottom, or hides it (only hides: the terminals keep running).
/// Safe to call twice for one press, like [`toggle_sidebar`].
pub fn toggle_terminal() {
    send_once("terminal", Intent::ToggleTerminalPanel);
}

/// Opens every activity group in the thread, or folds them all (E). Safe to call twice for one
/// press, like [`toggle_sidebar`].
fn toggle_activity_groups() {
    send_once("toggle-activity", Intent::ToggleAllActivityGroups);
}

/// Steps the threads list's Needs-you panel to the next thread (N). Safe to call twice for one
/// press, like [`toggle_sidebar`].
fn next_needs_you() {
    send_once(
        "needs-you-next",
        Intent::NeedsYouStep {
            direction: ot_app_core::StepDirection::Next,
        },
    );
}

/// Opens a new terminal (Ctrl+Shift+`). Safe to call twice for one press, like [`toggle_sidebar`].
pub fn new_terminal() {
    send_once("new-terminal", Intent::NewTerminal);
}

/// Closes the focused terminal's tab. Safe to call twice for one press, like [`toggle_sidebar`].
pub fn close_focused_terminal() {
    send_once("close-terminal", Intent::CloseFocusedTerminal);
}

fn window_tab(shortcut: &'static str, input: WindowTabInput) {
    send_once(shortcut, Intent::WindowTab { input });
}

/// Opens a tab on a new thread (Cmd+T), right after the active one. Safe to call twice for
/// one press, like [`toggle_sidebar`].
pub fn new_window_tab() {
    window_tab("tab-new", WindowTabInput::New);
}

/// Closes the active tab (Cmd+W); app-core keeps the last one. Safe to call twice for one press,
/// like [`toggle_sidebar`].
pub fn close_window_tab() {
    window_tab("tab-close", WindowTabInput::Close { id: None });
}

/// Opens a tab in the Browser pane that has the keyboard (Cmd+T there): its address bar, empty
/// and focused. Safe to call twice for one press, like [`toggle_sidebar`].
pub fn new_browser_tab() {
    send_once(
        "browser-new-tab",
        Intent::BrowserPane {
            chat_id: None,
            input: ot_app_core::browser_pane::BrowserPaneInput::NewTab,
        },
    );
}

/// Zooms the selected page of the Browser pane that has the keyboard (Cmd+, Cmd-, Cmd 0 there)
/// instead of the app's text. Safe to call twice for one press, like [`toggle_sidebar`].
pub(crate) fn zoom_browser_page(step: crate::TextZoom) {
    use ot_app_core::browser_pane::BrowserPaneInput;
    let (key, input) = match step {
        crate::TextZoom::Increase => ("browser-zoom-in", BrowserPaneInput::ZoomIn),
        crate::TextZoom::Decrease => ("browser-zoom-out", BrowserPaneInput::ZoomOut),
        crate::TextZoom::Reset => ("browser-zoom-reset", BrowserPaneInput::ResetZoom),
    };
    send_once(
        key,
        Intent::BrowserPane {
            chat_id: None,
            input,
        },
    );
}

/// Closes the selected tab of the Browser pane that has the keyboard (Cmd+W there). Safe to call
/// twice for one press, like [`toggle_sidebar`].
pub fn close_browser_tab() {
    send_once(
        "browser-close-tab",
        Intent::BrowserPane {
            chat_id: None,
            input: ot_app_core::browser_pane::BrowserPaneInput::CloseSelected,
        },
    );
}

/// Brings back the tab closed last (Shift+Cmd+T). Safe to call twice for one press.
pub fn reopen_window_tab() {
    window_tab("tab-reopen", WindowTabInput::Reopen);
}

/// Selects the next tab, wrapping round (Ctrl+Tab). A held Ctrl+Tab steps once per press: the
/// debounce only drops the menu's copy of the same press.
pub fn next_window_tab() {
    window_tab("tab-next", WindowTabInput::Next);
}

/// Selects the previous tab, wrapping round (Ctrl+Shift+Tab). Safe to call twice for one press.
pub fn previous_window_tab() {
    window_tab("tab-previous", WindowTabInput::Previous);
}

/// Moves focus to the split view's other pane (Cmd+Option+O). Safe to call twice for one press.
fn focus_other_pane() {
    window_tab("pane-other", WindowTabInput::FocusOtherPane);
}

/// Maximizes the split's beside pane, or shows both again (Cmd+Option+E, View › Maximize Beside
/// Pane). With no split it brings back the tab last shown beside, maximized. Safe to call twice
/// for one press.
pub fn toggle_maximized_pane() {
    window_tab("pane-maximize", WindowTabInput::ToggleMaximize);
}

/// Selects the tab at `position`, 1 to 9 (Cmd+1…Cmd+9; 9 is the last).
fn select_window_tab_at(position: u32) {
    const KEYS: [&str; 9] = [
        "tab-select-1",
        "tab-select-2",
        "tab-select-3",
        "tab-select-4",
        "tab-select-5",
        "tab-select-6",
        "tab-select-7",
        "tab-select-8",
        "tab-select-9",
    ];
    let Some(key) = position
        .checked_sub(1)
        .and_then(|at| KEYS.get(usize::try_from(at).ok()?))
    else {
        return;
    };
    window_tab(key, WindowTabInput::SelectAt { position });
}

/// A Cmd chord as the page's tooltips show it: `⌘T` on macOS, `Ctrl+T` elsewhere.
pub(crate) fn tab_key_hint(key: &str) -> String {
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        format!("\u{2318}{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

/// The keys that open something in a new window with `key`: ⇧⌘ on macOS, Ctrl+Shift+ elsewhere
/// (plan 01a2785b).
pub(crate) fn window_key_hint(key: &str) -> String {
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        format!("\u{21e7}\u{2318}{key}")
    } else {
        format!("Ctrl+Shift+{key}")
    }
}

/// Whether a terminal widget has the keyboard, so Cmd+W closes its tab rather than the window.
pub async fn terminal_has_focus() -> bool {
    let mut ask = document::eval(
        "const a = document.activeElement; dioxus.send(!!(a && a.closest && a.closest('.term-host')));",
    );
    ask.recv::<bool>().await.unwrap_or(false)
}

/// Whether a terminal widget has the keyboard and so keeps Cmd/Ctrl+K from the commander. On
/// macOS this also asks the daemon to clear that terminal's scrollback and everything above the
/// cursor's line, like Terminal.app's ⌘K, through the widget's hook (`Intent::ClearTerminal` for
/// its terminal; a second clear for one press drops nothing more); elsewhere Ctrl+K is the shell's
/// kill-line and nothing is cleared. The macOS menu's Cmd+K asks this, as the page's key handler
/// decides the same; off macOS the menu item has no accelerator, so it never sees Ctrl+K.
pub async fn terminal_takes_commander_key() -> bool {
    let mut ask = document::eval(
        "const a = document.activeElement; \
         const terminal = !!(a && a.closest && a.closest('.term-host')); \
         if (terminal && /Mac|iPhone|iPad/.test(navigator.platform) && window.__otTerminalClear) \
           window.__otTerminalClear(); \
         dioxus.send(terminal);",
    );
    ask.recv::<bool>().await.unwrap_or(false)
}

/// Whether the confirm before closing a busy shell is open (plan 01a2445b). Cmd+W then does
/// nothing: the dialog has the keyboard, so it would otherwise close the window under it.
pub async fn terminal_close_confirm_open() -> bool {
    let mut ask = document::eval("dioxus.send(!!document.querySelector('.term-close-terminate'));");
    ask.recv::<bool>().await.unwrap_or(false)
}

/// Catches the shortcuts above anywhere in the page. Draws nothing. `chords` are the current
/// repository's action chords (`AppView::action_chords`): the only ones the page claims.
#[component]
pub(crate) fn ShortcutKeys(chords: Vec<String>) -> Element {
    use_effect(use_reactive!(|chords| {
        let list = serde_json::to_string(&chords).unwrap_or_else(|_| "[]".to_owned());
        document::eval(&format!("window.__otActionChords = new Set({list});"));
    }));
    let window = crate::app_windows::use_this_window();
    use_future(move || async move {
        let reserved = serde_json::to_string(ot_app_core::domain::RESERVED_SHORTCUTS)
            .unwrap_or_else(|_| "[]".to_owned());
        let mut listener = document::eval(&KEY_LISTENER.replace("__RESERVED__", &reserved));
        while let Ok(key) = listener.recv::<String>().await {
            // The key reached this window's page: it is the one in front, so the shortcut acts
            // on this window's app.
            crate::app_windows::set_front_window(window);
            match key.as_str() {
                "sidebar" => toggle_sidebar(),
                "details" => toggle_session_details(),
                "change-theme" => change_theme(),
                "change-appearance" => change_appearance(),
                "terminal" => toggle_terminal(),
                "new-terminal" => new_terminal(),
                "toggle-activity" => toggle_activity_groups(),
                "needs-you-next" => next_needs_you(),
                "close-terminal" => close_focused_terminal(),
                "tab-close" => close_window_tab(),
                "browser-new-tab" => new_browser_tab(),
                "browser-close-tab" => close_browser_tab(),
                "browser-find" => send_outside(Intent::BrowserPane {
                    chat_id: None,
                    input: ot_app_core::browser_pane::BrowserPaneInput::OpenFind,
                }),
                "browser-pick" => send_outside(Intent::BrowserPane {
                    chat_id: None,
                    input: ot_app_core::browser_pane::BrowserPaneInput::TogglePicker,
                }),
                "tab-new" => new_window_tab(),
                "tab-reopen" => reopen_window_tab(),
                "tab-next" => next_window_tab(),
                "tab-previous" => previous_window_tab(),
                "pane-other" => focus_other_pane(),
                "pane-maximize" => toggle_maximized_pane(),
                "terminal-find" => send_outside(Intent::OpenTerminalSearch),
                "thread-find" => send_outside(Intent::OpenThreadFind),
                "terminal-previous" => send_outside(Intent::StepTerminal {
                    direction: ot_app_core::StepDirection::Previous,
                }),
                "terminal-next" => send_outside(Intent::StepTerminal {
                    direction: ot_app_core::StepDirection::Next,
                }),
                _ => {
                    if let Some(scope) = key.strip_prefix("changes-find:") {
                        let input = ot_app_core::ChangesInput::OpenFind;
                        send_outside(if scope == "task" {
                            Intent::TaskChanges {
                                input: ot_app_core::TaskChangesInput::Review { input },
                            }
                        } else {
                            Intent::Changes { input }
                        });
                    } else if let Some(position) = key
                        .strip_prefix("tab-select:")
                        .and_then(|digit| digit.parse::<u32>().ok())
                    {
                        select_window_tab_at(position);
                    } else if let Some(project_id) = key.strip_prefix("pin-project:") {
                        send_outside(Intent::ToggleProjectPin {
                            project_id: project_id.to_owned(),
                        });
                    } else if let Some(chord) = key.strip_prefix("chord:") {
                        send_outside(Intent::RunActionShortcut {
                            chord: chord.to_owned(),
                        });
                    }
                }
            }
        }
    });
    rsx! {}
}
