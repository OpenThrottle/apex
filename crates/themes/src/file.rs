//! A theme file's JSON: [`Theme::parse`] and [`Theme::to_json`].

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::{Color, CssError, Side, Syntax, SyntaxPart, TOKENS, Theme, check_css};

/// The largest theme file, in bytes.
pub const MAX_THEME_BYTES: usize = 256 * 1024;

/// The published schema, which a written theme names under `$schema`.
pub const SCHEMA_URL: &str =
    "https://raw.githubusercontent.com/OpenThrottle/apex/main/schemas/theme.schema.json";

/// The keys only the short form has.
const SHORT_KEYS: [&str; 5] = ["appearance", "canvas", "accent", "colors", "syntax"];

/// Why a text is not a theme. `key` is a path in the file, such as `light.colors.surface`.
#[derive(Debug, thiserror::Error)]
pub enum ThemeError {
    #[error("a theme can be at most 256 KiB, and this one is {0} bytes")]
    TooLarge(usize),
    #[error("the theme is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("a theme is a JSON object")]
    NotAnObject,
    #[error("`{key}` is missing")]
    Missing { key: String },
    #[error("`{key}` must be {expected}")]
    Invalid { key: String, expected: &'static str },
    #[error("`{key}`: {value:?} is not a colour such as #1A2B3C")]
    BadColor { key: String, value: String },
    #[error("a theme needs `light`, `dark` or both, or `appearance`, `canvas` and `accent`")]
    NoSide,
    #[error("`{key}` belongs to the short form, which has no `light` or `dark`")]
    MixedForms { key: String },
    #[error("`css` cannot be used ({0})")]
    Css(#[from] CssError),
}

/// A JSON object and where it is in the file. Every key is read through [`Object::get`], so a test
/// can compare what the parser reads with the published schema.
struct Object<'a> {
    map: &'a Map<String, Value>,
    path: String,
}

impl<'a> Object<'a> {
    fn key(&self, key: &str) -> String {
        if self.path.is_empty() {
            key.to_owned()
        } else {
            format!("{}.{key}", self.path)
        }
    }

    /// The value of `key`; a `null` counts as absent.
    fn get(&self, key: &str) -> Option<&'a Value> {
        #[cfg(test)]
        record::add(self.key(key));
        self.map.get(key).filter(|value| !value.is_null())
    }

    fn missing(&self, key: &str) -> ThemeError {
        ThemeError::Missing { key: self.key(key) }
    }

    fn invalid(&self, key: &str, expected: &'static str) -> ThemeError {
        ThemeError::Invalid {
            key: self.key(key),
            expected,
        }
    }

    fn object(&self, key: &str) -> Result<Option<Object<'a>>, ThemeError> {
        let Some(value) = self.get(key) else {
            return Ok(None);
        };
        let map = value
            .as_object()
            .ok_or_else(|| self.invalid(key, "an object"))?;
        Ok(Some(Object {
            map,
            path: self.key(key),
        }))
    }

    fn text(&self, key: &str) -> Result<Option<&'a str>, ThemeError> {
        self.get(key)
            .map(|value| value.as_str().ok_or_else(|| self.invalid(key, "text")))
            .transpose()
    }

    fn percent(&self, key: &str) -> Result<Option<u8>, ThemeError> {
        self.get(key)
            .map(|value| {
                value
                    .as_u64()
                    .and_then(|percent| u8::try_from(percent).ok())
                    .filter(|percent| *percent <= 100)
                    .ok_or_else(|| self.invalid(key, "a whole number from 0 to 100"))
            })
            .transpose()
    }

    fn color(&self, key: &str) -> Result<Option<Color>, ThemeError> {
        let Some(value) = self.get(key) else {
            return Ok(None);
        };
        value
            .as_str()
            .and_then(Color::from_hex)
            .map(Some)
            .ok_or_else(|| ThemeError::BadColor {
                key: self.key(key),
                value: value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned)
                    .chars()
                    .take(40)
                    .collect(),
            })
    }

    /// The colour tokens in this object's `colors`.
    fn colors(&self) -> Result<BTreeMap<String, Color>, ThemeError> {
        let mut colors = BTreeMap::new();
        if let Some(object) = self.object("colors")? {
            for token in TOKENS.color.keys() {
                if let Some(color) = object.color(token)? {
                    colors.insert(token.clone(), color);
                }
            }
        }
        Ok(colors)
    }

    fn syntax(&self) -> Result<Syntax, ThemeError> {
        let Some(object) = self.object("syntax")? else {
            return Ok(Syntax::default());
        };
        Ok(Syntax {
            comment: object.color("comment")?,
            text: object.color("text")?,
            number: object.color("number")?,
            keyword: object.color("keyword")?,
        })
    }

    /// The `light` or `dark` side. It must name its surface and active tone; another token it lacks
    /// is derived, so a file written before a token existed still loads.
    fn side(&self, key: &str) -> Result<Option<Side>, ThemeError> {
        let Some(object) = self.object(key)? else {
            return Ok(None);
        };
        let colors = object.colors()?;
        let required = |token: &str| {
            colors
                .get(token)
                .copied()
                .ok_or_else(|| object.missing(&format!("colors.{token}")))
        };
        let mut side = Side::derive(required("surface")?, required("tone-active")?, &colors);
        side.syntax = object.syntax()?;
        Ok(Some(side))
    }

    /// The short form's two sides, of which one is set.
    fn short_form(&self) -> Result<(Option<Side>, Option<Side>), ThemeError> {
        let appearance = self
            .text("appearance")?
            .ok_or_else(|| self.missing("appearance"))?;
        let canvas = self
            .color("canvas")?
            .ok_or_else(|| self.missing("canvas"))?;
        let accent = self
            .color("accent")?
            .ok_or_else(|| self.missing("accent"))?;
        let mut side = Side::derive(canvas, accent, &self.colors()?);
        side.syntax = self.syntax()?;
        match appearance {
            "light" => Ok((Some(side), None)),
            "dark" => Ok((None, Some(side))),
            _ => Err(self.invalid("appearance", "\"light\" or \"dark\"")),
        }
    }
}

