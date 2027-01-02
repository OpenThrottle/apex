//! A secret the user gave a thread, kept in a private file for its shell commands (plan 01a2c5bb).

use serde::{Deserialize, Serialize};

use crate::{ChatId, ChatSecretId, UnixMillis};

/// How long a secret's file is kept at most: 24 hours.
pub const SECRET_FILE_LIFE_MS: i64 = 24 * 60 * 60 * 1000;
/// A value with fewer characters than this is not removed from what otd stores: it would be found
/// all over ordinary text.
pub const MIN_SCRUBBED_CHARS: usize = 8;
/// The longest value a secret may have, in bytes.
pub const MAX_SECRET_BYTES: usize = 32 * 1024;
/// The longest name a secret may have.
pub const MAX_SECRET_NAME: usize = 64;

/// A secret's file, or the record that there was one. Never holds the value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSecretFile {
    pub id: ChatSecretId,
    pub chat_id: ChatId,
    /// Also the file's name.
    pub name: String,
    pub path: String,
    pub created_at: UnixMillis,
    /// When the file is deleted, if nothing deletes it sooner.
    pub expires_at: UnixMillis,
    /// When the file was deleted.
    pub removed_at: Option<UnixMillis>,
}

/// What a message says for a secret the user put in the file at `path`.
#[must_use]
pub fn secret_file_reference(name: &str, path: &str) -> String {
    format!("Secret {name}: read it from the private file `{path}`, and never print it.")
}

/// Whether `name` can name a secret and its file: ASCII letters, digits and `_`.
#[must_use]
pub fn is_secret_name(name: &str) -> bool {
    (1..=MAX_SECRET_NAME).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `text` as a secret's name: as it is when it can be one, else with `_` for each run of characters a
/// name cannot have. `None` when nothing is left of it.
#[must_use]
pub fn corrected_secret_name(text: &str) -> Option<String> {
    let text = text.trim();
    if is_secret_name(text) {
        return Some(text.to_owned());
    }
    let words: Vec<&str> = text
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .collect();
    let mut name = words.join("_");
    name.truncate(MAX_SECRET_NAME);
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_letters_digits_and_underscores() {
        for good in ["GITHUB_TOKEN", "k2", "_"] {
            assert!(is_secret_name(good), "{good}");
        }
        let long = "a".repeat(MAX_SECRET_NAME + 1);
        for bad in ["", "..", "a/b", "a b", "a-b", ".env", "caf\u{e9}", &long] {
            assert!(!is_secret_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_name_that_cannot_be_one_is_corrected() {
        let corrected = |text: &str| corrected_secret_name(text);
        for (text, name) in [
            (" GITHUB_TOKEN ", "GITHUB_TOKEN"),
            ("_", "_"),
            ("stripe-key", "stripe_key"),
            ("Stripe  API key!", "Stripe_API_key"),
            ("../.env", "env"),
            ("caf\u{e9} key", "caf_key"),
        ] {
            assert_eq!(corrected(text).as_deref(), Some(name), "{text}");
        }
        assert_eq!(corrected(" -!"), None);
        let long = corrected(&"a-".repeat(MAX_SECRET_NAME));
        assert!(long.is_some_and(|name| is_secret_name(&name)));
    }
}
