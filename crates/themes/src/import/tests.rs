use super::*;
use crate::{Color, MAX_THEME_BYTES};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OURS: &str = include_str!("../../fixtures/openthrottle.json");
const T3_EXPORT: &str = include_str!("../../fixtures/t3-export.json");
const T3_SHORT: &str = include_str!("../../fixtures/t3-short.json");
const HARBOR_DARK: &str = include_str!("../../fixtures/harbor-dark-color-theme.json");
const HARBOR_LIGHT: &str = include_str!("../../fixtures/harbor-light-color-theme.json");
const INCLUDE: &str = include_str!("../../fixtures/vscode-include.json");
const NOT_A_THEME: &str = include_str!("../../fixtures/not-a-theme.json");

fn hex(text: &str) -> Option<Color> {
    Some(Color::from_hex(text).unwrap())
}

#[test]
fn every_format_imports_and_comes_back_unchanged() -> TestResult {
    for (text, format, name, sides) in [
        (OURS, ImportFormat::OpenThrottle, "Quarry", (true, true)),
        (T3_EXPORT, ImportFormat::T3Code, "Tidepool", (true, true)),
        (
            T3_SHORT,
            ImportFormat::T3CodeShort,
            "Emberglow",
            (false, true),
        ),
        (
            HARBOR_DARK,
            ImportFormat::VsCode,
            "Harbor Dark",
            (false, true),
        ),
        (
            HARBOR_LIGHT,
            ImportFormat::VsCode,
            "Harbor Light",
            (true, false),
        ),
        (INCLUDE, ImportFormat::VsCode, "Harbor Night", (false, true)),
    ] {
        let imported = import(text, None)?;
        let theme = &imported.theme;
        assert_eq!(imported.format, format, "{name}");
        assert_eq!(theme.name, name);
        assert_eq!(
            (theme.light.is_some(), theme.dark.is_some()),
            sides,
            "{name}"
        );
        // Exported and imported again: the same theme, with nothing left to drop.
        let again = import(&theme.to_json()?, None)?;
        assert_eq!(again.theme, *theme, "{name}");
        assert_eq!(
            (again.format, again.dropped),
            (ImportFormat::OpenThrottle, 0)
        );
    }
    Ok(())
}

#[test]
fn our_own_file_is_what_the_parser_reads() -> TestResult {
    let imported = import(OURS, None)?;
    assert_eq!(imported.theme, Theme::parse(OURS)?);
    assert_eq!(imported.notes, ["It has custom CSS."]);
    let short = r##"{"name":"Dusk","appearance":"dark","canvas":"#101820","accent":"#FFAA00","colors":{"text":"#FFFFFF","tone-danger":"#FF8888"}}"##;
    let imported = import(short, None)?;
    assert_eq!(imported.format, ImportFormat::OpenThrottle);
    assert_eq!(imported.theme, Theme::parse(short)?);
    // Its errors name the key, as when the themes folder is read.
    let error = import(&short.replace("#FFAA00", "amber"), None).unwrap_err();
    assert!(error.to_string().contains("`accent`"), "{error}");
    Ok(())
}

#[test]
fn a_t3_export_maps_its_roles_and_counts_the_rest() -> TestResult {
    let imported = import(T3_EXPORT, None)?;
    let light = imported.theme.light.as_ref().unwrap();
    for (token, color) in [
        ("surface", "#FFFFFF"),
        ("surface-raised", "#EAF4F4"),
        ("text", "#12302F"),
        ("text-muted", "#4A6664"),
        ("border", "#C9DEDC"),
        ("input-border", "#A9C8C5"),
        ("input-border-focus", "#00706B"),
        ("tone-active", "#00706B"),
        ("on-accent", "#FFFFFF"),
        ("tone-danger", "#B3261E"),
        ("tone-warning", "#8A5A00"),
        ("code-background", "#E3F0EF"),
    ] {
        assert_eq!(light.color(token), hex(color), "{token}");
    }
    assert_eq!(light.syntax.comment, hex("#5B7775"));
    assert_eq!(light.syntax.text, hex("#2F6B1F"));
    assert_eq!(light.syntax.keyword, None);
    let dark = imported.theme.dark.as_ref().unwrap();
    assert_eq!(dark.color("tone-active"), hex("#4FC4BC"));
    // A tenth of white on the dark canvas.
    assert_eq!(dark.color("border"), hex("#273636"));
    assert_eq!(dark.syntax.keyword, hex("#F2A65A"));
    // chrome, toolbar, surface, surfaceOverlay, sidebar, terminalBackground and code functions.
    assert_eq!(imported.dropped, 7);
    assert_eq!(imported.theme.css, None);
    assert_eq!(imported.notes.len(), 1, "{:?}", imported.notes);
    assert!(imported.notes[0].contains("custom CSS"));
    Ok(())
}

