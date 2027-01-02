//! A secret store over entries of a limited size, which is what Windows Credential Manager offers:
//! 2,560 bytes each, and an OAuth access token that is a JWT is often longer (plan 01a291c5).
//!
//! An entry starts with a byte that says what follows:
//!
//! - `v`: the value itself.
//! - `p`: the id and number of the entries `<name>#<id>.<n>` that hold the value between them.
//!
//! A long value gets new parts under a new id first, and then the one entry that names them, so a
//! crash at any point leaves the old value or the new one, never a mix. What a crash leaves over is
//! as encrypted as the rest, and goes when the secret is deleted.

use std::fmt;
use std::io;
use std::sync::{Mutex, PoisonError};

use crate::secrets::{SERVICE, SecretError, SecretStatus, SecretStore, SecretValue, value_status};

const WHOLE: u8 = b'v';
const PARTS: u8 = b'p';
/// How often a value is read again when another `otd` of the same user replaces it meanwhile.
const READS: usize = 3;

/// Named entries of a limited size, kept encrypted by the system.
pub(crate) trait Entries: Send + Sync + fmt::Debug {
    /// What a user knows it as.
    const NAME: &'static str;
    /// The most bytes one entry holds.
    const LIMIT: usize;

    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()>;
    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>>;
    /// Nothing there is not an error.
    fn remove(&self, name: &str) -> io::Result<()>;
    /// The names that start with `prefix`.
    fn names(&self, prefix: &str) -> io::Result<Vec<String>>;
}

/// The credentials of the signed-in Windows user.
#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct CredentialManager;

#[cfg(windows)]
impl Entries for CredentialManager {
    const NAME: &'static str = "Windows Credential Manager";
    const LIMIT: usize = ot_platform::windows::credentials::MAX_BYTES;

    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        ot_platform::windows::credentials::write(name, "otd", bytes)
    }

    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        ot_platform::windows::credentials::read(name)
    }

    fn remove(&self, name: &str) -> io::Result<()> {
        ot_platform::windows::credentials::delete(name)
    }

    fn names(&self, prefix: &str) -> io::Result<Vec<String>> {
        ot_platform::windows::credentials::names(prefix)
    }
}

#[derive(Debug)]
pub(crate) struct SplitSecretStore<E> {
    entries: E,
    /// One use at a time, so a value is never read while its parts are replaced.
    using: Mutex<()>,
}

/// The entries a long value is spread over.
struct Parts {
    id: String,
    count: usize,
}

impl Parts {
    fn names(&self, name: &str) -> impl Iterator<Item = String> {
        (0..self.count).map(move |n| format!("{name}#{}.{n}", self.id))
    }

    fn to_entry(&self) -> Vec<u8> {
        format!("{}{}.{}", char::from(PARTS), self.id, self.count).into_bytes()
    }

    /// From an entry without its first byte.
    fn parse(entry: &[u8]) -> Option<Self> {
        let (id, count) = std::str::from_utf8(entry).ok()?.split_once('.')?;
        Some(Self {
            id: id.to_owned(),
            count: count.parse().ok()?,
        })
    }
}

/// Whether `name` is a part of the secret `of`, and not a secret of its own with a `#` in its ref.
fn is_part(name: &str, of: &str) -> bool {
    name.get(of.len()..)
        .and_then(|rest| rest.strip_prefix('#'))
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(id, n)| {
            id.len() == 16
                && id.bytes().all(|b| b.is_ascii_hexdigit())
                && n.parse::<usize>().is_ok()
        })
}

fn entry_name(secret_ref: &str) -> String {
    format!("{SERVICE}/{secret_ref}")
}

impl<E: Entries> SplitSecretStore<E> {
    pub(crate) fn new(entries: E) -> Self {
        Self {
            entries,
            using: Mutex::new(()),
        }
    }

    fn failed(err: impl fmt::Display) -> SecretError {
        SecretError::Store(format!("{}: {err}", E::NAME))
    }

    /// The parts the entry `name` points to now, if it does.
    fn parts(&self, name: &str) -> io::Result<Option<Parts>> {
        Ok(match self.entries.read(name)?.as_deref() {
            Some([PARTS, rest @ ..]) => Parts::parse(rest),
            _ => None,
        })
    }

    fn remove_parts(&self, name: &str, parts: &Parts) -> io::Result<()> {
        parts
            .names(name)
            .try_for_each(|part| self.entries.remove(&part))
    }

