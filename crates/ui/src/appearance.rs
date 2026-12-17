//! The user's appearance (Settings › Appearance): palette, color scheme, accent and fonts, applied
//! to the page and kept in the per-device prefs file next to the text size. What each choice means
//! (the ids, the CSS values, the page's rows) is app-core's [`AppearancePrefs`]; this module only
//! applies, stores and shares it.
//!
//! The page root carries `data-palette` and `data-scheme` and the `--ot-font-*` and accent
//! variables, which the generated `tokens.css` resolves. The sandboxed frames build their own
//! documents, so they read the same signal from context and put the same attributes on their root
//! ([`ot_app_core::sandbox::themed_document`]); a change rebuilds them, the way a text size change
//! does.

use std::path::{Path, PathBuf};

use dioxus::prelude::*;
pub use ot_app_core::AppearancePrefs;
use ot_app_core::AppearanceView;

/// The key the prefs file keeps the appearance under, an object.
const PREFS_KEY: &str = "appearance";

/// The appearance stored in `path`, or the defaults when there is none or it cannot be read.
/// `OT_APP_SCHEME=light|dark` wins for this run without being saved: `cargo xtask verify-app`
/// uses it to shoot a screen in each scheme.
#[must_use]
pub(crate) fn load(path: &Path) -> AppearancePrefs {
    let mut prefs = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|prefs| prefs.get(PREFS_KEY).map(AppearancePrefs::from_value))
        .unwrap_or_default();
    match std::env::var("OT_APP_SCHEME").as_deref() {
        Ok("dark") => prefs.scheme = ot_app_core::AppearanceScheme::Dark,
        Ok("light") => prefs.scheme = ot_app_core::AppearanceScheme::Light,
        _ => {}
    }
    prefs
}

/// Store `appearance` in `path`, keeping any other keys the file holds.
///
/// # Errors
/// When the appearance cannot be encoded, the folder cannot be created or the file cannot be
/// written.
pub(crate) fn save(path: &Path, appearance: &AppearancePrefs) -> std::io::Result<()> {
    let mut prefs = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    prefs[PREFS_KEY] = serde_json::to_value(appearance.clone().normalised())
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format!("{prefs:#}\n"))
}

/// The script that applies `view` to the page root. Each property is set (or removed) on its own,
/// so the text size variable on the same inline style stays; clearing the accent removes the
/// override and the palette's own colour returns. Every value is JSON-encoded, so a custom font
/// name cannot break out of its string.
#[must_use]
pub(crate) fn apply_script(view: &AppearanceView) -> String {
    let json = |text: &str| serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned());
    let scheme = view
        .scheme_attribute
        .as_deref()
        .map_or_else(|| "null".to_owned(), json);
    let accent = view
        .accent
        .as_deref()
        .map_or_else(|| "null".to_owned(), json);
    format!(
        "const root = document.documentElement;\n\
         root.dataset.palette = {palette};\n\
         const scheme = {scheme};\n\
         if (scheme) {{ root.dataset.scheme = scheme; }} else {{ delete root.dataset.scheme; }}\n\
         root.style.setProperty('--ot-font-ui', {ui});\n\
         root.style.setProperty('--ot-font-mono', {mono});\n\
         const accent = {accent};\n\
         for (const name of ['--ot-color-tone-active', '--ot-color-input-border-focus']) {{\n\
         if (accent) {{ root.style.setProperty(name, accent); }}\n\
         else {{ root.style.removeProperty(name); }}\n\
         }}\n",
        palette = json(&view.palette),
        ui = json(&view.ui_font_stack),
        mono = json(&view.mono_font_stack),
    )
}

/// The appearance, loaded from `prefs` (if given) once, applied to the page whenever it changes
/// and saved back when it does. Call it once, above the views; change it with [`update`].
/// It is also provided as context, for the Settings page and the sandboxed frames.
pub fn use_appearance(prefs: Option<PathBuf>) -> Signal<AppearancePrefs> {
    let loaded = use_hook(|| prefs.as_deref().map(load).unwrap_or_default());
    let appearance = use_signal(|| loaded.clone());
    use_context_provider(|| appearance);
    let mut saved = use_signal(|| loaded);
    use_effect(move || {
        let current = appearance();
        document::eval(&apply_script(&current.view()));
        if current != *saved.peek() {
            saved.set(current.clone());
            if let Some(path) = &prefs
                && let Err(err) = save(path, &current)
            {
                eprintln!(
                    "ot-app: cannot save the appearance to {}: {err}",
                    path.display()
                );
            }
        }
    });
    appearance
}

