//! Settings › Appearance › Theme: a card per theme with a light and a dark preview. The card sets
//! both sides, a preview its own side only. Which theme a side uses is app-core's to say
//! ([`ot_app_core::AppearancePageView`]).
//!
//! A card is four buttons, not a button in a button: the name's click area is stretched over the
//! whole card in the stylesheet, and the previews and the ⋯ menu lie above it.

use dioxus::prelude::*;
use ot_app_core::{Intent, PaletteSwatchView, ThemeSide, ThemeSideView};

use ot_app_core::published_themes::MachineCardView;

use crate::common::send;
use crate::machine_themes::MachineLine;
use crate::theme_actions::{ThemeAction, ThemeMenu};

/// What was picked: a theme, for one side or (none) for both.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ThemePick {
    pub(crate) id: String,
    pub(crate) side: Option<ThemeSide>,
}

/// The cards, under a line naming the theme each side uses. The row's title (`{id}-title`) labels
/// the group. `own` holds the ids of the user's own themes, which can be edited and deleted, and
/// `with_image` those with a background image.
#[component]
pub(crate) fn ThemeCards(
    id: String,
    themes: Vec<PaletteSwatchView>,
    sides: Vec<ThemeSideView>,
    own: Vec<String>,
    with_image: Vec<String>,
    machine: Vec<MachineCardView>,
    onpick: EventHandler<ThemePick>,
    onaction: EventHandler<(String, ThemeAction)>,
    oncreate: EventHandler<()>,
    onimport: EventHandler<()>,
    onviewcss: EventHandler<String>,
    onallowcss: EventHandler<String>,
) -> Element {
    rsx! {
        div { class: "theme-uses",
            for side in sides {
                div { key: "{side.label}", class: "theme-use",
                    span { class: "theme-use-side", "{side.label}: " }
                    span { "{side.theme}" }
                    if let Some(missing) = &side.missing {
                        span { class: "theme-use-missing", " ({missing})" }
                    }
                }
            }
            div { class: "theme-add", "data-setting": "setting-background-image",
                // Where there is no keyboard for its chord: the stylesheet shows it only there.
                button {
                    r#type: "button",
                    class: "btn theme-change",
                    "data-slot": "button",
                    "data-setting": "setting-change-theme",
                    onclick: move |_| {
                        document::eval("window.otThemePickerTapped = true;");
                        send(Intent::ToggleThemePicker);
                    },
                    "Change theme"
                }
                button {
                    r#type: "button",
                    class: "btn theme-import",
                    "data-slot": "button",
                    "data-setting": "setting-import-theme",
                    onclick: move |_| onimport.call(()),
                    "Import theme"
                }
                button {
                    r#type: "button",
                    class: "btn theme-create",
                    "data-slot": "button",
                    "data-setting": "setting-create-theme",
                    onclick: move |_| oncreate.call(()),
                    "Create theme"
                }
            }
        }
        // Where a theme is edited from, so where a search for its CSS leads.
        div { class: "theme-cards", "data-setting": "setting-custom-css", role: "group", aria_labelledby: "{id}-title",
            for theme in themes {
                ThemeCard {
                    key: "{theme.id}",
                    own: own.contains(&theme.id),
                    image: with_image.contains(&theme.id),
                    machine: machine.iter().find(|card| card.id == theme.id).cloned(),
                    theme,
                    onpick,
                    onaction,
                    onviewcss,
                    onallowcss,
                }
            }
        }
    }
}

#[component]
fn ThemeCard(
    theme: PaletteSwatchView,
    own: bool,
    image: bool,
    machine: Option<MachineCardView>,
    onpick: EventHandler<ThemePick>,
    onaction: EventHandler<(String, ThemeAction)>,
    onviewcss: EventHandler<String>,
    onallowcss: EventHandler<String>,
) -> Element {
    let previews = [
        (ThemeSide::Light, &theme.light, theme.selected_light),
        (ThemeSide::Dark, &theme.dark, theme.selected_dark),
    ];
    let both = theme.id.clone();
    let acted = theme.id.clone();
    rsx! {
        div { class: if theme.selected { "theme-card selected" } else { "theme-card" },
            div { class: "theme-head",
                button {
                    r#type: "button",
                    class: "theme-name",
                    "data-theme-id": "{theme.id}",
                    aria_pressed: "{theme.selected}",
                    aria_label: name_label(&theme),
                    onclick: move |_| onpick.call(ThemePick { id: both.clone(), side: None }),
                    "{theme.label}"
                }
                ThemeMenu {
                    id: theme.id.clone(),
                    label: theme.label.clone(),
                    own,
                    image,
                    held_css: machine.as_ref().is_some_and(|card| card.held_css.is_some()),
                    onaction: move |action| onaction.call((acted.clone(), action)),
                }
            }
            div { class: "theme-previews",
                for (side, colors, selected) in previews {
                    if !colors.is_empty() {
                        Preview {
                            key: "{side:?}",
                            id: theme.id.clone(),
                            theme: theme.label.clone(),
                            side,
                            colors: colors.clone(),
                            selected,
                            onpick,
                        }
                    }
                }
            }
            if let Some(card) = machine {
                MachineLine { card, onview: onviewcss, onallow: onallowcss }
            }
        }
    }
}

