//! Small pieces shared by the screens.

use dioxus::prelude::*;
use ot_app_core::driver::Controller;
use ot_app_core::{Control, Intent, Tip, Tone};

use crate::os_words::words;

/// Sends an intent to the app model.
pub(crate) fn send(intent: Intent) {
    match &intent {
        Intent::NewTerminal => crate::terminal::timing_log("open.asked", 0),
        Intent::FocusTerminal { .. } => crate::terminal::timing_log("switch.asked", 0),
        _ => {}
    }
    let controller: Controller = consume_context();
    controller.intent(intent);
}

/// The hover text of an icon-only control, from app-core: the action and its shortcut, written
/// with ⌘ on macOS and `Ctrl+` elsewhere (the shortcuts listen for the same modifier, see
/// `shortcuts.rs`).
pub(crate) fn control_tip(control: Control) -> Tip {
    control.tooltip(ot_app_core::host_os::os().is_apple())
}

/// Copies `text` through app-core, which asks the platform to write it and confirms with a
/// "Copied <label>" toast.
pub(crate) fn copy(text: &str, label: &str) {
    send(Intent::CopyText {
        text: text.to_owned(),
        label: label.to_owned(),
    });
}

/// Writes `text` to the system clipboard. Only the platform implementation calls this; screens use
/// [`copy`]. The text goes to the page as a JSON string, so nothing in
/// it can end the script.
pub(crate) fn copy_text(text: &str) {
    let json = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned());
    document::eval(&format!("navigator.clipboard.writeText({json});"));
}

/// Hands a link to the system browser; `Err` carries the reason it could not.
pub(crate) type Opener = fn(&str) -> Result<(), String>;

/// The system browser. The webview drops `window.open` (wry gives it no new-window handler), so a
/// link is opened natively; `webbrowser::open` can block briefly, so callers run it off the UI
/// thread. Asserts the scheme again: app-core only supplies web and mail links.
pub(crate) fn native_open(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:")) {
        return Err(format!("not a web or mail link: {url}"));
    }
    webbrowser::open(url).map_err(|error| error.to_string())
}

/// Opens `url` with `opener` on a thread of its own; a failure is logged and passed to `failed`.
pub(crate) fn open_with(url: &str, opener: Opener, failed: impl FnOnce(String) + Send + 'static) {
    let url = url.to_owned();
    std::thread::spawn(move || {
        if let Err(reason) = opener(&url) {
            eprintln!("could not open {url}: {reason}");
            failed(reason);
        }
    });
}

/// Opens `url` in the default browser, the way a chat's links do. Only for a link app-core
/// supplied (https). A failure shows an error toast. Call it on the UI thread.
pub(crate) fn open_url(url: &str) {
    let controller: Controller = consume_context();
    open_with(url, native_open, move |reason| {
        controller.intent(Intent::LinkNotOpened { reason });
    });
}

/// The CSS class that colours something by tone.
pub(crate) const fn tone(tone: Tone) -> &'static str {
    match tone {
        Tone::Neutral => "t-neutral",
        Tone::Active => "t-active",
        Tone::Success => "t-success",
        Tone::Warning => "t-warning",
        Tone::Danger => "t-danger",
    }
}

/// A coloured status label.
#[component]
pub fn Pill(label: String, tone: Tone) -> Element {
    rsx! { span { class: "pill {self::tone(tone)}", {words(&label)} } }
}

/// A coloured dot, pulsing while `active`; an outlined ring while `queued` (committed, not started).
#[component]
pub fn Dot(tone: Tone, active: bool, queued: Option<bool>) -> Element {
    let class = if queued.unwrap_or(false) {
        "dot ring"
    } else if active {
        "dot active"
    } else {
        "dot"
    };
    rsx! { span { class: "{class} {self::tone(tone)}" } }
}

/// A progress bar for `0.0..=1.0`; an empty dashed track while `queued`.
#[component]
pub fn Progress(value: f32, tone: Option<Tone>, queued: Option<bool>) -> Element {
    let class = tone.map_or("t-active", self::tone);
    let track = if queued.unwrap_or(false) {
        "progress queued"
    } else {
        "progress"
    };
    rsx! {
        div { class: "{track}",
            div { class: "progress-fill {class}", width: "{value.clamp(0.0, 1.0) * 100.0}%" }
        }
    }
}