#[test]
fn a_t3_short_form_derives_what_it_does_not_name() -> TestResult {
    let imported = import(T3_SHORT, None)?;
    let dark = imported.theme.dark.as_ref().unwrap();
    assert_eq!(dark.color("surface"), hex("#1F1413"));
    assert_eq!(dark.color("tone-active"), hex("#E8825A"));
    assert_eq!(dark.color("tone-danger"), hex("#FF8A8A"));
    assert_eq!(imported.dropped, 1);
    assert_eq!(imported.notes, Vec::<String>::new());
    // Colours that are not hex, and one that is no colour.
    let odd = T3_SHORT
        .replace("#1F1413", "oklch(0 0 0)")
        .replace("#FF8A8A", "tomato-ish");
    let imported = import(&odd, None)?;
    assert_eq!(imported.format, ImportFormat::T3CodeShort);
    assert_eq!(
        imported.theme.dark.as_ref().unwrap().color("surface"),
        hex("#000000")
    );
    assert!(imported.notes[0].contains("error"), "{:?}", imported.notes);
    Ok(())
}

#[test]
fn a_vs_code_theme_with_comments_gives_colours_and_code() -> TestResult {
    let imported = import(HARBOR_DARK, None)?;
    let dark = imported.theme.dark.as_ref().unwrap();
    for (token, color) in [
        ("surface", "#142230"),
        ("text", "#D8E3EC"),
        ("surface-raised", "#101B27"),
        // The focus border is too faint to be an accent; the button is not.
        ("tone-active", "#F2B34B"),
        ("input-border-focus", "#2A3F52"),
        ("on-accent", "#142230"),
        ("text-muted", "#93A9BB"),
        ("tone-danger", "#FF8577"),
        ("tone-success", "#7FD1A0"),
        ("input-background", "#0D1721"),
    ] {
        assert_eq!(dark.color(token), hex(color), "{token}");
    }
    assert_eq!(dark.syntax.comment, hex("#8199AC"));
    assert_eq!(dark.syntax.text, hex("#9BE08F"));
    assert_eq!(dark.syntax.number, hex("#FF9D76"));
    assert_eq!(dark.syntax.keyword, hex("#E58FEA"));
    // The line highlight and the line numbers; the null is no colour.
    assert_eq!(imported.dropped, 2);
    assert_eq!(imported.notes, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_vs_code_theme_without_a_type_follows_its_background_and_stays_readable() -> TestResult {
    let imported = import(HARBOR_LIGHT, None)?;
    let light = imported.theme.light.as_ref().unwrap();
    let color = |token: &str| light.color(token).unwrap();
    // Its dark sidebar would hide the text, and its faint description is darkened.
    assert_ne!(Some(color("surface-raised")), hex("#1D2F3F"));
    assert!(color("surface-raised").contrast(color("text")) >= 4.5);
    assert_ne!(Some(color("text-muted")), hex("#B9C6D0"));
    assert!(color("text-muted").contrast(color("surface")) >= 4.5);
    // The type wins over the background when there is one.
    let typed = HARBOR_LIGHT.replacen('{', r#"{ "type": "hc-black","#, 1);
    assert!(import(&typed, None)?.theme.dark.is_some());
    Ok(())
}

#[test]
fn an_include_is_named_and_the_rest_imported() -> TestResult {
    let imported = import(INCLUDE, None)?;
    let dark = imported.theme.dark.as_ref().unwrap();
    assert_eq!(dark.color("tone-active"), hex("#6FB7E8"));
    assert_eq!(dark.color("surface"), hex("#1E1E1E"));
    let notes = imported.notes.join("\n");
    assert!(notes.contains("./harbor-dark-color-theme.json"), "{notes}");
    assert!(notes.contains("./night.tmTheme"), "{notes}");
    assert!(notes.contains("no editor background"), "{notes}");
    Ok(())
}

#[test]
fn what_is_not_a_theme_is_a_plain_error() {
    for text in [
        NOT_A_THEME,
        "[]",
        "7",
        "{}",
        r##"{"colors":{"red":"#FF0000"}}"##,
    ] {
        assert!(
            matches!(import(text, None), Err(ImportError::NotATheme)),
            "{text}"
        );
    }
    assert!(matches!(
        import("hello", None),
        Err(ImportError::NotJson(_))
    ));
    assert!(matches!(import("", None), Err(ImportError::NotJson(_))));
    let long = " ".repeat(MAX_IMPORT_BYTES + 1);
    assert!(matches!(import(&long, None), Err(ImportError::TooLarge(_))));
    let version = r##"{"version":1,"name":"X","appearance":"dim","colors":{"sidebar":"#000"}}"##;
    let error = import(version, None).unwrap_err().to_string();
    assert!(error.contains("`appearance`"), "{error}");
}

#[test]
fn a_vs_code_theme_longer_than_ours_may_be_still_imports() -> TestResult {
    let padding = format!("{{ /* {} */", "x".repeat(MAX_THEME_BYTES));
    let text = HARBOR_LIGHT.replacen('{', &padding, 1);
    assert_eq!(
        import(&text, None)?.theme,
        import(HARBOR_LIGHT, None)?.theme
    );
    Ok(())
}

#[test]
fn a_theme_without_a_name_takes_its_files() -> TestResult {
    let nameless = r##"{"type":"dark","colors":{"editor.background":"#101010"}}"##;
    for (file, name) in [
        (Some("soft-dusk-color-theme.json"), "Soft Dusk"),
        (Some("Dusk.json"), "Dusk"),
        (None, "Imported theme"),
    ] {
        assert_eq!(import(nameless, file)?.theme.name, name);
    }
    Ok(())
}

#[test]
fn a_light_and_a_dark_theme_of_one_family_join() -> TestResult {
    let (light, dark) = (
        import(HARBOR_LIGHT, None)?.theme,
        import(HARBOR_DARK, None)?.theme,
    );
    let joined = join_sides(&dark, &light).unwrap();
    assert_eq!(joined.name, "Harbor");
    assert_eq!((&joined.light, &joined.dark), (&light.light, &dark.dark));
    assert_eq!(join_sides(&light, &dark), Some(joined.clone()));
    assert_eq!(Theme::parse(&joined.to_json()?)?, joined);
    let named = |theme: &Theme, name: &str| Theme {
        name: name.to_owned(),
        ..theme.clone()
    };
    // Another family, the same side twice, both sides already, or nothing but the side's name.
    assert_eq!(join_sides(&light, &named(&dark, "Pier Dark")), None);
    assert_eq!(join_sides(&light, &light), None);
    assert_eq!(join_sides(&joined, &dark), None);
    assert_eq!(
        join_sides(&named(&light, "Light"), &named(&dark, "Dark")),
        None
    );
    // Each with its own CSS, of which a theme has one.
    let styled = |theme: &Theme, css: &str| Theme {
        css: Some(css.to_owned()),
        ..theme.clone()
    };
    assert_eq!(join_sides(&styled(&light, "a"), &styled(&dark, "b")), None);
    let one = join_sides(&styled(&light, "a"), &dark).unwrap();
    assert_eq!(one.css.as_deref(), Some("a"));
    Ok(())
}

#[test]
fn a_family_name_leaves_out_the_side() {
    for (name, family) in [
        ("Harbor Light", "Harbor"),
        ("Harbor (dark)", "Harbor"),
        ("Harbor - DARK", "Harbor"),
        ("Harbor Dark High Contrast", "Harbor High Contrast"),
        ("Harbor", "Harbor"),
        ("Lighthouse", "Lighthouse"),
        ("Dark", ""),
    ] {
        assert_eq!(family_name(name), family, "{name}");
    }
}
