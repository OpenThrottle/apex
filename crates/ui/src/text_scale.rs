//! The user's text size (Cmd+ / Cmd− / Cmd 0, Ctrl elsewhere): applied to the page and kept in
//! a per-device prefs file. The steps and limits are app-core's [`TextScale`]; this module only
//! applies, stores and listens.
//!
//! The launcher's View menu carries the shortcuts it can (Cmd =, Cmd −, Cmd 0) and calls
//! [`zoom`]. Cmd + (Cmd Shift =) matches no menu key equivalent, so the page listens for that one
//! itself, the way browsers accept both.
//!
//! While the keyboard is in a thread's Browser pane, the same keys zoom its page instead
//! ([`zoom_text_or_page`]).

use std::path::{Path, PathBuf};

use dioxus::prelude::*;
pub use ot_app_core::TextScale;

/// What a menu item or shortcut asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextZoom {
    Increase,
    Decrease,
    Reset,
}

impl TextZoom {
    /// The scale after this step from `scale`.
    #[must_use]
    pub fn apply(self, scale: TextScale) -> TextScale {
        match self {
            Self::Increase => scale.increased(),
            Self::Decrease => scale.decreased(),
            Self::Reset => scale.reset(),
        }
    }
}

/// Step the text size held by [`use_text_scale`].
pub fn zoom(mut scale: Signal<TextScale>, step: TextZoom) {
    let next = step.apply(*scale.peek());
    if next != *scale.peek() {
        scale.set(next);
    }
}

/// The key the prefs file keeps the text size under, as a percentage.
const PREFS_KEY: &str = "textScale";

/// The text size stored in `path`, or the default when there is none or it cannot be read.
#[must_use]
pub(crate) fn load(path: &Path) -> TextScale {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|prefs| prefs.get(PREFS_KEY).and_then(serde_json::Value::as_i64))
        .map_or_else(TextScale::default, TextScale::from_percent)
}

/// Store `scale` in `path`, keeping any other keys the file holds.
///
/// # Errors
/// When the folder cannot be created or the file cannot be written.
pub(crate) fn save(path: &Path, scale: TextScale) -> std::io::Result<()> {
    let mut prefs = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    prefs[PREFS_KEY] = serde_json::Value::from(scale.percent);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format!("{prefs:#}\n"))
}

/// The CSS value for `--ot-text-scale`: `1.15` for 115%.
fn css_factor(scale: TextScale) -> String {
    format!("{}.{:02}", scale.percent / 100, scale.percent % 100)
}

/// Listens for Cmd/Ctrl + (Shift =), which no menu item can carry, and reports it.
const PLUS_LISTENER: &str = r"
document.addEventListener('keydown', (event) => {
  if ((event.metaKey || event.ctrlKey) && !event.altKey && event.key === '+') {
    event.preventDefault();
    dioxus.send('increase');
  }
});
await new Promise(() => {});
";

/// A text-size step, or the Browser pane's page zoom while the keyboard is in the pane.
pub async fn zoom_text_or_page(scale: Signal<TextScale>, step: TextZoom) {
    if crate::browser_pane_has_focus().await {
        crate::shortcuts::zoom_browser_page(step);
    } else {
        zoom(scale, step);
    }
}

/// The text size, loaded from `prefs` (if given) once, applied to the page whenever it changes
/// and saved back. Call it once, above the views; step it with [`zoom`].
pub fn use_text_scale(prefs: Option<PathBuf>) -> Signal<TextScale> {
    let loaded = use_hook(|| prefs.as_deref().map(load).unwrap_or_default());
    let scale = use_signal(|| loaded);
    // The sandboxed frames build their documents at this size.
    use_context_provider(|| scale);
    let mut saved = use_signal(|| loaded);
    use_effect(move || {
        let current = scale();
        // The tokens resolve on :root, so the variable has to be set there, not on a child.
        document::eval(&format!(
            "document.documentElement.style.setProperty('--ot-text-scale', '{}');",
            css_factor(current)
        ));
        if current != *saved.peek() {
            saved.set(current);
            if let Some(path) = &prefs
                && let Err(err) = save(path, current)
            {
                eprintln!(
                    "ot-app: cannot save the text size to {}: {err}",
                    path.display()
                );
            }
        }
    });
    use_future(move || async move {
        let mut listener = document::eval(PLUS_LISTENER);
        while let Ok(message) = listener.recv::<String>().await {
            if message == "increase" {
                zoom_text_or_page(scale, TextZoom::Increase).await;
            }
        }
    });
    scale
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ot-ui-text-scale-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("app-prefs.json")
    }

    #[test]
    fn css_factor_is_a_plain_decimal() {
        assert_eq!(css_factor(TextScale::from_percent(85)), "0.85");
        assert_eq!(css_factor(TextScale::default()), "1.00");
        assert_eq!(css_factor(TextScale::from_percent(115)), "1.15");
        assert_eq!(css_factor(TextScale::from_percent(200)), "2.00");
    }

    #[test]
    fn zoom_steps_follow_the_ladder() {
        let scale = TextScale::default();
        assert_eq!(TextZoom::Increase.apply(scale).percent, 115);
        assert_eq!(TextZoom::Decrease.apply(scale).percent, 85);
        assert_eq!(TextZoom::Reset.apply(TextScale::from_percent(150)), scale);
    }

    #[test]
    fn a_missing_or_broken_file_is_the_default() -> std::io::Result<()> {
        let path = scratch("missing");
        assert_eq!(load(&path), TextScale::default());
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, "not json")?;
        assert_eq!(load(&path), TextScale::default());
        Ok(())
    }

    #[test]
    fn save_round_trips_and_keeps_other_keys() -> std::io::Result<()> {
        let path = scratch("round-trip");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, r#"{"other": true}"#)?;
        save(&path, TextScale::from_percent(130))?;
        assert_eq!(load(&path).percent, 130);
        assert!(std::fs::read_to_string(&path)?.contains("\"other\": true"));
        Ok(())
    }
}
