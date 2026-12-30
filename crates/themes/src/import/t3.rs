//! T3 Code's theme files (`packages/shared/src/themeFile.ts` in pingdotgg/t3code).
//!
//! `colors` holds the colours of `appearance`, `variants` those of the other side, both by role
//! name. The short form adds a `canvas` and an `accent`, and names only the roles it changes.

use std::collections::{BTreeMap, BTreeSet};

use ot_design_tokens::DEFAULT_PALETTE;
use serde_json::{Map, Value};

use super::css_color::CssColor;
use super::{ImportFormat, Imported, name};
use crate::{Color, Side, Syntax, SyntaxPart, TOKENS, Theme, ThemeError};

/// The roles with a counterpart here. `input` is the border of a text field there too. The canvas
/// is first, because the others are laid on it.
const ROLES: [(&str, &str); 12] = [
    ("canvas", "surface"),
    ("surfaceRaised", "surface-raised"),
    ("text", "text"),
    ("textMuted", "text-muted"),
    ("border", "border"),
    ("input", "input-border"),
    ("focus", "input-border-focus"),
    ("accent", "tone-active"),
    ("accentForeground", "on-accent"),
    ("error", "tone-danger"),
    ("warning", "tone-warning"),
    ("codeBackground", "code-background"),
];

/// Roles with no counterpart: enough of them to tell the format by, whatever else the file has.
const OTHER_ROLES: [&str; 8] = [
    "chrome",
    "surfaceOverlay",
    "secondary",
    "muted",
    "placeholder",
    "messageAction",
    "sidebar",
    "terminalBackground",
];

/// The kinds of code with a counterpart here.
const SYNTAX: [(&str, SyntaxPart); 4] = [
    ("comment", SyntaxPart::Comment),
    ("string", SyntaxPart::Text),
    ("number", SyntaxPart::Number),
    ("keyword", SyntaxPart::Keyword),
];

/// Whether T3 Code calls a colour this. All its names of two words are in camel case, which ours
/// never are.
pub(super) fn is_role(key: &str) -> bool {
    ROLES.iter().any(|(role, _)| *role == key)
        || OTHER_ROLES.contains(&key)
        || (key.contains(|c: char| c.is_ascii_uppercase())
            && key.bytes().all(|byte| byte.is_ascii_alphabetic()))
}

/// What is read of the file, for the count and the notes.
#[derive(Default)]
struct Seen {
    dropped: BTreeSet<String>,
    unreadable: BTreeSet<String>,
}

pub(super) fn read(
    file: &Map<String, Value>,
    file_name: Option<&str>,
) -> Result<Imported, ThemeError> {
    let dark = match file.get("appearance").and_then(Value::as_str) {
        Some("light") => false,
        Some("dark") => true,
        _ => {
            return Err(ThemeError::Invalid {
                key: "appearance".to_owned(),
                expected: "\"light\" or \"dark\"",
            });
        }
    };
    let mut seen = Seen::default();
    let mut notes = Vec::new();
    let empty = Map::new();
    let object = |value: Option<&Value>| value.and_then(Value::as_object).cloned();
    let mut own = object(file.get("colors")).unwrap_or_default();
    let short = file.contains_key("canvas") && file.contains_key("accent");
    for seed in ["canvas", "accent"] {
        if let Some(color) = file.get(seed)
            && !own.contains_key(seed)
        {
            own.insert(seed.to_owned(), color.clone());
        }
    }
    let syntax = object(file.get("syntax")).unwrap_or_default();
    let mut side = |colors: &Map<String, Value>, dark: bool| {
        let key = if dark { "dark" } else { "light" };
        let code = syntax.get(key).and_then(Value::as_object);
        read_side(colors, code.unwrap_or(&empty), dark, &mut seen, &mut notes)
    };
    let first = side(&own, dark);
    let other = object(file.get("variants"))
        .and_then(|variants| object(variants.get(if dark { "light" } else { "dark" })))
        .map(|colors| side(&colors, !dark));
    let (light, dark) = if dark {
        (other, Some(first))
    } else {
        (Some(first), other)
    };
    if !seen.unreadable.is_empty() {
        let names: Vec<String> = seen.unreadable.into_iter().take(5).collect();
        notes.push(format!(
            "These colors could not be read and were filled in: {}.",
            names.join(", ")
        ));
    }
    if file
        .get("css")
        .and_then(Value::as_str)
        .is_some_and(|css| !css.trim().is_empty())
    {
        notes.push("Its custom CSS is written for T3 Code and was left out.".to_owned());
    }
    Ok(Imported {
        theme: Theme {
            name: name(&[file.get("name")], file_name),
            light,
            dark,
            css: None,
            image_overlay: None,
        },
        format: if short {
            ImportFormat::T3CodeShort
        } else {
            ImportFormat::T3Code
        },
        dropped: seen.dropped.len(),
        notes,
    })
}

fn read_side(
    colors: &Map<String, Value>,
    code: &Map<String, Value>,
    dark: bool,
    seen: &mut Seen,
    notes: &mut Vec<String>,
) -> Side {
    let (canvas, accent) = default_seeds(dark);
    let mut given = BTreeMap::new();
    let mut behind = canvas;
    for (role, token) in ROLES {
        let Some(value) = colors.get(role) else {
            continue;
        };
        let Some(color) = value.as_str().and_then(CssColor::parse) else {
            seen.unreadable.insert(role.to_owned());
            continue;
        };
        if role == "canvas" {
            behind = color.opaque();
        }
        given.insert(token.to_owned(), color.over(behind));
    }
    let side = if dark { "dark" } else { "light" };
    for (role, token) in [("canvas", "surface"), ("accent", "tone-active")] {
        if !given.contains_key(token) {
            notes.push(format!(
                "It has no {side} {role} color, so OpenThrottle's is used."
            ));
        }
    }
    for role in colors.keys() {
        if !ROLES.iter().any(|(known, _)| known == role) {
            seen.dropped.insert(role.clone());
        }
    }
    let seed = |token: &str, default| given.get(token).copied().unwrap_or(default);
    let mut made = Side::derive(seed("surface", canvas), seed("tone-active", accent), &given);
    let mut syntax = Syntax::default();
    for (kind, style) in code {
        match SYNTAX.iter().find(|(known, _)| known == kind) {
            Some((_, part)) => {
                let color = style
                    .get("color")
                    .and_then(Value::as_str)
                    .and_then(CssColor::parse);
                syntax.set(*part, color.map(|color| color.over(behind)));
            }
            None => {
                seen.dropped.insert(format!("syntax.{kind}"));
            }
        }
    }
    made.syntax = syntax;
    made
}

/// The default palette's background and accent.
pub(super) fn default_seeds(dark: bool) -> (Color, Color) {
    let color = |token: &str| {
        let color = TOKENS.palette(DEFAULT_PALETTE)?.colors.get(token)?;
        Color::from_hex(if dark { &color.dark } else { &color.light })
    };
    let canvas = if dark { Color::BLACK } else { Color::WHITE };
    (
        color("surface").unwrap_or(canvas),
        color("tone-active").unwrap_or_else(|| canvas.ink()),
    )
}