    fn write_parts(&self, name: &str, value: &[u8]) -> Result<Vec<u8>, SecretError> {
        let mut id = [0_u8; 8];
        getrandom::fill(&mut id).map_err(Self::failed)?;
        let parts = Parts {
            id: id.iter().map(|byte| format!("{byte:02x}")).collect(),
            count: value.len().div_ceil(E::LIMIT),
        };
        for (part, bytes) in parts.names(name).zip(value.chunks(E::LIMIT)) {
            if let Err(err) = self.entries.write(&part, bytes) {
                // What was written is of no use; the value saved before stays.
                let _ = self.remove_parts(name, &parts);
                return Err(Self::failed(err));
            }
        }
        Ok(parts.to_entry())
    }
}

impl<E: Entries> SecretStore for SplitSecretStore<E> {
    fn put(&self, secret_ref: &str, value: &SecretValue) -> Result<(), SecretError> {
        let value = value.expose().as_bytes();
        if value.is_empty() {
            return Err(SecretError::Empty);
        }
        let _using = self.using.lock().unwrap_or_else(PoisonError::into_inner);
        let name = entry_name(secret_ref);
        let before = self.parts(&name).map_err(Self::failed)?;
        let entry = if value.len() < E::LIMIT {
            [&[WHOLE], value].concat()
        } else {
            self.write_parts(&name, value)?
        };
        if let Err(err) = self.entries.write(&name, &entry) {
            if let Some(parts) = entry.strip_prefix(&[PARTS]).and_then(Parts::parse) {
                let _ = self.remove_parts(&name, &parts);
            }
            return Err(Self::failed(err));
        }
        // The new value is saved. Parts that stay behind go when the secret is deleted.
        if let Some(Err(err)) = before.map(|parts| self.remove_parts(&name, &parts)) {
            tracing::warn!(%err, "could not delete the parts of a replaced secret");
        }
        Ok(())
    }

