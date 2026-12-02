//! PKCE (RFC 7636) with S256, and the random `state` of an authorization request.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest as _, Sha256};

use crate::{OAuthError, Secret};

/// 32 random bytes as unpadded base64url: 43 characters.
fn random_token() -> Result<String, OAuthError> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| OAuthError::Random(err.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// A code verifier and its S256 challenge.
#[derive(Clone, Debug)]
pub struct Pkce {
    /// Sent only to the token endpoint, with the code.
    pub verifier: Secret,
    /// Sent in the authorize URL.
    pub challenge: String,
}

impl Pkce {
    /// A fresh verifier (43 characters of base64url from 32 random bytes, RFC 7636 § 4.1).
    ///
    /// # Errors
    /// [`OAuthError::Random`] when the OS has no randomness to give.
    pub fn new() -> Result<Self, OAuthError> {
        Ok(Self::from_verifier(random_token()?))
    }

    /// The pair for a given verifier.
    #[must_use]
    pub fn from_verifier(verifier: String) -> Self {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Self {
            verifier: Secret::new(verifier),
            challenge,
        }
    }
}

/// A fresh `state`: unguessable, checked on the callback.
///
/// # Errors
/// [`OAuthError::Random`] when the OS has no randomness to give.
pub fn random_state() -> Result<String, OAuthError> {
    random_token()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rfc_7636_appendix_b_vector() {
        let pkce = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".to_owned());
        assert_eq!(
            pkce.challenge,
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn a_fresh_verifier_is_43_url_safe_characters_and_never_repeats() -> Result<(), OAuthError> {
        let one = Pkce::new()?;
        let two = Pkce::new()?;
        assert_eq!(one.verifier.expose().len(), 43);
        assert!(
            one.verifier
                .expose()
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
        assert_ne!(one.verifier.expose(), two.verifier.expose());
        assert_ne!(random_state()?, random_state()?);
        Ok(())
    }
}
