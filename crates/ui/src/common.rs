//! Small pieces shared by the screens.

use dioxus::prelude::*;
use ot_app_core::driver::Controller;
use ot_app_core::{Control, Intent, Tone};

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
pub(crate) fn control_tooltip(control: Control) -> String {
    control.tooltip(cfg!(target_os = "macos"))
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

/// Opens `url` in the default browser, the way a chat's links do. Only for a link app-core
/// supplied (https).
pub(crate) fn open_url(url: &str) {
    let json = serde_json::to_string(url).unwrap_or_else(|_| "\"\"".to_owned());
    document::eval(&format!("window.open({json}, '_blank', 'noopener');"));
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
    rsx! { span { class: "pill {self::tone(tone)}", "{label}" } }
}

/// A coloured dot, pulsing while `active`.
#[component]
pub fn Dot(tone: Tone, active: bool) -> Element {
    let class = if active { "dot active" } else { "dot" };
    rsx! { span { class: "{class} {self::tone(tone)}" } }
}

/// A progress bar for `0.0..=1.0`.
#[component]
pub fn Progress(value: f32, tone: Option<Tone>) -> Element {
    let class = tone.map_or("t-active", self::tone);
    rsx! {
        div { class: "progress",
            div { class: "progress-fill {class}", width: "{value.clamp(0.0, 1.0) * 100.0}%" }
        }
    }
}

/// A message bar (banner) in a tone.
#[component]
pub fn Banner(text: String, tone: Tone) -> Element {
    rsx! { div { class: "banner {self::tone(tone)}", "{text}" } }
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
        reason.clone().unwrap_or_default()
    };
    rsx! {
        div { class: "action",
            button {
                class: "{class}",
                disabled: !enabled,
                title: "{tip}",
                onclick: move |_| onclick.call(()),
                "{label}"
            }
            if !enabled && let Some(reason) = reason {
                div { class: "caption", "{reason}" }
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
                div { class: "caption", "{prompt}" }
                div { class: "actions",
                    button {
                        class: "btn danger",
                        onclick: move |_| {
                            asking.set(false);
                            onconfirm.call(());
                        },
                        "{confirm_label}"
                    }
                    button { class: "btn", onclick: move |_| asking.set(false), "Cancel" }
                }
            }
        };
    }
    let tip = if enabled {
        String::new()
    } else {
        reason.clone().unwrap_or_default()
    };
    rsx! {
        div { class: "action",
            button {
                class: "btn danger",
                disabled: !enabled,
                title: "{tip}",
                onclick: move |_| asking.set(true),
                "{label}"
            }
            if !enabled && let Some(reason) = reason {
                div { class: "caption", "{reason}" }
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
            title: "{tip}",
            onclick: move |_| onchange.call(!on),
            span { class: "switch-knob" }
        }
    }
}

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
/// on the backdrop call `onclose`. `small` sizes it for a question; otherwise it is a form, and a
/// narrow window gives it the whole screen. Tab stays inside it, and `focus` (a CSS selector inside
/// the dialog) says what takes the keyboard when it opens, else the dialog itself does.
#[component]
pub fn Modal(
    title: String,
    small: Option<bool>,
    focus: Option<String>,
    onclose: EventHandler<()>,
    footer: Element,
    children: Element,
) -> Element {
    let class = if small.unwrap_or(false) {
        "modal small"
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
                header { class: "modal-head", h2 { class: "h2", "{title}" } }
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
    rsx! { div { class: "empty", "{text}" } }
}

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

/// Whether the window is wide enough for the sidebar layout (the `700px` breakpoint in
/// `app.css`); the shell keeps it current and wide-only panels (the Needs-you column, the changes review) read it.
#[derive(Clone, Copy)]
pub(crate) struct Wide(pub Signal<bool>);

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
