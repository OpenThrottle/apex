//! The terminal on a touch screen (plan 01a2bf4e): the page scripts and the key row that let an
//! iPhone or iPad type into, scroll and size the xterm widget of [`crate::terminal`].
//!
//! - [`LAYOUT`] places the panel: on a narrow window it fills the space under the page's header, and
//!   on any it stays above the on-screen keyboard, which covers the page without resizing it.
//! - [`TOUCH`] runs inside each widget's script: a finger drag scrolls, a tap brings the keyboard up,
//!   text the keyboard inserts without a key press (dictation, a suggestion, an emoji) is sent once, and
//!   the client in use takes the terminal's size (`claim`).
//! - A long-press opens [`TouchMenu`], whose items are app-core's `terminal_menu`, and its Select Text
//!   opens [`TextSheet`]: the terminal's text as the page's own, which iOS can select in (xterm draws on
//!   a canvas).
//! - [`KeyRow`] is the row of keys an on-screen keyboard lacks; app-core's `key_row` says what they send.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use dioxus::prelude::*;
use ot_app_core::TerminalView;
use ot_app_core::terminal::{
    KeyRowKey, TerminalMenuAction, key_row, paste_disabled_reason, terminal_menu,
};

use crate::common::copy;
use crate::open_in_tab::ContextMenu;

/// Keeps three things on the root element, once per page: `--term-top` (the foot of the page's header),
/// `--term-keyboard` (how much of the page the on-screen keyboard covers while the panel has it) and the
/// class `term-touch` (the key row shows). `window.otTerminalLayout()` measures again.
///
/// The row shows for a coarse pointer until a key arrives that an on-screen keyboard cannot have
/// sent (its events name no physical key, `code`), and again when an on-screen keyboard comes up.
pub(crate) const LAYOUT: &str = r"
if (!window.otTerminalLayout) {
  const root = document.documentElement;
  const visible = window.visualViewport;
  const coarse = window.matchMedia('(pointer: coarse)');
  // An on-screen keyboard is taller than this; the bar iPadOS shows in its place, with a hardware
  // keyboard too, is not (172px on a 13-inch iPad).
  const KEYBOARD = 190;
  let hardware = false;
  let header = null;
  const covered = () => visible
    ? Math.max(0, Math.round(root.clientHeight - visible.height * visible.scale)) : 0;
  const place = () => {
    const panel = document.getElementById('term-panel');
    const typing = !!panel && panel.contains(document.activeElement);
    const under = typing ? covered() : 0;
    if (under > KEYBOARD) hardware = false;
    root.style.setProperty('--term-keyboard', under + 'px');
    root.classList.toggle('term-keyboard-up', under > KEYBOARD);
    // WebKit scrolls the page to show a field the keyboard would cover. The panel ends above the
    // keyboard instead, so the page goes back.
    if (typing && (window.scrollY > 0 || (visible && visible.offsetTop > 0))) window.scrollTo(0, 0);
    const now = document.querySelector('.main > .header');
    if (now !== header) {
      if (header) sizes.unobserve(header);
      header = now;
      if (header) sizes.observe(header);
    }
    if (header) root.style.setProperty('--term-top', Math.round(header.offsetTop + header.offsetHeight) + 'px');
    root.classList.toggle('term-touch', window.otTerminalTouch ?? (coarse.matches && !hardware));
  };
  const sizes = new ResizeObserver(() => place());
  window.otTerminalLayout = place;
  visible?.addEventListener('resize', place);
  visible?.addEventListener('scroll', place);
  window.addEventListener('resize', place);
  coarse.addEventListener('change', place);
  document.addEventListener('focusin', place);
  document.addEventListener('focusout', () => requestAnimationFrame(place));
  document.addEventListener('keydown', (event) => {
    if (!event.isTrusted || hardware || !event.code || event.code === 'Unidentified') return;
    if (!coarse.matches || covered() > KEYBOARD) return;
    hardware = true;
    place();
  }, true);
  const main = document.querySelector('.main');
  if (main) new MutationObserver(place).observe(main, { childList: true });
  // Every Paste button (the key row's, the long-press menu's) pastes into the terminal that is shown.
  // Heard in the page, inside the tap: WebKit lets a page read the clipboard only there.
  document.addEventListener('click', (event) => {
    if (!event.target.closest?.('.term-paste:not(:disabled)')) return;
    // The page stands still while iOS asks, so the menu is given a moment to go first. A timer this
    // short still counts as part of the tap.
    setTimeout(() => window.__otTerminalPaste?.(), 60);
  }, true);
}
window.otTerminalLayout();
";

