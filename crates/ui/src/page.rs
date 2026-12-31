//! Pieces the Projects and Repositories screens share: the list's and the page's key handlers, and
//! a list group (its header over its rows). The screens decide what N and the page keys do.

use dioxus::prelude::*;
use ot_app_core::Tone;

use crate::common::tone;

/// A building: a repository's glyph.
pub(crate) const ICON_BUILDING: &str = "M6 3h12v18H6zM9 7h6M9 11h6";
pub(crate) const ICON_CHEVRON: &str = "M9 5l7 7-7 7";

/// The list's keys: J and K move the focus along the rows (Enter on a focused row is its click),
/// N is the screen's add action, and a letter the focused row lists in `data-row-keys` (the
/// Automations list's E, R and D) is sent with the row's `data-id`. Never while a field, a menu or a
/// dialog has the keyboard. The model's `key_hints` name them; `/` is `shortcuts.rs`.
const LIST_KEYS: &str = r"
if (window.otListKeys) document.removeEventListener('keydown', window.otListKeys, true);
const handler = (event) => {
  if (!document.querySelector('[data-list-keys]')) return;
  if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey || event.isComposing) return;
  const target = event.target;
  if (target && target.closest && target.closest('input, textarea, select, [contenteditable]:not([contenteditable=false])')) return;
  if (document.querySelector('.modal-overlay, .cmd-panel, .menu, .drawer.sheet')) return;
  const key = event.key.length === 1 ? event.key.toLowerCase() : event.key;
  if (key === 'n' && !event.repeat) {
    event.preventDefault();
    dioxus.send('new');
    return;
  }
  const focused = document.activeElement;
  if (key.length === 1 && !event.repeat && focused && focused.matches && focused.matches('.pg-row[data-row-keys]')
      && focused.dataset.rowKeys.includes(key) && key !== 'j' && key !== 'k' && key !== 'n') {
    event.preventDefault();
    dioxus.send('row:' + key + ':' + focused.dataset.id);
    return;
  }
  if (key !== 'j' && key !== 'k') return;
  const rows = Array.from(document.querySelectorAll('.pg-row'));
  if (!rows.length) return;
  event.preventDefault();
  const at = rows.indexOf(document.activeElement);
  const next = key === 'j' ? Math.min(rows.length - 1, at + 1) : Math.max(0, at < 0 ? 0 : at - 1);
  rows[next].focus();
  rows[next].scrollIntoView({ block: 'nearest' });
};
document.addEventListener('keydown', handler, true);
window.otListKeys = handler;
await new Promise(() => {});
";

/// The page's keys: K and J step to the previous and next record, N is the screen's add action,
/// and Esc leaves a page whose `data-page-keys` is `leave`.
const PAGE_KEYS: &str = r"
if (window.otPageKeys) document.removeEventListener('keydown', window.otPageKeys, true);
const handler = (event) => {
  const root = document.querySelector('[data-page-keys]');
  if (!root) return;
  if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey || event.isComposing || event.repeat) return;
  const target = event.target;
  if (target && target.closest && target.closest('input, textarea, select, [contenteditable]:not([contenteditable=false])')) return;
  if (document.querySelector('.modal-overlay, .cmd-panel, .menu, .drawer.sheet')) return;
  const key = event.key.toLowerCase();
  // Esc leaves a page that asks for it, unless an open slot has it (it closes the slot).
  const leaves = root.dataset.pageKeys === 'leave' && !(target && target.closest && target.closest('.stack-slot.open'));
  const message = { j: 'next', k: 'previous', n: 'new', escape: leaves ? 'leave' : undefined }[key];
  if (!message) return;
  event.preventDefault();
  dioxus.send(message);
};
document.addEventListener('keydown', handler, true);
window.otPageKeys = handler;
await new Promise(() => {});
";

/// Listens for the list's keys; `onnew` is N, `onrow` a focused row's own key as `(key, id)`.
/// The screen's root carries `data-list-keys`.
#[component]
pub(crate) fn ListKeys(
    onnew: EventHandler<()>,
    #[props(default)] onrow: Option<EventHandler<(char, String)>>,
) -> Element {
    use_future(move || async move {
        let mut listener = document::eval(LIST_KEYS);
        while let Ok(message) = listener.recv::<String>().await {
            if message == "new" {
                onnew.call(());
            } else if let Some((key, id)) = message
                .strip_prefix("row:")
                .and_then(|rest| rest.split_once(':'))
                && let (Some(key), Some(onrow)) = (key.chars().next(), onrow)
            {
                onrow.call((key, id.to_owned()));
            }
        }
    });
    rsx! {}
}

/// Which page key was pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageKey {
    Next,
    Previous,
    New,
    /// Esc, on a page whose `data-page-keys` is `leave`.
    Leave,
}

/// Listens for the page's keys. The screen's root carries `data-page-keys`.
#[component]
pub(crate) fn PageKeys(onkey: EventHandler<PageKey>) -> Element {
    use_future(move || async move {
        let mut listener = document::eval(PAGE_KEYS);
        while let Ok(key) = listener.recv::<String>().await {
            match key.as_str() {
                "next" => onkey.call(PageKey::Next),
                "previous" => onkey.call(PageKey::Previous),
                "new" => onkey.call(PageKey::New),
                "leave" => onkey.call(PageKey::Leave),
                _ => {}
            }
        }
    });
    rsx! {}
}

/// A list group: its header (label, count and an optional note) over its rows. `children` are
/// the `li`s of rows.
#[component]
pub(crate) fn ListGroup(
    label: String,
    count: u32,
    note: Option<String>,
    group_tone: Tone,
    show_header: bool,
    children: Element,
) -> Element {
    rsx! {
        section { class: "plans-group", aria_label: "{label}",
            if show_header {
                div { class: "plans-group-head issues-group-head {tone(group_tone)}",
                    span { class: "plans-group-label", "{label}" }
                    span { "{count}" }
                    if let Some(note) = &note {
                        span { "{note}" }
                    }
                }
            }
            ul { class: "plans-rows", aria_label: "{label}", {children} }
        }
    }
}
