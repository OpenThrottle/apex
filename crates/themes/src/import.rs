//! Themes made for other apps, read into a [`Theme`]: T3 Code's exports and short form, and VS Code
//! colour themes. Our own files go through [`Theme::parse`], so they come out unchanged.
//!
//! What the other format says and apex has no token for is dropped and counted, and what apex needs
//! and the file lacks is derived ([`Side::derive`]).

mod css_color;
mod lenient;
mod t3;
mod vscode;

use serde_json::{Map, Value};

use crate::{Side, TOKENS, Theme, ThemeError};

/// The largest file to import, in bytes. VS Code themes run longer than ours, which have few
/// colours.
pub const MAX_IMPORT_BYTES: usize = 1024 * 1024;

/// The longest name taken from another app's theme, in characters.
const MAX_NAME: usize = 60;

/// Which kind of file a theme came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportFormat {
    /// Ours, in the full or the short form.
    OpenThrottle,
    /// T3 Code's export, with all its colours.
    T3Code,
    /// T3 Code's short form: a canvas and an accent.
    T3CodeShort,
    VsCode,
}

/// A theme read from a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    pub theme: Theme,
    pub format: ImportFormat,
    /// How many of the file's colours have no counterpart here.
    pub dropped: usize,
    /// What else the import left out or filled in, a sentence each.
    pub notes: Vec<String>,
}

/// Why a text cannot be imported.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("a theme file can be at most 1 MiB, and this one is {0} bytes")]
    TooLarge(usize),
    #[error("this is not a theme: it is not valid JSON ({0})")]
    NotJson(#[from] serde_json::Error),
    #[error("this is not an OpenThrottle, T3 Code or VS Code color theme")]
    NotATheme,
    #[error("{0}")]
    Theme(#[from] ThemeError),
}

/// Reads a theme in any of the formats of [`ImportFormat`]. Comments and trailing commas are
/// allowed in all of them. `file_name` names a theme that does not name itself.
///
/// # Errors
///
/// When the text is over [`MAX_IMPORT_BYTES`], is not JSON or is not a theme.
pub fn import(text: &str, file_name: Option<&str>) -> Result<Imported, ImportError> {
    if text.len() > MAX_IMPORT_BYTES {
        return Err(ImportError::TooLarge(text.len()));
    }
    let text = lenient::strict_json(text);
    let value: Value = serde_json::from_str(&text)?;
    let file = value.as_object().ok_or(ImportError::NotATheme)?;
    match format(file).ok_or(ImportError::NotATheme)? {
        ImportFormat::OpenThrottle => {
            let theme = Theme::parse(&text)?;
            let mut notes = Vec::new();
            if theme.css.is_some() {
                notes.push("It has custom CSS.".to_owned());
            }
            Ok(Imported {
                theme,
                format: ImportFormat::OpenThrottle,
                dropped: 0,
                notes,
            })
        }
        ImportFormat::VsCode => Ok(vscode::read(file, file_name)),
        ImportFormat::T3Code | ImportFormat::T3CodeShort => Ok(t3::read(file, file_name)?),
    }
}

/// Which format `file` is in; `None` when it is no theme.
fn format(file: &Map<String, Value>) -> Option<ImportFormat> {
    let has = |key: &str| file.get(key).is_some_and(|value| !value.is_null());
    if file.get("light").is_some_and(Value::is_object)
        || file.get("dark").is_some_and(Value::is_object)
    {
        return Some(ImportFormat::OpenThrottle);
    }
    let colors = file.get("colors").and_then(Value::as_object);
    let any_color = |test: &dyn Fn(&str) -> bool| {
        colors.is_some_and(|colors| colors.keys().any(|key| test(key)))
    };
    let ours_or_t3 = has("appearance");
    if !ours_or_t3
        && (any_color(&|key| key.contains('.'))
            || has("tokenColors")
            || file.get("include").is_some_and(Value::is_string))
    {
        return Some(ImportFormat::VsCode);
    }
    if !ours_or_t3 {
        return None;
    }
    let seeds = has("canvas") && has("accent");
    // The two short forms differ in the names of their colours, and only T3 Code's takes colours
    // that are not hex.
    let not_hex = |value: Option<&Value>| {
        value.and_then(Value::as_str).is_some_and(|text| {
            !text.starts_with('#') && css_color::CssColor::parse(text).is_some()
        })
    };
    let by_side = file
        .get("syntax")
        .and_then(Value::as_object)
        .is_some_and(|syntax| syntax.contains_key("light") || syntax.contains_key("dark"));
    let t3 = has("version")
        || has("variants")
        || by_side
        || any_color(&|key| t3::is_role(key) && !TOKENS.color.contains_key(key))
        || not_hex(file.get("canvas"))
        || not_hex(file.get("accent"))
        || colors.is_some_and(|colors| colors.values().any(|value| not_hex(Some(value))));
    match (t3, seeds, colors) {
        (true, true, _) => Some(ImportFormat::T3CodeShort),
        (true, false, Some(_)) => Some(ImportFormat::T3Code),
        (true, false, None) => None,
        (false, _, _) => (has("canvas") || has("accent")).then_some(ImportFormat::OpenThrottle),
    }
}

/// The first of `names` that is not blank, made readable, else the file's name, else a plain one.
fn name(names: &[Option<&Value>], file_name: Option<&str>) -> String {
    let stem = file_name.map(|file| file.rsplit_once('.').map_or(file, |(stem, _)| stem));
    names
        .iter()
        .filter_map(|name| name.and_then(Value::as_str))
        .chain(stem)
        .map(readable_name)
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| "Imported theme".to_owned())
}

