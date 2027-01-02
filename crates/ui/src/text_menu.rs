//! The text context menu on reading text: Copy on a selection; Open link, Copy link and Open in
//! the other browser on a link. An area opts in with `data-text-menu`; its items come from
//! [`ot_app_core::text_menu`]. An area inside something with a menu of its own (an issue's body, a
//! comment) is marked `data-text-menu="over"`: there this menu wins, but only on a selection made
//! before the right-click or on a link.
//!
//! It never takes over a menu that already exists: rows and tabs (`data-tab`), the terminal, the
//! browser pane's page, text fields, and anything whose own handler prevented the default.

use dioxus::prelude::*;
use ot_app_core::text_menu::{TextAction, TextLink, TextMenuItem, TextTarget, text_menu};

use crate::common::send;
use crate::open_in_tab::{ContextMenu, return_focus};

/// The document's listener. It sends `[selection, href, linkText, x, y, filePath]`, an absent
/// selection, link or file path as `""`.
///
/// `WebKit` selects the word (or link) under a right-click before `contextmenu` fires, so what was
/// selected is read at `mousedown`: on a link only that counts, or every link would offer Copy.
const TEXT_LISTENER: &str = r#"
const AREA = '[data-text-menu]';
const OVER = '[data-text-menu="over"]';
const OWN = '[data-tab]:not([data-tab=""]), [data-tab-menu=own], .xterm, .bp-view, .dp-view, input, textarea, '
  + 'select, [contenteditable]:not([contenteditable=false]), .menu, .menu-backdrop, '
  + '[data-place=anchor]';
const element = (node) => node && (node.nodeType === 1 ? node : node.parentElement);
const inArea = (el) => !!(el && el.closest(AREA) && !el.closest(OWN));
// The selected text, when the point is inside it.
const selectionAt = (x, y) => {
  const s = window.getSelection();
  if (!s || s.isCollapsed) return '';
  for (let i = 0; i < s.rangeCount; i++) {
    for (const r of s.getRangeAt(i).getClientRects()) {
      if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return s.toString();
    }
  }
  return '';
};
// A link, or a path in a reply (a code span or a link to a file, which offers Download).
const linkOf = (el) => el && el.closest('a[href], [data-file-path]');
// Focusing a menu item clears the page's selection: it is put back, so what Copy takes stays lit.
let kept = [];
const send = (selection, link, x, y) => {
  const s = window.getSelection();
  kept = selection ? Array.from({ length: s.rangeCount }, (_, i) => s.getRangeAt(i).cloneRange()) : [];
  const file = link ? link.getAttribute('data-file-path') || '' : '';
  const href = link && !file ? link.getAttribute('href') || '' : '';
  dioxus.send([selection, href, link ? link.textContent : '', x, y, file]);
};
document.addEventListener('focusin', (event) => {
  if (!kept.length || !event.target.closest || !event.target.closest('.context-menu')) return;
  requestAnimationFrame(() => {
    const s = window.getSelection();
    s.removeAllRanges();
    kept.forEach((range) => s.addRange(range));
  });
});
let held = null;
window.addEventListener('mousedown', (event) => {
  if (!element(event.target).closest('.menu, .menu-backdrop')) kept = [];
  const context = event.button === 2 || (event.button === 0 && event.ctrlKey);
  held = context ? selectionAt(event.clientX, event.clientY) : null;
}, true);
// An `over` area is heard on the way down, before the handler of the menu it wins over.
const onMenu = (event, over) => {
  const el = element(event.target);
  const mine = inArea(el) && !!el.closest(OVER) === over;
  const before = held;
  if (!over) held = null;
  if (event.defaultPrevented || !mine) return;
  const link = linkOf(el);
  const selection = before
    || ((link || over) && before !== null ? '' : selectionAt(event.clientX, event.clientY));
  if (!selection && !link) return;
  event.preventDefault();
  if (over) event.stopPropagation();
  held = null;
  window.__otMenuReturn = document.activeElement !== document.body ? document.activeElement : null;
  send(selection, link, event.clientX, event.clientY);
};
document.addEventListener('contextmenu', (event) => onMenu(event, true), true);
document.addEventListener('contextmenu', (event) => onMenu(event, false));
// The keyboard's way in: under the focused link, else under the end of the selection.
document.addEventListener('keydown', (event) => {
  const key = event.key === 'ContextMenu'
    || (event.key === 'F10' && event.shiftKey && !event.metaKey && !event.ctrlKey && !event.altKey);
  if (!key || event.defaultPrevented) return;
  const focused = document.activeElement;
  if (focused && focused !== document.body && focused.closest(OWN)) return;
  const link = focused && inArea(focused) ? linkOf(focused) : null;
  const s = window.getSelection();
  const selected = s && !s.isCollapsed && inArea(element(s.anchorNode));
  const selection = selected ? s.toString() : '';
  if (!link && !selection) return;
  event.preventDefault();
  const rects = link ? link.getClientRects() : s.getRangeAt(s.rangeCount - 1).getClientRects();
  const r = rects[rects.length - 1];
  if (!r) return;
  window.__otMenuReturn = link;
  // A selection can be scrolled out of sight: the menu still opens inside the window.
  const clamp = (v, max) => Math.min(Math.max(v, 8), max - 8);
  send(selection, link, clamp(r.left, window.innerWidth), clamp(r.bottom, window.innerHeight));
});
await new Promise(() => {});
"#;

/// The menu, open at a point.
#[derive(Clone, PartialEq)]
struct OpenTextMenu {
    items: Vec<TextMenuItem>,
    x: f64,
    y: f64,
}

/// Installs the listener and draws the menu while one is open. Mounted once, in the shell.
#[component]
pub(crate) fn TextMenuHost() -> Element {
    let mut menu = use_signal(|| None::<OpenTextMenu>);
    use_future(move || async move {
        let mut listener = document::eval(TEXT_LISTENER);
        while let Ok((selection, href, text, x, y, file)) = listener
            .recv::<(String, String, String, f64, f64, String)>()
            .await
        {
            let target = TextTarget {
                selection: (!selection.is_empty()).then_some(selection),
                link: (!href.is_empty()).then_some(TextLink { href, text }),
                file: (!file.is_empty()).then_some(file),
            };
            // Asked only for a link: the answer comes from the system.
            let status = target
                .link
                .as_ref()
                .and_then(|_| crate::default_browser::status_probe())
                .map(|status| status());
            let items = text_menu(&target, status.as_ref());
            if !items.is_empty() {
                menu.set(Some(OpenTextMenu { items, x, y }));
            }
        }
    });
    let Some(open) = menu() else {
        return rsx! {};
    };
    let close = move |()| {
        let mut menu = menu;
        menu.set(None);
        return_focus();
    };
    rsx! {
        ContextMenu {
            key: "{open.x},{open.y}",
            x: open.x,
            y: open.y,
            on_close: close,
            for item in open.items {
                button {
                    key: "{item.label}",
                    role: "menuitem",
                    onclick: {
                        let action = item.action.clone();
                        move |_| {
                            close(());
                            match action.clone() {
                                TextAction::Send(intent) => send(*intent),
                                TextAction::OpenInOtherBrowser { url } => {
                                    crate::default_browser::open_in_other_browser(&url);
                                }
                            }
                        }
                    },
                    span { class: "menu-label", "{item.label}" }
                }
            }
        }
    }
}