/// What a screen reader calls the card's own button: the theme and the sides pressing it sets.
fn name_label(theme: &PaletteSwatchView) -> String {
    let sides = match (theme.light.is_empty(), theme.dark.is_empty()) {
        (false, true) => "light",
        (true, false) => "dark",
        _ => "light and dark",
    };
    format!("{} for {sides}", theme.label)
}

/// A small window in a theme's colours: surface, raised surface, text, active tone and success tone,
/// in that order.
#[component]
pub(crate) fn ThemeWindow(colors: Vec<String>) -> Element {
    let fill = |index: usize| {
        colors
            .get(index)
            .map(|hex| format!("background: {hex};"))
            .unwrap_or_default()
    };
    rsx! {
        span { class: "theme-window", style: fill(0), aria_hidden: "true",
            span { class: "theme-window-side", style: fill(1) }
            span { class: "theme-window-main",
                span { class: "theme-window-text", style: fill(2) }
                span { class: "theme-window-text short", style: fill(2) }
                span { class: "theme-window-tones",
                    span { class: "theme-window-active", style: fill(3) }
                    span { class: "theme-window-success", style: fill(4) }
                }
            }
        }
    }
}

/// One side of a theme, drawn as a small window.
#[component]
fn Preview(
    id: String,
    theme: String,
    side: ThemeSide,
    colors: Vec<String>,
    selected: bool,
    onpick: EventHandler<ThemePick>,
) -> Element {
    let (name, key) = match side {
        ThemeSide::Light => ("Light", "light"),
        ThemeSide::Dark => ("Dark", "dark"),
    };
    rsx! {
        button {
            r#type: "button",
            class: if selected { "theme-side selected" } else { "theme-side" },
            "data-theme-id": "{id}",
            "data-side": key,
            aria_pressed: "{selected}",
            aria_label: "{theme} for {key} only",
            onclick: move |_| onpick.call(ThemePick { id: id.clone(), side: Some(side) }),
            ThemeWindow { colors }
            span { class: "theme-side-name",
                "{name}"
                if selected {
                    span { class: "theme-check", aria_hidden: "true", "\u{2713}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(light: bool, dark: bool) -> PaletteSwatchView {
        let side = |has: bool| {
            if has {
                vec!["#000000".to_owned(); 5]
            } else {
                Vec::new()
            }
        };
        PaletteSwatchView {
            id: "dusk".to_owned(),
            label: "Dusk".to_owned(),
            selected: false,
            selected_light: false,
            selected_dark: dark,
            light: side(light),
            dark: side(dark),
        }
    }

    /// The first drawing's edits, which hold every attribute that is not fixed in the markup.
    fn draw(theme: PaletteSwatchView) -> String {
        draw_from(theme, None)
    }

    fn draw_from(theme: PaletteSwatchView, machine: Option<MachineCardView>) -> String {
        #[component]
        fn Harness(theme: PaletteSwatchView, machine: Option<MachineCardView>) -> Element {
            let sides = vec![ThemeSideView {
                label: "Light".to_owned(),
                theme: "OpenThrottle".to_owned(),
                missing: Some("gone is not available".to_owned()),
            }];
            rsx! {
                ThemeCards {
                    id: "ap-theme",
                    themes: vec![theme],
                    sides,
                    own: Vec::new(),
                    with_image: Vec::new(),
                    machine: machine.into_iter().collect::<Vec<_>>(),
                    onpick: |_| {},
                    onaction: |_| {},
                    oncreate: |()| {},
                    onimport: |()| {},
                    onviewcss: |_| {},
                    onallowcss: |_| {},
                }
            }
        }
        let mut dom = VirtualDom::new_with_props(Harness, HarnessProps { theme, machine });
        format!("{:?}", dom.rebuild_to_vec().edits)
    }

    #[test]
    fn each_button_names_its_theme_and_side() {
        let drawn = draw(theme(true, true));
        for label in [
            "Dusk for light and dark",
            "Dusk for light only",
            "Dusk for dark only",
            "Actions for Dusk",
        ] {
            assert!(drawn.contains(&format!("{label:?}")), "{label}: {drawn}");
        }
        assert_eq!(drawn.matches("\"aria-pressed\"").count(), 3, "{drawn}");
        assert!(drawn.contains("gone is not available"));
    }

    #[test]
    fn a_published_theme_says_whose_it_is_and_offers_its_css_while_it_waits() {
        let card = |css: Option<&str>| MachineCardView {
            id: "dusk".to_owned(),
            label: "Dusk".to_owned(),
            machine: "studio".to_owned(),
            held_css: css.map(str::to_owned),
        };
        let waiting = draw_from(theme(true, true), Some(card(Some(".x {}"))));
        for said in ["From studio", "View CSS of Dusk", "Allow CSS of Dusk"] {
            assert!(waiting.contains(said), "{said}: {waiting}");
        }
        let allowed = draw_from(theme(true, true), Some(card(None)));
        assert!(allowed.contains("From studio") && !allowed.contains("Allow CSS"));
    }

    #[test]
    fn a_one_sided_theme_offers_only_that_side() {
        let drawn = draw(theme(false, true));
        assert!(drawn.contains("\"Dusk for dark\""), "{drawn}");
        assert!(drawn.contains("\"Dusk for dark only\""), "{drawn}");
        assert!(!drawn.contains("for light"), "{drawn}");
    }
}