/// A message bar (banner) in a tone.
#[component]
pub fn Banner(text: String, tone: Tone) -> Element {
    rsx! { div { class: "banner {self::tone(tone)}", {words(&text)} } }
}

/// A button that follows the view's `can_*` flag and explains itself when disabled.
#[component]
pub fn ActionButton(
    label: String,
    enabled: bool,
    reason: Option<String>,
    primary: Option<bool>,
    onclick: EventHandler<()>,
) -> Element {
    let class = if primary.unwrap_or(false) {
        "btn primary"
    } else {
        "btn"
    };
    let tip = if enabled {
        String::new()
    } else {
        words(&reason.clone().unwrap_or_default())
    };
    rsx! {
        div { class: "action",
            button {
                class: "{class}",
                "data-slot": "button",
                disabled: !enabled,
                "data-tip": "{tip}",
                onclick: move |_| onclick.call(()),
                {words(&label)}
            }
            if !enabled && let Some(reason) = reason {
                div { class: "caption", {words(&reason)} }
            }
        }
    }
}

/// A button for something that cannot be undone: the first click asks "are you sure?" in place,
/// the second does it. It follows the view's `can_*` flag and explains itself when disabled.
#[component]
pub fn ConfirmButton(
    label: String,
    prompt: String,
    confirm_label: String,
    enabled: bool,
    reason: Option<String>,
    onconfirm: EventHandler<()>,
) -> Element {
    let mut asking = use_signal(|| false);
    if asking() && enabled {
        return rsx! {
            div { class: "action confirm",
                div { class: "caption", {words(&prompt)} }
                div { class: "actions",
                    button {
                        class: "btn danger",
                        "data-slot": "button",
                        onclick: move |_| {
                            asking.set(false);
                            onconfirm.call(());
                        },
                        {words(&confirm_label)}
                    }
                    button { class: "btn", "data-slot": "button", onclick: move |_| asking.set(false), "Cancel" }
                }
            }
        };
    }
    let tip = if enabled {
        String::new()
    } else {
        words(&reason.clone().unwrap_or_default())
    };
    rsx! {
        div { class: "action",
            button {
                class: "btn danger",
                "data-slot": "button",
                disabled: !enabled,
                "data-tip": "{tip}",
                onclick: move |_| asking.set(true),
                {words(&label)}
            }
            if !enabled && let Some(reason) = reason {
                div { class: "caption", {words(&reason)} }
            }
        }
    }
}

/// An on/off switch. It follows the view's `can_*` flag; `reason` becomes its tooltip when off.
#[component]
pub fn Switch(
    label: String,
    on: bool,
    enabled: bool,
    reason: Option<String>,
    onchange: EventHandler<bool>,
) -> Element {
    let tip = if enabled {
        String::new()
    } else {
        reason.unwrap_or_default()
    };
    rsx! {
        button {
            class: if on { "switch on" } else { "switch" },
            role: "switch",
            aria_checked: "{on}",
            aria_label: "{label}",
            disabled: !enabled,
            "data-tip": "{tip}",
            onclick: move |_| onchange.call(!on),
            span { class: "switch-knob" }
        }
    }
}

/// The shared checkbox: a large box in a padded row that washes on hover and toggles on a click
/// anywhere in the row. A disabled one says why in its tooltip.
#[component]
pub fn Checkbox(
    label: String,
    checked: bool,
    enabled: bool,
    reason: Option<String>,
    onchange: EventHandler<bool>,
) -> Element {
    let tip = if enabled {
        String::new()
    } else {
        reason.unwrap_or_default()
    };
    rsx! {
        label { class: if enabled { "ot-check-row" } else { "ot-check-row disabled" }, title: "{tip}",
            input {
                r#type: "checkbox",
                checked,
                disabled: !enabled,
                onchange: move |event| onchange.call(event.checked()),
            }
            span { "{label}" }
        }
    }
}

