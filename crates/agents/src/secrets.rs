//! Where `otd` keeps the secrets agent runs need: MCP server credentials today, OAuth tokens and
//! client secrets later (OT plan c95247a4).
//!
//! On macOS that is the login Keychain, as generic passwords under the service [`SERVICE`] with
//! the secret's ref (`mcp/<instance id>/<field>`) as the account. On Windows it is Credential
//! Manager, as generic credentials named `<SERVICE>/<ref>` (plan 01a291c5); a value too long for one
//! is split (`split_secrets.rs`). Linux is for development and CI only (ADR-02): the daemon there
//! refuses to save a secret rather than write one to disk. Tests use [`MemorySecretStore`]. The
//! database keeps only the ref and a masked hint.
//!
//! A [`SecretValue`] never prints: its `Debug` and `Display` are redacted, so a secret cannot reach
//! a log through a stray `?value`.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

/// The service (on Windows the start of the name) every secret of the daemon is filed under.
pub const SERVICE: &str = "dev.openthrottle.otd";

/// A secret's value. Redacted in `Debug` and `Display`; read it with [`Self::expose`].
#[derive(Clone, PartialEq, Eq)]
pub struct SecretValue(String);

impl SecretValue {
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value itself, for the one place it is used: a child's environment.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretValue(<redacted>)")
    }
}

impl fmt::Display for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Why the secret store failed.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    /// This platform has no secure store, and the daemon will not write a secret to disk.
    #[error(
        "this platform has no secure secret store, and otd will not write a secret to disk \
         (secrets are saved in the macOS Keychain or Windows Credential Manager)"
    )]
    Unsupported,
    #[error("an empty secret cannot be saved")]
    Empty,
    #[error("secret store: {0}")]
    Store(String),
}

/// Put, get and delete secrets by ref.
pub trait SecretStore: Send + Sync + fmt::Debug {
    /// Save `value` under `secret_ref`, replacing any value there.
    ///
    /// # Errors
    /// [`SecretError::Unsupported`] where secrets cannot be kept, or the store's own failure.
    fn put(&self, secret_ref: &str, value: &SecretValue) -> Result<(), SecretError>;

    /// The value under `secret_ref`; `None` when there is none.
    ///
    /// # Errors
    /// The store's own failure (a locked Keychain, a denied access).
    fn get(&self, secret_ref: &str) -> Result<Option<SecretValue>, SecretError>;

    /// Delete the value under `secret_ref`. Deleting one that is not there is not an error.
    ///
    /// # Errors
    /// The store's own failure.
    fn delete(&self, secret_ref: &str) -> Result<(), SecretError>;

    /// What a user knows this store as.
    fn name(&self) -> &'static str;

    /// Whether the store answers, by looking up a ref nothing is saved under. It writes nothing, so
    /// it does not prove that a secret can be saved.
    ///
    /// # Errors
    /// [`SecretError::Unsupported`] where secrets cannot be kept, or the store's own failure.
    fn check(&self) -> Result<(), SecretError> {
        self.get("doctor/check").map(drop)
    }
}

/// A store in this process's memory, for tests. Nothing is persisted.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    values: Mutex<HashMap<String, SecretValue>>,
}

impl MemorySecretStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, SecretValue>> {
        self.values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The refs that hold a value, sorted (for tests).
    #[must_use]
    pub fn refs(&self) -> Vec<String> {
        let mut refs: Vec<String> = self.lock().keys().cloned().collect();
        refs.sort();
        refs
    }
}

impl SecretStore for MemorySecretStore {
    fn put(&self, secret_ref: &str, value: &SecretValue) -> Result<(), SecretError> {
        if value.expose().is_empty() {
            return Err(SecretError::Empty);
        }
        self.lock().insert(secret_ref.to_owned(), value.clone());
        Ok(())
    }

    fn get(&self, secret_ref: &str) -> Result<Option<SecretValue>, SecretError> {
        Ok(self.lock().get(secret_ref).cloned())
    }

    fn delete(&self, secret_ref: &str) -> Result<(), SecretError> {
        self.lock().remove(secret_ref);
        Ok(())
    }

    fn name(&self) -> &'static str {
        "this process's memory (lost when otd stops)"
    }
}

/// The store of a platform with no secure one: nothing can be saved, so nothing is ever found.
#[derive(Debug, Default)]
pub struct RefusingSecretStore;

