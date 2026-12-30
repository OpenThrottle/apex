//! The find bar over a thread (plan 01a29e9f): ⌘F (Ctrl+F off macOS) on the desktop, the header's
//! search button on iOS. [`ThreadFindBar`] is the field, the count, previous and next, and close;
//! it looks like the Browser pane's. [`ThreadFindMarks`] draws the matches: it paints them over the
//! rendered turns with the CSS Custom Highlight API (no element is added or split, so Markdown,
//! code blocks and tool output keep their structure) and scrolls the current one into view.
//!
//! The view's highlight ranges say which turns match, how many times and which match is the
//! current one; the marks search the rendered text for the same query, in document order, and
//! take the current match by its place among the turn's matches.

use dioxus::prelude::*;
use ot_app_core::{Intent, ThreadFindView};

use crate::common::{Icon, send};

const ICON_UP: &str = "M6 15l6-6 6 6";
const ICON_DOWN: &str = "M6 9l6 6 6-6";
const ICON_CLOSE: &str = "M7 7l10 10M17 7L7 17";
/// The search button's glass (the header on iOS).
pub(crate) const ICON_SEARCH: &str = "M11 4a7 7 0 100 14 7 7 0 000-14zM20 20l-4-4";

/// The id of the field of the bar over `chat_id`'s thread.
fn field_id(chat_id: &str) -> String {
    format!("thread-find-{chat_id}")
}

/// The find bar. The field keeps its own draft so typing never waits on a view.
#[component]
pub(crate) fn ThreadFindBar(find: ThreadFindView, chat_id: String) -> Element {
    let id = field_id(&chat_id);
    let mut draft = use_signal(|| find.query.clone());
    let query = find.query.clone();
    // A query set from outside (a script, the model) shows in the field.
    use_effect(use_reactive!(|query| {
        if *draft.peek() != query {
            draft.set(query);
        }
    }));
    let focus = find.focus;
    let focus_id = id.clone();
    // Every ⌘F puts the keyboard in the field, its text selected; what had it before is where Esc
    // gives it back.
    use_effect(use_reactive!(|(focus, focus_id)| {
        let _ = focus;
        document::eval(&format!(
            "requestAnimationFrame(() => {{ const f = document.getElementById('{focus_id}'); \
             if (!f) return; \
             if (document.activeElement !== f) window.__otFindReturn = document.activeElement; \
             f.focus(); f.select(); }});"
        ));
    }));
    let close = move || {
        send(Intent::CloseThreadFind);
        document::eval(
            "const r = window.__otFindReturn; window.__otFindReturn = null; \
             const back = (r && r.isConnected) ? r : document.getElementById('composer-input'); \
             if (back && back.focus) back.focus({ preventScroll: true });",
        );
    };
    let count = if find.loading {
        "Loading earlier turns\u{2026}".to_owned()
    } else {
        find.label.clone()
    };
    let status_class = if find.label == "No matches" && !find.loading {
        "bp-find-count thread-find-count none"
    } else {
        "bp-find-count thread-find-count"
    };
    rsx! {
        div { class: "bp-find thread-find", role: "search", "aria-busy": "{find.loading}",
            input {
                id: "{id}",
                class: "bp-find-input",
                r#type: "text",
                aria_label: "{find.placeholder}",
                placeholder: "{find.placeholder}",
                spellcheck: "false",
                autocomplete: "off",
                value: "{draft}",
                oninput: move |event: FormEvent| {
                    draft.set(event.value());
                    send(Intent::SetThreadFindQuery { text: event.value() });
                },
                onkeydown: move |event: KeyboardEvent| {
                    event.stop_propagation();
                    match event.key() {
                        Key::Enter => {
                            event.prevent_default();
                            send(if event.modifiers().shift() {
                                Intent::PreviousThreadFindMatch
                            } else {
                                Intent::NextThreadFindMatch
                            });
                        }
                        Key::Escape => {
                            event.prevent_default();
                            close();
                        }
                        _ => {}
                    }
                },
            }
            if find.loading {
                span { class: "spinner thread-find-loading", aria_live: "polite", "{count}" }
            } else {
                span { class: "{status_class}", aria_live: "polite", "{count}" }
            }
            button {
                class: "icon-btn",
                aria_label: "{find.previous_label}",
                "data-tip": "{find.previous_label}",
                disabled: !find.can_step,
                onclick: move |_| send(Intent::PreviousThreadFindMatch),
                Icon { d: ICON_UP }
            }
            button {
                class: "icon-btn",
                aria_label: "{find.next_label}",
                "data-tip": "{find.next_label}",
                disabled: !find.can_step,
                onclick: move |_| send(Intent::NextThreadFindMatch),
                Icon { d: ICON_DOWN }
            }
            button {
                class: "icon-btn",
                aria_label: "{find.close_label}",
                "data-tip": "{find.close_label}",
                onclick: move |_| close(),
                Icon { d: ICON_CLOSE }
            }
        }
    }
}

