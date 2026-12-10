//! The chat composer: a growing textarea, model / effort / access selects, a targets popover,
//! the full-access warning, a Remember toggle, the dictation mic and the Send / Queue button. Enter
//! sends and Shift+Enter adds a newline; Cmd/Ctrl+Shift+M dictates (the shell's hotkeys). What the
//! controls offer, and whether they work, comes from `ComposerView`.
//!
//! With `live_markdown` the textarea sits over a highlight mirror (see [`Mirror`]): the textarea's
//! text is transparent and the mirror, which has the same metrics and scroll, draws the styled
//! runs `composer_editor::highlight` returns. A page script sends the editor's keys and pastes of
//! chat links to Rust with the value and selection of that very event (a selection reported
//! earlier can lag the last keystroke), and keeps the mirror's scroll equal to the textarea's.

use dioxus::html::HasFileData as _;
use dioxus::prelude::*;
use ot_app_core::HighlightRange;
use ot_app_core::composer_editor::{
    self, EditorEdit, EditorKey, EditorRun, EditorStyle, KeyOutcome, PasteAction,
};
use ot_app_core::{
    AttachmentState, ChoiceView, ComposerAttachmentView, ComposerView, DictationModelStatus,
    DictationPhase, DictationView, DriverChoiceView, FileIconKind, FileMentionView, Intent,
    MentionKey, SetupCellView, SlashCommandView,
};

use crate::attachment::{image_url, pasted_images, read_images};
use crate::common::{Icon, Switch, send};
use crate::file_icon::FileIcon;
use crate::target_picker::Targets;
use crate::worktree_picker::WorktreePicker;

const ICON_SEND: &str = "M12 19V5M5 12l7-7 7 7";
const ICON_QUEUE: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM12 7v5l3 2";
const ICON_WARN: &str = "M12 3l10 18H2zM12 10v5M12 18h.01";
const ICON_MIC: &str =
    "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3zM19 10v2a7 7 0 0 1-14 0v-2M12 19v3";
/// The mic with a plus: dictation needs its speech model first.
const ICON_MIC_SETUP: &str = "M10 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3zM17 10v2a7 7 0 0 1-14 0v-2M10 19v3M20 2v6M17 5h6";
const ICON_WAVE: &str = "M3 12h1M7 8v8M11 5v14M15 8v8M19 10v4";
const ICON_DISCARD: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM15 9l-6 6M9 9l6 6";
const ICON_ATTACH: &str = "M21 11.5l-8.5 8.5a5.5 5.5 0 0 1-7.8-7.8l9-9a3.7 3.7 0 0 1 5.2 5.2l-9 9a1.8 1.8 0 0 1-2.6-2.6l8.3-8.3";
const ICON_REMOVE: &str = "M6 6l12 12M18 6L6 18";
/// The image types the picker offers; app-core checks the bytes either way.
const IMAGE_TYPES: &str = "image/png,image/jpeg,image/gif,image/webp";

