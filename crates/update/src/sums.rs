use std::collections::HashMap;

use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};

/// The release signing key's public half (`keys/update.pub`), made by `minisign -G`. The matching
/// secret key signs each release's `SHA256SUMS` in CI.
pub const PUBLIC_KEY: &str = include_str!("../../../keys/update.pub");

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum VerifyError {
    #[error("the public key is not valid: {0}")]
    BadKey(String),
    #[error("SHA256SUMS.sig is not a signature: {0}")]
    BadSignatureFile(String),
    #[error("SHA256SUMS.sig does not match SHA256SUMS: {0}")]
    BadSignature(String),
    #[error("SHA256SUMS is not text in the `<sha256>  <name>` form")]
    BadSums,
    #[error("SHA256SUMS has no entry for {0}")]
    Unlisted(String),
}

/// A `SHA256SUMS` whose signature was verified: file name to lower-case hex SHA-256.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sums(HashMap<String, String>);

impl Sums {
    /// Verify `sig` (a minisign signature file) over `sums` with `public_key` (a minisign public key
    /// file's text), then parse it. Nothing is parsed from text that failed the check.
    pub fn verify(sums: &[u8], sig: &str, public_key: &str) -> Result<Self, VerifyError> {
        let key = PublicKey::decode(public_key).map_err(|e| VerifyError::BadKey(e.to_string()))?;
        let sig =
            Signature::decode(sig).map_err(|e| VerifyError::BadSignatureFile(e.to_string()))?;
        key.verify(sums, &sig, false)
            .map_err(|e| VerifyError::BadSignature(e.to_string()))?;
        Self::parse(sums)
    }

    fn parse(sums: &[u8]) -> Result<Self, VerifyError> {
        let text = std::str::from_utf8(sums).map_err(|_| VerifyError::BadSums)?;
        let mut map = HashMap::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let (hash, name) = line.split_once(' ').ok_or(VerifyError::BadSums)?;
            // `sha256sum` writes `<hash>  <name>` (text) or `<hash> *<name>` (binary).
            let name = name.trim_start_matches([' ', '*']);
            if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) || name.is_empty() {
                return Err(VerifyError::BadSums);
            }
            map.insert(name.to_owned(), hash.to_ascii_lowercase());
        }
        Ok(Self(map))
    }

    /// The hex SHA-256 listed for `name`.
    pub fn hash_of(&self, name: &str) -> Result<&str, VerifyError> {
        self.0
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| VerifyError::Unlisted(name.to_owned()))
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