/// Paints the matches of `find` over the thread of `chat_id`. Draws nothing.
#[component]
pub(crate) fn ThreadFindMarks(find: Option<ThreadFindView>, chat_id: String) -> Element {
    // What the page needs: the query, the turn of the current match, its place among that turn's
    // matches and how many the turn has. Computed only from the view, so a streaming turn that
    // changes nothing here costs nothing.
    let query = find.as_ref().map(|f| f.query.clone()).unwrap_or_default();
    let (turn, ordinal, total) = find.as_ref().map(current_place).unwrap_or_default();
    let matches: u32 = find
        .as_ref()
        .map(|f| {
            f.highlights
                .iter()
                .map(|h| u32::try_from(h.ranges.len()).unwrap_or(u32::MAX))
                .sum()
        })
        .unwrap_or_default();
    let key = chat_id.clone();
    use_effect(use_reactive!(|(query, turn, ordinal, total, matches)| {
        let args = serde_json::json!([key, query, turn, ordinal, total, matches]);
        document::eval(&format!("({MARKS_JS})(...{args});"));
    }));
    let gone = chat_id;
    use_drop(move || {
        let args = serde_json::json!([gone, "", "", 0, 0, 0]);
        document::eval(&format!("({MARKS_JS})(...{args});"));
    });
    rsx! {}
}

/// The turn of the current match, its place among that turn's matches (from 0) and how many matches
/// the turn has; empty with no current match.
fn current_place(find: &ThreadFindView) -> (String, u32, u32) {
    let Some(current) = &find.current else {
        return (String::new(), 0, 0);
    };
    let mut before = 0_u32;
    let mut total = 0_u32;
    let mut pieces = find
        .highlights
        .iter()
        .filter(|h| h.turn_id == current.turn_id)
        .collect::<Vec<_>>();
    pieces.sort_by_key(|h| h.piece);
    for piece in pieces {
        let count = u32::try_from(piece.ranges.len()).unwrap_or(u32::MAX);
        if piece.piece < current.piece {
            before += count;
        }
        total += count;
    }
    (
        current.turn_id.clone(),
        (before + current.range).saturating_sub(current.hidden_before),
        total,
    )
}