/// Installed once per textarea: sends the editor's keys as `["key", name, start, end, value]` and
/// a pasted chat link as `["paste", start, end, text]` (each with its default prevented; Rust
/// decides what it becomes), and keeps the mirror scrolled with the textarea. While the `@` or `/`
/// menu is open (`data-mentions`), Up, Down, Enter, Tab and Esc go as `["mention", name]` instead
/// (Enter and Tab only while the field's own text has the caret inside an `@word` or a `/word`
/// that starts a line), and
/// the caret (the selection's end, in UTF-16 units) goes as `["caret", offset]` after every
/// input or selection change, a tick later so the draft it belongs to has been sent first. A paste
/// that carries images and no text, while the driver takes images (`data-attach`), goes as
/// `["images", [[name, type, base64], …]]`; one with text stays a text paste.
const FIELD_SCRIPT: &str = r"
const el = document.getElementById('composer-input');
const mirror = document.getElementById('composer-mirror');
if (el) {
  const sync = () => { const m = document.getElementById('composer-mirror'); if (m) m.scrollTop = el.scrollTop; };
  el.addEventListener('scroll', sync);
  el.addEventListener('keydown', (event) => {
    if (el.dataset.mentions !== 'true' || event.isComposing || event.metaKey || event.ctrlKey || event.altKey) return;
    let name = null;
    if (event.key === 'ArrowUp') name = 'up';
    else if (event.key === 'ArrowDown') name = 'down';
    else if (event.key === 'Tab' || (event.key === 'Enter' && !event.shiftKey)) name = 'accept';
    else if (event.key === 'Escape') name = 'dismiss';
    if (name === null) return;
    // `data-mentions` is the last render's: when the caret has already left the `@` or `/` word (a
    // space typed a moment ago), the key keeps its normal action.
    const before = el.value.slice(0, el.selectionEnd);
    if (name === 'accept' && !/(^|\s)@[^\s@]*$/.test(before) && !/(^|\n)\/\S*$/.test(before)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    dioxus.send(['mention', name]);
  });
  let caretPending = false;
  const caret = () => {
    if (caretPending) return;
    caretPending = true;
    setTimeout(() => { caretPending = false; dioxus.send(['caret', el.selectionEnd]); }, 0);
  };
  document.addEventListener('selectionchange', () => { if (document.activeElement === el) caret(); });
  for (const name of ['input', 'focus', 'keyup', 'mouseup']) el.addEventListener(name, caret);
  el.addEventListener('paste', (event) => {
    if (el.dataset.attach !== 'true' || !event.clipboardData) return;
    const files = Array.from(event.clipboardData.files || []).filter((f) => f.type.startsWith('image/'));
    if (files.length === 0 || event.clipboardData.getData('text/plain') !== '') return;
    event.preventDefault();
    event.stopImmediatePropagation();
    Promise.all(files.map((file) => new Promise((resolve) => {
      const reader = new FileReader();
      reader.onload = () => resolve([file.name || '', file.type, String(reader.result).replace(/^[^,]*,/, '')]);
      reader.onerror = () => resolve(null);
      reader.readAsDataURL(file);
    }))).then((images) => dioxus.send(['images', images.filter((i) => i !== null)]));
  });
  el.addEventListener('paste', (event) => {
    if (el.dataset.live !== 'true') return;
    const text = event.clipboardData ? event.clipboardData.getData('text/plain') : '';
    if (/^\s*openthrottle:\/\/chat\//i.test(text) || (el.dataset.issues === 'true' && /^\s*https?:\/\/\S+\s*$/i.test(text))) {
      event.preventDefault();
      dioxus.send(['paste', el.selectionStart, el.selectionEnd, text]);
    }
  });
  // The editor's keys go to Rust with the value and selection as they are now: a selection
  // reported earlier may lag the last keystroke. A Backspace or Delete only goes when it could
  // remove a chip, so ordinary deleting stays native (and undoable).
  el.addEventListener('keydown', (event) => {
    if (el.dataset.live !== 'true' || event.isComposing || event.metaKey || event.ctrlKey || event.altKey) return;
    const start = el.selectionStart, end = el.selectionEnd, value = el.value;
    let key = null;
    if (event.key === 'Enter' && !event.shiftKey) key = 'enter';
    else if (event.key === 'Tab') key = event.shiftKey ? 'shift-tab' : 'tab';
    else if (event.key === 'Backspace' && !event.shiftKey && start === end
      && /openthrottle:\/\/chat\/[0-9a-f-]{36}\)?$/i.test(value.slice(Math.max(0, start - 64), start))) key = 'backspace';
    else if (event.key === 'Delete' && !event.shiftKey && start === end
      && /^(\[|openthrottle:\/\/chat\/)/i.test(value.slice(start))) key = 'delete';
    if (key === null) return;
    event.preventDefault();
    dioxus.send(['key', key, start, end, value]);
  });
  // The mirror grows after the text changes: scroll it again then.
  if (mirror) new MutationObserver(sync).observe(mirror, { childList: true, subtree: true, characterData: true });
}
await new Promise(() => {});
";

/// Puts an edit into the textarea (its value, then the selection and the mirror's scroll), which
/// the page does itself so the caret is right before the next key arrives.
fn put_in_field(edit: &EditorEdit) {
    let text = serde_json::to_string(&edit.text).unwrap_or_else(|_| "\"\"".to_owned());
    document::eval(&format!(
        "const el = document.getElementById('composer-input'); if (el) {{ el.value = {text}; \
         el.setSelectionRange({}, {}); const m = document.getElementById('composer-mirror'); \
         if (m) m.scrollTop = el.scrollTop; }}",
        edit.selection_start, edit.selection_end
    ));
}

/// Scrolls the menu's selected row into view.
fn scroll_selected_mention_into_view() {
    document::eval(
        "const row = document.querySelector('#composer-popover [aria-selected=\"true\"]'); \
         if (row) row.scrollIntoView({ block: 'nearest' });",
    );
}

/// Places the open menu at the `@` or `/` it belongs to: `anchor` is its UTF-16 offset in the
/// field's value. A hidden copy of the textarea, with the same box and font, measures where that
/// character sits; the menu's left edge goes under it (kept inside the field) and its bottom just
/// above the anchor's line.
fn place_popover(anchor: u32) {
    document::eval(&format!(
        "const el = document.getElementById('composer-input'); \
         const pop = document.getElementById('composer-popover'); \
         if (el && pop && el.parentNode) {{ \
           const field = el.parentNode; const cs = getComputedStyle(el); \
           const copy = document.createElement('div'); \
           for (const p of ['boxSizing','width','paddingTop','paddingRight','paddingBottom','paddingLeft', \
             'borderTopWidth','borderRightWidth','borderBottomWidth','borderLeftWidth','borderStyle', \
             'fontFamily','fontSize','fontWeight','fontStyle','letterSpacing','lineHeight', \
             'textTransform','wordSpacing','tabSize','textIndent']) copy.style[p] = cs[p]; \
           copy.style.position = 'absolute'; copy.style.visibility = 'hidden'; \
           copy.style.whiteSpace = 'pre-wrap'; copy.style.overflowWrap = 'break-word'; \
           copy.style.top = '0'; copy.style.left = '0'; \
           const at = Math.min({anchor}, el.value.length); \
           copy.textContent = el.value.slice(0, at); \
           const mark = document.createElement('span'); mark.textContent = el.value.slice(at) || '.'; \
           copy.appendChild(mark); field.appendChild(copy); \
           const x = el.offsetLeft + mark.offsetLeft - el.scrollLeft; \
           const y = el.offsetTop + mark.offsetTop - el.scrollTop; \
           copy.remove(); \
           const left = Math.max(0, Math.min(x, field.clientWidth - pop.offsetWidth)); \
           pop.style.left = left + 'px'; \
           pop.style.bottom = Math.max(0, field.clientHeight - y) + 'px'; \
         }}"
    ));
}

/// `label` cut into runs, each flagged when it lies in a highlight range (`char` indices, as the
/// ranges are). Ranges that are out of order or past the end are clamped, never panic.
fn highlight_segments(label: &str, highlights: &[HighlightRange]) -> Vec<(String, bool)> {
    let chars: Vec<char> = label.chars().collect();
    let mut segments = Vec::new();
    let mut at = 0usize;
    let push = |from: usize, to: usize, on: bool, segments: &mut Vec<(String, bool)>| {
        if from < to {
            segments.push((chars[from..to].iter().collect(), on));
        }
    };
    for range in highlights {
        let start = (range.start as usize).clamp(at, chars.len());
        let end = (range.end as usize).clamp(start, chars.len());
        push(at, start, false, &mut segments);
        push(start, end, true, &mut segments);
        at = end;
    }
    push(at, chars.len(), false, &mut segments);
    segments
}

/// One row of the caret menu, whichever menu it is.
#[derive(Clone, PartialEq)]
struct PopoverRow {
    /// Stable within one list: the path or the command's name.
    key: String,
    label: String,
    highlights: Vec<HighlightRange>,
    detail: String,
    icon: Option<FileIconKind>,
    selected: bool,
    /// The label in the monospaced face (a `/command`).
    mono: bool,
}

impl PopoverRow {
    fn mention(mention: &FileMentionView) -> Self {
        Self {
            key: format!("{}\u{0}{}", mention.detail, mention.label),
            label: mention.label.clone(),
            highlights: mention.highlights.clone(),
            detail: mention.detail.clone(),
            icon: Some(mention.icon),
            selected: mention.selected,
            mono: false,
        }
    }

    fn command(command: &SlashCommandView) -> Self {
        Self {
            key: command.name.clone(),
            label: command.name.clone(),
            highlights: command.highlights.clone(),
            detail: command.description.clone(),
            icon: None,
            selected: command.selected,
            mono: true,
        }
    }
}

/// The id of row `index` of the caret menu, for `aria-activedescendant`.
fn option_id(index: usize) -> String {
    format!("composer-option-{index}")
}

/// The caret menu shared by `@` (files and folders the draft's `@word` matches, with an indexing
/// hint while a checkout's index is still being built) and `/` (session commands and skills).
/// It is a listbox anchored at the word's first character (see [`place_popover`]); the textarea
/// keeps focus and points at the selected row with `aria-activedescendant`. A click picks a row;
/// the keys are the page script's.
#[component]
fn CaretPopover(
    label: &'static str,
    rows: Vec<PopoverRow>,
    indexing: bool,
    onpick: EventHandler<u32>,
) -> Element {
    rsx! {
        div {
            id: "composer-popover",
            class: "composer-popover",
            role: "listbox",
            aria_label: label,
            // Keep the textarea focused through a click anywhere in the menu.
            onmousedown: move |event| event.prevent_default(),
            for (index , row) in rows.iter().cloned().enumerate() {
                div {
                    key: "{row.key}",
                    id: option_id(index),
                    class: if row.selected { "composer-option selected" } else { "composer-option" },
                    role: "option",
                    aria_selected: "{row.selected}",
                    onclick: move |_| onpick.call(u32::try_from(index).unwrap_or(u32::MAX)),
                    if let Some(kind) = row.icon {
                        FileIcon { kind, class: "mention-icon" }
                    }
                    span { class: if row.mono { "option-label mono" } else { "option-label" },
                        for (segment , on) in highlight_segments(&row.label, &row.highlights) {
                            if on {
                                b { class: "option-match", "{segment}" }
                            } else {
                                "{segment}"
                            }
                        }
                    }
                    if !row.detail.is_empty() {
                        span { class: "option-detail", "{row.detail}" }
                    }
                }
            }
            if indexing {
                div { class: "option-hint", role: "status", "Indexing files…" }
            }
        }
    }
}

/// What the page's key listener sent back unhandled: do what the key would have done.
fn native_key(key: EditorKey) {
    let command = match key {
        EditorKey::Backspace => "delete",
        EditorKey::Delete => "forwardDelete",
        // Tab outside a list does nothing in the composer (it never moves focus mid-sentence).
        EditorKey::Enter | EditorKey::Tab | EditorKey::ShiftTab => return,
    };
    document::eval(&format!(
        "const el = document.getElementById('composer-input'); \
         if (el) {{ el.focus(); document.execCommand('{command}'); }}"
    ));
}

/// What the page's paste listener could not hand to `paste`: insert the text as the browser would.
fn insert_in_field(pasted: &str) {
    let text = serde_json::to_string(pasted).unwrap_or_else(|_| "\"\"".to_owned());
    document::eval(&format!(
        "const el = document.getElementById('composer-input'); \
         if (el) {{ el.focus(); document.execCommand('insertText', false, {text}); }}"
    ));
}

/// The CSS classes of a mirror run: one per set `EditorStyle` field.
fn run_class(style: &EditorStyle) -> String {
    let mut class = String::new();
    let mut add = |name: &str| {
        if !class.is_empty() {
            class.push(' ');
        }
        class.push_str(name);
    };
    match style.heading {
        0 => {}
        level @ 1..=6 => {
            add("md-heading");
            add(&format!("md-h{level}"));
        }
        _ => add("md-heading"),
    }
    for (on, name) in [
        (style.strong, "md-strong"),
        (style.emphasis, "md-em"),
        (style.strikethrough, "md-strike"),
        (style.code, "md-code"),
        (style.code_block, "md-code-block"),
        (style.link, "md-link"),
        (style.quote, "md-quote"),
        (style.list_marker, "md-list-marker"),
        (style.syntax, "md-syntax"),
        (style.chip, "md-chip"),
        (style.mention.is_some(), "md-mention"),
        (style.mention_at, "md-mention-at"),
    ] {
        if on {
            add(name);
        }
    }
    class
}

/// The highlight layer behind the textarea: the draft's styled runs, drawn with the textarea's own
/// metrics so every glyph sits under the real one. Hidden from assistive tech (the textarea is the
/// control). The trailing space keeps a last empty line's height.
///
/// A file mention's runs draw as one pill. Its `@` keeps its glyph, made transparent, and the type
/// icon sits over it absolutely, so no run changes width and the caret stays on the textarea's.
#[component]
fn Mirror(runs: Vec<EditorRun>) -> Element {
    rsx! {
        div { id: "composer-mirror", class: "composer-mirror", aria_hidden: "true",
            for (index , run) in runs.iter().enumerate() {
                if let (Some(kind), true) = (run.style.mention, run.style.mention_at) {
                    span {
                        key: "{run.start}",
                        class: "{run_class(&run.style)}{mention_end(&runs, index)}",
                        "{run.text}"
                        FileIcon { kind, class: "md-mention-icon" }
                    }
                } else {
                    span {
                        key: "{run.start}",
                        class: "{run_class(&run.style)}{mention_end(&runs, index)}",
                        "{run.text}"
                    }
                }
            }
            " "
        }
    }
}

/// ` md-mention-end` when run `index` is the last of a mention (the pill's right edge).
fn mention_end(runs: &[EditorRun], index: usize) -> &'static str {
    let in_mention = runs
        .get(index)
        .is_some_and(|run| run.style.mention.is_some());
    let next_continues = runs
        .get(index + 1)
        .is_some_and(|next| next.style.mention.is_some() && !next.style.mention_at);
    if in_mention && !next_continues {
        " md-mention-end"
    } else {
        ""
    }
}

