//! VS Code colour themes: workbench `colors` by dotted name, and `tokenColors`, TextMate rules.
//!
//! VS Code has hundreds of colours and few of them mean what ours do, so text and status colours are
//! moved until they read on the theme's own background, and a background its text does not read on
//! (a dark sidebar in a light theme) is derived instead.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use super::css_color::CssColor;
use super::{ImportFormat, Imported, name, t3};
use crate::derive::{TEXT_CONTRAST, readable};
use crate::{Color, Side, Syntax, SyntaxPart, Theme};

/// What VS Code itself uses where a theme gives no editor background.
const DARK_CANVAS: Color = Color::new(0x1E, 0x1E, 0x1E);
const LIGHT_CANVAS: Color = Color::WHITE;

/// Where the accent may be, the likeliest first.
const ACCENTS: [&str; 6] = [
    "button.background",
    "textLink.foreground",
    "focusBorder",
    "activityBarBadge.background",
    "progressBar.background",
    "badge.background",
];
/// An accent should be seen as a mark on the background; failing that, at least tell from it.
const ACCENT_CONTRASTS: [f64; 2] = [3.0, 1.5];

const BACKGROUNDS: [(&str, &[&str]); 4] = [
    (
        "surface-raised",
        &[
            "sideBar.background",
            "editorWidget.background",
            "dropdown.background",
        ],
    ),
    (
        "log-background",
        &["terminal.background", "panel.background"],
    ),
    ("code-background", &["textCodeBlock.background"]),
    ("input-background", &["input.background"]),
];

const LINES: [(&str, &[&str]); 4] = [
    (
        "border",
        &[
            "panel.border",
            "editorGroup.border",
            "sideBar.border",
            "contrastBorder",
        ],
    ),
    ("input-border", &["input.border", "dropdown.border"]),
    ("input-border-focus", &["focusBorder"]),
    ("quote-rule", &["textBlockQuote.border"]),
];

const TEXTS: [(&str, &[&str]); 4] = [
    ("text-muted", &["descriptionForeground"]),
    (
        "tone-success",
        &[
            "testing.iconPassed",
            "terminal.ansiGreen",
            "gitDecoration.untrackedResourceForeground",
        ],
    ),
    (
        "tone-warning",
        &[
            "editorWarning.foreground",
            "list.warningForeground",
            "terminal.ansiYellow",
        ],
    ),
    (
        "tone-danger",
        &[
            "editorError.foreground",
            "errorForeground",
            "terminal.ansiRed",
        ],
    ),
];

/// The scopes that stand for each of our code colours, the likeliest first.
const SCOPES: [(SyntaxPart, &[&str]); 4] = [
    (SyntaxPart::Comment, &["comment"]),
    (SyntaxPart::Text, &["string.quoted"]),
    (SyntaxPart::Number, &["constant.numeric"]),
    (
        SyntaxPart::Keyword,
        &["keyword.control", "storage.type", "storage"],
    ),
];

/// The workbench colours, and which of them were used.
struct Workbench<'a> {
    colors: &'a Map<String, Value>,
    used: RefCell<BTreeSet<&'a str>>,
}

impl<'a> Workbench<'a> {
    fn get(&self, key: &str) -> Option<CssColor> {
        let (key, value) = self.colors.get_key_value(key)?;
        let color = CssColor::parse(value.as_str()?)?;
        self.used.borrow_mut().insert(key);
        Some(color)
    }

    /// The first of `keys` the theme has, on `back`.
    fn first(&self, keys: &[&str], back: Color) -> Option<Color> {
        keys.iter().find_map(|key| Some(self.get(key)?.over(back)))
    }

    fn accent(&self, canvas: Color) -> Option<Color> {
        ACCENT_CONTRASTS.iter().find_map(|least| {
            ACCENTS.iter().find_map(|key| {
                let value = self.colors.get(*key)?.as_str()?;
                let color = CssColor::parse(value)?.over(canvas);
                (color.contrast(canvas) >= *least).then(|| {
                    self.get(key);
                    color
                })
            })
        })
    }

    /// How many colours were not used; a `null` is no colour.
    fn dropped(&self) -> usize {
        let used = self.used.borrow();
        self.colors
            .iter()
            .filter(|(key, value)| !value.is_null() && !used.contains(key.as_str()))
            .count()
    }
}