/// `(chatId, query, turnId, ordinal, expected, matches)`: mark every match of `query` in the
/// thread's rendered turns, the current one (the `ordinal`th of `turnId`) more strongly, and bring
/// it into view when it is a different one than last time. A query of "" clears the thread's marks.
/// Nothing happens where the webview has no CSS Custom Highlight API.
const MARKS_JS: &str = r#"
function (chatId, query, turnId, ordinal, expected, matches) {
  const store = window.__otFindMarks = window.__otFindMarks || {};
  const paint = () => {
    if (!window.CSS || !CSS.highlights || typeof Highlight === 'undefined') return;
    const all = [];
    const current = [];
    for (const k in store) { all.push(...store[k].all); current.push(...store[k].current); }
    CSS.highlights.set('thread-find', new Highlight(...all));
    CSS.highlights.set('thread-find-current', new Highlight(...current));
  };
  if (!query) {
    const root = document.querySelector('[data-thread-find="' + chatId + '"]');
    for (const el of root ? root.querySelectorAll('[data-find]') : []) el.removeAttribute('data-find');
    delete store[chatId];
    paint();
    return;
  }
  const run = (attempt) => {
    const root = document.querySelector('[data-thread-find="' + chatId + '"]');
    if (!root) { return; }
    const needle = query.toLowerCase();
    const all = [];
    const current = [];
    let target = null;
    for (const el of root.querySelectorAll('[data-find]')) el.removeAttribute('data-find');
    // The TeX of a formula is not seen, so a match in it marks the formula as a whole.
    const formulasOf = (range) => {
      const at = range.commonAncestorContainer;
      const within = (at.nodeType === 1 ? at : at.parentElement);
      const own = within.closest('.md-math');
      return own ? [own] : [...within.querySelectorAll('.md-math')].filter((el) => range.intersectsNode(el));
    };
    const mark = (range, kind) => {
      for (const el of formulasOf(range)) if (el.dataset.find !== 'current') el.dataset.find = kind;
    };
    for (const turn of root.querySelectorAll('[data-turn-id]')) {
      const found = [];
      // The text nodes of one block read as one string, so a match running into inline code
      // (`code`, emphasis, a link) is found; a block boundary never joins two nodes.
      const blockOf = (el) => el.closest('p, li, pre, h1, h2, h3, h4, h5, h6, blockquote, td, th, div, button, summary, article') || turn;
      const scan = (group) => {
        if (!group.nodes.length) return;
        let text = '';
        const starts = [];
        for (const n of group.nodes) { starts.push(text.length); text += n.nodeValue; }
        let lower = '';
        for (const n of group.nodes) {
          const l = n.nodeValue.toLowerCase();
          lower += l.length === n.nodeValue.length ? l : n.nodeValue;
        }
        const locate = (offset, end) => {
          for (let i = group.nodes.length - 1; i >= 0; i--) {
            if (offset >= starts[i] && (end ? offset > starts[i] : true)) return [group.nodes[i], offset - starts[i]];
          }
          return [group.nodes[0], 0];
        };
        for (let at = lower.indexOf(needle); at >= 0; at = lower.indexOf(needle, at + needle.length)) {
          const [a, ao] = locate(at, false);
          const [b, bo] = locate(at + needle.length, true);
          const range = document.createRange();
          range.setStart(a, ao);
          range.setEnd(b, bo);
          found.push(range);
        }
      };
      let group = { block: null, nodes: [] };
      const walker = document.createTreeWalker(turn, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        const parent = node.parentElement;
        // A formula is searched by its TeX, as the daemon does, not by the symbols drawn from it.
        if (!parent || !parent.closest('.md-math-tex') && parent.closest('script, style, math, [aria-hidden="true"]')) continue;
        const block = blockOf(parent);
        if (group.block !== block) { scan(group); group = { block, nodes: [] }; }
        group.nodes.push(node);
      }
      scan(group);
      const isCurrent = turn.getAttribute('data-turn-id') === turnId && found.length > 0;
      const pick = isCurrent ? Math.min(ordinal, found.length - 1) : -1;
      found.forEach((range, i) => {
        if (i === pick) { current.push(range); target = range; } else { all.push(range); }
        mark(range, i === pick ? 'current' : 'match');
      });
    }
    const entry = store[chatId] || {};
    store[chatId] = { all, current, last: entry.last };
    paint();
    const key = query + '|' + turnId + '|' + ordinal;
    if (turnId && target) {
      if (entry.last !== key) {
        store[chatId].last = key;
        const el = target.startContainer.parentElement;
        if (el && el.scrollIntoView) el.scrollIntoView({ block: 'center', behavior: 'auto' });
      }
    } else if (turnId && attempt < 20) {
      // The turn or its opened step is not drawn yet.
      setTimeout(() => run(attempt + 1), 100);
    }
  };
  requestAnimationFrame(() => requestAnimationFrame(() => run(0)));
}
"#;