/// Press-and-drag panning for the main route body. One idempotent script (`window.__otPan`), run
/// once at app start, delegates `pointerdown` on `document` to the nearest `[data-pan]` ancestor
/// and scrolls that element when it scrolls (a `fill` content area does not, so only the marked
/// element that really overflows pans). It never starts when:
/// - the input is not a left mouse button;
/// - the press is on, or inside, a draggable, an interactive control (button, link, input,
///   textarea, select, label, summary, `[contenteditable]`, `[role=button|link|...]`, `[tabindex]`)
///   so HTML5 drag-and-drop and clicks are untouched;
/// - a nested scroller sits between the press and the marked element (code blocks, run output);
/// - the press lands on selectable text. The heuristic: when the target's computed `user-select`
///   is not `none`, take the caret position under the pointer; if it is in a text node with
///   non-whitespace text and one of that node's line boxes contains the pointer, the press is on
///   text and the browser keeps the selection gesture. Blank space around text pans.
///
/// A pan begins after the pointer moves `PAN_THRESHOLD` px; the click that ends it is swallowed
/// once, in the capture phase.
pub(crate) const PAN_SCRIPT: &str = r#"
if (!window.__otPan) {
  window.__otPan = true;
  const THRESHOLD = 5;
  const SKIP = 'button, a, input, textarea, select, label, summary, option, [draggable=true], [contenteditable], [role=button], [role=link], [role=menuitem], [role=tab], [role=slider], [role=switch], [role=checkbox], [role=textbox], [tabindex]';
  const scrolls = (el) => {
    const oy = getComputedStyle(el).overflowY;
    return (oy === 'auto' || oy === 'scroll') && el.scrollHeight > el.clientHeight + 1;
  };
  const onText = (target, x, y) => {
    const style = getComputedStyle(target);
    if ((style.webkitUserSelect || style.userSelect) === 'none') return false;
    let node = null;
    if (document.caretPositionFromPoint) {
      node = document.caretPositionFromPoint(x, y)?.offsetNode;
    } else if (document.caretRangeFromPoint) {
      node = document.caretRangeFromPoint(x, y)?.startContainer;
    }
    if (!node || node.nodeType !== Node.TEXT_NODE || !node.textContent.trim()) return false;
    const range = document.createRange();
    range.selectNodeContents(node);
    return [...range.getClientRects()].some((r) => x >= r.left && x <= r.right && y >= r.top && y <= r.bottom);
  };
  document.addEventListener('pointerdown', (down) => {
    if (down.pointerType !== 'mouse' || down.button !== 0 || !(down.target instanceof Element)) return;
    const zone = down.target.closest('[data-pan]');
    if (!zone) return;
    const control = down.target.closest(SKIP);
    if (control && control !== zone && zone.contains(control)) return;
    for (let el = down.target; el && el !== zone; el = el.parentElement) {
      if (scrolls(el)) return;
    }
    if (!scrolls(zone) || onText(down.target, down.clientX, down.clientY)) return;
    const startX = down.clientX, startY = down.clientY, startTop = zone.scrollTop;
    let panning = false;
    const move = (e) => {
      if (!panning) {
        if (Math.hypot(e.clientX - startX, e.clientY - startY) < THRESHOLD) return;
        panning = true;
        document.body.style.cursor = 'grabbing';
        document.body.style.webkitUserSelect = 'none';
        document.body.style.userSelect = 'none';
        getSelection()?.removeAllRanges();
      }
      zone.scrollTop = startTop - (e.clientY - startY);
      e.preventDefault();
    };
    const end = () => {
      document.removeEventListener('pointermove', move, true);
      document.removeEventListener('pointerup', end, true);
      document.removeEventListener('pointercancel', end, true);
      if (!panning) return;
      document.body.style.cursor = '';
      document.body.style.webkitUserSelect = '';
      document.body.style.userSelect = '';
      const swallow = (c) => { c.stopPropagation(); c.preventDefault(); };
      document.addEventListener('click', swallow, { capture: true, once: true });
      setTimeout(() => document.removeEventListener('click', swallow, true), 0);
    };
    document.addEventListener('pointermove', move, true);
    document.addEventListener('pointerup', end, true);
    document.addEventListener('pointercancel', end, true);
  });
}
"#;

