//! The user's appearance (Settings › Appearance): light and dark themes, color scheme, accent and
//! fonts, applied to the page and kept in the per-device prefs file next to the text size. What each
//! choice means (the ids, the CSS values, the page's rows) is app-core's [`AppearancePrefs`]; this
//! module only applies, stores and shares it.
//!
//! The page root carries `data-theme-light`, `data-theme-dark` and `data-scheme`, which the
//! generated `tokens.css` resolves, and the `--ot-font-*` and accent variables. The rules of a theme
//! that is not built in go in a style element of their own, and a theme's own CSS in another, which
//! only the app's page has. The sandboxed frames build their own
//! documents, so they read the same signal from context and put the same attributes on their root
//! ([`ot_app_core::sandbox::themed_document`]); a change rebuilds them, the way a text size change
//! does.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

use dioxus::prelude::*;
pub use ot_app_core::AppearancePrefs;
use ot_app_core::published_themes::MachineThemes;
use ot_app_core::theme_editor::ThemeDraft;
use ot_app_core::theme_library::{THEMES_FOLDER, ThemeLibrary};
use ot_app_core::{AppearanceView, ThemeCatalogue, ThemeImageLook, ThemeSide};
use tokio::sync::watch;

use crate::theme_image::use_theme_image;

/// The key the prefs file keeps the appearance under, an object.
const PREFS_KEY: &str = "appearance";

/// The user's own themes as this window knows them, and the theme being edited in it.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Themes {
    library: Signal<ThemeLibrary>,
    /// What `otd` publishes, as this window's driver last heard: each window has its own.
    published: Signal<MachineThemes>,
    catalogue: Memo<Rc<ThemeCatalogue>>,
    /// Kept when its page is left, so the edits are there on the way back. The app is drawn in it
    /// only while `editing`.
    pub(crate) draft: Signal<Option<ThemeDraft>>,
    /// The editor is on screen.
    pub(crate) editing: Signal<bool>,
    /// The CSS of the theme being edited is not applied: the theme picker was opened over the editor,
    /// perhaps to get out of CSS that hides it, and closing the picker must not hide it again.
    pub(crate) css_paused: Signal<bool>,
}

impl Themes {
    pub(crate) fn library(&self) -> ThemeLibrary {
        (self.library)()
    }

    /// [`Themes::library`], without drawing again when it changes.
    pub(crate) fn peek_library(&self) -> ThemeLibrary {
        self.library.peek().clone()
    }

    pub(crate) fn published(&self) -> MachineThemes {
        (self.published)()
    }

    pub(crate) fn set_published(mut self, published: MachineThemes) {
        if *self.published.peek() != published {
            self.published.set(published);
        }
    }

    /// The folder changed, here or in another window: every window draws from it.
    pub(crate) fn set_library(mut self, library: ThemeLibrary) {
        if *self.library.peek() != library {
            self.library.set(library.clone());
        }
        let _ = shared().library.send_if_modified(|shared| {
            let changed = shared.as_ref() != Some(&library);
            *shared = Some(library);
            changed
        });
    }
}

/// What one window tells the others. Each window is an app of its own, with its own signals.
struct Shared {
    library: watch::Sender<Option<ThemeLibrary>>,
    prefs: watch::Sender<Option<AppearancePrefs>>,
}

fn shared() -> &'static Shared {
    static SHARED: OnceLock<Shared> = OnceLock::new();
    SHARED.get_or_init(|| Shared {
        library: watch::Sender::new(None),
        prefs: watch::Sender::new(None),
    })
}

/// The themes this device can choose from: everything that draws in the user's appearance resolves
/// it through these. Read while drawing, it draws again when they change.
#[must_use]
pub(crate) fn catalogue() -> Rc<ThemeCatalogue> {
    try_consume_context::<Themes>().map_or_else(
        || Rc::new(ThemeCatalogue::built_in().clone()),
        |themes| (themes.catalogue)(),
    )
}

