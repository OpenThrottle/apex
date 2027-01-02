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

use dioxus::prelude::*;
use ot_app_core::HighlightRange;
use ot_app_core::composer_editor::{
    self, EditorEdit, EditorKey, EditorRun, EditorStyle, KeyOutcome, PasteAction,
};
use ot_app_core::domain::{PASTE_FILE_CHARS, PASTE_FILE_LINES, prompt_length_refusal};
use ot_app_core::{
    AttachmentKind, AttachmentState, BrowserProfilePickerView, BrowserToggleView, ChoiceView,
    ComposerAttachmentView, ComposerStyle, ComposerView, ContextChipKind, ContextChipView,
    DevicesToggleView, DictationModelStatus, DictationPhase, DictationView, EffortSliderView,
    FileIconKind, FileMentionView, Intent, LinkPullTone, LinkPullView, MentionKey, MentionSection,
    ModelPickerAgentView, ModelPickerView, ModelRowView, PasteAllows, PastedKeysInput, PopoverItem,
    QueuedTurnView, SetupCellView, SkillInsertView, SlashCommandView,
};

use crate::attachment::{image_url, pasted_images};
use crate::common::{Icon, Modal, send};
use crate::drop_zone::{read_files, use_drop_zone};
use crate::file_icon::FileIcon;
use crate::pasted_keys::{ICON_KEY, PastedKeys, SecretSheet, keys_pasted};
use crate::popover_list::SearchPopover;
use crate::subscription_limits::LimitsCard;
use crate::target_picker::Targets;
use crate::worktree_picker::WorktreePicker;

const ICON_SEND: &str = "M12 19V5M5 12l7-7 7 7";
const ICON_STEER: &str = "M15 10l5 5-5 5M4 4v7a4 4 0 0 0 4 4h12";
const ICON_QUEUE: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM12 7v5l3 2";
const ICON_WARN: &str = "M12 3l10 18H2zM12 10v5M12 18h.01";
const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";
const ICON_MIC: &str =
    "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3zM19 10v2a7 7 0 0 1-14 0v-2M12 19v3";
/// The mic with a plus: dictation needs its speech model first.
const ICON_MIC_SETUP: &str = "M10 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3zM17 10v2a7 7 0 0 1-14 0v-2M10 19v3M20 2v6M17 5h6";
const ICON_WAVE: &str = "M3 12h1M7 8v8M11 5v14M15 8v8M19 10v4";
pub(crate) const ICON_TRASH: &str = "M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3";
const ICON_DISCARD: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM15 9l-6 6M9 9l6 6";
const ICON_ATTACH: &str = "M21 11.5l-8.5 8.5a5.5 5.5 0 0 1-7.8-7.8l9-9a3.7 3.7 0 0 1 5.2 5.2l-9 9a1.8 1.8 0 0 1-2.6-2.6l8.3-8.3";
const ICON_REMOVE: &str = "M6 6l12 12M18 6L6 18";
/// A pointer over a page: a page element chip with no crop.
const ICON_ELEMENT: &str = "M5 3l14 7-6 2-2 6z";
/// A frame's four corners: a page region chip with no crop.
const ICON_REGION: &str = "M4 8V4h4M16 4h4v4M20 16v4h-4M8 20H4v-4";
/// A window with its title bar: a captured window with no picture.
const ICON_WINDOW: &str = "M4 5h16v14H4zM4 9h16M7 7h.01";
const ICON_COMMENT: &str = "M4 5h16v11H9l-5 4z";
const ICON_PULL_REQUEST: &str = "M6 3a2 2 0 110 4 2 2 0 010-4zm0 4v10m0 0a2 2 0 110 4 2 2 0 010-4zm12 0a2 2 0 110 4 2 2 0 010-4zm0 0V9a3 3 0 00-3-3h-3m2-3l-3 3 3 3";
const ICON_SEARCH: &str = "M11 4a7 7 0 100 14 7 7 0 000-14zM20 20l-4-4";
const ICON_PLUS: &str = "M12 5v14M5 12h14";
const ICON_BRANCH: &str = "M6 3v12M18 9a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM6 21a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM18 9a9 9 0 0 1-9 9";
/// The shield in its neutral, checked form.
const ICON_SHIELD: &str = "M12 3l8 3v6c0 5-3.5 8-8 9c-4.5-1-8-4-8-9V6zM8.5 12l2.5 2.5l4.5-5";
/// The shield for full access on a primary checkout: an exclamation mark, drawn orange.
const ICON_SHIELD_RISKY: &str = "M12 3l8 3v6c0 5-3.5 8-8 9c-4.5-1-8-4-8-9V6zM12 8v5M12 16h.01";
const ICON_EDIT: &str = "M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z";
const ICON_SAVE: &str = "M5 12l5 5 9-10";
const ICON_GLOBE: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM3 12h18M12 3c2.5 2.5 3.5 5.5 3.5 9s-1 6.5-3.5 9M12 3c-2.5 2.5-3.5 5.5-3.5 9s1 6.5 3.5 9";
/// A page with a folded corner: a text attachment's chip.
pub(crate) const ICON_DOCUMENT: &str = "M6 3h8l4 4v14H6zM14 3v4h4M9 12h6M9 16h6";

