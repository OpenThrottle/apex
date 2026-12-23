//! The other machines this device holds a token for (plan 01a2a1cb, R3): each linked machine of
//! the daemon it paired with that the user accepted. Kept as the first token is: the details in
//! `environments.json` beside `remote.json` (mode 0600), the token in the launcher's
//! [`TokenStore`] (the iOS Keychain) or, without one, in the file.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ot_client::MachineGrant;
use serde::{Deserialize, Serialize};

use crate::source::{SourceError, TokenStore};

/// One machine's credentials, as the connector for it needs them.
#[derive(Clone, PartialEq, Eq)]
pub struct LinkedEnvironment {
    /// The machine's name on the daemon that offered it.
    pub name: String,
    pub device_id: String,
    pub fingerprint: String,
    pub addresses: Vec<String>,
    pub token: String,
}

impl std::fmt::Debug for LinkedEnvironment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkedEnvironment")
            .field("name", &self.name)
            .field("addresses", &self.addresses)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    name: String,
    device_id: String,
    fingerprint: String,
    addresses: Vec<String>,
    /// Absent when a [`TokenStore`] keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    environments: Vec<Entry>,
}

struct Config {
    path: PathBuf,
    tokens: Option<&'static dyn TokenStore>,
}

static CONFIG: OnceLock<Config> = OnceLock::new();

/// Where the launcher keeps the other machines' tokens. Call once, at start-up.
pub fn configure(path: PathBuf, tokens: Option<&'static dyn TokenStore>) {
    let _ = CONFIG.set(Config { path, tokens });
}

fn account(fingerprint: &str) -> String {
    format!(
        "remote-env-{}",
        fingerprint.chars().take(16).collect::<String>()
    )
}

/// Keep `grants`, replacing a machine already held (matched by its certificate). Returns how many
/// were kept.
///
/// # Errors
/// The launcher set no place to keep them, or writing failed.
pub fn save(grants: &[MachineGrant]) -> Result<usize, SourceError> {
    let config = CONFIG.get().ok_or_else(|| {
        SourceError("this app has nowhere to keep the other machines' tokens".to_owned())
    })?;
    save_in(&config.path, config.tokens, grants)
}

/// Every machine held.
///
/// # Errors
/// The file or the token store cannot be read.
pub fn load() -> Result<Vec<LinkedEnvironment>, SourceError> {
    let Some(config) = CONFIG.get() else {
        return Ok(Vec::new());
    };
    load_in(&config.path, config.tokens)
}

fn read(path: &Path) -> Result<File, SourceError> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|err| SourceError(format!("reading {}: {err}", path.display()))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(File::default()),
        Err(err) => Err(SourceError(format!("reading {}: {err}", path.display()))),
    }
}

fn save_in(
    path: &Path,
    tokens: Option<&dyn TokenStore>,
    grants: &[MachineGrant],
) -> Result<usize, SourceError> {
    let mut file = read(path)?;
    for grant in grants {
        let kept = match tokens {
            Some(store) => store.save_named(&account(&grant.fingerprint), &grant.token)?,
            None => false,
        };
        file.environments
            .retain(|entry| entry.fingerprint != grant.fingerprint);
        file.environments.push(Entry {
            name: grant.name.clone(),
            device_id: grant.device_id.to_string(),
            fingerprint: grant.fingerprint.clone(),
            addresses: grant.addresses.clone(),
            token: (!kept).then(|| grant.token.clone()),
        });
    }
    let text = serde_json::to_vec_pretty(&file)
        .map_err(|err| SourceError(format!("encoding the machines: {err}")))?;
    crate::source::write_private(path, &text)?;
    Ok(grants.len())
}

fn load_in(
    path: &Path,
    tokens: Option<&dyn TokenStore>,
) -> Result<Vec<LinkedEnvironment>, SourceError> {
    let mut out = Vec::new();
    for entry in read(path)?.environments {
        let token = match (entry.token, tokens) {
            (Some(token), _) => Some(token),
            (None, Some(store)) => store.load_named(&account(&entry.fingerprint))?,
            (None, None) => None,
        };
        if let Some(token) = token {
            out.push(LinkedEnvironment {
                name: entry.name,
                device_id: entry.device_id,
                fingerprint: entry.fingerprint,
                addresses: entry.addresses,
                token,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use ot_client::domain::{DeviceId, DevicePreset};

    use super::*;

    #[derive(Default)]
    struct Keychain(Mutex<HashMap<String, String>>);

    impl TokenStore for Keychain {
        fn save(&self, _token: &str) -> Result<(), SourceError> {
            Ok(())
        }
        fn load(&self) -> Result<Option<String>, SourceError> {
            Ok(None)
        }
        fn save_named(&self, account: &str, token: &str) -> Result<bool, SourceError> {
            self.0
                .lock()
                .map_err(|_| SourceError("poisoned".into()))?
                .insert(account.to_owned(), token.to_owned());
            Ok(true)
        }
        fn load_named(&self, account: &str) -> Result<Option<String>, SourceError> {
            Ok(self
                .0
                .lock()
                .map_err(|_| SourceError("poisoned".into()))?
                .get(account)
                .cloned())
        }
    }

    fn grant(name: &str, fingerprint: &str, token: &str) -> MachineGrant {
        MachineGrant {
            name: name.to_owned(),
            fingerprint: fingerprint.to_owned(),
            addresses: vec!["10.0.0.2:7421".to_owned()],
            token: token.to_owned(),
            device_id: DeviceId::new_v7(),
            scopes: DevicePreset::Standard.scopes(),
        }
    }

    #[test]
    fn a_token_goes_to_the_keychain_when_there_is_one_and_the_file_when_not() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("environments.json");
        let keychain = Keychain::default();
        save_in(
            &path,
            Some(&keychain),
            &[grant("studio", "abcdef0123456789ff", "s3cret")],
        )?;
        let text = std::fs::read_to_string(&path)?;
        assert!(!text.contains("s3cret"), "{text}");
        let held = load_in(&path, Some(&keychain))?;
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].token, "s3cret");

        let plain = dir.path().join("plain.json");
        save_in(&plain, None, &[grant("attic", "1111111111111111", "tok")])?;
        assert_eq!(load_in(&plain, None)?[0].token, "tok");
        // Saving the same machine again replaces it.
        save_in(&plain, None, &[grant("attic", "1111111111111111", "new")])?;
        let held = load_in(&plain, None)?;
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].token, "new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(&plain)?.permissions().mode() & 0o077, 0);
        }
        Ok(())
    }
}