/// Keeps Tab and Shift+Tab inside the topmost dialog and moves the keyboard to `selector` when
/// there is one. Runs once per dialog (`data-trapped`).
const MODAL_KEYS: &str = r#"
const overlays = document.querySelectorAll('.modal-overlay');
const overlay = overlays[overlays.length - 1];
if (overlay && !overlay.dataset.trapped) {
  overlay.dataset.trapped = '1';
  const target = selector && overlay.querySelector(selector);
  if (target) target.focus();
  overlay.addEventListener('keydown', (event) => {
    if (event.key !== 'Tab') return;
    const items = [...overlay.querySelectorAll('button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])')]
      .filter((el) => !el.disabled && el.offsetParent !== null);
    if (!items.length) { event.preventDefault(); return; }
    const first = items[0];
    const last = items[items.length - 1];
    const active = document.activeElement;
    const inside = overlay.contains(active) && !active.classList.contains('modal');
    if (event.shiftKey && (!inside || active === first)) { event.preventDefault(); last.focus(); }
    else if (!event.shiftKey && (!inside || active === last)) { event.preventDefault(); first.focus(); }
  });
}
"#;

/// A dialog over the screen: a title, a scrolling body and a footer of buttons. Escape and a click
/// on the backdrop call `onclose`. `small` sizes it for a question, `wide` for a two-column form;
/// otherwise it is a form, and a narrow window gives either form the whole screen. Tab stays inside it, and `focus` (a CSS selector inside
/// the dialog) says what takes the keyboard when it opens, else the dialog itself does.
#[component]
pub fn Modal(
    title: String,
    small: Option<bool>,
    wide: Option<bool>,
    focus: Option<String>,
    onclose: EventHandler<()>,
    footer: Element,
    children: Element,
) -> Element {
    let class = if small.unwrap_or(false) {
        "modal small"
    } else if wide.unwrap_or(false) {
        "modal wide"
    } else {
        "modal"
    };
    rsx! {
        div {
            class: "modal-overlay",
            role: "dialog",
            aria_modal: "true",
            aria_label: "{title}",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    onclose.call(());
                }
            },
            div { class: "modal-backdrop", onclick: move |_| onclose.call(()) }
            div {
                class: "{class}",
                tabindex: "-1",
                onmounted: move |event| {
                    let focus = focus.clone();
                    async move {
                        let _ = event.set_focus(true).await;
                        let selector = serde_json::to_string(&focus.unwrap_or_default())
                            .unwrap_or_else(|_| "\"\"".to_owned());
                        document::eval(&format!("const selector = {selector};{MODAL_KEYS}"));
                    }
                },
                header { class: "modal-head", h2 { class: "h2", {words(&title)} } }
                div { class: "modal-body", {children} }
                footer { class: "modal-foot", {footer} }
            }
        }
    }
}

/// A row of mutually exclusive choices; `selected` marks the current one.
#[component]
pub fn Segmented(
    label: String,
    items: Vec<(String, bool)>,
    onpick: EventHandler<usize>,
) -> Element {
    rsx! {
        div { class: "segmented", role: "radiogroup", aria_label: "{label}",
            for (index, (text, selected)) in items.iter().enumerate() {
                button {
                    key: "{index}",
                    class: if *selected { "seg selected" } else { "seg" },
                    role: "radio",
                    aria_checked: "{selected}",
                    onclick: move |_| onpick.call(index),
                    "{text}"
                }
            }
        }
    }
}

/// A random number for the model's `seed` fields (a new project's colour, a shuffle).
pub(crate) fn seed() -> u64 {
    getrandom::u64().unwrap_or_else(|_| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        u64::try_from(nanos & u128::from(u64::MAX)).unwrap_or(0)
    })
}

/// A labelled value in a details grid.
#[component]
pub fn Field(label: String, value: String) -> Element {
    rsx! {
        div { class: "field",
            div { class: "field-label", "{label}" }
            div { class: "field-value", "{value}" }
        }
    }
}

/// A centred empty state.
#[component]
pub fn Empty(text: String) -> Element {
    rsx! { div { class: "empty", {words(&text)} } }
}

const ICON_DISCLOSURE: &str = "M9 18l6-6-6-6";

/// A group's disclosure chevron: right while collapsed, turned down while open, like SwiftUI's
/// `chevron.right` and `chevron.down`.
#[component]
pub fn Disclosure(open: bool) -> Element {
    let class: &'static str = if open {
        "disclosure open"
    } else {
        "disclosure"
    };
    rsx! {
        Icon { d: ICON_DISCLOSURE, class }
    }
}

