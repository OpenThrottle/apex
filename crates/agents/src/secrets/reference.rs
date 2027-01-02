//! A [`ot_api::domain::secret_reference`] that is ready to be read.

use ot_api::domain::secret_reference::check_reference;
pub use ot_api::domain::secret_reference::is_reference;

use super::SecretError;

/// A well-formed reference, ready to be one argument of `op read`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Reference(String);

impl Reference {
    /// Read `text` as a reference.
    ///
    /// # Errors
    /// [`SecretError::BadReference`], saying what is wrong with it.
    pub(super) fn parse(text: &str) -> Result<Self, SecretError> {
        Ok(Self(check_reference(text)?.to_owned()))
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether it reads a one-time code, which is stale within seconds.
    pub(super) fn is_one_time_code(&self) -> bool {
        self.0.split_once('?').is_some_and(|(_, query)| {
            query.split('&').any(|pair| {
                pair.split_once('=').is_some_and(|(key, value)| {
                    (key.eq_ignore_ascii_case("attribute") || key.eq_ignore_ascii_case("attr"))
                        && (value.eq_ignore_ascii_case("otp") || value.eq_ignore_ascii_case("totp"))
                })
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_has_a_vault_an_item_and_a_field() -> Result<(), SecretError> {
        for text in [
            "op://Private/GitHub/token",
            "op://Private/Git Hub/API keys/token",
            "OP://Private/abcdefghijklmnopqrstuvwxyz/one-time password?attribute=otp",
            "op://dev/ssh.key/private key?ssh-format=openssh",
        ] {
            assert_eq!(Reference::parse(text)?.as_str(), text);
            assert!(is_reference(text));
        }
        assert_eq!(Reference::parse(" op://a/b/c\n")?.as_str(), "op://a/b/c");
        assert!(!is_reference("ghp_0123456789"));
        assert!(!is_reference("öp://"));
        Ok(())
    }

    #[test]
    fn a_malformed_one_says_what_is_wrong_and_that_an_id_works() {
        for (text, why) in [
            ("op://", "names no item"),
            ("op://Private/GitHub", "names no field"),
            ("op://Private//token", "item is empty"),
            ("op://Private/a/b/c/d", "too many parts"),
            ("op://Private/R&D (old)/token", "item has '&'"),
            ("op://Private/Git\nHub/token", "item has '\\n'"),
            ("op://Private/GitHub/token?otp", "attribute=otp"),
        ] {
            let err = match Reference::parse(text) {
                Ok(_) => panic!("{text} was accepted"),
                Err(err) => err.to_string(),
            };
            assert!(err.contains(why), "{text}: {err}");
            assert!(err.contains("item's ID"), "{text}: {err}");
        }
    }

    #[test]
    fn a_one_time_code_is_known_by_its_attribute() -> Result<(), SecretError> {
        assert!(Reference::parse("op://a/b/c?attribute=otp")?.is_one_time_code());
        assert!(Reference::parse("op://a/b/c?attr=TOTP")?.is_one_time_code());
        assert!(!Reference::parse("op://a/b/otp?attribute=type")?.is_one_time_code());
        Ok(())
    }
}