/// `dusk-soft_color-theme` as `Dusk Soft`; a name with a space, or of one word, as it is.
fn readable_name(name: &str) -> String {
    let name = name.trim();
    let slug = name.strip_suffix("-color-theme").unwrap_or(name);
    let slug = slug.strip_suffix("_color-theme").unwrap_or(slug);
    let name = if name.contains(char::is_whitespace) || !name.contains(['-', '_']) {
        name.to_owned()
    } else {
        slug.split(['-', '_'])
            .filter(|word| !word.is_empty())
            .map(|word| {
                let mut chars = word.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().chain(chars).collect::<String>())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let short: String = name.chars().take(MAX_NAME).collect();
    short.trim_end().to_owned()
}

/// `name` without the words "light" and "dark": what the two halves of a family share. Empty when
/// nothing else is in it.
#[must_use]
pub fn family_name(name: &str) -> String {
    let mut kept = String::new();
    for word in name.split_inclusive(|c: char| !c.is_alphanumeric()) {
        let bare = word.trim_end_matches(|c: char| !c.is_alphanumeric());
        if bare.eq_ignore_ascii_case("light") || bare.eq_ignore_ascii_case("dark") {
            kept.push_str(&word[bare.len()..]);
        } else {
            kept.push_str(word);
        }
    }
    let kept = kept.replace("()", " ").replace("[]", " ");
    let kept = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    kept.trim_matches(|c: char| c.is_whitespace() || "-–—:/|·•_,".contains(c))
        .to_owned()
}

/// One theme with the light side of one and the dark side of the other, when they are of one
/// family: each has one side, a different one, and their names match but for "light" and "dark".
/// `None` too when each has CSS of its own, because a theme has only one.
#[must_use]
pub fn join_sides(a: &Theme, b: &Theme) -> Option<Theme> {
    let one_sided = |theme: &Theme| -> Option<(bool, Side)> {
        match (&theme.light, &theme.dark) {
            (Some(side), None) => Some((false, side.clone())),
            (None, Some(side)) => Some((true, side.clone())),
            _ => None,
        }
    };
    let (light, dark) = match (one_sided(a)?, one_sided(b)?) {
        ((false, light), (true, dark)) | ((true, dark), (false, light)) => (light, dark),
        _ => return None,
    };
    let name = family_name(&a.name);
    if name.is_empty() || name.to_lowercase() != family_name(&b.name).to_lowercase() {
        return None;
    }
    let css = match (&a.css, &b.css) {
        (Some(one), Some(other)) if one != other => return None,
        (one, other) => one.clone().or_else(|| other.clone()),
    };
    Some(Theme {
        name,
        light: Some(light),
        dark: Some(dark),
        css,
        image_overlay: a.image_overlay.or(b.image_overlay),
    })
}

#[cfg(test)]
mod tests;
