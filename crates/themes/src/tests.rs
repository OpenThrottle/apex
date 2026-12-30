use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::derive::TEXT_CONTRAST;
use crate::file::record;
use crate::{
    Color, MAX_THEME_BYTES, SCHEMA_URL, Side, TOKENS, Theme, ThemeError, id_for_file, id_for_name,
    is_reserved_id,
};

const SCHEMA: &str = include_str!("../../../schemas/theme.schema.json");

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn hex(text: &str) -> Color {
    Color::from_hex(text).unwrap()
}

/// A theme in the full form that uses every key, in a built-in palette's colours.
fn full() -> Value {
    let palette = TOKENS.palette("solarized").unwrap();
    let side = |dark: bool| {
        let colors: BTreeMap<&String, &String> = palette
            .colors
            .iter()
            .map(|(token, color)| (token, if dark { &color.dark } else { &color.light }))
            .collect();
        json!({
            "colors": colors,
            "syntax": {
                "comment": "#010101", "text": "#020202", "number": "#030303", "keyword": "#040404"
            },
        })
    };
    json!({
        "name": "Sun",
        "light": side(false),
        "dark": side(true),
        "css": "a { color: \"red\" }\n",
        "imageOverlay": 80,
    })
}

fn short() -> Value {
    json!({
        "name": "Nightfall",
        "appearance": "dark",
        "canvas": "#1a1b26",
        "accent": "#7aa2f7",
        "colors": { "tone-danger": "#f7768e" },
        "syntax": { "keyword": "#bb9af7" },
    })
}

fn parse(value: &Value) -> Result<Theme, ThemeError> {
    Theme::parse(&value.to_string())
}

/// The error for `base` with `key` (a JSON pointer) set to `value`.
fn error_with(mut base: Value, pointer: &str, value: Value) -> String {
    let (parent, key) = pointer.rsplit_once('/').unwrap();
    base.pointer_mut(parent).unwrap()[key] = value;
    parse(&base).unwrap_err().to_string()
}

#[test]
fn a_full_theme_keeps_every_colour_and_round_trips() -> TestResult {
    let theme = parse(&full())?;
    assert_eq!(theme.name, "Sun");
    assert_eq!(theme.css.as_deref(), Some("a { color: \"red\" }\n"));
    let palette = TOKENS.palette("solarized").unwrap();
    let (light, dark) = (theme.light.as_ref().unwrap(), theme.dark.as_ref().unwrap());
    for (token, color) in &palette.colors {
        assert_eq!(light.color(token), Some(hex(&color.light)), "{token}");
        assert_eq!(dark.color(token), Some(hex(&color.dark)), "{token}");
    }
    assert_eq!(light.syntax.number, Some(hex("#030303")));
    assert_eq!(Theme::parse(&theme.to_json()?)?, theme);
    Ok(())
}

#[test]
fn a_short_theme_fills_its_one_side_and_round_trips() -> TestResult {
    let theme = parse(&short())?;
    assert_eq!(theme.light, None);
    let dark = theme.dark.as_ref().unwrap();
    assert!(dark.colors().keys().eq(TOKENS.color.keys()));
    assert_eq!(dark.color("surface"), Some(hex("#1A1B26")));
    assert_eq!(dark.color("tone-active"), Some(hex("#7AA2F7")));
    assert_eq!(dark.color("tone-danger"), Some(hex("#F7768E")));
    assert_eq!(dark.syntax.keyword, Some(hex("#BB9AF7")));
    assert_eq!(dark.syntax.comment, None);
    assert_eq!(Theme::parse(&theme.to_json()?)?, theme);
    Ok(())
}

#[test]
fn a_side_written_before_a_token_existed_still_loads() -> TestResult {
    let mut file = full();
    file["dark"]["colors"] = json!({ "surface": "#101010", "tone-active": "#0088FF" });
    let dark = parse(&file)?.dark.unwrap();
    assert!(dark.colors().keys().eq(TOKENS.color.keys()));
    Ok(())
}

