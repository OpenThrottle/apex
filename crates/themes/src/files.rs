//! How a folder of themes names its files, for the user's own themes and for the ones `otd` publishes:
//! `<id>.json`, with its background image beside it under the same base name.

use std::path::Path;

/// The largest image file, in bytes.
pub const MAX_THEME_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// How much of an id a number is put after, so the whole still fits in one.
const NUMBERED_ID_STEM: usize = 48;

/// The extensions looked for beside a theme, in the order they win.
const EXTENSIONS: [&str; 4] = ["jpg", "jpeg", "png", "webp"];

/// The file of the theme `id`.
#[must_use]
pub fn file_name(id: &str) -> String {
    format!("{id}.json")
}

/// `id`, or with the first number after it that is not `taken`.
#[must_use]
pub fn free_id(id: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut free = id.to_owned();
    let mut number = 2_u32;
    // Ids are ASCII, so any length is a character boundary.
    let stem = id[..id.len().min(NUMBERED_ID_STEM)].trim_end_matches('-');
    while taken(&free) {
        free = format!("{stem}-{number}");
        number += 1;
    }
    free
}

/// `dusk.json` with another extension.
#[must_use]
pub fn with_extension(file: &str, extension: &str) -> String {
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    format!("{stem}.{extension}")
}

/// Which of `names` are images of the theme in `file`, the one it uses first.
#[must_use]
pub fn images_of<'a>(names: &'a [String], file: &str) -> Vec<&'a String> {
    let mut images: Vec<&String> = names
        .iter()
        .filter(|name| is_image_of(name, file))
        .collect();
    images.sort_by_key(|name| (image_rank(name), name.as_str()));
    images
}

/// Whether a file of the folder is meant as a theme.
#[must_use]
pub fn is_theme(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
}

/// Whether `file` can be the image of the theme in `theme_file`, both names in one folder.
#[must_use]
pub fn is_image_of(file: &str, theme_file: &str) -> bool {
    let (Some((stem, extension)), Some((theme, _))) =
        (file.rsplit_once('.'), theme_file.rsplit_once('.'))
    else {
        return false;
    };
    // As the file systems of macOS and Windows compare names.
    stem.eq_ignore_ascii_case(theme) && rank(extension).is_some()
}

/// The place of an image's name among several of one theme: the least is used.
#[must_use]
pub fn image_rank(file: &str) -> Option<usize> {
    rank(file.rsplit_once('.')?.1)
}

fn rank(extension: &str) -> Option<usize> {
    EXTENSIONS
        .iter()
        .position(|known| extension.eq_ignore_ascii_case(known))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_belongs_to_the_theme_with_its_base_name() {
        assert!(is_image_of("dusk.JPG", "dusk.json"));
        assert!(is_image_of("Late.Dusk.webp", "Late.Dusk.json"));
        for other in ["dusk.gif", "dusk-2.jpg", "dusk", "dusk.json", "jpg"] {
            assert!(!is_image_of(other, "dusk.json"), "{other}");
        }
    }
}
