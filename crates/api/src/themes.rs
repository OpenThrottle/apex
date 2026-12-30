//! Wire types for the themes `otd` publishes (`themes.*`, plan 01a2c5ba): the files of
//! `<data dir>/themes/`, and the machine's default.

use serde::{Deserialize, Serialize};

use crate::Base64Bytes;

/// What `themes.list` returns, and each item of `themes.subscribe`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedThemes {
    /// The daemon's name, as `environment.get` has it.
    pub machine: String,
    /// By name.
    pub themes: Vec<PublishedTheme>,
    /// Files that cannot be used as they are, each with why. A theme that was read before its file
    /// broke is still in `themes`, as it was then.
    pub problems: Vec<ThemeProblem>,
    pub default: Option<ThemeDefault>,
}

/// One theme, without its colours: `themes.read` has the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedTheme {
    /// A slug from the file's name, never a built-in palette's id.
    pub id: String,
    pub name: String,
    pub light: bool,
    pub dark: bool,
    /// It has CSS of its own, which each device asks its user about.
    pub has_css: bool,
    /// Another one for every other content.
    pub version: String,
    pub image: Option<PublishedThemeImage>,
}

/// A theme's background image, without its bytes: `themes.image` has them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedThemeImage {
    /// The file's name.
    pub file: String,
    /// `image/jpeg`, `image/png` or `image/webp`, from its bytes.
    pub mime: String,
    pub size: u64,
    /// Another one whenever the file was written again.
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeProblem {
    pub file: String,
    pub error: String,
}

/// The theme this machine's desktop clients switch to, once per revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeDefault {
    /// A published theme's id, or a built-in palette's.
    pub id: String,
    /// Higher each time a default is set, also when it is the same theme again. It starts from the
    /// time, so a new data folder does not start below what a client has seen.
    pub revision: u64,
}

/// What `themes.read` returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedThemeFile {
    pub theme: PublishedTheme,
    /// The theme file's JSON, in the full form.
    pub json: String,
}

/// What `themes.image` returns: a piece of the image.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeImageChunk {
    /// The image this is a piece of. When it changes between two pieces, start again.
    pub image: PublishedThemeImage,
    pub offset: u64,
    /// At most `ATTACHMENT_CHUNK_BYTES` from `offset`; empty at or past the end.
    pub data: Base64Bytes,
}