/// Part of a widget's script, after `measure`: it uses the script's `term`, `host`, `input`,
/// `active`, `sized`, `sliding` and `claimLater`. Everything but `claim` answers touch events only, so a mouse or a trackpad gets
/// xterm's own behaviour.
pub(crate) const TOUCH: &str = r"
// The terminal has one size, shared by every client on it: the one being used sets it. A use says
// so at most once a second, since only the daemon knows whether another client changed it.
let claimedAt = -Infinity;
const claim = () => {
  if (!active || !sized() || performance.now() - claimedAt < 1000) return;
  if (sliding()) { claimLater = true; return; }
  claimedAt = performance.now();
  dioxus.send({ k: 'claim', rows: term.rows, cols: term.cols });
};
for (const use of ['keydown', 'beforeinput', 'paste', 'pointerdown']) host.addEventListener(use, claim, true);
// Back in this window with the terminal holding the keyboard.
const returned = () => { if (host.contains(document.activeElement)) claim(); };
window.addEventListener('focus', returned);

// Text from an on-screen keyboard that came with no key xterm handled: dictation, a suggestion, an
// emoji. Taken here and kept out of the hidden field, so xterm does not read it a second time. An IME's
// composition stays xterm's, and so does a paste.
const onScreen = 'ontouchstart' in window;
if (onScreen) {
  // xterm sends some keys (a space) on `keypress` and lets the character into the field as well.
  let pressed = false;
  term.textarea.addEventListener('keydown', () => { pressed = false; });
  term.textarea.addEventListener('keypress', () => { pressed = true; });
  term.textarea.addEventListener('keyup', () => { pressed = false; });
  term.textarea.addEventListener('beforeinput', (event) => {
    const kind = event.inputType;
    if (event.isComposing || /Composition|FromPaste|FromDrop/.test(kind)) return;
    if (pressed) { pressed = false; event.preventDefault(); return; }
    let text;
    if (kind === 'insertLineBreak' || kind === 'insertParagraph') text = '\r';
    else if (kind === 'deleteContentBackward') text = '\x7f';
    else if (kind.startsWith('insert')) {
      text = (event.data ?? event.dataTransfer?.getData('text/plain') ?? '').replace(/\r?\n/g, '\r');
    } else return;
    event.preventDefault();
    if (text) term.input(text, true);
  });
}