#[test]
fn derived_text_reads_on_every_background() {
    // A light and a dark canvas, coloured ones, and mid-greys, where the least room is.
    let canvases = [
        "#FFFFFF", "#FDF6E3", "#000000", "#1A1B26", "#002B36", "#FF0000", "#00FF00", "#757575",
        "#767676", "#777777", "#808080",
    ];
    for canvas in canvases {
        for accent in ["#0088FF", "#FFE000", "#101010"] {
            let side = Side::derive(hex(canvas), hex(accent), &BTreeMap::new());
            let color = |token: &str| side.color(token).unwrap();
            assert_eq!(color("surface"), hex(canvas));
            assert_eq!(color("tone-active"), hex(accent));
            let texts = [
                "text",
                "text-muted",
                "tone-neutral",
                "tone-success",
                "tone-warning",
                "tone-danger",
            ];
            let backgrounds = [
                "surface",
                "surface-raised",
                "log-background",
                "code-background",
                "input-background",
            ];
            for text in texts {
                for background in backgrounds {
                    let ratio = color(text).contrast(color(background));
                    assert!(
                        ratio >= TEXT_CONTRAST,
                        "{text} on {background} of {canvas}: {ratio:.2}"
                    );
                }
            }
            assert!(color("on-accent").contrast(hex(accent)) >= TEXT_CONTRAST);
        }
    }
}

#[test]
fn errors_name_the_key() {
    let cases = [
        (full(), "/name", Value::Null, "name"),
        (full(), "/name", json!("  "), "name"),
        (full(), "/name", json!(7), "name"),
        (full(), "/css", json!([]), "css"),
        (full(), "/light", json!("white"), "light"),
        (
            full(),
            "/dark/colors/text",
            json!("red"),
            "dark.colors.text",
        ),
        (full(), "/dark/colors/text", json!(12), "dark.colors.text"),
        (
            full(),
            "/light/colors/surface",
            Value::Null,
            "light.colors.surface",
        ),
        (
            full(),
            "/light/syntax/number",
            json!("#12"),
            "light.syntax.number",
        ),
        (full(), "/canvas", json!("#000000"), "canvas"),
        (short(), "/appearance", json!("system"), "appearance"),
        (short(), "/canvas", Value::Null, "canvas"),
        (short(), "/accent", json!("#+12345"), "accent"),
        (short(), "/colors/border", json!("#12345é"), "colors.border"),
    ];
    for (base, pointer, value, key) in cases {
        let error = error_with(base, pointer, value.clone());
        assert!(error.contains(&format!("`{key}`")), "{value}: {error}");
    }
    let neither = parse(&json!({ "name": "Empty" })).unwrap_err().to_string();
    assert!(neither.contains("`light`") && neither.contains("`dark`"));
    assert!(matches!(Theme::parse("[]"), Err(ThemeError::NotAnObject)));
    assert!(matches!(Theme::parse("{"), Err(ThemeError::Json(_))));
}

#[test]
fn unknown_keys_are_ignored() -> TestResult {
    let mut file = full();
    file["author"] = json!("someone");
    file["light"]["colors"]["terminalSelection"] = json!("not a colour");
    assert_eq!(parse(&file)?, parse(&full())?);
    Ok(())
}

#[test]
fn a_file_over_the_cap_is_neither_read_nor_written() -> TestResult {
    let mut text = full().to_string();
    text.push_str(&" ".repeat(MAX_THEME_BYTES - text.len()));
    Theme::parse(&text)?;
    text.push(' ');
    assert!(matches!(Theme::parse(&text), Err(ThemeError::TooLarge(_))));

    let mut theme = parse(&full())?;
    theme.css = Some("x".repeat(MAX_THEME_BYTES));
    assert!(matches!(theme.to_json(), Err(ThemeError::TooLarge(_))));
    Ok(())
}

#[test]
fn css_that_loads_files_is_neither_read_nor_written() -> TestResult {
    let mut file = full();
    file["css"] = json!("a {}\n@\\69mport 'x.css';");
    let err = parse(&file).expect_err("an import").to_string();
    assert!(
        err.contains("`css`") && err.contains("line 2: `@import`"),
        "{err}"
    );

    let mut theme = parse(&full())?;
    theme.css = Some("a { background: url(https://x.test/a.png) }".to_owned());
    assert!(matches!(theme.to_json(), Err(ThemeError::Css(_))));
    Ok(())
}

#[test]
fn only_a_token_can_be_set() {
    let mut side = Side::derive(Color::WHITE, Color::BLACK, &BTreeMap::new());
    assert!(side.set_color("border", hex("#ABCDEF")));
    assert_eq!(side.color("border"), Some(hex("#ABCDEF")));
    assert!(!side.set_color("nope", Color::BLACK));
    assert!(side.colors().keys().eq(TOKENS.color.keys()));
}

