//! Projects: named groups of repositories that plans belong to (ADR-25).

use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use crate::{AttachmentMime, Patch, ProjectId, UnixMillis};

/// The largest avatar the daemon stores (ADR-25); clients downscale to about 256 px first.
pub const MAX_AVATAR_BYTES: usize = 512 * 1024;

/// Set in the `avatar_version` of an image read from a repository's `.openthrottle/project.json`
/// (plan 01a2bf50), whose other bits come from the image itself. An uploaded avatar's version is a
/// counter from 1 that never gets here, so the two cannot be taken for each other.
const FILE_AVATAR_VERSION: u32 = 1 << 31;

/// The `avatar_version` of a repository's icon, from a hash of its bytes. The same image has the
/// same version again after another one, unlike an uploaded avatar.
#[must_use]
pub const fn file_avatar_version(hash: u32) -> u32 {
    hash | FILE_AVATAR_VERSION
}

/// A project: a name, a badge (avatar, or abbreviation on a colour) and its repositories (which the
/// store joins in separately).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub description: Option<String>,
    /// Stored only when the user pinned one; otherwise derived from the name
    /// ([`Project::effective_abbreviation`]), so a rename updates the badge.
    pub abbreviation: Option<Abbreviation>,
    pub color: ProjectColor,
    /// `None` when there is no avatar. Otherwise a version that changes each time the avatar does
    /// (and never repeats, even across a clear), so lists never inline bytes and clients cache by
    /// (id, version). otd also serves the image its only repository's `project.json` names here,
    /// when there is no uploaded one: see [`Project::avatar_from_file`].
    pub avatar_version: Option<u32>,
    /// A short instruction for how generated thread titles read, for threads whose first checkout
    /// is in this project. Set, it replaces the global title style.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_style: Option<String>,
    /// What the user wants in generated commit messages and pull request text. Set, it replaces
    /// the global instructions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_instructions: Option<String>,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
    /// When the user pinned it: pinned projects come first wherever a project is picked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_at: Option<UnixMillis>,
    /// Hidden from lists and pickers when set; its threads, plans, settings and automations are not
    /// touched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<UnixMillis>,
}

/// The longest title style, in characters (global or a project's).
pub const MAX_TITLE_STYLE: usize = 300;

/// The longest commit and pull request instructions, in characters (global or a project's).
pub const MAX_COMMIT_INSTRUCTIONS: usize = 1000;

impl Project {
    /// Whether the avatar is the icon of the project's only repository, not an uploaded image.
    #[must_use]
    pub fn avatar_from_file(&self) -> bool {
        self.avatar_version
            .is_some_and(|version| version >= FILE_AVATAR_VERSION)
    }

    /// The abbreviation the badge shows: the pinned one, else one derived from the name.
    #[must_use]
    pub fn effective_abbreviation(&self) -> Abbreviation {
        self.abbreviation
            .clone()
            .unwrap_or_else(|| derive_abbreviation(&self.name))
    }
}

/// What a caller supplies to create a project. The id is optional so the v1 importer can keep v1's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewProject {
    #[serde(default)]
    pub id: Option<ProjectId>,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// Pin an abbreviation; `None` derives it from the name.
    #[serde(default)]
    pub abbreviation: Option<Abbreviation>,
    /// `None` picks one from the palette, seeded by the id ([`project_color_for`]).
    #[serde(default)]
    pub color: Option<ProjectColor>,
}

/// A partial update. A `None` or [`Patch::Keep`] field is left alone; [`Patch::Clear`] on the
/// abbreviation un-pins it, so it is derived from the name again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPatch {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub description: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub abbreviation: Patch<Abbreviation>,
    #[serde(default)]
    pub color: Option<ProjectColor>,
    /// [`Patch::Clear`] returns the project's threads to the global title style.
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub title_style: Patch<String>,
    /// [`Patch::Clear`] returns the project to the global commit and pull request instructions.
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub commit_instructions: Patch<String>,
}

/// A text value that is not valid for the type it was parsed as.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ProjectValueError(String);

/// `#RRGGBB`, sRGB. Parsing accepts either case and stores upper case, so equal colours compare
/// equal.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProjectColor(String);

impl ProjectColor {
    /// The `#RRGGBB` text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The red, green and blue bytes.
    #[must_use]
    pub fn rgb(&self) -> (u8, u8, u8) {
        let byte = |i: usize| {
            self.0
                .get(i..i + 2)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                .unwrap_or_default()
        };
        (byte(1), byte(3), byte(5))
    }
}

impl FromStr for ProjectColor {
    type Err = ProjectValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let valid =
            s.len() == 7 && s.starts_with('#') && s.bytes().skip(1).all(|b| b.is_ascii_hexdigit());
        if valid {
            Ok(Self(s.to_ascii_uppercase()))
        } else {
            Err(ProjectValueError(format!(
                "invalid color {s:?}: use #RRGGBB, six hex digits after a #"
            )))
        }
    }
}