impl SecretStore for RefusingSecretStore {
    fn put(&self, _secret_ref: &str, _value: &SecretValue) -> Result<(), SecretError> {
        Err(SecretError::Unsupported)
    }

    fn get(&self, _secret_ref: &str) -> Result<Option<SecretValue>, SecretError> {
        Ok(None)
    }

    fn delete(&self, _secret_ref: &str) -> Result<(), SecretError> {
        Ok(())
    }

    fn name(&self) -> &'static str {
        "none"
    }

    fn check(&self) -> Result<(), SecretError> {
        Err(SecretError::Unsupported)
    }
}

/// The macOS login Keychain, as generic passwords under [`SERVICE`].
#[cfg(target_os = "macos")]
#[derive(Debug, Default)]
pub struct KeychainSecretStore;

#[cfg(target_os = "macos")]
impl KeychainSecretStore {
    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;
}

#[cfg(target_os = "macos")]
impl SecretStore for KeychainSecretStore {
    fn put(&self, secret_ref: &str, value: &SecretValue) -> Result<(), SecretError> {
        if value.expose().is_empty() {
            return Err(SecretError::Empty);
        }
        security_framework::passwords::set_generic_password(
            SERVICE,
            secret_ref,
            value.expose().as_bytes(),
        )
        .map_err(|err| SecretError::Store(err.to_string()))
    }

    fn get(&self, secret_ref: &str) -> Result<Option<SecretValue>, SecretError> {
        match security_framework::passwords::get_generic_password(SERVICE, secret_ref) {
            Ok(bytes) => String::from_utf8(bytes)
                .map(|text| Some(SecretValue(text)))
                .map_err(|_| SecretError::Store(format!("{secret_ref} is not UTF-8"))),
            Err(err) if err.code() == Self::NOT_FOUND => Ok(None),
            Err(err) => Err(SecretError::Store(err.to_string())),
        }
    }

    fn delete(&self, secret_ref: &str) -> Result<(), SecretError> {
        match security_framework::passwords::delete_generic_password(SERVICE, secret_ref) {
            Ok(()) => Ok(()),
            Err(err) if err.code() == Self::NOT_FOUND => Ok(()),
            Err(err) => Err(SecretError::Store(err.to_string())),
        }
    }

    fn name(&self) -> &'static str {
        "macOS Keychain"
    }
}

/// The daemon's store on this platform: the Keychain on macOS, Credential Manager on Windows, a
/// refusing store elsewhere.
#[must_use]
pub fn platform_store() -> Arc<dyn SecretStore> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(KeychainSecretStore)
    }
    #[cfg(windows)]
    {
        Arc::new(crate::split_secrets::SplitSecretStore::new(
            crate::split_secrets::CredentialManager,
        ))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Arc::new(RefusingSecretStore)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_never_prints() {
        let value = SecretValue::new("ghp_supersecret");
        assert!(!format!("{value:?}").contains("supersecret"));
        assert!(!format!("{value}").contains("supersecret"));
        assert_eq!(value.expose(), "ghp_supersecret");
    }

    #[test]
    fn memory_round_trips_and_deletes() -> Result<(), SecretError> {
        let store = MemorySecretStore::new();
        store.put("mcp/x/env:A", &SecretValue::new("one"))?;
        store.put("mcp/x/env:A", &SecretValue::new("two"))?;
        assert_eq!(
            store.get("mcp/x/env:A")?.map(|v| v.expose().to_owned()),
            Some("two".to_owned())
        );
        store.delete("mcp/x/env:A")?;
        store.delete("mcp/x/env:A")?;
        assert!(store.get("mcp/x/env:A")?.is_none());
        assert!(matches!(
            store.put("r", &SecretValue::new("")),
            Err(SecretError::Empty)
        ));
        Ok(())
    }

    #[test]
    fn the_refusing_store_saves_nothing() -> Result<(), SecretError> {
        let store = RefusingSecretStore;
        assert!(matches!(
            store.put("r", &SecretValue::new("v")),
            Err(SecretError::Unsupported)
        ));
        assert!(store.get("r")?.is_none());
        assert!(matches!(store.check(), Err(SecretError::Unsupported)));
        assert!(MemorySecretStore::new().check().is_ok());
        Ok(())
    }
}