/// Change the appearance held by [`use_appearance`]; nothing happens when `change` leaves it as
/// it was.
pub(crate) fn update(
    mut appearance: Signal<AppearancePrefs>,
    change: impl FnOnce(AppearancePrefs) -> AppearancePrefs,
) {
    let current = appearance.peek().clone();
    let next = change(current.clone());
    if next != current {
        appearance.set(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_app_core::{AppearanceScheme, FontChoice};

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ot-ui-appearance-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("app-prefs.json")
    }

    fn write(path: &Path, text: &str) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, text)
    }

    #[test]
    fn a_missing_or_broken_file_is_the_default() -> std::io::Result<()> {
        let path = scratch("missing");
        assert_eq!(load(&path), AppearancePrefs::default());
        write(&path, "not json")?;
        assert_eq!(load(&path), AppearancePrefs::default());
        write(&path, r#"{"appearance": "garbage", "textScale": 130}"#)?;
        assert_eq!(load(&path), AppearancePrefs::default());
        write(&path, r#"{"appearance": {"palette": 4, "scheme": []}}"#)?;
        assert_eq!(load(&path), AppearancePrefs::default());
        Ok(())
    }

    #[test]
    fn save_round_trips_and_keeps_other_keys() -> std::io::Result<()> {
        let path = scratch("round-trip");
        write(&path, r#"{"textScale": 130, "other": true}"#)?;
        let chosen = AppearancePrefs::default()
            .with_palette("nord")
            .with_scheme(AppearanceScheme::Dark)
            .with_accent(Some("#FF8800".to_owned()))
            .with_ui_font(FontChoice::Serif)
            .with_mono_font(FontChoice::custom("JetBrains Mono"));
        save(&path, &chosen)?;
        assert_eq!(load(&path), chosen);
        let text = std::fs::read_to_string(&path)?;
        assert!(text.contains("\"other\": true"), "{text}");
        assert!(text.contains("\"textScale\": 130"), "{text}");
        // The text size's own loader still reads its key.
        assert_eq!(crate::text_scale::load(&path).percent, 130);
        Ok(())
    }

    #[test]
    fn save_starts_a_file_that_is_missing_or_not_an_object() -> std::io::Result<()> {
        let path = scratch("fresh");
        save(&path, &AppearancePrefs::default())?;
        assert_eq!(load(&path), AppearancePrefs::default());
        write(&path, "[1, 2]")?;
        save(&path, &AppearancePrefs::default().with_palette("nord"))?;
        assert_eq!(load(&path).palette, "nord");
        Ok(())
    }

    #[test]
    fn the_script_sets_each_property_and_clears_what_is_unset() {
        let view = AppearancePrefs::default().view();
        let script = apply_script(&view);
        assert!(script.contains("root.dataset.palette = \"openthrottle\""));
        assert!(script.contains("const scheme = null;"));
        assert!(script.contains("const accent = null;"));
        assert!(script.contains("'--ot-color-tone-active'"));
        assert!(script.contains("'--ot-color-input-border-focus'"));
        assert!(script.contains("removeProperty(name)"));
        // Never the whole style attribute: the text size lives on the same element.
        assert!(!script.contains("cssText") && !script.contains("setAttribute"));
        let view = AppearancePrefs::default()
            .with_scheme(AppearanceScheme::Dark)
            .with_accent(Some("#FF8800".to_owned()))
            .with_ui_font(FontChoice::custom("A\"; alert(1); \""))
            .view();
        let script = apply_script(&view);
        assert!(script.contains("const scheme = \"dark\";"));
        assert!(script.contains("const accent = \"#FF8800\";"));
        // The quotes in the font name are hex-escaped by app-core, so none can end a string.
        assert!(script.contains(r"\\22 \\3b  alert(1)"), "{script}");
        assert!(!script.contains("alert(1); "), "{script}");
    }
}
