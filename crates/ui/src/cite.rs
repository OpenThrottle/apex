//! Cite (plan 01a29437): text selected in a reply gets a small Cite button beside it, and Cite and
//! Copy in its context menu; Cite makes a quote chip on the message. A reply's text is marked
//! `data-reply="<turn id>"`, and a selection over several replies cites the part in the first.
//!
//! The page only reads the selection, never changes it while the user is making one, so selecting
//! and copying work as they do without this, including while a reply streams.

use dioxus::prelude::*;
use ot_app_core::Intent;

use crate::common::{copy, send};
use crate::open_in_tab::ContextMenu;

/// Watches the selection and says where the button goes (`{kind: 'at', turn, x, y}`, or null to
/// hide it) and when a right-click on a selection asks for the menu (`kind: 'menu'`, with the
/// quoted and the whole selected text). `window.__otCiteGrab` reads the quote for the button.
const LISTENER: &str = r"
window.__otCiteStop?.();
const replies = () => [...document.querySelectorAll('.thread [data-reply]')];
// The selected ranges inside one reply: the first reply the selection has text in.
const find = () => {
  const selection = getSelection();
  if (!selection || selection.isCollapsed || !selection.rangeCount) return null;
  const range = selection.getRangeAt(0);
  let turn = null;
  const parts = [];
  for (const el of replies()) {
    if (turn !== null && el.dataset.reply !== turn) continue;
    if (!range.intersectsNode(el)) continue;
    const part = document.createRange();
    part.selectNodeContents(el);
    if (range.compareBoundaryPoints(Range.START_TO_START, part) > 0) part.setStart(range.startContainer, range.startOffset);
    if (range.compareBoundaryPoints(Range.END_TO_END, part) < 0) part.setEnd(range.endContainer, range.endOffset);
    if (!part.toString().trim()) continue;
    turn = el.dataset.reply;
    parts.push(part);
  }
  return turn === null ? null : { turn, parts };
};
// A range's text with its line breaks: what the page would show of a copy of it, off screen.
const textOf = (range) => {
  const at = range.commonAncestorContainer;
  const host = at.nodeType === 1 ? at : at.parentElement;
  const box = document.createElement('div');
  box.className = 'md cite-probe';
  box.style.whiteSpace = getComputedStyle(host).whiteSpace;
  box.append(range.cloneContents());
  document.body.append(box);
  const text = box.innerText;
  box.remove();
  return text;
};
const grab = () => {
  const found = find();
  return found && { turn: found.turn, text: found.parts.map(textOf).join('\n\n') };
};
// Beside the end of the selection, when that is in view.
const place = () => {
  const found = find();
  if (!found) return null;
  const last = found.parts[found.parts.length - 1];
  const rects = [...last.getClientRects()].filter((r) => r.width > 0);
  const end = rects[rects.length - 1];
  const thread = document.querySelector('.thread');
  if (!end || !thread) return null;
  const view = thread.getBoundingClientRect();
  if (end.bottom < view.top || end.bottom > view.bottom) return null;
  return {
    kind: 'at',
    turn: found.turn,
    x: Math.round(Math.max(8, Math.min(end.right, window.innerWidth - 80))),
    y: Math.round(Math.min(end.bottom + 4, window.innerHeight - 40)),
  };
};
let held = false;
let pending = false;
let told = 'null';
const tell = () => {
  if (pending) return;
  pending = true;
  setTimeout(() => {
    pending = false;
    // Not while a drag is selecting: a button under the pointer would get in its way.
    const at = held ? null : place();
    const now = JSON.stringify(at);
    if (now !== told) { told = now; dioxus.send(at); }
  }, 16);
};
const down = (event) => {
  if (event.button !== 0 || event.target.closest?.('.cite-button, .context-menu')) return;
  held = true;
  tell();
};
const up = () => { held = false; tell(); };
const menu = (event) => {
  // A link keeps its own menu.
  if (!event.target.closest?.('.thread [data-reply]') || event.target.closest('a')) return;
  const quote = grab();
  if (!quote) return;
  event.preventDefault();
  dioxus.send({ kind: 'menu', turn: quote.turn, text: quote.text, full: getSelection().toString(), x: event.clientX, y: event.clientY });
};
const watched = new MutationObserver(tell);
const area = document.querySelector('.thread-area');
if (area) watched.observe(area, { childList: true, subtree: true, characterData: true });
document.addEventListener('selectionchange', tell);
document.addEventListener('pointerdown', down, true);
document.addEventListener('pointerup', up, true);
document.addEventListener('pointercancel', up, true);
document.addEventListener('scroll', tell, true);
document.addEventListener('contextmenu', menu);
window.addEventListener('resize', tell);
window.__otCiteGrab = grab;
window.__otCiteStop = () => {
  watched.disconnect();
  document.removeEventListener('selectionchange', tell);
  document.removeEventListener('pointerdown', down, true);
  document.removeEventListener('pointerup', up, true);
  document.removeEventListener('pointercancel', up, true);
  document.removeEventListener('scroll', tell, true);
  document.removeEventListener('contextmenu', menu);
  window.removeEventListener('resize', tell);
  window.__otCiteGrab = null;
  window.__otCiteStop = null;
};
tell();
await new Promise(() => {});
";

