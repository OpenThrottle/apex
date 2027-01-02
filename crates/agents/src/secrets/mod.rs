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
//! A saved value may instead be a 1Password reference (`op://vault/item/field`, plan 01a2c5bb):
//! [`OnePasswordStore`] wraps the platform's store, keeps references in a file on every OS and
//! resolves them on `get`. That runs `op` and can take seconds, so call `get` through [`blocking`]
//! from async code, and [`SecretStore::status`] to ask only whether a secret is saved.
//!
//! A [`SecretValue`] never prints: its `Debug` and `Display` are redacted, so a secret cannot reach
//! a log through a stray `?value`.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use ot_api::SecretCheckProblem;

mod connection;
mod one_password;
mod op;
mod reference;

pub use one_password::{OnePasswordStore, REFERENCES_FILE};
pub use op::OpCli;
pub use reference::is_reference;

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

/// Why the secret store failed. Never holds a secret's value or what `op` printed.
#[derive(Clone, Debug, thiserror::Error)]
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
    #[error(transparent)]
    BadReference(#[from] ot_api::domain::secret_reference::BadReference),
    #[error(
        "1Password's command-line tool (op) is not installed, or not on the PATH agents get: \
         install it from https://developer.1password.com/docs/cli"
    )]
    OpNotInstalled,
    #[error(
        "1Password is locked or signed out: unlock its app, with its Developer setting Integrate \
         with 1Password CLI on, and try again"
    )]
    OpSignedOut,
    /// A service account's or a Connect server's token does not work.
    #[error("1Password refused the {whose} token: it is wrong, expired or revoked")]
    OpTokenRefused { whose: &'static str },
    /// Nothing can be read with the connection settings as they are.
    #[error("1Password is not set up right: {why}")]
    OpUnusable { why: String },
    #[error("1Password has no {reference}: check its vault, item and field")]
    OpNotFound { reference: String },
    #[error("1Password did not answer within {seconds} seconds for {reference}")]
    OpTimedOut { reference: String, seconds: u64 },
    #[error("1Password could not read {reference}: {why}")]
    OpFailed { reference: String, why: String },
}

impl SecretError {
    /// What kept a reference from being read.
    #[must_use]
    pub const fn check_problem(&self) -> SecretCheckProblem {
        match self {
            Self::BadReference(_) => SecretCheckProblem::Malformed,
            Self::OpNotFound { .. } => SecretCheckProblem::NotFound,
            _ => SecretCheckProblem::Unavailable,
        }
    }
}

/// What is saved under a ref, without its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretStatus {
    Missing,
    /// A secret itself.
    Value,
    /// A 1Password reference, as it was saved: `op://…`, or a login's JSON whose token is one.
    Reference(String),
}

impl SecretStatus {
    #[must_use]
    pub fn is_saved(&self) -> bool {
        *self != Self::Missing
    }

    /// The reference, when what is saved is one and not a login that holds one.
    #[must_use]
    pub fn reference(&self) -> Option<&str> {
        match self {
            Self::Reference(text) if is_reference(text) => Some(text),
            _ => None,
        }
    }
}

/// Put, get and delete secrets by ref.
pub trait SecretStore: Send + Sync + fmt::Debug {
    /// Save `value` under `secret_ref`, replacing any value there.
    ///
    /// # Errors
    /// [`SecretError::Unsupported`] where secrets cannot be kept, or the store's own failure.
    fn put(&self, secret_ref: &str, value: &SecretValue) -> Result<(), SecretError>;

    /// The value under `secret_ref`; `None` when there is none. May run `op` and wait for the user
    /// to unlock 1Password: never call it on an async runtime's thread ([`blocking`]).
    ///
    /// # Errors
    /// The store's own failure (a locked Keychain, a denied access), or why a reference could not
    /// be resolved.
    fn get(&self, secret_ref: &str) -> Result<Option<SecretValue>, SecretError>;

    /// Whether anything is saved under `secret_ref`, and whether it is a reference. Never runs `op`.
    ///
    /// # Errors
    /// The store's own failure.
    fn status(&self, secret_ref: &str) -> Result<SecretStatus, SecretError>;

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

/// Run `f`, which reads `store`, on a thread that may block.
///
/// # Errors
/// What `f` returns, or [`SecretError::Store`] when it did not finish.
pub async fn blocking<T: Send + 'static>(
    store: &Arc<dyn SecretStore>,
    f: impl FnOnce(&dyn SecretStore) -> Result<T, SecretError> + Send + 'static,
) -> Result<T, SecretError> {
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || f(store.as_ref()))
        .await
        .unwrap_or_else(|_| Err(SecretError::Store("the read did not finish".to_owned())))
}

/// [`SecretStore::get`] from async code.
///
/// # Errors
/// As [`SecretStore::get`].
pub async fn get(
    store: &Arc<dyn SecretStore>,
    secret_ref: impl Into<String>,
) -> Result<Option<SecretValue>, SecretError> {
    let secret_ref = secret_ref.into();
    blocking(store, move |store| store.get(&secret_ref)).await
}

/// What is saved under `secret_ref`, as it was saved: a reference stays one. Never runs `op`.
///
/// # Errors
/// The store's own failure.
pub fn saved(
    store: &dyn SecretStore,
    secret_ref: &str,
) -> Result<Option<SecretValue>, SecretError> {
    match store.status(secret_ref)? {
        SecretStatus::Missing => Ok(None),
        SecretStatus::Value => store.get(secret_ref),
        SecretStatus::Reference(text) => Ok(Some(SecretValue::new(text))),
    }
}

pub(crate) fn value_status(value: Option<SecretValue>) -> SecretStatus {
    value.map_or(SecretStatus::Missing, |_| SecretStatus::Value)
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

    fn status(&self, secret_ref: &str) -> Result<SecretStatus, SecretError> {
        self.get(secret_ref).map(value_status)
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

    fn status(&self, secret_ref: &str) -> Result<SecretStatus, SecretError> {
        self.get(secret_ref).map(value_status)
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

    fn status(&self, secret_ref: &str) -> Result<SecretStatus, SecretError> {
        self.get(secret_ref).map(value_status)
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

/// The daemon's store: `inner`, or this platform's own (the Keychain on macOS, Credential Manager on
/// Windows, a refusing one elsewhere), with 1Password references kept in `data_dir` and read by `op`.
#[must_use]
pub fn open_store(
    inner: Option<Arc<dyn SecretStore>>,
    data_dir: &Path,
    op: OpCli,
) -> Arc<OnePasswordStore> {
    Arc::new(OnePasswordStore::new(
        inner.unwrap_or_else(platform_store),
        data_dir.join(REFERENCES_FILE),
        op,
    ))
}

/// This platform's own store, for raw values only.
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