#[test]
fn ids_are_slugs_and_never_reserved() {
    assert_eq!(id_for_name("  Rosé Pine (Moon)! "), "ros-pine-moon");
    assert_eq!(id_for_name("日本"), "theme");
    assert_eq!(id_for_name("Dracula"), "dracula-theme");
    assert_eq!(id_for_file("Nightfall.JSON"), "nightfall");
    assert_eq!(id_for_file("v1.5"), "v1-5");
    assert_eq!(id_for_name(&"ab ".repeat(100)).len(), 64);
    let palettes = TOKENS.palettes.iter().map(|palette| palette.id.as_str());
    for taken in palettes.chain(["system", "light", "dark"]) {
        assert!(is_reserved_id(taken));
        let id = id_for_file(&format!("{taken}.json"));
        assert!(!is_reserved_id(&id), "{id}");
        assert_eq!(id_for_name(&id), id);
    }
}

/// The path of every key `schema` describes, as [`record`] writes them; each must be described.
fn schema_keys(root: &Value, schema: &Value, path: &str, keys: &mut BTreeSet<String>) {
    let properties = schema.get("properties").and_then(Value::as_object);
    for (key, value) in properties.into_iter().flatten() {
        let value = match value.get("$ref").and_then(Value::as_str) {
            Some(link) => root.pointer(link.strip_prefix('#').unwrap()).unwrap(),
            None => value,
        };
        let path = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        let described = value.get("description").and_then(Value::as_str);
        assert!(described.is_some_and(|text| !text.is_empty()), "{path}");
        schema_keys(root, value, &path, keys);
        keys.insert(path);
    }
}

#[test]
fn the_schema_has_exactly_the_keys_the_parser_reads() -> TestResult {
    let schema: Value = serde_json::from_str(SCHEMA)?;
    assert_eq!(schema["$id"], json!(SCHEMA_URL));
    let mut described = BTreeSet::new();
    schema_keys(&schema, &schema, "", &mut described);
    assert!(described.remove("$schema"));

    record::take();
    parse(&full())?;
    parse(&short())?;
    assert_eq!(record::take(), described);
    Ok(())
}

#[test]
fn an_image_overlay_is_a_percentage() -> TestResult {
    assert_eq!(parse(&full())?.image_overlay, Some(80));
    assert_eq!(parse(&short())?.image_overlay, None);
    for bad in [json!(101), json!(-1), json!(50.5), json!("50")] {
        let mut theme = short();
        theme["imageOverlay"] = bad.clone();
        let refused = parse(&theme).unwrap_err().to_string();
        assert!(refused.contains("imageOverlay"), "{bad}: {refused}");
    }
    Ok(())
}

#[test]
fn text_reads_on_any_image_at_the_default_overlay() {
    for palette in &TOKENS.palettes {
        for dark in [false, true] {
            let colors: BTreeMap<String, Color> = palette
                .colors
                .iter()
                .map(|(token, color)| {
                    (
                        token.clone(),
                        hex(if dark { &color.dark } else { &color.light }),
                    )
                })
                .collect();
            let side = Side::derive(colors["surface"], colors["tone-active"], &colors);
            let percent = side.default_image_overlay();
            let (text, muted) = (
                side.contrast_over_image("text", percent).unwrap(),
                side.contrast_over_image("text-muted", percent).unwrap(),
            );
            let at = format!(
                "{} dark={dark} {percent}%: {text:.2} {muted:.2}",
                palette.id
            );
            assert!((85..=96).contains(&percent), "{at}");
            assert!(text >= 4.5, "{at}");
            // Solarized's light secondary text is under 3:1 on its own surface.
            let on_surface = side.contrast_over_image("text-muted", 100).unwrap();
            assert!(muted >= 3.0 || on_surface < 3.0, "{at}");
        }
    }
}

#[test]
fn an_uncovered_image_reads_as_the_worst_it_can_be() {
    let side = Side::derive(hex("#FFFFFF"), hex("#0000FF"), &BTreeMap::new());
    assert!(!side.reads_over_image(0));
    // Between a black and a white pixel lies one of the text's own colour.
    assert_eq!(side.contrast_over_image("text", 0), Some(1.0));
    assert!(side.reads_over_image(100));
    assert_eq!(side.contrast_over_image("nothing", 50), None);
}
