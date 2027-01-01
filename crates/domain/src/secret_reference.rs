//! 1Password secret references: `op://vault/item/[section/]field`, with an optional query
//! (`?attribute=otp`). A reference says where a secret is; it is not one, so it may be shown.

const SCHEME: &str = "op://";

/// A text that is meant as a reference, or has to be one, and is not.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "{reference} is not a 1Password secret reference: {why}. Write op://vault/item/field; when a \
     title has unusual characters, use the item's ID instead"
)]
pub struct BadReference {
    pub reference: String,
    pub why: String,
}

/// Whether `text` is meant as a 1Password reference, well formed or not.
#[must_use]
pub fn is_reference(text: &str) -> bool {
    text.trim_start()
        .get(..SCHEME.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(SCHEME))
}

/// What 1Password allows in a vault, item, section or field named in a reference.
fn is_plain(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ')
}

/// `text` as a well-formed reference, trimmed.
///
/// # Errors
/// [`BadReference`], saying what is wrong with it.
pub fn check_reference(text: &str) -> Result<&str, BadReference> {
    let text = text.trim();
    let bad = |why: String| BadReference {
        reference: text.to_owned(),
        why,
    };
    if !is_reference(text) {
        return Err(bad(format!("it does not start with {SCHEME}")));
    }
    let rest = &text[SCHEME.len()..];
    let (path, query) = match rest.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (rest, None),
    };
    let parts: Vec<&str> = path.split('/').collect();
    let names: &[&str] = match parts.len() {
        0 | 1 => return Err(bad("it names no item and no field".to_owned())),
        2 => return Err(bad("it names no field".to_owned())),
        3 => &["vault", "item", "field"],
        4 => &["vault", "item", "section", "field"],
        _ => return Err(bad("it has too many parts".to_owned())),
    };
    for (name, part) in names.iter().zip(&parts) {
        if part.trim().is_empty() {
            return Err(bad(format!("its {name} is empty")));
        }
        if let Some(odd) = part.chars().find(|c| !is_plain(*c)) {
            return Err(bad(format!("its {name} has {odd:?} in it")));
        }
    }
    if let Some(query) = query {
        let plain = |text: &str| !text.is_empty() && text.chars().all(is_plain);
        let pairs_are_plain = query.split('&').all(|pair| {
            pair.split_once('=')
                .is_some_and(|(key, value)| plain(key) && plain(value))
        });
        if !pairs_are_plain {
            return Err(bad(
                "what follows its ? is not like attribute=otp".to_owned()
            ));
        }
    }
    Ok(text)
}

/// What to show of a saved credential: a reference as it is, and a secret masked
/// ([`crate::mask_secret`]).
#[must_use]
pub fn credential_hint(value: &str) -> String {
    match check_reference(value) {
        Ok(reference) => reference.to_owned(),
        Err(_) => crate::mask_secret(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_is_shown_whole_and_a_secret_is_not() {
        assert_eq!(
            credential_hint(" op://Work/GitHub/token\n"),
            "op://Work/GitHub/token"
        );
        // Malformed, it may be anything.
        assert_eq!(credential_hint("op://ghp_0123456789abcdef"), "op:/…cdef");
        assert_eq!(credential_hint("ghp_0123456789abcdefa3F9"), "ghp_…a3F9");
    }
}