/// The context menu of a selection in a reply.
#[derive(Clone, PartialEq)]
struct Menu {
    turn_id: String,
    /// What Cite quotes: the part inside one reply.
    quote: String,
    /// What Copy copies: the whole selection.
    selected: String,
    x: f64,
    y: f64,
}

fn text(value: &serde_json::Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn cite(turn_id: String, quote: String) {
    send(Intent::CiteReply {
        turn_id,
        text: quote,
    });
    document::eval("getSelection()?.removeAllRanges();");
}

/// The Cite button and menu over the transcript. Drawn only while the composer takes a quote.
#[component]
pub(crate) fn CiteLayer() -> Element {
    let mut button = use_signal(|| None::<(f64, f64)>);
    let mut menu = use_signal(|| None::<Menu>);
    use_hook(|| {
        spawn(async move {
            let mut page = document::eval(LISTENER);
            while let Ok(message) = page.recv::<serde_json::Value>().await {
                let (x, y) = (
                    message["x"].as_f64().unwrap_or_default(),
                    message["y"].as_f64().unwrap_or_default(),
                );
                match message["kind"].as_str() {
                    Some("menu") => menu.set(Some(Menu {
                        turn_id: text(&message, "turn"),
                        quote: text(&message, "text"),
                        selected: text(&message, "full"),
                        x,
                        y,
                    })),
                    Some("at") => button.set(Some((x, y))),
                    _ => button.set(None),
                }
            }
        });
    });
    use_drop(|| {
        document::eval("window.__otCiteStop?.();");
    });
    let open = menu.read().clone();
    rsx! {
        if let Some((x, y)) = button().filter(|_| open.is_none()) {
            button {
                r#type: "button",
                class: "btn cite-button",
                "data-slot": "button",
                style: "left: {x}px; top: {y}px;",
                // Pressing it must not drop the selection it cites.
                onmousedown: move |event| event.prevent_default(),
                onclick: move |_| async move {
                    let quote = document::eval("return window.__otCiteGrab?.() ?? null;").await;
                    if let Ok(quote) = quote
                        && !quote.is_null()
                    {
                        cite(text(&quote, "turn"), text(&quote, "text"));
                    }
                },
                "Cite"
            }
        }
        if let Some(open) = open {
            ContextMenu {
                x: open.x,
                y: open.y,
                on_close: move |()| menu.set(None),
                button {
                    r#type: "button",
                    role: "menuitem",
                    onclick: {
                        let (turn_id, quote) = (open.turn_id.clone(), open.quote.clone());
                        move |_| {
                            menu.set(None);
                            cite(turn_id.clone(), quote.clone());
                        }
                    },
                    span { class: "menu-label", "Cite" }
                }
                button {
                    r#type: "button",
                    role: "menuitem",
                    onclick: {
                        let selected = open.selected.clone();
                        move |_| {
                            menu.set(None);
                            copy(&selected, "selection");
                        }
                    },
                    span { class: "menu-label", "Copy" }
                }
            }
        }
    }
}

/// Scroll the transcript to the reply of turn `turn_id` and mark it for a moment, loading earlier
/// turns until it is there.
pub(crate) fn show_reply(turn_id: &str) {
    let turn = serde_json::to_string(turn_id).unwrap_or_else(|_| "\"\"".to_owned());
    document::eval(&format!(
        "const turn = {turn};
         for (let tries = 0; tries < 60; tries++) {{
           const thread = document.querySelector('.thread');
           if (!thread) return;
           const reply = [...thread.querySelectorAll('[data-reply]')].find((el) => el.dataset.reply === turn);
           if (reply) {{
             thread.scrollTop += reply.getBoundingClientRect().top - thread.getBoundingClientRect().top - 16;
             reply.classList.add('cited');
             setTimeout(() => reply.classList.remove('cited'), 1600);
             return;
           }}
           const earlier = thread.querySelector('.list-footer button');
           if (earlier) earlier.click();
           else if (!thread.querySelector('.list-footer .spinner')) return;
           await new Promise((resolve) => setTimeout(resolve, 250));
         }}"
    ));
}