impl TryFrom<String> for ProjectColor {
    type Error = ProjectValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<ProjectColor> for String {
    fn from(color: ProjectColor) -> Self {
        color.0
    }
}

impl fmt::Display for ProjectColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A badge abbreviation: 1 to 3 of `A-Z` and `0-9`. Parsing upper-cases ASCII letters, so "oa" is
/// "OA"; anything else outside the set is refused.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Abbreviation(String);

impl Abbreviation {
    /// The longest abbreviation.
    pub const MAX_LEN: usize = 3;

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Abbreviation {
    type Err = ProjectValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let upper = s.to_ascii_uppercase();
        let valid = (1..=Self::MAX_LEN).contains(&upper.len())
            && upper
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
        if valid {
            Ok(Self(upper))
        } else {
            Err(ProjectValueError(format!(
                "invalid abbreviation {s:?}: use 1 to 3 letters or digits (A-Z, 0-9)"
            )))
        }
    }
}

impl TryFrom<String> for Abbreviation {
    type Error = ProjectValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<Abbreviation> for String {
    fn from(abbreviation: Abbreviation) -> Self {
        abbreviation.0
    }
}

impl fmt::Display for Abbreviation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a project with nothing usable in its name shows ("P" for project).
const FALLBACK_ABBREVIATION: &str = "P";

/// The abbreviation a name derives to.
///
/// Words are runs of alphanumerics. With several words it is the initials of the first three
/// ("OpenThrottle Apex" is "OA"); with one it is the first two characters ("Apex" is "AP"). Only
/// ASCII letters and digits count, so a non-ASCII character is skipped (a word that starts with
/// one contributes nothing); a name with none left is "P".
#[must_use]
pub fn derive_abbreviation(name: &str) -> Abbreviation {
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let ascii_alnum = |c: &char| c.is_ascii_alphanumeric();
    let derived: String = if let [word] = words.as_slice() {
        word.chars()
            .filter(ascii_alnum)
            .take(2)
            .map(|c| c.to_ascii_uppercase())
            .collect()
    } else {
        words
            .iter()
            .filter_map(|word| word.chars().next().filter(ascii_alnum))
            .take(Abbreviation::MAX_LEN)
            .map(|c| c.to_ascii_uppercase())
            .collect()
    };
    let text = if derived.is_empty() {
        FALLBACK_ABBREVIATION
    } else {
        &derived
    };
    Abbreviation(text.to_owned())
}

/// The image types an avatar may have; stored as the MIME text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AvatarMime {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/webp")]
    Webp,
}

impl AvatarMime {
    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }

    /// The type `bytes` have by their magic number; `None` for anything an avatar may not be.
    #[must_use]
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        match AttachmentMime::sniff(bytes)? {
            AttachmentMime::Png => Some(Self::Png),
            AttachmentMime::Jpeg => Some(Self::Jpeg),
            AttachmentMime::Webp => Some(Self::Webp),
            AttachmentMime::Gif | AttachmentMime::Text | AttachmentMime::File => None,
        }
    }
}

impl FromStr for AvatarMime {
    type Err = ProjectValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [Self::Png, Self::Jpeg, Self::Webp]
            .into_iter()
            .find(|mime| mime.as_str() == s)
            .ok_or_else(|| {
                ProjectValueError(format!(
                    "unsupported avatar type {s:?}: use image/png, image/jpeg or image/webp"
                ))
            })
    }
}

impl fmt::Display for AvatarMime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The design tokens file, the one source of the palette's hexes (`[project-palette]`). It is read
/// here, not through `ot-design-tokens`, because `ot-domain` is a leaf crate that the layering
/// (`cargo xtask check-boundaries`) does not let depend on it.
const TOKENS: &str = include_str!("../../design-tokens/tokens.toml");

#[derive(Deserialize)]
struct TokenFile {
    #[serde(rename = "project-palette")]
    palette: PaletteTable,
}

#[derive(Deserialize)]
struct PaletteTable {
    colors: Vec<ProjectColor>,
}

static PALETTE: LazyLock<Vec<ProjectColor>> = LazyLock::new(|| {
    toml::from_str::<TokenFile>(TOKENS)
        .map(|file| file.palette.colors)
        .unwrap_or_default()
});

/// Used only if the palette cannot be read, which the tests rule out.
const FALLBACK_COLOR: &str = "#3949AB";

/// The curated palette, in the order of `tokens.toml`.
#[must_use]
pub fn project_palette() -> &'static [ProjectColor] {
    &PALETTE
}