/// What the app is drawn in: `prefs` and the themes, or, while a theme is being edited, the draft.
/// The theme picker shows its own choice over the draft: it is the way out of any theme.
#[must_use]
pub(crate) fn drawn_in(prefs: &AppearancePrefs) -> (AppearancePrefs, Rc<ThemeCatalogue>) {
    let picking = try_consume_context::<Previewing>().is_some_and(|picking| picking.0());
    if !picking
        && let Some(themes) = try_consume_context::<Themes>()
        && (themes.editing)()
        && let Some(draft) = themes.draft.read().as_ref()
    {
        let (prefs, catalogue) = draft.preview(prefs, &catalogue());
        return (prefs, Rc::new(catalogue));
    }
    (prefs.clone(), catalogue())
}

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

/// What of the page's look is for the page alone: the sandboxed visuals never get it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct CustomCss {
    pub(crate) light: String,
    pub(crate) dark: String,
    /// How each side's background image is drawn; [`crate::theme_image`] loads the image itself.
    pub(crate) light_image: Option<ThemeImageLook>,
    pub(crate) dark_image: Option<ThemeImageLook>,
    /// How long the panels slide ([`AppearancePrefs::panel_ms`]).
    pub(crate) panel_ms: u16,
}

/// The script that applies `view` to the page root. Each property is set (or removed) on its own,
/// so the text size variable on the same inline style stays; clearing the accent removes the
/// override and each theme's own colour returns. Every value is JSON-encoded, so a custom font
/// name cannot break out of its string.
///
/// `data-appearance` says which side is on screen, forced or the system's: the hook a theme's CSS has
/// for one scheme. That CSS goes in an element after the body, so it stays behind every other
/// stylesheet, whenever those are added.
#[must_use]
pub(crate) fn apply_script(view: &AppearanceView, custom: &CustomCss) -> String {
    let json = |text: &str| serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned());
    let scheme = view
        .scheme_attribute
        .as_deref()
        .map_or_else(|| "null".to_owned(), json);
    let accent = view
        .accent
        .as_deref()
        .map_or_else(|| "null".to_owned(), json);
    let image = |look: Option<ThemeImageLook>| {
        look.map_or_else(
            || "null".to_owned(),
            |look| {
                let by = if look.by_css { "css" } else { "app" };
                format!("['{by}', '{}%']", look.overlay)
            },
        )
    };
    format!(
        "const root = document.documentElement;\n\
         root.dataset.themeLight = {light};\n\
         root.dataset.themeDark = {dark};\n\
         let rules = document.getElementById('ot-theme');\n\
         if (!rules) {{\n\
         rules = document.head.appendChild(document.createElement('style'));\n\
         rules.id = 'ot-theme';\n\
         }}\n\
         rules.textContent = {css};\n\
         const scheme = {scheme};\n\
         if (scheme) {{ root.dataset.scheme = scheme; }} else {{ delete root.dataset.scheme; }}\n\
         const dark = scheme ? scheme === 'dark' : matchMedia('(prefers-color-scheme: dark)').matches;\n\
         root.dataset.appearance = dark ? 'dark' : 'light';\n\
         let custom = document.getElementById('ot-theme-css');\n\
         if (!custom) {{\n\
         custom = root.appendChild(document.createElement('style'));\n\
         custom.id = 'ot-theme-css';\n\
         }}\n\
         const customCss = dark ? {custom_dark} : {custom_light};\n\
         if (custom.textContent !== customCss) custom.textContent = customCss;\n\
         const image = dark ? {dark_image} : {light_image};\n\
         if (image) {{\n\
         root.dataset.themeImage = image[0];\n\
         root.style.setProperty('--ot-theme-image-overlay', image[1]);\n\
         }} else {{\n\
         delete root.dataset.themeImage;\n\
         root.style.removeProperty('--ot-theme-image-overlay');\n\
         }}\n\
         const panels = {panel_ms};\n\
         if (panels) {{ root.style.setProperty('--ot-panel-ms', panels + 'ms'); }}\n\
         else {{ root.style.removeProperty('--ot-panel-ms'); }}\n\
         root.style.setProperty('--ot-font-ui', {ui});\n\
         root.style.setProperty('--ot-font-mono', {mono});\n\
         const accent = {accent};\n\
         for (const name of ['--ot-color-tone-active', '--ot-color-input-border-focus']) {{\n\
         if (accent) {{ root.style.setProperty(name, accent); }}\n\
         else {{ root.style.removeProperty(name); }}\n\
         }}\n",
        light = json(&view.light_theme),
        dark = json(&view.dark_theme),
        css = json(&view.theme_css),
        custom_light = json(&custom.light),
        custom_dark = json(&custom.dark),
        light_image = image(custom.light_image),
        dark_image = image(custom.dark_image),
        panel_ms = custom.panel_ms,
        ui = json(&view.ui_font_stack),
        mono = json(&view.mono_font_stack),
    )
}