pub(super) fn read(file: &Map<String, Value>, file_name: Option<&str>) -> Imported {
    let empty = Map::new();
    let workbench = Workbench {
        colors: file
            .get("colors")
            .and_then(Value::as_object)
            .unwrap_or(&empty),
        used: RefCell::default(),
    };
    let mut notes = Vec::new();
    if let Some(include) = file.get("include").and_then(Value::as_str) {
        notes.push(format!(
            "It builds on another file, {include}, which cannot be read from here. Only the colors in this file were imported."
        ));
    }

    let background = workbench.get("editor.background").map(CssColor::opaque);
    let kind = file
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase);
    let dark = match kind.as_deref() {
        Some("light" | "hc-light" | "hclight") => false,
        Some("dark" | "hc" | "hc-black" | "hcdark") => true,
        _ => background.is_none_or(|color| color.ink() == Color::WHITE),
    };
    let canvas = background.unwrap_or(if dark { DARK_CANVAS } else { LIGHT_CANVAS });
    if background.is_none() {
        notes.push(format!(
            "It has no editor background, so VS Code's own {} one is used.",
            if dark { "dark" } else { "light" }
        ));
    }

    let mut side = colors(&workbench, canvas, dark);
    match file.get("tokenColors") {
        Some(Value::Array(rules)) => side.syntax = syntax(rules, canvas),
        Some(Value::String(path)) => notes.push(format!(
            "Its code colors are in another file, {path}, which cannot be read from here."
        )),
        _ => {}
    }

    let (light, dark) = if dark {
        (None, Some(side))
    } else {
        (Some(side), None)
    };
    Imported {
        theme: Theme {
            name: name(&[file.get("displayName"), file.get("name")], file_name),
            light,
            dark,
            css: None,
            image_overlay: None,
        },
        format: ImportFormat::VsCode,
        dropped: workbench.dropped(),
        notes,
    }
}

fn colors(workbench: &Workbench<'_>, canvas: Color, dark: bool) -> Side {
    let ink = canvas.ink();
    let mut given = BTreeMap::new();
    let text = workbench
        .first(&["editor.foreground", "foreground"], canvas)
        .map(|color| readable(color, ink, &[canvas], TEXT_CONTRAST));
    if let Some(text) = text {
        given.insert("text".to_owned(), text);
    }
    for (token, keys) in BACKGROUNDS {
        if let Some(color) = workbench.first(keys, canvas)
            && color.contrast(text.unwrap_or(ink)) >= TEXT_CONTRAST
        {
            given.insert(token.to_owned(), color);
        }
    }
    for (token, keys) in LINES {
        if let Some(color) = workbench.first(keys, canvas) {
            given.insert(token.to_owned(), color);
        }
    }
    for (token, keys) in TEXTS {
        if let Some(color) = workbench.first(keys, canvas) {
            let color = readable(color, ink, &[canvas], TEXT_CONTRAST);
            given.insert(token.to_owned(), color);
        }
    }
    let accent = workbench
        .accent(canvas)
        .unwrap_or_else(|| t3::default_seeds(dark).1);
    if let Some(color) = workbench.first(&["button.foreground"], accent)
        && color.contrast(accent) >= TEXT_CONTRAST
    {
        given.insert("on-accent".to_owned(), color);
    }
    Side::derive(canvas, accent, &given)
}

/// A rule of `tokenColors`: the plain scopes it names, and its colour. One that depends on an outer
/// scope, or excludes one, is left out.
struct Rule<'a> {
    scopes: Vec<&'a str>,
    color: CssColor,
}

fn syntax(rules: &[Value], canvas: Color) -> Syntax {
    let rules: Vec<Rule<'_>> = rules
        .iter()
        .filter_map(|rule| {
            let color = rule.get("settings")?.get("foreground")?.as_str()?;
            let scopes = match rule.get("scope")? {
                Value::String(scopes) => vec![scopes.as_str()],
                Value::Array(scopes) => scopes.iter().filter_map(Value::as_str).collect(),
                _ => return None,
            };
            Some(Rule {
                scopes: scopes
                    .into_iter()
                    .flat_map(|scopes| scopes.split(','))
                    .map(str::trim)
                    .filter(|scope| !scope.is_empty() && !scope.contains(char::is_whitespace))
                    .collect(),
                color: CssColor::parse(color)?,
            })
        })
        .collect();
    let mut syntax = Syntax::default();
    for (part, scopes) in SCOPES {
        let color = scopes.iter().find_map(|scope| lookup(&rules, scope));
        syntax.set(part, color.map(|color| color.over(canvas)));
    }
    syntax
}

/// The colour of `scope` as TextMate finds it: the longest selector that is the scope or one of its
/// parents wins, and of two as long, the later rule.
fn lookup(rules: &[Rule<'_>], scope: &str) -> Option<CssColor> {
    rules
        .iter()
        .flat_map(|rule| rule.scopes.iter().map(|selector| (*selector, rule.color)))
        .filter(|(selector, _)| {
            scope
                .strip_prefix(selector)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
        .max_by_key(|(selector, _)| selector.len())
        .map(|(_, color)| color)
}
