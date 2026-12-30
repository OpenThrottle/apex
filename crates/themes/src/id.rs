//! Theme ids: slugs that never collide with a built-in palette or an appearance.

use crate::TOKENS;

/// The longest slug, before [`SUFFIX`].
const MAX_SLUG: usize = 64;
/// What a reserved slug gets, so a theme named Dracula is `dracula-theme`.
const SUFFIX: &str = "-theme";

/// Whether `id` means something else: a built-in palette, or `system`, `light` or `dark`.
#[must_use]
pub fn is_reserved_id(id: &str) -> bool {
    matches!(id, "system" | "light" | "dark") || is_built_in(id)
}

/// Whether `id` is a palette that comes with the app.
#[must_use]
pub fn is_built_in(id: &str) -> bool {
    TOKENS.palette(id).is_some()
}

/// The id of a theme called `name`: `a-z`, `0-9` and single dashes, never empty or reserved. Two
/// names can share an id; the caller keeps its ids apart.
#[must_use]
pub fn id_for_name(name: &str) -> String {
    let mut id = String::new();
    for c in name.chars() {
        if id.len() >= MAX_SLUG {
            break;
        }
        if c.is_ascii_alphanumeric() {
            id.push(c.to_ascii_lowercase());
        } else if !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
    }
    id.truncate(id.trim_end_matches('-').len());
    if id.is_empty() {
        id.push_str("theme");
    }
    while is_reserved_id(&id) {
        id.push_str(SUFFIX);
    }
    id
}

/// The id of a theme kept in `file_name`, which may end in `.json`.
#[must_use]
pub fn id_for_file(file_name: &str) -> String {
    let stem = match file_name.rsplit_once('.') {
        Some((stem, extension)) if extension.eq_ignore_ascii_case("json") => stem,
        _ => file_name,
    };
    id_for_name(stem)
}