/// The intent that sends the composer's draft: the plan chat dock has its own.
const fn send_intent(dock: bool) -> Intent {
    if dock {
        Intent::SendDockChat
    } else {
        Intent::SendChat
    }
}

/// `focus` is the view's `focus_composer`: the text field takes focus whenever it appears or
/// changes while not 0 (a new thread was asked for).
#[component]
pub fn Composer(
    composer: ComposerView,
    online: bool,
    focus: u64,
    /// The plan chat dock's composer: Return sends `SendDockChat` instead of `SendChat`.
    #[props(default)]
    dock: bool,
    /// One row: the field and Send, without the pickers, remember box and mic (the collapsed dock).
    #[props(default)]
    compact: bool,
    /// The new thread page's setup cells: with them the bar leaves out the pickers the strip
    /// under it draws (Works in, Worktree, Agent, Access), so nothing is shown twice.
    #[props(default)]
    setup: Vec<SetupCellView>,
) -> Element {
    // What is typed. The model's draft only feeds it when it is cleared (after a send) or restored
    // into an empty field, so a late echo of the draft never overwrites fresh typing.
    let mut text = use_signal(|| composer.draft.clone());
    let draft = composer.draft.clone();
    use_effect(use_reactive!(|draft| {
        if draft.is_empty() || text.peek().is_empty() {
            text.set(draft);
        }
    }));
    // A finished dictation appends to the model's draft: take it, even over typed text (the draft
    // already holds that typing).
    let phase = composer.dictation.phase;
    let mut last_phase = use_signal(|| phase);
    let dictated = composer.draft.clone();
    use_effect(use_reactive!(|phase, dictated| {
        let before = *last_phase.peek();
        if before != DictationPhase::Idle && phase == DictationPhase::Idle {
            text.set(dictated);
        }
        if before != phase {
            last_phase.set(phase);
        }
    }));
    let mut field = use_signal(|| None::<std::rc::Rc<MountedData>>);
    use_effect(use_reactive!(|focus| {
        if focus != 0
            && let Some(field) = field()
        {
            spawn(async move {
                let _ = field.set_focus(true).await;
            });
        }
    }));
    let live = composer.live_markdown;
    let chat_refs = composer.chat_refs.clone();
    let mut refs = use_signal(|| chat_refs.clone());
    // Whether a send goes through, for the page script's Enter (its loop outlives a render).
    let mut sendable = use_signal(|| false);
    use_effect(use_reactive!(|chat_refs| {
        if *refs.peek() != chat_refs {
            refs.set(chat_refs);
        }
    }));
    // A menu pick changes the draft behind the field's back: the next model draft that differs
    // from the field's text is taken, with the caret `draft_caret` names.
    let mut picked = use_signal(|| false);
    let (pick_draft, pick_caret) = (composer.draft.clone(), composer.draft_caret);
    use_effect(use_reactive!(|pick_draft, pick_caret| {
        if *picked.peek() && pick_draft != *text.peek() {
            picked.set(false);
            put_in_field(&EditorEdit {
                text: pick_draft.clone(),
                selection_start: pick_caret,
                selection_end: pick_caret,
            });
            text.set(pick_draft);
        }
    }));
    let can_link_issues = online && composer.can_link_pasted_issues;
    // The page script's loop outlives a render: it reads the current value from a signal.
    let mut link_issues = use_signal(|| can_link_issues);
    if *link_issues.peek() != can_link_issues {
        link_issues.set(can_link_issues);
    }
    let slash_open = online && !composer.slash_commands.is_empty();
    let mentions_open = slash_open || (online && !composer.file_mentions.is_empty());
    // One caret menu: `/` while the draft's `/word` is open, else `@` (or its indexing hint).
    let popover: Option<(&'static str, Vec<PopoverRow>, bool)> = if slash_open {
        Some((
            "Commands",
            composer
                .slash_commands
                .iter()
                .map(PopoverRow::command)
                .collect(),
            false,
        ))
    } else if online && (!composer.file_mentions.is_empty() || composer.mention_indexing) {
        Some((
            "Files",
            composer
                .file_mentions
                .iter()
                .map(PopoverRow::mention)
                .collect(),
            composer.mention_indexing,
        ))
    } else {
        None
    };
    let popover_open = popover.is_some();
    let selected_mention = popover
        .as_ref()
        .and_then(|(_, rows, _)| rows.iter().position(|row| row.selected));
    use_effect(use_reactive!(|selected_mention| {
        if selected_mention.is_some() {
            scroll_selected_mention_into_view();
        }
    }));
    // Follow the anchor: the menu moves when it opens, the word's line wraps or the field scrolls.
    let anchor = composer.popover_anchor.filter(|_| popover_open);
    let anchored_draft = text.read().clone();
    let row_count = popover.as_ref().map_or(0, |(_, rows, _)| rows.len());
    use_effect(use_reactive!(|anchor, anchored_draft, row_count| {
        let _ = (&anchored_draft, row_count);
        if let Some(anchor) = anchor {
            place_popover(anchor);
        }
    }));
    let active_option = selected_mention.map(option_id);
    let attach_visible = composer.attach_visible && !compact;
    let can_attach = attach_visible && composer.can_attach && online;
    let mut dragging = use_signal(|| false);
    let editable = composer.can_edit && online;
    let can_send = composer.can_send && online;
    if *sendable.peek() != can_send {
        sendable.set(can_send);
    }
    let rows = text.read().lines().count().clamp(1, 8);
    let mut submit = move || {
        if can_send {
            send(send_intent(dock));
            text.set(String::new());
        }
    };
    let mut apply = move |edit: EditorEdit| {
        put_in_field(&edit);
        send(Intent::SetChatDraft {
            text: edit.text.clone(),
        });
        text.set(edit.text);
    };
    let send_title = if online {
        composer
            .send_disabled_reason
            .clone()
            .unwrap_or_else(|| composer.send_label.clone())
    } else {
        "You are offline".to_owned()
    };
    let in_strip = !setup.is_empty();
    rsx! {
        div { class: if compact { "composer compact" } else { "composer" },
            if let Some(error) = composer.setup_error.as_ref().or(composer.error.as_ref()) {
                div { class: "composer-error", "{error}" }
            }
            if !compact {
                DictationStrip { dictation: composer.dictation.clone() }
            }
            div {
                class: if dragging() { "composer-box dropping" } else { "composer-box" },
                ondragover: move |event| {
                    if can_attach {
                        event.prevent_default();
                        if !dragging() {
                            dragging.set(true);
                        }
                    }
                },
                ondragleave: move |_| dragging.set(false),
                ondrop: move |event| {
                    dragging.set(false);
                    if !can_attach {
                        return;
                    }
                    event.prevent_default();
                    let files = event.files();
                    if files.is_empty() {
                        return;
                    }
                    spawn(async move {
                        let images = read_images(files).await;
                        if !images.is_empty() {
                            send(Intent::AttachChatImages { images, paste_has_text: false });
                        }
                    });
                },
            if attach_visible && !composer.attachments.is_empty() {
                div { class: "attachment-chips", role: "list", aria_label: "Attached images",
                    for attachment in composer.attachments.iter().cloned() {
                        AttachmentChip { key: "{attachment.id}", attachment }
                    }
                }
            }
            div { class: if live { "composer-field live" } else { "composer-field" },
                if let Some((label, rows, indexing)) = popover.clone() {
                    CaretPopover {
                        label,
                        rows,
                        indexing,
                        onpick: move |index| {
                            picked.set(true);
                            if slash_open {
                                send(Intent::PickSlashCommand { index });
                            } else {
                                send(Intent::PickMention { index });
                            }
                        },
                    }
                }
                if live {
                    Mirror { runs: composer_editor::highlight(&text.read()) }
                }
                textarea {
                    id: "composer-input",
                    class: if live { "field composer-input live" } else { "field composer-input" },
                    "data-live": "{live}",
                    "data-issues": "{can_link_issues}",
                    "data-mentions": "{mentions_open}",
                    "data-attach": "{can_attach}",
                    aria_label: "Message",
                    aria_autocomplete: "list",
                    aria_controls: popover_open.then_some("composer-popover"),
                    aria_activedescendant: active_option.clone(),
                    rows: "{rows}",
                    onmounted: move |event| {
                        field.set(Some(event.data()));
                        spawn(async move {
                            let mut listener = document::eval(FIELD_SCRIPT);
                            while let Ok(message) = listener.recv::<serde_json::Value>().await {
                                let number = |n: usize| {
                                    message
                                        .get(n)
                                        .and_then(serde_json::Value::as_u64)
                                        .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
                                };
                                match message.get(0).and_then(serde_json::Value::as_str) {
                                    Some("key") => {
                                        let key = match message.get(1).and_then(serde_json::Value::as_str) {
                                            Some("enter") => EditorKey::Enter,
                                            Some("tab") => EditorKey::Tab,
                                            Some("shift-tab") => EditorKey::ShiftTab,
                                            Some("backspace") => EditorKey::Backspace,
                                            Some("delete") => EditorKey::Delete,
                                            _ => continue,
                                        };
                                        let value = message
                                            .get(4)
                                            .and_then(serde_json::Value::as_str)
                                            .unwrap_or_default()
                                            .to_owned();
                                        match composer_editor::handle_key(&value, number(2), number(3), key) {
                                            KeyOutcome::Send => {
                                                if *sendable.peek() {
                                                    send(send_intent(dock));
                                                    text.set(String::new());
                                                }
                                            }
                                            KeyOutcome::Edit(edit) => apply(edit),
                                            KeyOutcome::Ignore => native_key(key),
                                        }
                                    }
                                    Some("caret") => send(Intent::SetChatCaret { position: number(1) }),
                                    Some("images") => {
                                        let images = pasted_images(message.get(1));
                                        if !images.is_empty() {
                                            send(Intent::AttachChatImages { images, paste_has_text: false });
                                        }
                                    }
                                    Some("mention") => {
                                        let key = match message.get(1).and_then(serde_json::Value::as_str) {
                                            Some("up") => MentionKey::Up,
                                            Some("down") => MentionKey::Down,
                                            Some("accept") => MentionKey::Accept,
                                            Some("dismiss") => MentionKey::Dismiss,
                                            _ => continue,
                                        };
                                        if key == MentionKey::Accept {
                                            picked.set(true);
                                        }
                                        send(Intent::MentionKey { key });
                                    }
                                    Some("paste") => {
                                        let pasted = message
                                            .get(3)
                                            .and_then(serde_json::Value::as_str)
                                            .unwrap_or_default();
                                        let current = text.peek().clone();
                                        match composer_editor::paste_action(
                                            &current,
                                            number(1),
                                            number(2),
                                            pasted,
                                            &refs.peek(),
                                            *link_issues.peek(),
                                        ) {
                                            PasteAction::Edit(edit) => apply(edit),
                                            PasteAction::LinkIssue { url } => {
                                                send(Intent::LinkPastedIssue { url });
                                            }
                                            PasteAction::Insert => insert_in_field(pasted),
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        });
                    },
                    placeholder: "{composer.placeholder}",
                    value: "{text}",
                    disabled: !editable,
                    oninput: move |event| {
                        let value = event.value();
                        text.set(value.clone());
                        picked.set(false);
                        send(Intent::SetChatDraft { text: value });
                    },
                    onkeydown: move |event| {
                        if event.is_composing() {
                            return;
                        }
                        // The page script takes the menu's keys; this is its fallback.
                        if mentions_open
                            && matches!(event.key(), Key::ArrowUp | Key::ArrowDown | Key::Escape | Key::Tab)
                        {
                            return;
                        }
                        let modifiers = event.modifiers();
                        let command = modifiers.meta() || modifiers.ctrl();
                        if event.key() == Key::Enter && command && !modifiers.alt() {
                            event.prevent_default();
                            submit();
                            return;
                        }
                        // The live editor's other keys are the page script's. An Enter the menu took
                        // never gets here (the script stops it); one it let go (the caret already
                        // left the `@word`) sends.
                        if !live && event.key() == Key::Enter && !modifiers.shift() {
                            event.prevent_default();
                            submit();
                        }
                    },
                }
            }
            if attach_visible && let Some(error) = &composer.attachment_error {
                div { class: "composer-error", role: "alert", "{error}" }
            }
            div { class: "composer-bar",
                if attach_visible {
                    button {
                        class: "bar-btn attach-btn",
                        aria_label: "Attach images",
                        title: composer
                            .attach_disabled_reason
                            .clone()
                            .unwrap_or_else(|| "Attach images (PNG, JPEG, GIF or WebP)".to_owned()),
                        disabled: !can_attach,
                        onclick: move |_| {
                            document::eval(
                                "const input = document.getElementById('composer-file'); \
                                 if (input) { input.value = ''; input.click(); }",
                            );
                        },
                        Icon { d: ICON_ATTACH }
                    }
                    input {
                        id: "composer-file",
                        hidden: true,
                        r#type: "file",
                        accept: IMAGE_TYPES,
                        multiple: true,
                        tabindex: "-1",
                        aria_hidden: "true",
                        disabled: !can_attach,
                        onchange: move |event| {
                            let files = event.files();
                            spawn(async move {
                                let images = read_images(files).await;
                                if !images.is_empty() {
                                    send(Intent::AttachChatImages { images, paste_has_text: false });
                                }
                            });
                        },
                    }
                }
                if !compact {
                    button {
                        class: "bar-btn mention-btn",
                        aria_label: "Mention a file",
                        title: "Mention a file (@)",
                        disabled: !editable,
                        // Keep the textarea focused through the click.
                        onmousedown: move |event| event.prevent_default(),
                        onclick: move |_| insert_mention_at(),
                        "@"
                    }
                    if !in_strip {
                        AgentPicker { composer: composer.clone(), disabled: !editable }
                        label { class: "bar-access", title: access_title(&composer),
                            span { class: "bar-label", "Access" }
                            AccessSelect { composer: composer.clone(), disabled: !editable }
                        }
                        div { class: "bar-access",
                            span { class: "bar-label", "{composer.browser.label}" }
                            BrowserToggle { composer: composer.clone(), disabled: !editable }
                        }
                        Targets { composer: composer.clone(), disabled: !editable }
                        WorktreePicker { picker: composer.worktree.clone() }
                    }
                }
                div { class: "composer-actions",
                    if composer.can_remember_access && !compact {
                        label { class: "remember", title: "Keep this access level for new threads",
                            input {
                                r#type: "checkbox",
                                checked: composer.remember_access,
                                disabled: !editable,
                                onchange: move |event| send(Intent::SetChatRemember { remember: event.checked() }),
                            }
                            "Remember"
                        }
                    }
                    if !compact {
                        DictationButton { dictation: composer.dictation.clone() }
                    }
                    button {
                        class: "btn primary send",
                        disabled: !can_send,
                        title: "{send_title}",
                        onclick: move |_| submit(),
                        Icon { d: if composer.will_queue { ICON_QUEUE } else { ICON_SEND } }
                        "{composer.send_label}"
                    }
                }
            }
                if in_strip {
                    crate::new_thread::SetupStrip { composer: composer.clone(), cells: setup.clone(), disabled: !editable }
                }
            }
            if let Some(warning) = &composer.driver_warning {
                div { class: "composer-error", "{warning}" }
            }
            if let Some(warning) = &composer.warning {
                div { class: "composer-warning",
                    Icon { d: ICON_WARN }
                    "{warning}"
                }
            }
            if composer.browser.enabled && let Some(hint) = &composer.browser.hint {
                div { class: "composer-warning",
                    Icon { d: ICON_WARN }
                    "{hint}"
                }
            }
        }
    }
}

/// One attached image above the draft: its thumbnail, name and size, and while it uploads a
/// running bar; a failed upload is drawn in the danger tone with why. The remove button takes it
/// out whatever its state.
#[component]
fn AttachmentChip(attachment: ComposerAttachmentView) -> Element {
    let (class, status) = match attachment.state {
        AttachmentState::Uploading => ("attachment-chip uploading", "Uploading…".to_owned()),
        AttachmentState::Ready => ("attachment-chip", attachment.size_label.clone()),
        AttachmentState::Failed => (
            "attachment-chip failed",
            attachment
                .error
                .clone()
                .unwrap_or_else(|| "Upload failed".to_owned()),
        ),
    };
    let name = if attachment.file_name.is_empty() {
        "Pasted image".to_owned()
    } else {
        attachment.file_name.clone()
    };
    let id = attachment.id.clone();
    rsx! {
        div {
            class: "{class}",
            role: "listitem",
            title: "{name} · {status}",
            aria_busy: attachment.state == AttachmentState::Uploading,
            AttachmentThumb { image_key: attachment.image_key.clone(), name: name.clone() }
            div { class: "attachment-text",
                span { class: "attachment-name", "{name}" }
                span { class: "attachment-status", "{status}" }
            }
            if attachment.state == AttachmentState::Uploading {
                div { class: "attachment-progress", role: "progressbar", aria_label: "Uploading {name}" }
            }
            button {
                class: "attachment-remove",
                aria_label: "Remove {name}",
                title: "Remove",
                onclick: move |_| send(Intent::RemoveChatAttachment { attachment_id: id.clone() }),
                Icon { d: ICON_REMOVE }
            }
        }
    }
}

/// An image from app-core's cache, or a blank tile of the same size until it is there.
#[component]
pub(crate) fn AttachmentThumb(image_key: String, name: String) -> Element {
    match image_url(&image_key) {
        Some(src) => rsx! { img { class: "attachment-thumb", src, alt: "{name}" } },
        None => rsx! { span { class: "attachment-thumb placeholder", aria_hidden: "true" } },
    }
}

/// The Browser switch: the thread's browser toolset on or off. Its tooltip is why it cannot be
/// turned on, else the hint that no site is signed in yet, else what it does.
#[component]
pub(crate) fn BrowserToggle(composer: ComposerView, disabled: bool) -> Element {
    let browser = composer.browser.clone();
    let tip = browser
        .disabled_reason
        .clone()
        .or(browser.hint.clone())
        .unwrap_or_else(|| browser.description.clone());
    rsx! {
        span { title: "{tip}",
            Switch {
                label: browser.label.clone(),
                on: browser.enabled,
                enabled: browser.can_toggle && !disabled,
                reason: browser.disabled_reason.clone(),
                onchange: move |enabled| send(Intent::SetChatBrowser { enabled }),
            }
        }
    }
}

/// What the access select's title says: the selected mode's description.
fn access_title(composer: &ComposerView) -> String {
    composer
        .access_modes
        .iter()
        .find(|mode| mode.selected)
        .map(|mode| mode.description.clone())
        .unwrap_or_default()
}

/// The access select: one option per mode of the agent, the elevated ones warned.
#[component]
pub(crate) fn AccessSelect(composer: ComposerView, disabled: bool) -> Element {
    let modes = composer.access_modes.clone();
    let elevated = modes.iter().any(|mode| mode.selected && mode.elevated);
    rsx! {
        select {
            class: if elevated { "select elevated" } else { "select" },
            aria_label: "Access",
            disabled,
            onchange: {
                let modes = modes.clone();
                move |event| {
                    if let Some(mode) = event.value().parse::<usize>().ok().and_then(|n| modes.get(n)) {
                        send(Intent::SetChatAccess { access: mode.access });
                    }
                }
            },
            for (n, mode) in modes.iter().enumerate() {
                option {
                    key: "{n}",
                    value: "{n}",
                    selected: mode.selected,
                    title: "{mode.description}",
                    "{mode.label}"
                }
            }
        }
    }
}

/// Puts an `@` at the caret (after a space when it follows a word), so the file menu opens. The
/// page does it as typing would, so the draft, the caret and the menu follow from the input event.
fn insert_mention_at() {
    document::eval(
        "const el = document.getElementById('composer-input'); if (el && !el.disabled) { el.focus(); \
         const before = el.value.slice(0, el.selectionStart); \
         const lead = before.length > 0 && !/\\s$/.test(before) ? ' ' : ''; \
         document.execCommand('insertText', false, lead + '@'); }",
    );
}

/// The agent, model and effort as one button (`agent_summary`, or `summary` when the page says
/// it) that opens a popover with the three pickers. Only whether the popover is open is local.
#[component]
pub(crate) fn AgentPicker(
    composer: ComposerView,
    disabled: bool,
    #[props(default)] summary: Option<String>,
) -> Element {
    let mut open = use_signal(|| false);
    let summary = if let Some(summary) = summary {
        summary
    } else if composer.agent_summary.is_empty() {
        "Agent".to_owned()
    } else {
        composer.agent_summary.clone()
    };
    rsx! {
        div { class: "targets",
            button {
                class: if composer.driver_warning.is_some() { "bar-btn elevated" } else { "bar-btn" },
                title: "Agent, model and effort",
                aria_haspopup: "dialog",
                aria_expanded: "{open()}",
                onclick: move |_| open.toggle(),
                span { class: "targets-title", "{summary}" }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div {
                    class: "popover agent-popover",
                    role: "dialog",
                    aria_label: "Agent, model and effort",
                    onkeydown: move |event| {
                        if event.key() == Key::Escape {
                            event.prevent_default();
                            event.stop_propagation();
                            open.set(false);
                        }
                    },
                    div { class: "agent-row",
                        span { class: "bar-label", "Agent" }
                        DriverPicker {
                            name: composer.driver_name.clone(),
                            drivers: composer.drivers.clone(),
                            can_pick: composer.can_pick_driver,
                            reason: composer.driver_disabled_reason.clone(),
                            warned: composer.driver_warning.is_some(),
                            onselect: move |driver| send(Intent::SetChatDriver { driver }),
                        }
                    }
                    div { class: "agent-row",
                        span { class: "bar-label", "Model" }
                        Picker {
                            title: "Model",
                            choices: composer.models.clone(),
                            disabled,
                            onselect: move |model| send(Intent::SetChatModel { model }),
                        }
                    }
                    div { class: "agent-row",
                        span { class: "bar-label", "Effort" }
                        Picker {
                            title: "Effort",
                            choices: composer.efforts.clone(),
                            disabled,
                            onselect: move |effort| send(Intent::SetChatEffort { effort }),
                        }
                    }
                }
            }
        }
    }
}

/// The agent driver: a select on a new chat, a fixed label once the chat has started. A driver
/// that cannot run is disabled and its option says why, with the fix.
#[component]
fn DriverPicker(
    name: String,
    drivers: Vec<DriverChoiceView>,
    can_pick: bool,
    reason: Option<String>,
    warned: bool,
    onselect: EventHandler<String>,
) -> Element {
    if !can_pick {
        return rsx! {
            span {
                class: "select fixed muted",
                title: reason.unwrap_or_default(),
                "{name}"
            }
        };
    }
    rsx! {
        select {
            class: if warned { "select elevated" } else { "select" },
            aria_label: "Agent",
            title: "Agent",
            onchange: move |event| onselect.call(event.value()),
            for driver in drivers.iter() {
                option {
                    key: "{driver.id}",
                    value: "{driver.id}",
                    selected: driver.selected,
                    disabled: !driver.can_select,
                    title: driver.disabled_reason.clone().unwrap_or_default(),
                    // A few words; the fix is the tooltip.
                    "{driver.label}"
                }
            }
        }
    }
}

/// A single-choice select over a list of options.
#[component]
pub(crate) fn Picker(
    title: &'static str,
    choices: Vec<ChoiceView>,
    disabled: bool,
    onselect: EventHandler<String>,
) -> Element {
    rsx! {
        select {
            class: "select",
            aria_label: "{title}",
            title: "{title}",
            disabled,
            onchange: move |event| onselect.call(event.value()),
            for choice in choices.iter() {
                option { key: "{choice.id}", value: "{choice.id}", selected: choice.selected, "{choice.label}" }
            }
        }
    }
}

/// The mic: starts a dictation, or finishes the one running. While the speech model is missing it
/// carries a plus and opens Settings › Dictation (app-core routes the intent there); while the
/// model downloads it is disabled and says how far along it is. Hidden with no engine.
#[component]
fn DictationButton(dictation: DictationView) -> Element {
    if !dictation.available {
        return rsx! {};
    }
    let listening = dictation.phase != DictationPhase::Idle;
    let (label, title) = match (dictation.phase, dictation.model_hint.clone()) {
        (DictationPhase::Idle, Some(hint)) => (hint.clone(), hint),
        (DictationPhase::Idle, None) => (
            "Dictate".to_owned(),
            dictation
                .start_disabled_reason
                .clone()
                .unwrap_or_else(|| "Dictate (Cmd+Shift+M)".to_owned()),
        ),
        (DictationPhase::Listening, _) => (
            "Finish dictation".to_owned(),
            "Finish dictation (Cmd+Shift+M)".to_owned(),
        ),
        (DictationPhase::Stopping, _) => ("Finish dictation".to_owned(), "Finishing…".to_owned()),
    };
    let disabled = if listening {
        !dictation.can_stop
    } else {
        !dictation.can_start && !dictation.needs_model
    };
    let class = if dictation.phase == DictationPhase::Listening {
        "dictate listening"
    } else if dictation.model.status == DictationModelStatus::Downloading {
        "dictate downloading"
    } else {
        "dictate"
    };
    let icon = if dictation.needs_model {
        ICON_MIC_SETUP
    } else {
        ICON_MIC
    };
    rsx! {
        button {
            class: "{class}",
            aria_label: "{label}",
            aria_pressed: listening,
            title: "{title}",
            disabled,
            onclick: move |_| send(Intent::ToggleDictation),
            Icon { d: icon }
        }
    }
}

/// While a dictation runs: what has been heard so far and a discard button. After a failure: why.
#[component]
fn DictationStrip(dictation: DictationView) -> Element {
    if dictation.phase == DictationPhase::Idle {
        return match &dictation.error {
            Some(error) => rsx! { div { class: "composer-error", "{error}" } },
            None => rsx! {},
        };
    }
    let (text, class) = if !dictation.partial.is_empty() {
        (dictation.partial.clone(), "dictation-text")
    } else if dictation.phase == DictationPhase::Stopping {
        ("Finishing…".to_owned(), "dictation-text muted")
    } else {
        ("Listening…".to_owned(), "dictation-text muted")
    };
    rsx! {
        div { class: "dictation-strip", role: "status", aria_live: "polite", aria_label: "Dictating",
            span { class: "dictation-wave", Icon { d: ICON_WAVE } }
            span { class: "{class}", "{text}" }
            button {
                class: "dictation-discard",
                aria_label: "Discard dictation",
                title: "Discard what was dictated",
                disabled: !dictation.can_cancel,
                onclick: move |_| send(Intent::CancelDictation),
                Icon { d: ICON_DISCARD }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_app_core::Intent;

    use ot_app_core::HighlightRange;

    use super::{highlight_segments, send_intent};

    fn range(start: u32, end: u32) -> HighlightRange {
        HighlightRange { start, end }
    }

    #[test]
    fn highlights_cut_the_label_into_bold_and_plain_runs() {
        let runs = highlight_segments("src/lib.rs", &[range(0, 3), range(4, 5)]);
        let runs: Vec<(&str, bool)> = runs.iter().map(|(t, on)| (t.as_str(), *on)).collect();
        assert_eq!(
            runs,
            [("src", true), ("/", false), ("l", true), ("ib.rs", false)]
        );
    }

    #[test]
    fn highlights_are_char_indices_and_clamped() {
        let runs = highlight_segments("é/ü", &[range(2, 9), range(0, 1)]);
        assert_eq!(runs, [("é/".to_owned(), false), ("ü".to_owned(), true)]);
        assert_eq!(highlight_segments("a", &[]), [("a".to_owned(), false)]);
    }

    #[test]
    fn the_docks_composer_sends_to_the_plan_chat() {
        assert!(matches!(send_intent(true), Intent::SendDockChat));
        assert!(matches!(send_intent(false), Intent::SendChat));
    }
}