/// FNV-1a, 64 bit: written out so the pick is the same on every Rust version and platform (std's
/// `DefaultHasher` promises neither).
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// A palette colour chosen by `seed` (a project's id as text): the same seed always gives the same
/// colour, so re-importing v1 projects (ADR-18) reproduces them.
#[must_use]
pub fn project_color_for(seed: &str) -> ProjectColor {
    let palette = project_palette();
    let picked = u64::try_from(palette.len())
        .ok()
        .filter(|len| *len > 0)
        .and_then(|len| usize::try_from(fnv1a(seed.as_bytes()) % len).ok())
        .and_then(|index| palette.get(index));
    picked
        .cloned()
        .unwrap_or_else(|| ProjectColor(FALLBACK_COLOR.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn abbr(name: &str) -> String {
        derive_abbreviation(name).to_string()
    }

    #[test]
    fn a_single_word_gives_its_first_two_characters() {
        assert_eq!(abbr("Apex"), "AP");
        assert_eq!(abbr("apex"), "AP");
        assert_eq!(abbr("X"), "X");
        assert_eq!(abbr("OpenThrottle"), "OP");
    }

    #[test]
    fn many_words_give_up_to_three_initials() {
        assert_eq!(abbr("OpenThrottle Apex"), "OA");
        assert_eq!(abbr("my cool project"), "MCP");
        assert_eq!(abbr("one two three four five"), "OTT");
        assert_eq!(abbr("  web--app / server "), "WAS");
    }

    #[test]
    fn non_ascii_is_skipped_and_an_empty_result_falls_back() {
        assert_eq!(abbr("Éclair"), "CL");
        assert_eq!(abbr("Écran Apex"), "A");
        assert_eq!(abbr("日本語"), "P");
        assert_eq!(abbr("日本 Tools"), "T");
        assert_eq!(abbr(""), "P");
        assert_eq!(abbr("---"), "P");
    }

    #[test]
    fn digits_count() {
        assert_eq!(abbr("2048"), "20");
        assert_eq!(abbr("Project 2"), "P2");
        assert_eq!(abbr("3 7 9 11"), "379");
    }

    #[test]
    fn every_derived_abbreviation_is_valid() {
        for name in ["Apex", "日本語", "a b c d", "", "ÉÉ ÉÉ", "9 lives"] {
            let derived = derive_abbreviation(name);
            assert_eq!(
                derived.as_str().parse::<Abbreviation>().as_ref(),
                Ok(&derived)
            );
        }
    }

    #[test]
    fn an_abbreviation_is_one_to_three_of_a_z_and_0_9() {
        for ok in ["A", "ab", "A1", "Z99", "007"] {
            assert!(ok.parse::<Abbreviation>().is_ok(), "{ok}");
        }
        assert_eq!(
            "ab".parse::<Abbreviation>().map(|a| a.to_string()),
            Ok("AB".to_owned())
        );
        for bad in ["", "ABCD", "A B", "É", "A-", "日本"] {
            assert!(bad.parse::<Abbreviation>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_effective_abbreviation_follows_the_name_until_pinned() -> Result<(), ProjectValueError> {
        let mut project = Project {
            id: ProjectId::new_v7(),
            name: "OpenThrottle Apex".to_owned(),
            description: None,
            abbreviation: None,
            color: project_color_for("x"),
            avatar_version: None,
            title_style: None,
            commit_instructions: None,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
            pinned_at: None,
            archived_at: None,
        };
        assert_eq!(project.effective_abbreviation().as_str(), "OA");
        project.name = "Zed Max".to_owned();
        assert_eq!(project.effective_abbreviation().as_str(), "ZM");
        project.abbreviation = Some("QQ".parse()?);
        assert_eq!(project.effective_abbreviation().as_str(), "QQ");
        Ok(())
    }

    #[test]
    fn colors_parse_as_rrggbb_and_normalize_to_upper_case() -> Result<(), ProjectValueError> {
        let color: ProjectColor = "#1565c0".parse()?;
        assert_eq!(color.as_str(), "#1565C0");
        assert_eq!(color.rgb(), (0x15, 0x65, 0xC0));
        assert_eq!(color, "#1565C0".parse()?);
        for bad in [
            "",
            "1565C0",
            "#1565C",
            "#1565C00",
            "#GGGGGG",
            "#12 456",
            "red",
            "#１２３４５６",
        ] {
            assert!(bad.parse::<ProjectColor>().is_err(), "{bad:?}");
        }
        Ok(())
    }

    #[test]
    fn colors_and_abbreviations_validate_on_the_wire() -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::to_string(
                &"#abcdef"
                    .parse::<ProjectColor>()
                    .map_err(serde::de::Error::custom)?
            )?,
            "\"#ABCDEF\""
        );
        assert!(serde_json::from_str::<ProjectColor>("\"nope\"").is_err());
        assert!(serde_json::from_str::<Abbreviation>("\"TOOLONG\"").is_err());
        let patch: ProjectPatch = serde_json::from_str(r#"{"abbreviation":null}"#)?;
        assert_eq!(patch.abbreviation, Patch::Clear);
        Ok(())
    }

    #[test]
    fn a_files_avatar_version_is_never_an_uploads() {
        for hash in [0, 1, u32::MAX] {
            assert!(file_avatar_version(hash) > u32::MAX / 2);
        }
        assert_ne!(file_avatar_version(1), file_avatar_version(2));
    }

    #[test]
    fn avatar_mimes_round_trip_and_refuse_others() {
        for mime in [AvatarMime::Png, AvatarMime::Jpeg, AvatarMime::Webp] {
            assert_eq!(mime.as_str().parse(), Ok(mime));
        }
        assert!("image/gif".parse::<AvatarMime>().is_err());
        assert!("image/svg+xml".parse::<AvatarMime>().is_err());
    }

    #[test]
    fn the_palette_has_twelve_distinct_colors() {
        let palette = project_palette();
        assert_eq!(palette.len(), 12);
        let mut seen: Vec<&ProjectColor> = palette.iter().collect();
        seen.sort_by_key(|color| color.as_str());
        seen.dedup();
        assert_eq!(seen.len(), 12);
    }

    /// WCAG relative luminance and contrast ratio.
    fn luminance(color: &ProjectColor) -> f64 {
        let (r, g, b) = color.rgb();
        let channel = |value: u8| {
            let c = f64::from(value) / 255.0;
            if c <= 0.039_28 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
    }

    fn contrast(a: &ProjectColor, b: &ProjectColor) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn white_text_is_readable_on_every_palette_color_in_both_appearances()
    -> Result<(), ProjectValueError> {
        #[derive(Deserialize)]
        struct Surface {
            dark: ProjectColor,
        }
        #[derive(Deserialize)]
        struct Colors {
            surface: Surface,
        }
        #[derive(Deserialize)]
        struct File {
            color: Colors,
        }
        let dark_surface = toml::from_str::<File>(TOKENS)
            .map_err(|err| ProjectValueError(err.to_string()))?
            .color
            .surface
            .dark;
        let white: ProjectColor = "#FFFFFF".parse()?;
        for color in project_palette() {
            // Text: the AA ratio for normal-size text. The badge reads the same in both modes
            // because the hex is stored, so it is the same pixels either way.
            assert!(contrast(color, &white) >= 4.5, "{color} vs white text");
            // The badge itself must stand out from the dark surface it sits on.
            assert!(
                contrast(color, &dark_surface) >= 2.0,
                "{color} vs dark surface"
            );
        }
        Ok(())
    }

    /// Plan 9be2c046 decision 8: the project palette is unchanged, so every colour theme's dark
    /// surface must still let its badges stand out (>= 2:1), not only the base surface.
    #[test]
    fn project_colours_stand_out_from_every_palettes_dark_surface() -> Result<(), ProjectValueError>
    {
        #[derive(Deserialize)]
        struct Surface {
            dark: ProjectColor,
        }
        #[derive(Deserialize)]
        struct Colors {
            surface: Surface,
        }
        #[derive(Deserialize)]
        struct Palette {
            color: Colors,
        }
        #[derive(Deserialize)]
        struct File {
            palette: std::collections::BTreeMap<String, Palette>,
        }
        let file: File =
            toml::from_str(TOKENS).map_err(|err| ProjectValueError(err.to_string()))?;
        assert!(file.palette.len() >= 11, "the palettes were not read");
        let mut failures = Vec::new();
        for (id, palette) in &file.palette {
            for color in project_palette() {
                let ratio = contrast(color, &palette.color.surface.dark);
                if ratio < 2.0 {
                    failures.push(format!(
                        "{color} vs {id} dark surface {}: {ratio:.2}:1",
                        palette.color.surface.dark
                    ));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        Ok(())
    }

    #[test]
    fn the_seeded_pick_is_stable() {
        // Pinned values: if these change, every project's default colour changes with them, and
        // a re-run of the v1 import would recolour projects.
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(project_color_for("a").as_str(), "#2E7D32");
        let id = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8";
        assert_eq!(project_color_for(id), project_color_for(id));
        assert_eq!(project_color_for(id).as_str(), "#2E7D32");
    }

    #[test]
    fn the_pick_spreads_across_the_palette() {
        let by_seed: std::collections::HashSet<_> = (0..200)
            .map(|n| project_color_for(&format!("seed-{n}")).to_string())
            .collect();
        assert!(by_seed.len() >= 10, "{}", by_seed.len());
    }
}