impl Theme {
    /// Reads a theme file in either form. Unknown keys are ignored.
    ///
    /// # Errors
    ///
    /// When the text is over [`MAX_THEME_BYTES`], is not JSON, or is not a theme: the error then
    /// names the key, and the line in `css` that [`check_css`] refuses.
    pub fn parse(text: &str) -> Result<Self, ThemeError> {
        if text.len() > MAX_THEME_BYTES {
            return Err(ThemeError::TooLarge(text.len()));
        }
        let value: Value = serde_json::from_str(text)?;
        let file = Object {
            map: value.as_object().ok_or(ThemeError::NotAnObject)?,
            path: String::new(),
        };
        let name = file.text("name")?.ok_or_else(|| file.missing("name"))?;
        let name = name.trim();
        if name.is_empty() {
            return Err(file.invalid("name", "text that is not blank"));
        }
        let (light, dark) = (file.side("light")?, file.side("dark")?);
        let short_key = SHORT_KEYS.into_iter().find(|key| file.get(key).is_some());
        let (light, dark) = match (light, dark, short_key) {
            (None, None, None) => return Err(ThemeError::NoSide),
            (None, None, Some(_)) => file.short_form()?,
            (light, dark, None) => (light, dark),
            (_, _, Some(key)) => return Err(ThemeError::MixedForms { key: file.key(key) }),
        };
        let css = file.text("css")?;
        check_css(css.unwrap_or_default())?;
        Ok(Self {
            name: name.to_owned(),
            light,
            dark,
            css: css.map(str::to_owned),
            image_overlay: file.percent("imageOverlay")?,
        })
    }

    /// The theme as a file in the full form, which [`Theme::parse`] reads back to the same theme.
    ///
    /// # Errors
    ///
    /// When `parse` would refuse the file: it is over [`MAX_THEME_BYTES`], its name is blank, it
    /// has neither side, or its CSS is not allowed.
    pub fn to_json(&self) -> Result<String, ThemeError> {
        let mut file = Map::new();
        file.insert("$schema".to_owned(), json!(SCHEMA_URL));
        file.insert("name".to_owned(), json!(self.name));
        for (key, side) in [("light", &self.light), ("dark", &self.dark)] {
            if let Some(side) = side {
                file.insert(key.to_owned(), side.to_value());
            }
        }
        if let Some(css) = &self.css {
            file.insert("css".to_owned(), json!(css));
        }
        if let Some(percent) = self.image_overlay {
            file.insert("imageOverlay".to_owned(), json!(percent));
        }
        let mut text = serde_json::to_string_pretty(&Value::Object(file))?;
        text.push('\n');
        Self::parse(&text)?;
        Ok(text)
    }
}

impl Side {
    fn to_value(&self) -> Value {
        let colors: Map<String, Value> = self
            .colors
            .iter()
            .map(|(token, color)| (token.clone(), json!(color.to_string())))
            .collect();
        let syntax: Map<String, Value> = SyntaxPart::ALL
            .into_iter()
            .filter_map(|part| {
                let color = self.syntax.get(part)?;
                Some((part.key().to_owned(), json!(color.to_string())))
            })
            .collect();
        let mut side = Map::new();
        side.insert("colors".to_owned(), Value::Object(colors));
        if !syntax.is_empty() {
            side.insert("syntax".to_owned(), Value::Object(syntax));
        }
        Value::Object(side)
    }
}

/// Which keys were read on this thread, as paths such as `light.colors.surface`.
#[cfg(test)]
pub(crate) mod record {
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    thread_local! {
        static READ: RefCell<BTreeSet<String>> = const { RefCell::new(BTreeSet::new()) };
    }

    pub(super) fn add(key: String) {
        READ.with_borrow_mut(|keys| keys.insert(key));
    }

    /// What was read since the last call.
    pub(crate) fn take() -> BTreeSet<String> {
        READ.take()
    }
}