/// Read again: the header's refresh button, and the Issues and Usage screens' own.
pub(crate) const ICON_REFRESH: &str = "M20 12a8 8 0 11-2.5-5.8M20 4v5h-5";

/// Opens a menu below: a split button's more half.
pub(crate) const ICON_CHEVRON_DOWN: &str = "M6 9l6 6 6-6";

/// A stroked 24x24 icon from an SVG path.
#[component]
pub fn Icon(d: &'static str, class: Option<&'static str>, filled: Option<bool>) -> Element {
    let fill = if filled.unwrap_or(false) {
        "currentColor"
    } else {
        "none"
    };
    rsx! {
        svg {
            class: "icon {class.unwrap_or_default()}",
            view_box: "0 0 24 24",
            fill,
            stroke: "currentColor",
            stroke_width: "2",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            "aria-hidden": "true",
            path { d: "{d}" }
        }
    }
}

/// Whether the window is wide enough for the sidebar layout (wider than 700px, and 1024px on a touch
/// screen: the narrow query in `app.css`); the shell keeps it current and wide-only panels (the Needs-you column, the changes review) read it.
#[derive(Clone, Copy)]
pub(crate) struct Wide(pub Signal<bool>);

/// Whether the window has room for a screen's three columns (the `1100px` breakpoint of the shell's
/// listener): below it a screen that keeps a list rail beside its main pane and a properties column
/// folds the rail into its sheet. A host without the shell's provider reads as `Wide`.
#[derive(Clone, Copy)]
pub(crate) struct Roomy(pub Signal<bool>);

/// Whether a detail screen's inspector is folded into its sheet because the main column beside it
/// would be too narrow (a wide window with the sidebar open, `inspector.rs`), and the inspector's
/// last measured width as a column. The shell holds it so a screen opened next starts folded.
#[derive(Clone, Copy)]
pub(crate) struct InspectorFold {
    pub folded: Signal<bool>,
    pub width: Signal<f64>,
}

/// The current time, ms since the epoch.
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// "now", "5 min ago", "2 hr ago", "yesterday", "3 days ago", then a date. A time at or after
/// `now_ms` (clock skew, a turn that just started) is "now", never "in N sec".
pub(crate) fn relative_time(ms: i64, now_ms: i64) -> String {
    let secs = (now_ms - ms).max(0) / 1000;
    match secs {
        0..=59 => "now".to_owned(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} hr ago", secs / 3600),
        86_400..=172_799 => "yesterday".to_owned(),
        172_800..=604_799 => format!("{} days ago", secs / 86_400),
        _ => date_time(ms).chars().take(10).collect(),
    }
}

/// `ms` since the epoch as `YYYY-MM-DD HH:MM` (UTC).
pub(crate) fn date_time(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60
    )
}

#[cfg(test)]
mod tests {
    use super::{date_time, relative_time};

    #[test]
    fn relative_time_never_points_forward() {
        let now = 1_700_000_000_000;
        assert_eq!(relative_time(now + 5_000, now), "now");
        assert_eq!(relative_time(now - 30_000, now), "now");
        assert_eq!(relative_time(now - 5 * 60_000, now), "5 min ago");
        assert_eq!(relative_time(now - 3 * 3_600_000, now), "3 hr ago");
        assert_eq!(relative_time(now - 30 * 3_600_000, now), "yesterday");
        assert_eq!(relative_time(now - 3 * 86_400_000, now), "3 days ago");
        assert_eq!(relative_time(now - 20 * 86_400_000, now), "2023-10-25");
    }

    #[test]
    fn formats_utc() {
        assert_eq!(date_time(0), "1970-01-01 00:00");
        assert_eq!(date_time(1_700_000_000_000), "2023-11-14 22:13");
    }
}

/// The key strip under a list or page: each hint is its keys and what they do, then an optional
/// note at the far end (a count, how far a listing went). Draws what the model gives it.
#[component]
pub(crate) fn KeyHints(hints: Vec<(String, String)>, end: Option<String>) -> Element {
    rsx! {
        div { class: "issues-keys",
            for (keys , label) in hints.iter() {
                span { key: "{keys}",
                    kbd { class: "issues-kbd", "{keys}" }
                    " {label}"
                }
            }
            if let Some(end) = end {
                span { class: "issues-keys-end", "{end}" }
            }
        }
    }
}