// A finger: a tap brings the keyboard up, a drag scrolls by whole rows. In a program that has the
// whole screen or asked for the mouse, each row is one step of the mouse wheel, so xterm does what it does
// for a wheel (arrow keys for less, a report for vim).
const TAP_DISTANCE = 8; // px a finger may move and still be a tap
const HOLD = 500; // ms a finger rests before the menu opens, as iOS has it
let finger = null;
let glide = 0;
let holding = 0;
// A finger that rested: the menu opens under it, and lifting it is no tap.
const held = () => {
  if (!finger || finger.moved || !active) return;
  finger.held = true;
  claim();
  dioxus.send({ k: 'menu', x: finger.startX, y: finger.startY, selected: term.hasSelection() });
};
const rowHeight = () => host.querySelector('.xterm-screen').clientHeight / term.rows || 16;
const wholeScreen = () => term.buffer.active.type === 'alternate' || term.modes.mouseTrackingMode !== 'none';
const scrollRows = (rows, x, y) => {
  if (!wholeScreen()) { term.scrollLines(rows); return; }
  for (let i = 0; i < Math.abs(rows); i++) {
    term.element.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true,
      deltaMode: WheelEvent.DOM_DELTA_LINE, deltaY: Math.sign(rows), clientX: x, clientY: y }));
  }
};
// Scrolls by `pixels`, keeping what is less than a row for the next call.
const scrollBy = (drag, pixels) => {
  drag.rest += pixels;
  const rows = Math.trunc(drag.rest / rowHeight());
  if (!rows) return;
  drag.rest -= rows * rowHeight();
  scrollRows(rows, drag.x, drag.y);
};
host.addEventListener('touchstart', (event) => {
  cancelAnimationFrame(glide);
  clearTimeout(holding);
  if (event.touches.length !== 1) { finger = null; return; }
  const { clientX: x, clientY: y } = event.touches[0];
  finger = { x, y, startX: x, startY: y, rest: 0, speed: 0, at: event.timeStamp, moved: false, held: false };
  holding = setTimeout(held, HOLD);
}, { passive: true });
host.addEventListener('touchmove', (event) => {
  if (event.cancelable) event.preventDefault();
  if (!finger || finger.held || event.touches.length !== 1) return;
  const { clientX: x, clientY: y } = event.touches[0];
  if (!finger.moved && Math.hypot(x - finger.startX, y - finger.startY) < TAP_DISTANCE) return;
  finger.moved = true;
  clearTimeout(holding);
  const by = finger.y - y;
  const elapsed = Math.max(1, event.timeStamp - finger.at);
  finger.speed = 0.6 * (by / elapsed) + 0.4 * finger.speed;
  finger.x = x;
  finger.y = y;
  finger.at = event.timeStamp;
  scrollBy(finger, by);
}, { passive: false });
host.addEventListener('touchend', (event) => {
  const lifted = finger;
  finger = null;
  clearTimeout(holding);
  if (!lifted) return;
  // No click follows, which would land on the menu's backdrop and close it.
  if (lifted.held) { event.preventDefault(); return; }
  if (!lifted.moved) {
    // A focus asked for by the app brings no keyboard, and focusing the same field again is
    // nothing new to WebKit: let go of it first, unless the keyboard is up.
    if (document.activeElement === term.textarea
        && !document.documentElement.classList.contains('term-keyboard-up')) term.textarea.blur();
    term.focus();
    return;
  }
  // The scrollback glides on after a flick, as a page does. A program's own screen does not.
  if (wholeScreen() || event.timeStamp - lifted.at > 60) return;
  let last = performance.now();
  const step = (now) => {
    const elapsed = now - last;
    last = now;
    lifted.speed *= Math.pow(0.996, elapsed);
    if (Math.abs(lifted.speed) < 0.03 || !host.isConnected) return;
    scrollBy(lifted, lifted.speed * elapsed);
    glide = requestAnimationFrame(step);
  };
  glide = requestAnimationFrame(step);
});
host.addEventListener('touchcancel', () => { finger = null; clearTimeout(holding); });
// Where the system answers a long-press with a right-click (not iOS), one menu is enough.
host.addEventListener('contextmenu', (event) => {
  if (!finger) return;
  event.preventDefault();
  event.stopPropagation();
}, true);

// Paste, for the buttons that offer it (`LAYOUT` hears them): xterm's own, as ⌘V's is, so it is bracketed
// when the shell asked for that. Nothing is read for a terminal that takes no input.
const paste = async () => {
  if (!input) return;
  claim();
  try {
    const text = await navigator.clipboard.readText();
    if (text && input) term.paste(text);
  } catch (error) {
    // Refused at iOS's own Paste prompt: nothing to type.
  }
};

// The terminal's text for the Select Text sheet, with the rows of a wrapped line joined. `at` is where the
// top row on screen starts in it.
const snapshot = () => {
  const buffer = term.buffer.active;
  let text = '';
  let at = 0;
  for (let y = 0; y < buffer.length; y++) {
    const line = buffer.getLine(y);
    if (y > 0 && !line.isWrapped) text += '\n';
    if (y === buffer.viewportY) at = text.length;
    // Drops only cells nothing was printed in, so a space at the edge of a wrapped row stays.
    text += line.translateToString(true);
  }
  text = text.trimEnd();
  const { fontStack, fontSize } = shown();
  return { k: 'text', text, at: Math.min(at, text.length), fontStack, fontSize };
};
";