/// Set while the theme picker is open: what the page shows is a preview, so it is not saved.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Previewing(pub(crate) Signal<bool>);

/// Whether math is typeset ([`AppearancePrefs::render_math`]), apart from the rest of the appearance:
/// a document is parsed again when this changes, not at every change of a colour.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct RenderMath(pub(crate) Memo<bool>);

/// Whether the operating system is in dark mode, whatever scheme the app is in.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct SystemDark(pub(crate) Signal<bool>);

const SYSTEM_DARK_LISTENER: &str = r"
const dark = window.matchMedia('(prefers-color-scheme: dark)');
dark.addEventListener('change', () => dioxus.send(dark.matches));
dioxus.send(dark.matches);
await new Promise(() => {});
";

/// The appearance, loaded from `prefs` (if given) once, applied to the page whenever it changes
/// and saved back when it does, except while the theme picker previews one. Call it once, above the views; change it with [`update`].
/// It is also provided as context, for the Settings page and the sandboxed frames.
pub fn use_appearance(prefs: Option<PathBuf>) -> Signal<AppearancePrefs> {
    let loaded = use_hook(|| prefs.as_deref().map(load).unwrap_or_default());
    let appearance = use_signal(|| loaded.clone());
    use_context_provider(|| appearance);
    let render_math = use_memo(move || appearance.read().render_math);
    use_context_provider(|| RenderMath(render_math));
    crate::panels::use_panel_motion(appearance);
    crate::broadcast_mode::use_broadcast_mode(appearance);
    let previewing = use_context_provider(|| Previewing(Signal::new(false)));
    let mut system_dark = use_context_provider(|| SystemDark(Signal::new(false)));
    use_future(move || async move {
        let mut listener = document::eval(SYSTEM_DARK_LISTENER);
        while let Ok(dark) = listener.recv::<bool>().await {
            system_dark.0.set(dark);
        }
    });
    // Beside the prefs file, which `OT_APP_CACHE_DIR` moves and iOS keeps in its sandbox.
    let library = use_signal(|| {
        prefs
            .as_deref()
            .map(|path| ThemeLibrary::load(&path.with_file_name(THEMES_FOLDER)))
            .unwrap_or_default()
    });
    let published = use_signal(MachineThemes::default);
    let catalogue = use_memo(move || {
        let mut catalogue = library.read().catalogue();
        published.read().add_to(&mut catalogue);
        Rc::new(catalogue)
    });
    let themes = use_context_provider(|| Themes {
        library,
        published,
        catalogue,
        draft: Signal::new(None),
        editing: Signal::new(false),
        css_paused: Signal::new(false),
    });
    use_future(move || async move {
        let mut changes = shared().library.subscribe();
        while changes.changed().await.is_ok() {
            let library = changes.borrow_and_update().clone();
            if let Some(library) = library {
                themes.set_library(library);
            }
        }
    });
    // The machine's default: a phone or tablet lists the published themes and switches by hand. It
    // waits for the theme picker, which puts back the themes from before it opened.
    use_effect(move || {
        let default = published.read().default.clone();
        if cfg!(any(target_os = "ios", target_os = "android")) || previewing.0() {
            return;
        }
        if let Some(default) = default {
            update(appearance, |prefs| {
                prefs.with_machine_default(&catalogue.read(), &default)
            });
        }
    });
    let mut from_window = use_signal(|| None::<AppearancePrefs>);
    use_future(move || async move {
        let mut changes = shared().prefs.subscribe();
        while changes.changed().await.is_ok() {
            let prefs = changes.borrow_and_update().clone();
            from_window.set(prefs);
        }
    });
    let mut saved = use_signal(|| loaded);
    use_effect(move || {
        // The page's whole look is applied here. A theme's custom CSS joins it only when not
        // `Previewing`: the picker is the way out of CSS that hides the app.
        let (prefs, catalogue) = drawn_in(&appearance.read());
        // Read so that the script runs again when the system switches; it asks the page itself.
        let _ = system_dark.0();
        let mut custom = CustomCss {
            light_image: prefs.theme_image_look(&catalogue, ThemeSide::Light),
            dark_image: prefs.theme_image_look(&catalogue, ThemeSide::Dark),
            panel_ms: prefs.panel_ms,
            ..CustomCss::default()
        };
        if !(previewing.0() || (themes.editing)() && (themes.css_paused)()) {
            custom.light = prefs.custom_css(&catalogue, ThemeSide::Light);
            custom.dark = prefs.custom_css(&catalogue, ThemeSide::Dark);
        }
        document::eval(&apply_script(&prefs.view(&catalogue), &custom));
    });
    // Apart from the script above: only another image is a reason to load one.
    let image = use_memo(move || {
        let (prefs, catalogue) = drawn_in(&appearance.read());
        prefs.theme_image(&catalogue, prefs.scheme.side(system_dark.0()))
    });
    use_theme_image(image);
    // Only iOS draws something of its own over the page: the status bar.
    #[cfg(target_os = "ios")]
    {
        let on_dark = use_memo(move || {
            let (prefs, catalogue) = drawn_in(&appearance.read());
            prefs.on_dark(&catalogue, prefs.scheme.side(system_dark.0()))
        });
        use_effect(move || crate::status_bar::set_on_dark(on_dark()));
    }
    use_effect(move || {
        let current = appearance();
        let arrived = from_window();
        if previewing.0() {
            return;
        }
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
            let _ = shared().prefs.send(Some(current));
        } else if let Some(arrived) = arrived.filter(|arrived| *arrived != current) {
            // Another window saved these: this one follows, and would else write its own back.
            saved.set(arrived.clone());
            let mut appearance = appearance;
            appearance.set(arrived);
        }
        if from_window.peek().is_some() {
            from_window.set(None);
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
            .with_side_theme(ThemeCatalogue::built_in(), ThemeSide::Dark, "nord")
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
        save(
            &path,
            &AppearancePrefs::default().with_theme(ThemeCatalogue::built_in(), "nord"),
        )?;
        assert_eq!(load(&path).light_theme, "nord");
        Ok(())
    }

    #[test]
    fn the_script_sets_each_property_and_clears_what_is_unset() {
        let view = AppearancePrefs::default().view(ThemeCatalogue::built_in());
        let script = apply_script(&view, &CustomCss::default());
        assert!(script.contains("root.dataset.themeLight = \"openthrottle\""));
        assert!(script.contains("root.dataset.themeDark = \"openthrottle\""));
        assert!(script.contains("rules.textContent = \"\""));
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
            .view(ThemeCatalogue::built_in());
        let custom = CustomCss {
            light: "a { b: \"c\" }".to_owned(),
            dark: String::new(),
            light_image: None,
            dark_image: Some(ThemeImageLook {
                overlay: 90,
                by_css: false,
            }),
            panel_ms: 200,
        };
        // At 0 the variable is not there, so the sheets keep the length the stylesheet gives them.
        assert!(script.contains("const panels = 0;"));
        let script = apply_script(&view, &custom);
        assert!(script.contains("const panels = 200;"), "{script}");
        assert!(
            script.contains(r#"dark ? "" : "a { b: \"c\" }";"#),
            "{script}"
        );
        assert!(
            script.contains("const image = dark ? ['app', '90%'] : null;"),
            "{script}"
        );
        assert!(script.contains("const scheme = \"dark\";"));
        assert!(script.contains("const accent = \"#FF8800\";"));
        // The quotes in the font name are hex-escaped by app-core, so none can end a string.
        assert!(script.contains(r"\\22 \\3b  alert(1)"), "{script}");
        assert!(!script.contains("alert(1); "), "{script}");
    }
}