    fn get(&self, secret_ref: &str) -> Result<Option<SecretValue>, SecretError> {
        let _using = self.using.lock().unwrap_or_else(PoisonError::into_inner);
        let name = entry_name(secret_ref);
        let unreadable = || {
            Self::failed(format!(
                "{secret_ref} is not as otd saved it; save it again"
            ))
        };
        'again: for _ in 0..READS {
            let Some(entry) = self.entries.read(&name).map_err(Self::failed)? else {
                return Ok(None);
            };
            let value = match entry.as_slice() {
                [WHOLE, value @ ..] => value.to_vec(),
                [PARTS, rest @ ..] => {
                    let parts = Parts::parse(rest).ok_or_else(unreadable)?;
                    let mut value = Vec::new();
                    for part in parts.names(&name) {
                        match self.entries.read(&part).map_err(Self::failed)? {
                            Some(bytes) => value.extend(bytes),
                            None => continue 'again,
                        }
                    }
                    value
                }
                _ => return Err(unreadable()),
            };
            return String::from_utf8(value)
                .map(|text| Some(SecretValue::new(text)))
                .map_err(|_| unreadable());
        }
        Err(unreadable())
    }

    fn status(&self, secret_ref: &str) -> Result<SecretStatus, SecretError> {
        self.get(secret_ref).map(value_status)
    }

    fn delete(&self, secret_ref: &str) -> Result<(), SecretError> {
        let _using = self.using.lock().unwrap_or_else(PoisonError::into_inner);
        let name = entry_name(secret_ref);
        let delete = || {
            self.entries.remove(&name)?;
            self.entries
                .names(&format!("{name}#"))?
                .iter()
                .filter(|part| is_part(part, &name))
                .try_for_each(|part| self.entries.remove(part))
        };
        delete().map_err(Self::failed)
    }

    fn name(&self) -> &'static str {
        E::NAME
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Entries in memory, as strict about their size as Windows, that can fail after some writes.
    #[derive(Debug)]
    struct Fake {
        entries: Mutex<BTreeMap<String, Vec<u8>>>,
        writes_left: AtomicUsize,
    }

    impl Fake {
        fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Vec<u8>>> {
            self.entries.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl Entries for Fake {
        const NAME: &'static str = "Fake";
        const LIMIT: usize = 2560;

        fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
            let left = self.writes_left.load(Ordering::SeqCst);
            if bytes.len() > Self::LIMIT || left == 0 {
                return Err(io::Error::other("refused"));
            }
            self.writes_left.store(left - 1, Ordering::SeqCst);
            self.lock().insert(name.to_owned(), bytes.to_vec());
            Ok(())
        }

        fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
            Ok(self.lock().get(name).cloned())
        }

        fn remove(&self, name: &str) -> io::Result<()> {
            self.lock().remove(name);
            Ok(())
        }

        fn names(&self, prefix: &str) -> io::Result<Vec<String>> {
            let entries = self.lock();
            let names = entries.keys().filter(|name| name.starts_with(prefix));
            Ok(names.cloned().collect())
        }
    }

    fn fake() -> SplitSecretStore<Fake> {
        SplitSecretStore::new(Fake {
            entries: Mutex::default(),
            writes_left: AtomicUsize::new(usize::MAX),
        })
    }

    /// A value of `bytes` bytes that differs from place to place, with characters of two bytes.
    fn value(bytes: usize) -> SecretValue {
        let mut text = String::new();
        for n in 0.. {
            if text.len() >= bytes {
                break;
            }
            text.push_str(&format!("{n}é"));
        }
        while text.len() > bytes {
            text.pop();
        }
        text.push_str(&"x".repeat(bytes - text.len()));
        SecretValue::new(text)
    }

    /// Every size around the limit, each replacing the one before, then the delete.
    fn round_trips<E: Entries>(
        store: &SplitSecretStore<E>,
        secret_ref: &str,
    ) -> Result<(), SecretError> {
        for size in [1, 2_558, 2_559, 2_560, 2_561, 5_120, 5_121, 20_000, 40] {
            store.put(secret_ref, &value(size))?;
            let got = store.get(secret_ref)?;
            assert!(got == Some(value(size)), "{size} bytes");
        }
        store.put(secret_ref, &value(9_000))?;
        store.delete(secret_ref)?;
        store.delete(secret_ref)?;
        assert!(store.get(secret_ref)?.is_none());
        let left = store.entries.names(&entry_name(secret_ref));
        assert_eq!(
            left.map_err(|err| SecretError::Store(err.to_string()))?,
            [""; 0]
        );
        assert!(matches!(
            store.put(secret_ref, &SecretValue::new("")),
            Err(SecretError::Empty)
        ));
        Ok(())
    }

    #[test]
    fn values_of_any_size_are_kept_replaced_and_deleted() -> Result<(), SecretError> {
        round_trips(&fake(), "mcp/x/oauth:access")
    }

    #[test]
    fn a_replaced_long_value_leaves_no_parts() -> Result<(), SecretError> {
        let store = fake();
        store.put("r", &value(9_000))?;
        store.put("r", &value(6_000))?;
        assert_eq!(store.entries.lock().len(), 4, "one entry and three parts");
        store.put("r", &value(10))?;
        assert_eq!(store.entries.lock().len(), 1);
        Ok(())
    }

    #[test]
    fn a_failed_save_keeps_the_value_before_it() -> Result<(), SecretError> {
        let store = fake();
        store.put("r", &value(6_000))?;
        // Among the parts, and at the entry that names them.
        for writes in [0, 1, 4] {
            store.entries.writes_left.store(writes, Ordering::SeqCst);
            assert!(store.put("r", &value(9_000)).is_err());
            assert!(store.get("r")? == Some(value(6_000)));
            assert_eq!(store.entries.lock().len(), 4);
        }
        Ok(())
    }

    #[test]
    fn a_missing_part_is_an_error_that_shows_nothing_of_the_value() -> Result<(), SecretError> {
        let store = fake();
        store.put("r", &value(6_000))?;
        let last = store.entries.lock().keys().last().cloned();
        store.entries.lock().remove(&last.unwrap_or_default());
        let err = store.get("r").err().map(|err| err.to_string());
        assert_eq!(
            err.as_deref(),
            Some("secret store: Fake: r is not as otd saved it; save it again")
        );
        // Deleting still takes the rest away.
        store.delete("r")?;
        assert!(store.entries.lock().is_empty());
        Ok(())
    }

    #[test]
    fn a_delete_leaves_other_secrets_alone() -> Result<(), SecretError> {
        let store = fake();
        for other in ["r#b", "r#b.1", "rr", "r/x"] {
            store.put(other, &value(3_000))?;
        }
        store.put("r", &value(3_000))?;
        store.delete("r")?;
        for other in ["r#b", "r#b.1", "rr", "r/x"] {
            assert!(store.get(other)? == Some(value(3_000)), "{other}");
        }
        Ok(())
    }

    /// The real one, under a ref of its own.
    #[cfg(windows)]
    #[test]
    fn credential_manager_keeps_values_of_any_size() -> Result<(), SecretError> {
        let store = SplitSecretStore::new(CredentialManager);
        store.check()?;
        round_trips(&store, &format!("test/{}", uuid::Uuid::now_v7()))
    }
}