/// The row of keys under a terminal. `control` is whether the sticky Ctrl is pressed; `onkey` gets
/// the message that asks the widget for a key, which it sends in the terminal's cursor-key mode.
/// `paste_off` is why nothing can be pasted.
#[component]
pub(crate) fn KeyRow(
    control: Signal<bool>,
    paste_off: Option<String>,
    onkey: EventHandler<serde_json::Value>,
) -> Element {
    let (before, after): (Vec<_>, Vec<_>) =
        key_row().into_iter().partition(|key| key.before_control);
    let mut control = control;
    rsx! {
        div {
            class: "term-keys",
            role: "toolbar",
            aria_label: "Terminal keys",
            // The terminal keeps the keyboard, so the on-screen one stays up.
            onmousedown: move |event| event.prevent_default(),
            for key in before {
                Key { key: "{key.name}", item: key, onkey }
            }
            button {
                r#type: "button",
                class: if control() { "term-key pressed" } else { "term-key" },
                aria_label: "Control",
                aria_pressed: "{control}",
                onclick: move |_| control.toggle(),
                "ctrl"
            }
            for key in after {
                Key { key: "{key.name}", item: key, onkey }
            }
            button {
                r#type: "button",
                class: "term-key term-paste",
                disabled: paste_off.is_some(),
                "data-tip": paste_off.unwrap_or_default(),
                "paste"
            }
        }
    }
}

#[component]
fn Key(item: KeyRowKey, onkey: EventHandler<serde_json::Value>) -> Element {
    let message = key_message(&item);
    rsx! {
        button {
            r#type: "button",
            class: "term-key",
            aria_label: "{item.name}",
            onclick: move |_| onkey.call(message.clone()),
            "{item.label}"
        }
    }
}

/// The widget's `key` message: both forms in base64, of which it sends the one for its mode.
fn key_message(key: &KeyRowKey) -> serde_json::Value {
    serde_json::json!({
        "k": "key",
        "d": STANDARD.encode(key.bytes),
        "application": STANDARD.encode(key.application),
    })
}

/// Where a long-press opened the menu, and whether the terminal had a selection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Held {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) selected: bool,
}

/// The menu of a long-press at `at`. `onpick` gets the item chosen, but the page itself does Paste
/// ([`LAYOUT`]): only a script that runs in the tap may read the clipboard.
#[component]
pub(crate) fn TouchMenu(
    at: Held,
    terminal: TerminalView,
    can_add: bool,
    onpick: EventHandler<TerminalMenuAction>,
    onclose: EventHandler<()>,
) -> Element {
    let items = terminal_menu(at.selected, can_add, paste_disabled_reason(&terminal));
    rsx! {
        ContextMenu {
            key: "{at.x},{at.y}",
            x: at.x,
            y: at.y,
            on_close: onclose,
            keep_focus: true,
            for item in items {
                button {
                    key: "{item.label}",
                    role: "menuitem",
                    class: if item.action == TerminalMenuAction::Paste { "term-menu-item term-paste" } else { "term-menu-item" },
                    disabled: item.disabled_reason.is_some(),
                    onclick: move |_| {
                        onclose.call(());
                        onpick.call(item.action);
                    },
                    span { class: "menu-label", "{item.label}" }
                    if let Some(reason) = &item.disabled_reason {
                        span { class: "term-menu-why", "{reason}" }
                    }
                }
            }
        }
    }
}

/// A terminal's text as it was when Select Text was chosen, in the terminal's font.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TextSnapshot {
    pub(crate) text: String,
    /// Where the terminal's top row starts in `text`, in UTF-16 units as the page counts.
    pub(crate) at: u64,
    pub(crate) font_stack: String,
    pub(crate) font_size: u64,
}

impl TextSnapshot {
    pub(crate) fn parse(message: &serde_json::Value) -> Option<Self> {
        Some(Self {
            text: message.get("text")?.as_str()?.to_owned(),
            at: message.get("at")?.as_u64()?,
            font_stack: message.get("fontStack")?.as_str()?.to_owned(),
            font_size: message.get("fontSize")?.as_u64()?,
        })
    }
}

