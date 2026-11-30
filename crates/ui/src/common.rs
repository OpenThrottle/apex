//! Small pieces shared by the screens.

use dioxus::prelude::*;
use ot_app_core::driver::Controller;
use ot_app_core::{Intent, Tone};

/// Sends an intent to the app model.
pub(crate) fn send(intent: Intent) {
    let controller: Controller = consume_context();
    controller.intent(intent);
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
    use super::date_time;

    #[test]
    fn formats_utc() {
        assert_eq!(date_time(0), "1970-01-01 00:00");
        assert_eq!(date_time(1_700_000_000_000), "2023-11-14 22:13");
    }
}