/// Installed once per textarea: sends the editor's keys as `["key", name, start, end, value]` and
/// a pasted chat link as `["paste", start, end, text]` (each with its default prevented; Rust
/// decides what it becomes), and keeps the mirror scrolled with the textarea. While the `@` or `/`
/// menu is open (`data-mentions`), Up, Down, Enter, Tab and Esc go as `["mention", name]` instead
/// (Enter and Tab only while the field's own text has the caret inside an `@word` or a `/word`
/// that starts a line), and
/// the caret (the selection's end, in UTF-16 units) goes as `["caret", offset]` after every
/// input or selection change, a tick later so the draft it belongs to has been sent first.
/// A paste that may hold an API key goes too, unless it was made with ⇧⌘V.
/// Otherwise Up in an empty field, and Up or Down on a prompt recalled into it and not edited since
/// (`el.otRecalled`, see [`put_recalled`]), go as `["recall", older]`. A paste
/// that carries images and no text, while the driver takes images (`data-attach`), goes as
/// `["images", [[name, type, base64], …]]`; one with text stays a text paste. While a suggested
/// next message shows in the empty field (`data-suggest`), Tab and Esc go as
/// `["suggestion", accept]`.
const FIELD_SCRIPT: &str = r"
const el = document.getElementById('composer-input');
const mirror = document.getElementById('composer-mirror');
if (el) {
  // Size to the content: reset, read scrollHeight, set it; CSS max-height caps it at five lines and
  // the field scrolls inside past that. The compact row keeps its fixed one-line height.
  const fit = () => {
    if (el.closest('.composer.compact')) return;
    el.style.height = 'auto';
    const cs = getComputedStyle(el);
    const border = cs.boxSizing === 'border-box' ? el.offsetHeight - el.clientHeight : -(parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom));
    el.style.height = (el.scrollHeight + border) + 'px';
    const m = document.getElementById('composer-mirror'); if (m) m.scrollTop = el.scrollTop;
  };
  const desc = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value');
  Object.defineProperty(el, 'value', { configurable: true, get() { return desc.get.call(this); }, set(v) { desc.set.call(this, v); fit(); window.otBroadcast?.field(this); } });
  el.addEventListener('input', fit);
  let lastWidth = el.clientWidth;
  new ResizeObserver(() => { if (el.clientWidth !== lastWidth) { lastWidth = el.clientWidth; fit(); } }).observe(el);
  fit();
  const sync = () => { const m = document.getElementById('composer-mirror'); if (m) m.scrollTop = el.scrollTop; };
  el.addEventListener('scroll', sync);
  // While a suggested message shows (the field is empty), Tab takes it and Esc drops it.
  el.addEventListener('keydown', (event) => {
    if (el.dataset.suggest !== 'true' || el.value !== '' || event.isComposing || event.shiftKey || event.metaKey || event.ctrlKey || event.altKey) return;
    if (event.key !== 'Tab' && event.key !== 'Escape') return;
    event.preventDefault();
    event.stopImmediatePropagation();
    dioxus.send(['suggestion', event.key === 'Tab']);
  });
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
    if (name === 'accept' && !/(^|\s)@[^\s@]*$/.test(before) && !/(^|\n)\/\S*$/.test(before) && !/(^|\s):(?![:\/])[^\s\/]*$/.test(before)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    dioxus.send(['mention', name]);
  });
  el.addEventListener('input', () => { el.otRecalled = null; });
  el.addEventListener('keydown', (event) => {
    if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
    if (el.dataset.mentions === 'true' || event.isComposing || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
    const older = event.key === 'ArrowUp';
    const recalled = el.value !== '' && el.value === el.otRecalled;
    if (!recalled && !(older && el.value === '')) return;
    event.preventDefault();
    dioxus.send(['recall', older]);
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
  // ⇧⌘V (Ctrl+Shift+V) pastes the text as it is. On macOS the Edit menu takes the keys and sets the
  // same mark before it pastes.
  el.addEventListener('keydown', (event) => {
    if (event.shiftKey && (event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'v') window.otPlainPaste = Date.now();
  });
  el.addEventListener('paste', (event) => {
    const text = event.clipboardData ? event.clipboardData.getData('text/plain') : '';
    const plain = Date.now() - (window.otPlainPaste || 0) < 1000;
    window.otPlainPaste = 0;
    if (plain) return;
    // Only Rust can tell a key; this hands over whatever has the start of one in it.
    const key = (el.dataset.keys || '').split(' ').some((mark) => mark !== '' && text.includes(mark));
    // A long paste goes to Rust in either editor, to become a file; a link only in the live one.
    // UTF-16 units are never fewer than characters, so this sends every paste Rust could take.
    const long = el.dataset.attach === 'true'
      && (text.length > Number(el.dataset.pasteChars) || text.split('\n').length > Number(el.dataset.pasteLines));
    const link = el.dataset.live === 'true'
      && (/^\s*openthrottle:\/\/chat\//i.test(text) || (el.dataset.issues === 'true' && /^\s*https?:\/\/\S+\s*$/i.test(text)));
    // A pull request's URL becomes a chip in either editor.
    const pull = el.dataset.pulls === 'true'
      && /^\s*https?:\/\/\S+\/(pull|pulls|pullrequest|merge_requests)\/\d+\/?([?#]\S*)?\s*$/i.test(text);
    if (long || link || pull || key) {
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

/// The field's classes: `suggesting` while a suggested message is drawn under the textarea.
fn field_class(live: bool, suggesting: bool) -> String {
    let mut class = "composer-field".to_owned();
    if live {
        class.push_str(" live");
    }
    if suggesting {
        class.push_str(" suggesting");
    }
    class
}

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

/// Types a skill's text over its `:word`, as an edit of the field's own so that its undo takes it
/// out again. Nothing happens when the word has changed.
fn type_skill_insert(insert: &SkillInsertView) {
    let text = serde_json::to_string(&insert.text).unwrap_or_else(|_| "\"\"".to_owned());
    let word = serde_json::to_string(&insert.replaces).unwrap_or_else(|_| "\"\"".to_owned());
    document::eval(&format!(
        "const el = document.getElementById('composer-input'); \
         if (el && el.value.slice({start}, {end}) === {word}) {{ el.focus(); \
         el.setSelectionRange({start}, {end}); document.execCommand('insertText', false, {text}); }}",
        start = insert.start,
        end = insert.end,
    ));
}

/// Puts a recalled prompt in the textarea with the caret at its end, and marks it as recalled so
/// that the next Up or Down goes on through the prompts; `None` drops the mark.
fn put_recalled(text: Option<&str>) {
    let Some(text) = text else {
        document::eval(
            "const el = document.getElementById('composer-input'); if (el) el.otRecalled = null;",
        );
        return;
    };
    let json = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned());
    document::eval(&format!(
        "const el = document.getElementById('composer-input'); if (el) {{ el.value = {json}; \
         el.otRecalled = el.value; el.setSelectionRange(el.value.length, el.value.length); \
         el.scrollTop = el.scrollHeight; \
         const m = document.getElementById('composer-mirror'); if (m) m.scrollTop = el.scrollTop; }}"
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
        "{core} const el = document.getElementById('composer-input'); \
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
           const fr = field.getBoundingClientRect(); \
           const lh = parseFloat(cs.lineHeight) || mark.offsetHeight; \
           pop.style.top = 'auto'; pop.style.bottom = Math.max(0, field.clientHeight - y) + 'px'; \
           const side = window.__otPlace(pop, {{ x: fr.left + x, y: fr.top + y, w: 0, h: lh }}, 'top').side; \
           if (side === 'bottom') {{ \
             pop.style.bottom = 'auto'; pop.style.top = (y + lh) + 'px'; \
           }} \
         }}",
        core = crate::popover_place::core_js()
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
    /// The heading drawn above it: the first row of a section ("Skills", "Actions · apex").
    heading: Option<String>,
    /// It cannot run now; `detail` says why.
    disabled: bool,
}

impl PopoverRow {
    fn mention(mention: &FileMentionView) -> Self {
        Self {
            key: format!(
                "{:?}\u{0}{}\u{0}{}",
                mention.section, mention.detail, mention.label
            ),
            label: mention.label.clone(),
            highlights: mention.highlights.clone(),
            detail: mention.detail.clone(),
            icon: (mention.section == MentionSection::Files
                || mention.section == MentionSection::Folder)
                .then_some(if mention.section == MentionSection::Folder {
                    FileIconKind::Folder
                } else {
                    mention.icon
                }),
            selected: mention.selected,
            mono: false,
            heading: mention.heading.clone(),
            disabled: false,
        }
    }

    fn command(command: &SlashCommandView) -> Self {
        Self {
            key: command.name.clone(),
            label: command.name.clone(),
            highlights: command.highlights.clone(),
            detail: command
                .disabled_reason
                .clone()
                .unwrap_or_else(|| command.description.clone()),
            icon: None,
            selected: command.selected,
            mono: true,
            heading: command.heading.clone(),
            disabled: command.disabled_reason.is_some(),
        }
    }
}

/// The id of row `index` of the caret menu, for `aria-activedescendant`.
fn option_id(index: usize) -> String {
    format!("composer-option-{index}")
}

/// The caret menu shared by `@` (files and folders the draft's `@word` matches, with an indexing
/// hint while a checkout's index is still being built) and `/` (session commands, skills and
/// project actions, each section under its heading).
/// It is a listbox anchored at the word's first character (see [`place_popover`]); the textarea
/// keeps focus and points at the selected row with `aria-activedescendant`. A click picks a row;
/// the keys are the page script's.
#[component]
fn CaretPopover(
    label: &'static str,
    rows: Vec<PopoverRow>,
    indexing: bool,
    /// Said under the rows.
    #[props(default)]
    hint: Option<String>,
    onpick: EventHandler<u32>,
) -> Element {
    rsx! {
        div {
            id: "composer-popover",
            class: "composer-popover",
            "data-place": "caret",
            role: "listbox",
            aria_label: label,
            // Keep the textarea focused through a click anywhere in the menu.
            onmousedown: move |event| event.prevent_default(),
            for (index , row) in rows.iter().cloned().enumerate() {
                // A skill and an action can share a name: the index keeps the keys apart.
                Fragment { key: "{row.key}\u{0}{index}",
                    if let Some(heading) = &row.heading {
                        div {
                            class: "composer-option-heading",
                            role: "presentation",
                            "{heading}"
                        }
                    }
                    div {
                        id: option_id(index),
                        class: if row.selected { "composer-option selected" } else { "composer-option" },
                        "data-disabled": row.disabled.then_some("true"),
                        aria_disabled: row.disabled.then_some("true"),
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
            }
            if indexing {
                div { class: "option-hint", role: "status", "Indexing files…" }
            }
            if let Some(hint) = &hint {
                div { class: "option-hint", role: "status", "{hint}" }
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

/// `focus` is the view's `focus_composer`: the text field takes focus whenever it appears or
/// changes while not 0 (a new thread was asked for).
#[component]
pub fn Composer(
    composer: ComposerView,
    online: bool,
    focus: u64,
    #[props(default)] style: ComposerStyle,
    /// The new thread page's setup cells: with them the bar leaves out the pickers the strip
    /// under it draws (Works in, Worktree, Agent, Access), so nothing is shown twice.
    #[props(default)]
    setup: Vec<SetupCellView>,
    /// The messages queued behind the running turn, in the order they go: a row each at the top
    /// of the composer.
    #[props(default)]
    queued: Vec<QueuedTurnView>,
    /// Why the queue waits when nothing runs (app-core's `queue_note`), under its rows.
    #[props(default)]
    queue_note: Option<String>,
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
    // app-core edited the draft itself (a chip's token put in or taken out): the field takes it.
    let revision = composer.draft_revision;
    let mut last_revision = use_signal(|| revision);
    let (edited, edited_caret) = (composer.draft.clone(), composer.draft_caret);
    use_effect(use_reactive!(|revision, edited, edited_caret| {
        if *last_revision.peek() != revision {
            last_revision.set(revision);
            put_in_field(&EditorEdit {
                text: edited.clone(),
                selection_start: edited_caret,
                selection_end: edited_caret,
            });
            text.set(edited);
        }
    }));
    // A skill's text picked with `:`: typed into the field once, not again when it remounts.
    let insert = composer.skill_insert.clone();
    let mut typed_insert = use_signal(|| insert.as_ref().map(|i| i.revision));
    use_effect(use_reactive!(|insert| {
        if let Some(insert) = insert
            && *typed_insert.peek() != Some(insert.revision)
        {
            typed_insert.set(Some(insert.revision));
            type_skill_insert(&insert);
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
    // The `@` menu's folder entry: each new request opens the system picker once.
    let folder_panel = try_use_context::<crate::FolderPanel>();
    let folder_request = composer.folder_request;
    let mut folder_answered = use_signal(|| folder_request);
    use_effect(use_reactive!(|folder_request| {
        if *folder_answered.peek() == folder_request {
            return;
        }
        folder_answered.set(folder_request);
        let panel = folder_panel.clone();
        spawn(async move {
            if let Some(panel) = panel
                && let Some(path) = (panel.0)().await
            {
                send(Intent::MentionFolder { path });
            }
            focus_field();
        });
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
    // Up and Down recalled a sent prompt: the field takes it.
    let recalled = composer.recalled.clone();
    use_effect(use_reactive!(|recalled| {
        put_recalled(recalled.as_ref().map(|recalled| recalled.text.as_str()));
        if let Some(recalled) = recalled {
            text.set(recalled.text);
        }
    }));
    let can_link_issues = online && composer.can_link_pasted_issues;
    // The page script's loop outlives a render: it reads the current value from a signal.
    let mut link_issues = use_signal(|| can_link_issues);
    if *link_issues.peek() != can_link_issues {
        link_issues.set(can_link_issues);
    }
    // And for whether a pasted pull request URL can become a chip.
    let can_chip_pulls = online && composer.can_chip_pasted_pull_requests;
    let mut chip_pulls = use_signal(|| can_chip_pulls);
    if *chip_pulls.peek() != can_chip_pulls {
        chip_pulls.set(can_chip_pulls);
    }
    // The same for whether a long paste can become a file.
    let mut attachable =
        use_signal(|| composer.attach_visible && composer.can_attach && online && !style.is_row());
    let attachable_now =
        composer.attach_visible && composer.can_attach && online && !style.is_row();
    if *attachable.peek() != attachable_now {
        attachable.set(attachable_now);
    }
    let securable_now = composer.can_secure_keys && online;
    let mut securable = use_signal(|| securable_now);
    if *securable.peek() != securable_now {
        securable.set(securable_now);
    }
    // The keyboard comes back to the message when the sheet closes.
    let sheet_open = composer.secret_sheet.is_some();
    let mut sheet_was_open = use_signal(|| sheet_open);
    use_effect(use_reactive!(|sheet_open| {
        if *sheet_was_open.peek() != sheet_open {
            sheet_was_open.set(sheet_open);
            if !sheet_open {
                focus_field();
            }
        }
    }));
    let editable_now = composer.can_edit && online;
    // A suggested next message shows only in an empty field.
    let suggestion = composer
        .suggestion
        .clone()
        .filter(|_| editable_now && text.read().is_empty());
    let slash_open = online && !composer.slash_commands.is_empty();
    let mentions_open = slash_open || (online && !composer.file_mentions.is_empty());
    // One caret menu: `/` while the draft's `/word` is open, else `@` (or its indexing hint).
    let popover: Option<(&'static str, Vec<PopoverRow>, bool)> = if slash_open {
        Some((
            "Skills and actions",
            composer
                .slash_commands
                .iter()
                .map(PopoverRow::command)
                .collect(),
            false,
        ))
    } else if online
        && (!composer.file_mentions.is_empty()
            || composer.mention_indexing
            || composer.mention_hint.is_some())
    {
        Some((
            "Mentions",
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
    let compact = style.is_row();
    let thread_row = style == ComposerStyle::ThreadRow;
    let attach_visible = composer.attach_visible && !compact;
    let can_attach = attach_visible && composer.can_attach && online;
    let zone = use_drop_zone();
    let editable = editable_now;
    let can_send = composer.can_send && online;
    if *sendable.peek() != can_send {
        sendable.set(can_send);
    }
    let mut submit = move |other: bool| {
        if can_send {
            send(if other {
                style.other_send_intent()
            } else {
                style.send_intent()
            });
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
            .unwrap_or_else(|| send_hint(&composer.send_hint))
    } else {
        "You are offline".to_owned()
    };
    let field = rsx! {
        div { class: field_class(live, suggestion.is_some()),
            // Always here, so that a screen reader hears the suggestion when it arrives.
            div { id: "composer-suggestion-note", class: "visually-hidden", role: "status",
                if let Some(suggestion) = &suggestion {
                    "Suggested next message: {suggestion} Press Tab to put it in the draft, or Escape to dismiss it."
                }
            }
            if let Some(suggestion) = &suggestion {
                div { class: "composer-suggestion", aria_hidden: "true",
                    span { "{suggestion}" }
                    kbd { "Tab" }
                }
            }
            if let Some((label, rows, indexing)) = popover.clone() {
                CaretPopover {
                    label,
                    rows,
                    indexing,
                    hint: composer.mention_hint.clone().filter(|_| !slash_open),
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
                "data-pulls": "{chip_pulls}",
                "data-keys": if securable_now { composer_editor::key_marks() } else { String::new() },
                "data-suggest": "{suggestion.is_some()}",
                aria_describedby: suggestion.is_some().then_some("composer-suggestion-note"),
                "data-paste-chars": "{PASTE_FILE_CHARS}",
                "data-paste-lines": "{PASTE_FILE_LINES}",
                aria_label: "Message",
                aria_autocomplete: "list",
                aria_controls: popover_open.then_some("composer-popover"),
                aria_activedescendant: active_option.clone(),
                rows: "1",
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
                                                send(style.send_intent());
                                                text.set(String::new());
                                            }
                                        }
                                        KeyOutcome::Edit(edit) => apply(edit),
                                        KeyOutcome::Ignore => native_key(key),
                                    }
                                }
                                Some("suggestion") => {
                                    let accept = message.get(1).and_then(serde_json::Value::as_bool);
                                    send(if accept == Some(true) {
                                        Intent::AcceptSuggestedPrompt
                                    } else {
                                        Intent::DismissSuggestedPrompt
                                    });
                                }
                                Some("caret") => send(Intent::SetChatCaret { position: number(1) }),
                                Some("recall") => {
                                    if let Some(older) = message.get(1).and_then(serde_json::Value::as_bool) {
                                        send(Intent::RecallChatPrompt { older });
                                    }
                                }
                                Some("images") => {
                                    let images = pasted_images(message.get(1));
                                    if !images.is_empty() {
                                        send(Intent::AttachChatFiles { files: images, paste_has_text: false });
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
                                        PasteAllows {
                                            link_issues: *link_issues.peek(),
                                            chip_pull_requests: *chip_pulls.peek(),
                                            attach: *attachable.peek(),
                                            secure_keys: *securable.peek(),
                                        },
                                    ) {
                                        PasteAction::Edit(edit) => apply(edit),
                                        PasteAction::Keys { keys, rest, attach_rest } => {
                                            keys_pasted(keys, rest.is_empty());
                                            if attach_rest {
                                                send(Intent::AttachPastedText {
                                                    text: rest,
                                                    selection_start: number(1),
                                                    selection_end: number(2),
                                                });
                                            } else if !rest.is_empty() {
                                                insert_in_field(&rest);
                                            }
                                        }
                                        PasteAction::LinkIssue { url } => {
                                            send(Intent::LinkPastedIssue { url });
                                        }
                                        PasteAction::PullRequest { url } => {
                                            send(Intent::AttachPastedPullRequest {
                                                url,
                                                selection_start: number(1),
                                                selection_end: number(2),
                                            });
                                        }
                                        PasteAction::Insert => insert_in_field(pasted),
                                        PasteAction::AttachText(text) => {
                                            send(Intent::AttachPastedText {
                                                text,
                                                selection_start: number(1),
                                                selection_end: number(2),
                                            });
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    });
                },
                placeholder: if suggestion.is_some() { "" } else { composer.placeholder.as_str() },
                value: "{text}",
                // What is typed on while the secret's sheet opens is the value: it must not land here.
                disabled: !editable || sheet_open,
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
                    // Cmd+S (Ctrl+S elsewhere) stashes the draft, or lists the stashes.
                    let primary = if cfg!(any(target_os = "macos", target_os = "ios")) {
                        modifiers.meta() && !modifiers.ctrl()
                    } else {
                        modifiers.ctrl() && !modifiers.meta()
                    };
                    if primary && !modifiers.alt() && !modifiers.shift()
                        && matches!(event.key(), Key::Character(ref c) if c.eq_ignore_ascii_case("s"))
                    {
                        event.prevent_default();
                        if !event.is_auto_repeating() {
                            send(Intent::StashChatDraft);
                        }
                        return;
                    }
                    if event.key() == Key::Enter && command && !modifiers.alt() {
                        event.prevent_default();
                        submit(true);
                        return;
                    }
                    // The live editor's other keys are the page script's. An Enter the menu took
                    // never gets here (the script stops it); one it let go (the caret already
                    // left the `@word`) sends.
                    if !live && event.key() == Key::Enter && !modifiers.shift() {
                        event.prevent_default();
                        submit(false);
                    }
                },
            }
        }
    };
    let in_strip = !setup.is_empty();
    rsx! {
        div { class: if compact { "composer compact" } else { "composer" }, "data-slot": "composer",
            if let Some(card) = composer.limits_card.clone() {
                LimitsCard { card }
            }
            LinkNotice { lines: composer.link_notice.clone() }
            if let Some(pull) = composer.link_pull.clone() {
                LinkPullChip { pull }
            }
            if let Some(error) = composer.setup_error.as_ref().or(composer.error.as_ref()) {
                div { class: "composer-error", "{error}" }
            }
            if !compact {
                DictationStrip { dictation: composer.dictation.clone() }
            }
            if compact && !queued.is_empty() {
                QueueRows { queued: queued.clone(), note: queue_note.clone() }
            }
            div {
                // The stash list is positioned against the box while it is open.
                class: if composer.stashes.is_some() { zone.class("composer-box stashing") } else { zone.class("composer-box") },
                ondragover: move |event| zone.over(&event, editable),
                ondragleave: move |_| zone.leave(),
                ondrop: move |event| {
                    let Some(files) = zone.dropped(&event, editable) else {
                        return;
                    };
                    // A folder is only mentioned by its path: nothing of it is read or uploaded.
                    let (folders, files): (Vec<_>, Vec<_>) =
                        files.into_iter().partition(|file| file.path().is_dir());
                    for folder in folders {
                        send(Intent::MentionFolder {
                            path: folder.path().to_string_lossy().into_owned(),
                        });
                    }
                    if !can_attach || files.is_empty() {
                        return;
                    }
                    spawn(async move {
                        let images = read_files(files).await;
                        if !images.is_empty() {
                            send(Intent::AttachChatFiles { files: images, paste_has_text: false });
                        }
                    });
                },
            if let Some(stashes) = &composer.stashes {
                SearchPopover {
                    label: "Stashed drafts",
                    above: true,
                    heading: "Stashed drafts",
                    placeholder: "Search stashes",
                    items: stashes
                        .iter()
                        .map(|stash| PopoverItem::new(stash.id.clone(), stash.title.clone())
                            .detail(Some(stash.detail.clone())))
                        .collect::<Vec<_>>(),
                    selected: None,
                    on_select: move |stash_id| {
                        // The swapped-in draft is taken over what the field holds.
                        picked.set(true);
                        send(Intent::PickChatStash { stash_id });
                        focus_field();
                    },
                    on_close: move |()| {
                        send(Intent::CloseChatStashes);
                        focus_field();
                    },
                    on_delete: move |stash_id| send(Intent::DeleteChatStash { stash_id }),
                }
            }
            if !compact && !queued.is_empty() {
                QueueRows { queued: queued.clone(), note: queue_note.clone() }
            }
            if (attach_visible && !composer.attachments.is_empty())
                || composer.context_chips.iter().any(|chip| shown_in(compact, thread_row, chip))
            {
                div { class: "attachment-chips", role: "list", aria_label: "Attached context",
                    if attach_visible {
                        for attachment in composer.attachments.iter().cloned() {
                            AttachmentChip { key: "{attachment.id}", attachment }
                        }
                    }
                    for chip in composer.context_chips.iter().filter(|chip| shown_in(compact, thread_row, chip)).cloned() {
                        ContextChip { key: "{chip.id}", chip }
                    }
                }
            }
            PastedKeys { view: composer.pasted_keys.clone() }
            if let Some(sheet) = composer.secret_sheet.clone() {
                SecretSheet { key: "{sheet.id}", sheet }
            }
            if !compact {
                {field.clone()}
            }
            if attach_visible && let Some(error) = &composer.attachment_error {
                div { class: "composer-error", role: "alert", "{error}" }
            }
            if let Some(note) = &composer.image_note {
                div { class: "access-note", role: "status", "{note}" }
            }
            if attach_visible && let Some(file) = &composer.pasted_file {
                div { class: "composer-pasted", role: "status",
                    span {
                        if composer.draft.trim().is_empty() {
                            "Your paste is attached as {file}. Add a message to send it."
                        } else {
                            "Your paste is attached as {file}."
                        }
                    }
                    button {
                        r#type: "button",
                        onclick: move |_| {
                            // The draft with the text in it is taken over what the field holds.
                            picked.set(true);
                            send(Intent::UndoPastedText);
                            focus_field();
                        },
                        "Undo"
                    }
                }
            }
            if let Some(length) = &composer.prompt_length {
                if let Some(refusal) = &length.refusal {
                    div { class: "composer-error", role: "alert", "{refusal}" }
                } else {
                    div { class: "composer-length", "{length.label}" }
                }
            }
            // One row, the same everywhere: every control is always drawn at a fixed size, so a
            // change of agent, model, effort, access or browser never moves the others.
            div { class: "composer-bar",
                PlusMenu { attach_visible, can_attach, attach_reason: composer.attach_disabled_reason.clone(), editable }
                if compact {
                    {field}
                }
                AccessShield { composer: composer.clone(), disabled: !editable, where_: !in_strip }
                BrowserButton { browser: composer.browser.clone(), disabled: !editable }
                DevicesButton { devices: composer.devices.clone(), disabled: !editable }
                if composer.browser_profile.visible {
                    BrowserProfileChip { picker: composer.browser_profile.clone(), disabled: !editable }
                }
                ModelChip { composer: composer.clone(), disabled: !editable }
                div { class: "composer-actions",
                    if composer.can_discard_draft && !compact {
                        button {
                            class: "icon-btn discard-draft",
                            "data-tip": "Discard draft",
                            aria_label: "Discard draft",
                            disabled: !online,
                            onclick: move |_| {
                                text.set(String::new());
                                send(Intent::DiscardDraft);
                            },
                            Icon { d: ICON_TRASH }
                        }
                    }
                    DictationButton { dictation: composer.dictation.clone() }
                    button {
                        class: "btn primary send",
                        "data-slot": "button",
                        disabled: !can_send,
                        "data-tip": "{composer.send_label}",
                        "data-tip-detail": "{send_title}",
                        aria_label: "{composer.send_label}",
                        onclick: move |_| submit(false),
                        Icon {
                            d: if composer.will_steer {
                                ICON_STEER
                            } else if composer.will_queue {
                                ICON_QUEUE
                            } else {
                                ICON_SEND
                            },
                        }
                    }
                }
            }
                if in_strip {
                    crate::new_thread::SetupStrip { composer: composer.clone(), cells: setup.clone(), disabled: !editable }
                }
            }
            if let Some(note) = &composer.mention_note {
                div { class: "composer-warning", role: "status",
                    Icon { d: ICON_WARN }
                    "{note}"
                }
            }
            if let Some(warning) = &composer.driver_warning {
                div { class: "composer-error agent-warning",
                    "{warning}"
                    if let Some(action) = &composer.agent_off_action {
                        button {
                            class: "link",
                            r#type: "button",
                            disabled: !composer.can_pick_driver,
                            title: composer.driver_disabled_reason.clone(),
                            onclick: |_| send(Intent::OpenModelPicker),
                            "{action}"
                        }
                    }
                }
            }
            if let Some(line) = &composer.agent_fallback {
                div { class: "composer-warning agent-fallback", role: "status",
                    Icon { d: ICON_WARN }
                    "{line}"
                }
            }
            if let Some(notice) = &composer.switch_notice {
                div { class: "composer-warning switch-notice",
                    Icon { d: ICON_WARN }
                    "{notice}"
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

/// The quiet notice over a draft a prompt link opened: its first line, then what the link lost
/// (hidden characters removed, parameters ignored), with a close button. Nothing without lines.
#[component]
fn LinkNotice(lines: Vec<String>) -> Element {
    let Some((head, rest)) = lines.split_first() else {
        return rsx! {};
    };
    rsx! {
        div { class: "link-notice", role: "status",
            div { class: "link-notice-text",
                span { class: "link-notice-head", "{head}" }
                for line in rest.iter() {
                    span { key: "{line}", class: "link-notice-line", "{line}" }
                }
            }
            button {
                r#type: "button",
                class: "link-notice-close",
                aria_label: "Dismiss",
                "data-tip": "Dismiss",
                onclick: move |_| send(Intent::DismissLinkNotice),
                Icon { d: ICON_CLOSE }
            }
        }
    }
}

/// The chip of the pull request a prompt link named: the branch the thread will start on, or
/// why it starts on the default target, with a button that drops it. A branch name in backticks
/// is drawn as code.
#[component]
fn LinkPullChip(pull: LinkPullView) -> Element {
    let tone = match pull.tone {
        LinkPullTone::Loading => "link-pull loading",
        LinkPullTone::Ready => "link-pull",
        LinkPullTone::Warning => "link-pull warning",
    };
    let parts: Vec<(usize, String)> = pull
        .label
        .split('`')
        .map(str::to_owned)
        .enumerate()
        .collect();
    let remove = pull.remove_label.clone();
    rsx! {
        div { class: "{tone}", role: "status",
            Icon { d: ICON_PULL_REQUEST }
            span { class: "link-pull-text",
                for (at, part) in parts {
                    if at % 2 == 1 {
                        code { key: "{at}", "{part}" }
                    } else {
                        span { key: "{at}", "{part}" }
                    }
                }
            }
            button {
                r#type: "button",
                class: "link-notice-close",
                aria_label: "{remove}",
                "data-tip": "{remove}",
                onclick: move |_| send(Intent::RemoveLinkPullRequest),
                Icon { d: ICON_CLOSE }
            }
        }
    }
}

/// app-core words the keys as macOS shows them.
fn send_hint(hint: &str) -> String {
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        hint.to_owned()
    } else {
        hint.replace("⌘↵", "Ctrl+Enter")
    }
}

/// A queued row's tooltip, with its key as this system writes it.
fn queue_hint(hint: &str) -> String {
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        hint.to_owned()
    } else {
        hint.replace("⇧⌘", "Ctrl+Shift+")
    }
}

/// The queued messages at the top of the composer (board 4, D), one row each in the order they
/// go: the message on one line, when it sends, then Edit, Send now and Remove as icons that take
/// their colour only on hover or focus. app-core words it all.
#[component]
fn QueueRows(queued: Vec<QueuedTurnView>, note: Option<String>) -> Element {
    rsx! {
        div { class: "queue", role: "list", aria_label: "Queued messages",
            for turn in queued.iter() {
                QueuedRow { key: "{turn.id}", turn: turn.clone() }
            }
            if let Some(note) = &note {
                div { class: "caption queue-note", "{note}" }
            }
        }
    }
}

/// One queued message. Edit swaps the text for a field: Enter or the tick saves, Esc or the cross
/// cancels.
#[component]
fn QueuedRow(turn: QueuedTurnView) -> Element {
    let mut editing = use_signal(|| false);
    let mut draft = use_signal(String::new);
    let (id, prompt) = (turn.id.clone(), turn.prompt.clone());
    // Too long an edit stays in the field, with the reason under it.
    let refusal = editing()
        .then(|| prompt_length_refusal(draft.read().trim().chars().count()))
        .flatten();
    let mut save = {
        let (id, prompt) = (id.clone(), prompt.clone());
        move || {
            let new = draft.peek().trim().to_owned();
            if prompt_length_refusal(new.chars().count()).is_some() {
                return;
            }
            editing.set(false);
            if !new.is_empty() && new != prompt {
                send(Intent::EditQueuedTurn {
                    turn_id: id.clone(),
                    prompt: new,
                });
            }
        }
    };
    let mut save_on_click = save.clone();
    let hint = |hint: &String| turn.disabled_reason.clone().unwrap_or_else(|| hint.clone());
    let steer_title = queue_hint(&turn.steer_hint);
    let (edit_title, send_title, remove_title) = (
        queue_hint(&hint(&turn.edit_hint)),
        hint(&turn.send_now_hint),
        hint(&turn.remove_hint),
    );
    rsx! {
        div { class: "queued-turn", role: "listitem",
            if editing() {
                input {
                    class: "field queued-field",
                    aria_label: "Queued message",
                    value: "{draft}",
                    onmounted: move |event| async move {
                        let _ = event.set_focus(true).await;
                    },
                    oninput: move |event| draft.set(event.value()),
                    onkeydown: move |event| match event.key() {
                        Key::Enter => {
                            event.prevent_default();
                            save();
                        }
                        Key::Escape => {
                            event.stop_propagation();
                            editing.set(false);
                        }
                        _ => {}
                    },
                }
                button {
                    class: "queued-btn edit",
                    "data-tip": "Save",
                    aria_label: "Save",
                    onclick: move |_| save_on_click(),
                    Icon { d: ICON_SAVE }
                }
                button {
                    class: "queued-btn remove",
                    "data-tip": "Cancel",
                    aria_label: "Cancel",
                    onclick: move |_| editing.set(false),
                    Icon { d: ICON_REMOVE }
                }
                if let Some(refusal) = &refusal {
                    div { class: "composer-error", role: "alert", "{refusal}" }
                }
            } else {
                span { class: "queued-text", title: "{turn.prompt}", "{turn.prompt}" }
                span { class: "caption queued-when", "{turn.sends_label}" }
                button {
                    class: "queued-btn edit",
                    "data-tip": "{edit_title}",
                    "data-queue": "edit",
                    aria_label: "{turn.edit_label}",
                    disabled: !turn.can_edit,
                    onclick: move |_| {
                        draft.set(prompt.clone());
                        editing.set(true);
                    },
                    Icon { d: ICON_EDIT }
                }
                button {
                    class: "queued-btn steer",
                    "data-tip": "{steer_title}",
                    "data-queue": "steer",
                    aria_label: "{turn.steer_label}",
                    disabled: !turn.can_steer,
                    onclick: {
                        let id = id.clone();
                        move |_| send(Intent::SteerQueuedTurn { turn_id: id.clone() })
                    },
                    Icon { d: ICON_STEER }
                }
                button {
                    class: "queued-btn send-now",
                    "data-tip": "{send_title}",
                    aria_label: "{turn.send_now_label}",
                    disabled: !turn.can_send_now,
                    onclick: {
                        let id = id.clone();
                        move |_| send(Intent::SendQueuedTurnNow { turn_id: id.clone() })
                    },
                    Icon { d: ICON_SEND }
                }
                button {
                    class: "queued-btn remove",
                    "data-tip": "{remove_title}",
                    aria_label: "{turn.remove_label}",
                    disabled: !turn.can_remove,
                    onclick: move |_| send(Intent::RemoveQueuedTurn { turn_id: id.clone() }),
                    Icon { d: ICON_REMOVE }
                }
            }
        }
    }
}

/// The plus (board "Component · Composer"): attach images, mention a file, use a skill, run an
/// action. Each item does what typing its trigger does: `@` opens the file menu, `/` the menu of
/// skills and actions. The attach input lives here, hidden.
#[component]
fn PlusMenu(
    attach_visible: bool,
    can_attach: bool,
    attach_reason: Option<String>,
    editable: bool,
) -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        div { class: "targets",
            button {
                class: "bar-icon",
                aria_label: "Add",
                "data-tip": "Add",
                "data-tip-detail": "Attach, mention a file, use a skill, run an action or add a secret",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                disabled: !editable,
                onclick: move |_| open.toggle(),
                Icon { d: ICON_PLUS }
            }
            if attach_visible {
                input {
                    id: "composer-file",
                    hidden: true,
                    r#type: "file",
                    multiple: true,
                    tabindex: "-1",
                    aria_hidden: "true",
                    disabled: !can_attach,
                    onchange: move |event| {
                        let files = event.files();
                        spawn(async move {
                            let images = read_files(files).await;
                            if !images.is_empty() {
                                send(Intent::AttachChatFiles { files: images, paste_has_text: false });
                            }
                        });
                    },
                }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div {
                    class: "popover menu plus-menu",
                    "data-place": "anchor",
                    onmounted: move |_| crate::popover_place::place_anchored(),
                    role: "menu",
                    onkeydown: move |event| {
                        if event.key() == Key::Escape {
                            event.prevent_default();
                            event.stop_propagation();
                            open.set(false);
                        }
                    },
                    if attach_visible {
                        button {
                            role: "menuitem",
                            "data-tip": attach_reason.clone().unwrap_or_else(|| "PNG, JPEG, GIF or WebP".to_owned()),
                            disabled: !can_attach,
                            onclick: move |_| {
                                open.set(false);
                                document::eval(
                                    "const input = document.getElementById('composer-file'); \
                                     if (input) { input.value = ''; input.click(); }",
                                );
                            },
                            span { class: "plus-item", Icon { d: ICON_ATTACH } "Attach files" }
                        }
                    }
                    button {
                        role: "menuitem",
                        // Keep the textarea focused through the click.
                        onmousedown: move |event| event.prevent_default(),
                        onclick: move |_| {
                            open.set(false);
                            insert_mention_at();
                        },
                        span { class: "plus-item", span { class: "plus-at", "@" } "Mention a file" }
                    }
                    button {
                        role: "menuitem",
                        onmousedown: move |event| event.prevent_default(),
                        onclick: move |_| {
                            open.set(false);
                            insert_trigger_at('/');
                        },
                        span { class: "plus-item", span { class: "plus-at", "/" } "Use a skill" }
                    }
                    button {
                        role: "menuitem",
                        "data-tip": "Your project actions are listed under the skills",
                        onmousedown: move |event| event.prevent_default(),
                        onclick: move |_| {
                            open.set(false);
                            insert_trigger_at('/');
                        },
                        span { class: "plus-item", Icon { d: crate::terminal::ICON_TERMINAL } "Run an action" }
                    }
                    button {
                        role: "menuitem",
                        "data-tip": "A key or password the agent reads from a private file",
                        onclick: move |_| {
                            open.set(false);
                            send(Intent::ComposerKeys { input: PastedKeysInput::OpenSheet });
                        },
                        span { class: "plus-item", Icon { d: ICON_KEY } "Add a secret" }
                    }
                }
            }
        }
    }
}

/// The model chip: the model's name and the effort as bars, sized to its content between a
/// min and max width (an ellipsis past the max). It opens the
/// model picker, whose open state is app-core's.
#[component]
fn ModelChip(composer: ComposerView, disabled: bool) -> Element {
    let chip = composer.model_chip.clone();
    let open = composer.model_picker.open;
    rsx! {
        div { class: "targets model-targets",
            button {
                class: if chip.warn { "model-chip elevated" } else { "model-chip" },
                "data-tip": "Model and effort",
                "data-tip-detail": "{chip.title}",
                aria_label: "{chip.title}",
                aria_haspopup: "dialog",
                aria_expanded: "{open}",
                disabled,
                onclick: move |_| send(if open { Intent::CloseModelPicker } else { Intent::OpenModelPicker }),
                span { class: "model-chip-name", "{chip.label}" }
                EffortBars { level: chip.effort_level, steps: chip.effort_steps }
            }
            if open {
                div { class: "menu-backdrop", onclick: move |_| send(Intent::CloseModelPicker) }
                ModelPopover { picker: composer.model_picker.clone(), note: composer.agent_note.clone() }
            }
        }
    }
}

/// Give the composer's field the keyboard back.
pub(crate) fn focus_field() {
    document::eval("document.getElementById('composer-input')?.focus();");
}

/// The effort as rising bars, the chosen step and those under it lit. Always the same box.
#[component]
fn EffortBars(level: u32, steps: u32) -> Element {
    rsx! {
        span { class: "effort-bars", aria_hidden: "true",
            for step in 1..=steps {
                span {
                    key: "{step}",
                    class: if step <= level { "effort-bar lit" } else { "effort-bar" },
                    style: "height: {25 + 75 * step / steps.max(1)}%",
                }
            }
        }
    }
}

/// The access shield: the neutral checked form, or orange with an exclamation mark only for full
/// access on a primary checkout. Its popover lists the access levels, says where the thread
/// runs and offers "Move to a worktree"; the warning line shows only when the shield is orange.
/// Outside the new thread page (whose strip has them) a new thread's folder pickers follow.
#[component]
fn AccessShield(composer: ComposerView, disabled: bool, where_: bool) -> Element {
    let shield = composer.access_shield.clone();
    let mut open = use_signal(|| false);
    let move_tip = shield.move_disabled_reason.clone().unwrap_or_else(|| {
        "Start the thread in a new worktree instead of the primary checkout".to_owned()
    });
    rsx! {
        div { class: "targets",
            button {
                class: if shield.risky { "bar-icon risky" } else { "bar-icon" },
                "data-tip": "Access",
                "data-tip-detail": "{shield.title}",
                aria_label: "{shield.accessible_name}",
                aria_haspopup: "dialog",
                aria_expanded: "{open()}",
                onclick: move |_| open.toggle(),
                Icon { d: if shield.risky { ICON_SHIELD_RISKY } else { ICON_SHIELD } }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div {
                    class: "popover access-popover",
                    "data-place": "anchor",
                    onmounted: move |_| crate::popover_place::place_anchored(),
                    role: "dialog",
                    aria_label: "Access",
                    onkeydown: move |event| {
                        if event.key() == Key::Escape {
                            event.prevent_default();
                            event.stop_propagation();
                            open.set(false);
                        }
                    },
                    div { class: "access-levels", role: "radiogroup", aria_label: "Access level",
                        for mode in composer.access_modes.iter().cloned() {
                            button {
                                key: "{mode.label}",
                                class: if mode.selected { "access-level selected" } else { "access-level" },
                                role: "radio",
                                aria_checked: mode.selected,
                                disabled,
                                onclick: move |_| send(Intent::SetChatAccess { access: mode.access }),
                                span { class: "popover-check", "✓" }
                                span { class: "access-level-text",
                                    span { class: "access-level-name", "{mode.label}" }
                                    span { class: "access-level-description", "{mode.description}" }
                                }
                            }
                        }
                    }
                    if let Some(note) = &composer.access_note {
                        div { class: "access-note", role: "note", "{note}" }
                    }
                    if shield.risky && let Some(warning) = &composer.warning {
                        div { class: "composer-warning", role: "note",
                            Icon { d: ICON_WARN }
                            "{warning}"
                        }
                    }
                    if composer.can_remember_access {
                        label { class: "remember", title: "Keep this access level for new threads",
                            input {
                                r#type: "checkbox",
                                checked: composer.remember_access,
                                disabled,
                                onchange: move |event| send(Intent::SetChatRemember { remember: event.checked() }),
                            }
                            "Remember for new threads"
                        }
                    }
                    div { class: "access-place",
                        span { class: "bar-label", "Runs in" }
                        span { class: "access-place-text",
                            span { class: "access-place-name", title: "{shield.place}", "{shield.place}" }
                            if let Some(kind) = &shield.place_kind {
                                span { class: "access-place-kind", "{kind}" }
                            }
                        }
                    }
                    if shield.can_offer_move {
                        button {
                            class: "bar-btn access-move",
                            disabled: disabled || shield.move_repository_id.is_none(),
                            "data-tip": "{move_tip}",
                            onclick: {
                                let repository = shield.move_repository_id.clone();
                                move |_| {
                                    if let Some(repository_id) = repository.clone() {
                                        send(Intent::ToggleWorktreeRepository { repository_id });
                                    }
                                }
                            },
                            Icon { d: ICON_BRANCH }
                            "Move to a worktree"
                        }
                    }
                    // A new thread's folder pickers, where the page has no setup strip for them.
                    if where_ && composer.can_pick_driver && composer.new_thread {
                        div { class: "agent-row",
                            span { class: "bar-label", "Works in" }
                            Targets { composer: composer.clone(), disabled }
                        }
                        if composer.worktree.visible {
                            div { class: "agent-row",
                                span { class: "bar-label", "Worktree" }
                                WorktreePicker { picker: composer.worktree.clone() }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The browser switch as an icon: pressed while the thread has the browser tools.
#[component]
fn BrowserButton(browser: BrowserToggleView, disabled: bool) -> Element {
    let tip = browser
        .disabled_reason
        .clone()
        .or(browser.hint.clone())
        .unwrap_or_else(|| browser.description.clone());
    let on = browser.enabled;
    rsx! {
        button {
            class: if on { "bar-icon on" } else { "bar-icon" },
            "data-tip": "{browser.label}",
            "data-tip-detail": "{tip}",
            aria_label: "{browser.label}",
            aria_pressed: on,
            disabled: disabled || !browser.can_toggle,
            onclick: move |_| send(Intent::SetChatBrowser { enabled: !on }),
            Icon { d: ICON_GLOBE }
        }
    }
}

/// The devices switch as an icon: pressed while the thread's agent may use devices.
#[component]
fn DevicesButton(devices: DevicesToggleView, disabled: bool) -> Element {
    let tip = devices
        .disabled_reason
        .clone()
        .or(devices.hint.clone())
        .unwrap_or_else(|| devices.description.clone());
    let on = devices.enabled;
    rsx! {
        button {
            class: if on { "bar-icon on" } else { "bar-icon" },
            "data-switch": "devices",
            "data-tip": "{devices.label}",
            "data-tip-detail": "{tip}",
            aria_label: "{devices.label}",
            aria_pressed: on,
            disabled: disabled || !devices.can_toggle,
            onclick: move |_| send(Intent::SetChatDevices { enabled: !on }),
            Icon { d: crate::devices_pane::ICON_DEVICE }
        }
    }
}

/// The browser profile beside the Browser switch (plan 01a27bad-f70c), drawn only when there is
/// more than one: its name, and a popover listing every profile to pick another.
#[component]
fn BrowserProfileChip(picker: BrowserProfilePickerView, disabled: bool) -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        div { class: "targets profile-targets",
            button {
                class: "model-chip profile-chip",
                "data-tip": "Browser profile",
                "data-tip-detail": "{picker.description}",
                aria_label: "Browser profile: {picker.label}",
                aria_haspopup: "dialog",
                aria_expanded: "{open()}",
                disabled: disabled || !picker.can_change,
                onclick: move |_| open.toggle(),
                span { class: "model-chip-name", "{picker.label}" }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div {
                    class: "popover access-popover profile-popover",
                    "data-place": "anchor",
                    onmounted: move |_| crate::popover_place::place_anchored(),
                    role: "dialog",
                    aria_label: "Browser profile",
                    onkeydown: move |event| {
                        if event.key() == Key::Escape {
                            event.prevent_default();
                            event.stop_propagation();
                            open.set(false);
                        }
                    },
                    div { class: "access-levels", role: "radiogroup", aria_label: "Browser profile",
                        for option in picker.options.iter().cloned() {
                            button {
                                key: "{option.id}",
                                class: if option.selected { "access-level selected" } else { "access-level" },
                                role: "radio",
                                aria_checked: option.selected,
                                onclick: move |_| {
                                    open.set(false);
                                    send(Intent::SetChatBrowserProfile { profile_id: Some(option.id.clone()) });
                                },
                                span { class: "popover-check", "✓" }
                                span { class: "access-level-text",
                                    span { class: "access-level-name", "{option.label}" }
                                    if !option.detail.is_empty() {
                                        span { class: "access-level-description", "{option.detail}" }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "access-place",
                        span { class: "access-level-description", "{picker.description}" }
                    }
                }
            }
        }
    }
}

/// One attachment above the draft: its thumbnail (a document icon for a text file), name and size, and while it uploads a
/// running bar; a failed upload is drawn in the danger tone with why. The remove button takes it
/// out whatever its state.
#[component]
pub(crate) fn AttachmentChip(
    attachment: ComposerAttachmentView,
    /// What its cross does in place of taking the chip off the composer's draft.
    on_remove: Option<EventHandler<String>>,
) -> Element {
    let (class, status) = match attachment.state {
        AttachmentState::Uploading => (
            "attachment-chip uploading",
            attachment
                .progress
                .map_or_else(|| "Uploading…".to_owned(), |p| format!("Uploading… {p}%")),
        ),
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
    let preview_id = attachment.attachment_id.clone();
    rsx! {
        div {
            class: "{class}",
            role: "listitem",
            "data-tip": "{name} · {status}",
            aria_busy: attachment.state == AttachmentState::Uploading,
            button {
                r#type: "button",
                class: "attachment-open",
                aria_label: "Preview {name}",
                disabled: preview_id.is_none(),
                onclick: move |_| {
                    if let Some(attachment_id) = preview_id.clone() {
                        send(Intent::PreviewAttachment { attachment_id });
                    }
                },
                if attachment.kind == AttachmentKind::Text {
                    span { class: "attachment-thumb page-chip-icon", aria_hidden: "true", Icon { d: ICON_DOCUMENT } }
                } else {
                    AttachmentThumb { image_key: attachment.image_key.clone(), name: name.clone() }
                }
                div { class: "attachment-text",
                    span { class: "attachment-name", "{name}" }
                    span { class: "attachment-status", "{status}" }
                }
            }
            if attachment.state == AttachmentState::Uploading {
                div {
                    class: "attachment-progress",
                    role: "progressbar",
                    aria_label: "Uploading {name}",
                    aria_valuenow: attachment.progress.map(i64::from),
                }
            }
            button {
                class: "attachment-remove",
                aria_label: "Remove {name}",
                "data-tip": "Remove",
                onclick: move |_| match on_remove {
                    Some(on_remove) => on_remove.call(id.clone()),
                    None => send(Intent::RemoveChatAttachment { attachment_id: id.clone() }),
                },
                Icon { d: ICON_REMOVE }
            }
        }
    }
}

/// Whether the composer draws `chip`: a thread's compact row (beside the Changes or Files view)
/// shows them all, so a comment or quote added from that view is seen; the dock's compact one shows only the pull requests its own `#`
/// menu and paste add, and captured windows, so a picture of the screen is never sent unseen.
fn shown_in(compact: bool, thread_row: bool, chip: &ContextChipView) -> bool {
    !compact
        || thread_row
        || matches!(
            chip.kind,
            ContextChipKind::PullRequest | ContextChipKind::Window
        )
}

/// A context chip: a page element or region, a review comment, a terminal excerpt or a captured
/// window, whose app text opens in a dialog. Its crop (or
/// the kind's icon when it has none), its label and its comment or detail. Drawn like an image
/// chip, and removed the same way.
#[component]
fn ContextChip(chip: ContextChipView) -> Element {
    if chip.kind == ContextChipKind::Quote {
        return rsx! { QuoteChip { chip } };
    }
    let mut reading = use_signal(|| false);
    // A review comment's own words say more than the line they are about.
    let line = match (&chip.kind, &chip.comment) {
        (ContextChipKind::ReviewComment, Some(comment)) => comment.clone(),
        _ => chip.detail.clone(),
    };
    let (class, status) = match chip.state {
        AttachmentState::Uploading => ("attachment-chip page-chip uploading", line),
        AttachmentState::Ready => ("attachment-chip page-chip", line),
        AttachmentState::Failed => (
            "attachment-chip page-chip failed",
            chip.error
                .clone()
                .unwrap_or_else(|| "The screenshot could not be uploaded".to_owned()),
        ),
    };
    let (kind, icon) = match chip.kind {
        ContextChipKind::Element => ("Page element", ICON_ELEMENT),
        ContextChipKind::Region => ("Page region", ICON_REGION),
        ContextChipKind::ReviewComment => ("Review comment", ICON_COMMENT),
        ContextChipKind::Terminal => ("Terminal excerpt", crate::terminal::ICON_TERMINAL),
        ContextChipKind::Quote => ("Quote", ICON_COMMENT),
        ContextChipKind::PullRequest => ("Pull request", ICON_PULL_REQUEST),
        ContextChipKind::Window => ("Window", ICON_WINDOW),
    };
    let title = chip.title.clone();
    let id = chip.id.clone();
    let open = chip.open.clone();
    rsx! {
        div {
            class: "{class}",
            role: "listitem",
            "data-tip": "{kind} · {title}",
            "data-tip-detail": "{chip.tip}",
            aria_busy: chip.state == AttachmentState::Uploading,
            match chip.image_key.clone() {
                Some(image_key) => rsx! { AttachmentThumb { image_key, name: title.clone() } },
                None => rsx! {
                    span { class: "attachment-thumb page-chip-icon", aria_hidden: "true", Icon { d: icon } }
                },
            }
            div {
                class: if open.is_some() { "attachment-text openable" } else { "attachment-text" },
                role: if open.is_some() { "link" } else { "" },
                "data-tip": if open.is_some() { "Open this pull request" } else { "" },
                onclick: {
                    let open = open.clone();
                    move |_| {
                        if let Some(intent) = &open {
                            send(intent.clone());
                        }
                    }
                },
                span { class: "attachment-name", "{title}" }
                span { class: "attachment-status", "{status}" }
            }
            if chip.state == AttachmentState::Uploading {
                div { class: "attachment-progress", role: "progressbar", aria_label: "Uploading the screenshot of {title}" }
            }
            if let Some(work) = chip.work.clone() {
                button {
                    r#type: "button",
                    class: "attachment-work",
                    aria_label: "Work on {title}",
                    "data-tip": "Work on PR: a new thread on its branch",
                    onclick: move |_| send(work.clone()),
                    "Work on PR"
                }
            }
            if let Some(retry) = chip.retry.clone() {
                button {
                    r#type: "button",
                    class: "attachment-work attachment-retry",
                    aria_label: "Upload the screenshot of {title} again",
                    "data-tip": "Upload the screenshot again",
                    onclick: move |_| send(retry.clone()),
                    "Retry"
                }
            }
            if let Some(text) = chip.app_text.clone() {
                button {
                    r#type: "button",
                    class: "attachment-work attachment-app-text",
                    aria_label: "Read the app text of {title}",
                    aria_haspopup: "dialog",
                    "data-tip": "Read the app text sent with this window",
                    onclick: move |_| reading.set(true),
                    "App text"
                }
                if reading() {
                    AppTextDialog {
                        title: title.clone(),
                        app: chip.detail.clone(),
                        text,
                        onclose: move |()| {
                            reading.set(false);
                            focus_field();
                        },
                    }
                }
            }
            button {
                class: "attachment-remove",
                aria_label: "Remove {kind} {title}",
                "data-tip": "Remove",
                onclick: move |_| send(Intent::RemoveChatAttachment { attachment_id: id.clone() }),
                Icon { d: ICON_REMOVE }
            }
        }
    }
}

/// The app text a captured window sends, whole and as plain text.
#[component]
fn AppTextDialog(title: String, app: String, text: String, onclose: EventHandler<()>) -> Element {
    rsx! {
        // Escape closes the dialog and nothing around the composer.
        div { onkeydown: move |event| event.stop_propagation(),
            Modal {
                title: "App text of {title}",
                wide: true,
                onclose: move |()| onclose.call(()),
                footer: rsx! {
                    span { class: "caption preview-detail", "{app}" }
                    span { class: "spacer" }
                    button {
                        class: "btn primary",
                        "data-slot": "button",
                        onclick: move |_| onclose.call(()),
                        "Close"
                    }
                },
                div { class: "preview-body",
                    p { class: "caption", "Sent with the message, marked as content from the app rather than your words." }
                    pre { class: "preview-code app-text", "{text}" }
                }
            }
        }
    }
}

/// A quote from a reply: the quoted text, which scrolls the thread to the reply when clicked, and
/// a field for a comment on it. Return or Escape in the field goes back to the message.
#[component]
fn QuoteChip(chip: ContextChipView) -> Element {
    // The field keeps its own text: the view's lags the typing by a round trip.
    let mut comment = use_signal(|| chip.comment.clone().unwrap_or_default());
    let field_id = format!("quote-comment-{}", chip.id);
    let focus = chip.focus_comment;
    let (focus_field_id, focus_chip) = (field_id.clone(), chip.id.clone());
    use_effect(use_reactive!(|focus| {
        if focus && let Ok(id) = serde_json::to_string(&focus_field_id) {
            // After the message field has taken the chip's token, which can move the keyboard.
            document::eval(&format!(
                "setTimeout(() => document.getElementById({id})?.focus(), 50);"
            ));
            send(Intent::QuoteCommentFocused {
                attachment_id: focus_chip.clone(),
            });
        }
    }));
    let title = chip.title.clone();
    let turn_id = chip.turn_id.clone().unwrap_or_default();
    let (typed_id, remove_id) = (chip.id.clone(), chip.id.clone());
    rsx! {
        div { class: "attachment-chip quote-chip", role: "listitem",
            button {
                r#type: "button",
                class: "quote-chip-text",
                aria_label: "Show the reply quoted: {title}",
                "data-tip": "Show the reply",
                "data-tip-detail": "{chip.tip}",
                onclick: move |_| crate::cite::show_reply(&turn_id),
                "{title}"
            }
            input {
                id: "{field_id}",
                r#type: "text",
                class: "quote-comment",
                placeholder: "Comment on this quote",
                aria_label: "Comment on the quote: {title}",
                value: "{comment}",
                oninput: move |event| {
                    comment.set(event.value());
                    send(Intent::SetQuoteComment {
                        attachment_id: typed_id.clone(),
                        comment: event.value(),
                    });
                },
                onkeydown: move |event| {
                    let done = event.key() == Key::Enter && !event.is_composing();
                    if done || event.key() == Key::Escape {
                        event.prevent_default();
                        event.stop_propagation();
                        focus_field();
                    }
                },
            }
            button {
                class: "attachment-remove",
                aria_label: "Remove the quote {title}",
                "data-tip": "Remove",
                onclick: move |_| send(Intent::RemoveChatAttachment { attachment_id: remove_id.clone() }),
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

/// Puts an `@` at the caret (after a space when it follows a word), so the file menu opens. The
/// page does it as typing would, so the draft, the caret and the menu follow from the input event.
fn insert_mention_at() {
    insert_trigger_at('@');
}

/// Type `trigger` (`@`, `/`) at the caret as the start of a new word, as if the user had: the
/// field's input handler opens its menu.
fn insert_trigger_at(trigger: char) {
    document::eval(&format!(
        "const el = document.getElementById('composer-input'); if (el && !el.disabled) {{ el.focus(); \
         const before = el.value.slice(0, el.selectionStart); \
         const lead = before.length > 0 && !/\\s$/.test(before) ? ' ' : ''; \
         document.execCommand('insertText', false, lead + '{trigger}'); }}",
    ));
}

/// The model picker the model chip opens (board 4 A): a search over every agent's models, the
/// agents, the browsed agent's models with the recent ones first, the effort slider and "Use this for
/// new threads". Its state is app-core's (`ComposerView::model_picker`).
///
/// Its place and its layout follow the room (`popover_place.rs`, plan General Feedback): the agents
/// are a rail, a menu beside the search when there is little height, or a row of pills in a phone's
/// sheet. All three are here and `app.css` shows one.
#[component]
fn ModelPopover(
    picker: ModelPickerView,
    /// Where a new thread's agent came from, when a default chose it.
    note: Option<String>,
) -> Element {
    let searching = !picker.query.trim().is_empty();
    let browsing = picker.agents.iter().find(|a| a.browsing);
    let browsing_id = browsing.map(|a| a.id.clone()).unwrap_or_default();
    let (ready, others): (Vec<_>, Vec<_>) = picker.agents.iter().cloned().partition(|a| a.set_up);
    let needs_setup = picker.needs_setup().cloned();
    rsx! {
        div {
            class: if searching { "popover model-popover searching" } else { "popover model-popover" },
            "data-place": "anchor",
            "data-panel": "",
            tabindex: "-1",
            onmounted: move |_| crate::popover_place::open_panel(".model-popover"),
            role: "dialog",
            aria_label: "Agent, model and effort",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    event.prevent_default();
                    event.stop_propagation();
                    send(Intent::CloseModelPicker);
                }
            },
            div { class: "model-grip", aria_hidden: "true" }
            div { class: "model-head",
                div { class: "model-search",
                    Icon { d: ICON_SEARCH }
                    input {
                        r#type: "search",
                        aria_label: "Search models",
                        placeholder: "Search every agent's models",
                        value: "{picker.query}",
                        oninput: move |event| send(Intent::SetModelPickerQuery { text: event.value() }),
                    }
                }
                select {
                    class: "select model-agent-menu",
                    aria_label: "Agent",
                    onchange: move |event| send(Intent::BrowseModelPickerAgent { driver: event.value() }),
                    for agent in ready.iter() {
                        option { key: "{agent.id}", value: "{agent.id}", selected: agent.id == browsing_id, "{agent.name}" }
                    }
                    if let Some(label) = &picker.not_set_up_label {
                        optgroup { label: "{label}",
                            for agent in others.iter() {
                                option { key: "{agent.id}", value: "{agent.id}", selected: agent.id == browsing_id, "{agent.name}" }
                            }
                        }
                    }
                }
            }
            div { class: "model-pills", role: "group", aria_label: "Agents",
                for agent in ready.iter().chain(others.iter()).cloned() {
                    RailAgent { key: "{agent.id}", agent, pill: true }
                }
            }
            div { class: "model-panes",
                nav { class: "model-rail", aria_label: "Agents", "data-fade": "",
                    for agent in ready.iter().cloned() {
                        RailAgent { key: "{agent.id}", agent }
                    }
                    if let Some(label) = &picker.not_set_up_label {
                        div { class: "model-rail-heading", "{label}" }
                    }
                    for agent in others.iter().cloned() {
                        RailAgent { key: "{agent.id}", agent }
                    }
                }
                if let Some(agent) = needs_setup {
                    div { class: "model-list model-setup", role: "note",
                        div { class: "model-setup-title", "{agent.name} is not set up" }
                        if let Some(why) = &agent.note {
                            div { class: "model-setup-why", "{why}" }
                        }
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| {
                                send(Intent::CloseModelPicker);
                                send(Intent::OpenSettingsPage { page: agent.setup_page() });
                            },
                            "Set up in Settings"
                        }
                    }
                } else if let Some(empty) = &picker.empty_label {
                    div { class: "model-list model-empty", role: "status",
                        "{empty}"
                        if searching {
                            button {
                                r#type: "button",
                                class: "btn",
                                "data-slot": "button",
                                onclick: move |_| {
                                    send(Intent::SetModelPickerQuery { text: String::new() });
                                    document::eval("document.querySelector('.model-search input')?.focus();");
                                },
                                "Clear"
                            }
                        }
                    }
                } else {
                    div { class: "model-list", role: "listbox", aria_label: "Models", "data-fade": "",
                        for group in picker.groups.iter() {
                            div { key: "{group.label}", class: "popover-group", role: "group", aria_label: "{group.label}",
                                div { class: "popover-group-label", "{group.label}" }
                                for model in group.models.iter().cloned() {
                                    ModelRow { key: "{model.driver}/{model.id}", model }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "model-foot",
                if let Some(effort) = picker.effort.clone() {
                    EffortSlider { effort }
                } else {
                    FixedEffort {}
                }
                if let Some(note) = &note {
                    div { class: "agent-note", "{note}" }
                }
                label {
                    class: if picker.can_use_for_new_threads { "ot-check-row model-default" } else { "ot-check-row model-default disabled" },
                    "data-tip": "Start new threads on this agent, model and effort",
                    input {
                        r#type: "checkbox",
                        checked: picker.use_for_new_threads,
                        disabled: !picker.can_use_for_new_threads,
                        onchange: move |event| send(Intent::SetUseForNewThreads { on: event.checked() }),
                    }
                    "Use this for new threads"
                }
            }
        }
    }
}

/// An agent on the rail, or a pill of the sheet: shows its models. One not set up is muted, and
/// shows why.
#[component]
fn RailAgent(agent: ModelPickerAgentView, #[props(default)] pill: bool) -> Element {
    let mut class = if pill {
        "model-pill".to_owned()
    } else {
        "model-rail-agent".to_owned()
    };
    if agent.browsing {
        class.push_str(" browsing");
    }
    if !agent.set_up {
        class.push_str(" muted");
    }
    let driver = agent.id.clone();
    rsx! {
        button {
            r#type: "button",
            class: "{class}",
            aria_pressed: agent.browsing,
            aria_current: if agent.selected { "true" } else { "false" },
            "data-tip": agent.note.clone().unwrap_or_else(|| agent.name.clone()),
            onclick: move |_| send(Intent::BrowseModelPickerAgent { driver: driver.clone() }),
            span { class: "model-rail-name", "{agent.name}" }
            if agent.selected && !pill {
                span { class: "model-rail-dot", aria_hidden: "true" }
            }
        }
    }
}

/// The effort's row for a model that takes none: the slider's height, dimmed.
#[component]
fn FixedEffort() -> Element {
    rsx! {
        div { class: "effort-row fixed",
            div { class: "effort-head",
                span { class: "bar-label", "Effort: fixed" }
            }
            div { class: "effort-slider disabled", aria_hidden: "true",
                div { class: "effort-track" }
            }
            div { class: "effort-labels", aria_hidden: "true" }
        }
    }
}

/// A model in the list: picking it changes the chip at once.
#[component]
fn ModelRow(model: ModelRowView) -> Element {
    let (driver, id) = (model.driver.clone(), model.id.clone());
    rsx! {
        button {
            class: if model.selected { "popover-row selected" } else { "popover-row" },
            role: "option",
            aria_selected: model.selected,
            disabled: !model.can_pick,
            "data-tip": model.disabled_reason.clone().unwrap_or_default(),
            onclick: move |_| send(Intent::PickChatModel { driver: driver.clone(), model: id.clone() }),
            span { class: "popover-check", "✓" }
            span { class: "popover-title", "{model.label}" }
            if let Some(detail) = &model.detail {
                span { class: "popover-detail", "{detail}" }
            }
        }
    }
}

/// How much of the track a stop's hit zone takes: the ends half as much as the others, so each
/// zone runs from the midpoint before its stop to the one after, and a click lands on the
/// nearest stop.
fn zone_weight(at: usize, stops: usize) -> u32 {
    if stops <= 1 || at == 0 || at + 1 == stops {
        1
    } else {
        2
    }
}

/// Where stop `at` sits along the track, in percent.
fn stop_percent(at: usize, stops: usize) -> f64 {
    if stops <= 1 {
        50.0
    } else {
        #[allow(clippy::cast_precision_loss)]
        let p = at as f64 * 100.0 / (stops - 1) as f64;
        p
    }
}

/// The effort slider: a stop per effort the model takes. A click anywhere on the track moves the
/// thumb to the nearest stop; the arrow keys step it, Home and End jump to the ends.
#[component]
fn EffortSlider(effort: EffortSliderView) -> Element {
    let n = effort.stops.len();
    let selected = effort.selected.map(|at| at as usize);
    let max = n.saturating_sub(1);
    let thumb = selected.map(|at| stop_percent(at, n));
    let disabled = !effort.can_change;
    let by = i32::try_from(n).unwrap_or(i32::MAX);
    rsx! {
        div { class: "effort-row",
            div { class: "effort-head",
                span { class: "bar-label", "Effort" }
                span { class: "effort-value", "{effort.label}" }
            }
            div {
                class: if disabled { "effort-slider disabled" } else { "effort-slider" },
                role: "slider",
                tabindex: if disabled { "-1" } else { "0" },
                aria_label: "Effort",
                aria_valuemin: "0",
                aria_valuemax: "{max}",
                aria_valuenow: selected.map(|at| at.to_string()).unwrap_or_default(),
                aria_valuetext: "{effort.label}",
                aria_disabled: disabled,
                onkeydown: move |event| {
                    let step = match event.key() {
                        Key::ArrowLeft | Key::ArrowDown => -1,
                        Key::ArrowRight | Key::ArrowUp => 1,
                        Key::Home => -by,
                        Key::End => by,
                        _ => return,
                    };
                    event.prevent_default();
                    event.stop_propagation();
                    if !disabled {
                        send(Intent::StepChatEffort { by: step });
                    }
                },
                div { class: "effort-track",
                    if let Some(at) = thumb {
                        div { class: "effort-fill", style: "width: {at}%" }
                    }
                    for (at, stop) in effort.stops.iter().enumerate() {
                        span {
                            key: "{stop.id}",
                            class: if selected.is_some_and(|s| at <= s) { "effort-stop lit" } else { "effort-stop" },
                            style: "left: {stop_percent(at, n)}%",
                        }
                    }
                    if let Some(at) = thumb {
                        span { class: "effort-thumb", style: "left: {at}%" }
                    }
                }
                div { class: "effort-zones",
                    for (at, stop) in effort.stops.iter().enumerate() {
                        div {
                            key: "{stop.id}",
                            class: "effort-zone",
                            style: "flex-grow: {zone_weight(at, n)}",
                            "data-tip": "{stop.label}",
                            onclick: {
                                let id = stop.id.clone();
                                move |_| {
                                    if !disabled {
                                        send(Intent::SetChatEffort { effort: id.clone() });
                                    }
                                }
                            },
                        }
                    }
                }
            }
            div { class: "effort-labels", aria_hidden: "true",
                for (at, stop) in effort.stops.iter().enumerate() {
                    span {
                        key: "{stop.id}",
                        class: if stop.selected { "effort-label selected" } else { "effort-label" },
                        style: "left: {stop_percent(at, n)}%",
                        "{stop.label}"
                    }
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
            "data-tip": "{title}",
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
            "data-tip": "{label}",
            "data-tip-detail": "{title}",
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
                "data-tip": "Discard",
                "data-tip-detail": "Throw away what was dictated",
                disabled: !dictation.can_cancel,
                onclick: move |_| send(Intent::CancelDictation),
                Icon { d: ICON_DISCARD }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use dioxus::prelude::*;
    use ot_app_core::{HighlightRange, QueuedTurnView};

    use super::{QueueRows, highlight_segments};

    fn queued(id: &str, number: u32) -> QueuedTurnView {
        QueuedTurnView {
            id: id.to_owned(),
            number,
            prompt: format!("message {number}"),
            sends_label: "Sends after this turn".to_owned(),
            can_edit: true,
            can_remove: true,
            can_send_now: number == 1,
            disabled_reason: None,
            edit_label: "Edit".to_owned(),
            remove_label: "Remove".to_owned(),
            send_now_label: "Send now".to_owned(),
            can_steer: number == 1,
            steer_label: "Steer".to_owned(),
            steer_hint: "Steer into this turn".to_owned(),
            edit_hint: "Edit this message".to_owned(),
            remove_hint: "Remove it from the queue".to_owned(),
            send_now_hint: "Stop the running turn and send this next".to_owned(),
        }
    }

    #[test]
    fn queued_messages_build_as_rows_in_order_with_a_note() {
        fn root() -> Element {
            rsx! { QueueRows { queued: vec![queued("a", 1), queued("b", 2)], note: Some("paused".to_owned()) } }
        }
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
    }

    fn range(start: u32, end: u32) -> HighlightRange {
        HighlightRange { start, end }
    }

    #[test]
    fn each_effort_zone_reaches_halfway_to_the_next_stop() {
        use super::{stop_percent, zone_weight};
        let weights: Vec<u32> = (0..5).map(|at| zone_weight(at, 5)).collect();
        assert_eq!(weights, [1, 2, 2, 2, 1]);
        // A zone's right edge is the midpoint between its stop and the next.
        let total: u32 = weights.iter().sum();
        let mut edge = 0;
        for (at, weight) in weights.iter().take(4).enumerate() {
            edge += weight;
            let midpoint = (stop_percent(at, 5) + stop_percent(at + 1, 5)) / 2.0;
            assert!((f64::from(edge) * 100.0 / f64::from(total) - midpoint).abs() < 1e-9);
        }
        assert_eq!(zone_weight(0, 1), 1);
        assert!((stop_percent(0, 1) - 50.0).abs() < 1e-9);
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
}