/// Takes the keyboard (an on-screen one goes away) and scrolls the text so that `__AT__` is at the
/// top. A blank line has no box to measure, so the next line with text is, less the rows between.
const SHEET: &str = r"
const sheet = document.querySelector('.term-body:not(.hidden) .term-text');
const body = sheet?.querySelector('.term-text-body');
const node = body?.firstChild;
sheet?.focus({ preventScroll: true });
if (node) {
  let at = Math.min(__AT__, node.length);
  let blank = 0;
  while (at < node.length && node.data[at] === '\n') { at++; blank++; }
  if (at >= node.length) body.scrollTop = body.scrollHeight;
  else {
    const range = document.createRange();
    range.setStart(node, at);
    range.setEnd(node, at + 1);
    const row = parseFloat(getComputedStyle(body).lineHeight) || 0;
    body.scrollTop += range.getBoundingClientRect().top - body.getBoundingClientRect().top - blank * row;
  }
}
";

/// The terminal's text over the terminal, where the system's own selection works. New output does not
/// change it.
#[component]
pub(crate) fn TextSheet(snapshot: TextSnapshot, onclose: EventHandler<()>) -> Element {
    let TextSnapshot {
        text,
        at,
        font_stack,
        font_size,
    } = snapshot;
    let empty = text.is_empty();
    rsx! {
        div {
            class: "term-text",
            role: "dialog",
            aria_label: "Terminal text",
            tabindex: "-1",
            onmounted: move |_| {
                document::eval(&SHEET.replace("__AT__", &at.to_string()));
            },
            onkeydown: move |event| {
                if event.key() == dioxus::prelude::Key::Escape {
                    event.stop_propagation();
                    onclose.call(());
                }
            },
            div { class: "term-text-bar",
                button {
                    r#type: "button",
                    class: "btn term-text-copy",
                    "data-slot": "button",
                    disabled: empty,
                    onclick: {
                        let text = text.clone();
                        move |_| copy(&text, "terminal text")
                    },
                    "Copy all"
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn primary term-text-done",
                    "data-slot": "button",
                    onclick: move |_| onclose.call(()),
                    "Done"
                }
            }
            if empty {
                div { class: "term-empty", "This terminal has no text yet" }
            } else {
                div {
                    class: "term-text-body",
                    style: "font-family: {font_stack}; font-size: {font_size}px;",
                    "{text}"
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_carries_both_cursor_modes() {
        let up = key_row()
            .into_iter()
            .find(|key| key.name == "Up arrow")
            .expect("up");
        let message = key_message(&up);
        assert_eq!(message["k"], "key");
        assert_eq!(message["d"], STANDARD.encode(b"\x1b[A"));
        assert_eq!(message["application"], STANDARD.encode(b"\x1bOA"));
    }

    #[test]
    fn a_mouse_or_trackpad_keeps_xterms_own_behaviour() {
        // Every scroll and tap handler is a touch one, and the text handler is touch only.
        assert!(!TOUCH.contains("addEventListener('mouse"));
        assert!(!TOUCH.contains("addEventListener('wheel"));
        let guard = TOUCH.find("if (onScreen) {").expect("guard");
        let text = TOUCH
            .find("term.textarea.addEventListener('beforeinput'")
            .expect("text");
        assert!(guard < text);
    }

    #[test]
    fn the_clipboard_is_read_only_by_a_paste_button_of_a_terminal_that_takes_input() {
        let script = format!("{LAYOUT}{TOUCH}");
        assert_eq!(script.matches("clipboard.readText").count(), 1);
        let paste = TOUCH.find("const paste = async").expect("paste");
        let guard = TOUCH[paste..].find("if (!input) return;").expect("guard");
        let read = TOUCH[paste..].find("clipboard.readText").expect("read");
        assert!(guard < read);
        assert_eq!(script.matches("__otTerminalPaste").count(), 1);
        assert!(LAYOUT.contains(".term-paste:not(:disabled)"));
    }

    #[test]
    fn a_snapshot_needs_its_text_and_font() {
        let message = serde_json::json!({
            "k": "text", "text": "a\nb", "at": 2, "fontStack": "Menlo", "fontSize": 13,
        });
        let snapshot = TextSnapshot::parse(&message).expect("snapshot");
        assert_eq!((snapshot.text.as_str(), snapshot.at), ("a\nb", 2));
        assert!(TextSnapshot::parse(&serde_json::json!({ "text": "a" })).is_none());
    }

    #[test]
    fn the_scripts_can_be_put_in_a_page_script() {
        for script in [LAYOUT, TOUCH] {
            assert!(!script.contains("</script") && !script.contains("__ID__"));
        }
    }
}
