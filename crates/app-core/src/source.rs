//! Choosing where the app's data comes from, from the environment and stored credentials.
//!
//! This is how the Dioxus app (Linux, Windows, and any desktop that is not the Mac the daemon runs
//! on) selects [`Source::Remote`], the way the SwiftUI app does with the iOS Keychain: `OT_SOURCE=remote`
//! connects to a paired daemon over TCP+TLS with credentials kept in a file only the user can read.
//!
//! | Variable | Meaning |
//! | --- | --- |
//! | `OT_SOURCE` | `daemon` (the local Unix socket), `remote` (a paired daemon), else demo data |
//! | `OTD_SOCKET` | With `daemon`: the socket, default `~/.openthrottle/apex/otd.sock` |
//! | `OT_REMOTE_CREDENTIALS` | With `remote`: the credentials file, default `~/.openthrottle/apex/remote.json` |
//! | `OT_PAIRING_PAYLOAD` | With `remote`: a pairing code from `ot pair` or Settings. Spent once at startup (pairing this machine) and replaced by saved credentials, so it is only needed the first time |
//! | `OT_DEVICE_NAME` | With `OT_PAIRING_PAYLOAD`: what the daemon lists this machine as (default `Desktop`) |
//!
//! The credentials file holds the device token, so it is written with mode 0600 and refused when
//! it is readable by anyone else (as `ssh` does with a private key). The daemon must have phone
//! access turned on (`ot phone-access on`); a remote desktop cannot start a pairing or change
//! phone access itself. (On Windows the file inherits the permissions of the user's profile folder.)

use std::path::{Path, PathBuf};

use crate::driver::{Demo, Source};
use crate::memory::DemoOnboarding;
use crate::pairing::{self, Credentials};
use ot_client::PairingPayload;

/// The default credentials file, under the home folder.
pub const DEFAULT_CREDENTIALS: &str = ".openthrottle/apex/remote.json";
const DEFAULT_SOCKET: &str = ".openthrottle/apex/otd.sock";
const DEFAULT_DEVICE_NAME: &str = "Desktop";

/// Why a source could not be chosen. The message says what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError(pub String);

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SourceError {}

fn error<T>(message: impl Into<String>) -> Result<T, SourceError> {
    Err(SourceError(message.into()))
}

/// Where a launcher keeps the device token instead of the credentials file (the iOS Keychain).
pub trait TokenStore: Send + Sync {
    /// Keep `token`, replacing any token already kept.
    fn save(&self, token: &str) -> Result<(), SourceError>;
    /// The kept token, or `None` when there is none.
    fn load(&self) -> Result<Option<String>, SourceError>;
    /// Keep the token of another machine under `account`. Answers whether it was kept; a store
    /// that cannot keep more than the one token answers `false` and the token goes in the file.
    fn save_named(&self, _account: &str, _token: &str) -> Result<bool, SourceError> {
        Ok(false)
    }
    /// The token kept under `account`, or `None`.
    fn load_named(&self, _account: &str) -> Result<Option<String>, SourceError> {
        Ok(None)
    }
}

/// What is on disk. Its own type so the wire shape does not follow `Credentials` by accident.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    /// Absent when a [`TokenStore`] keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    device_id: String,
    device_name: String,
    fingerprint: String,
    addresses: Vec<String>,
    /// The source this desktop chose at run time (`remote` or `daemon`); see [`saved_source`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
}

/// Write `credentials` to `path`, mode 0600, atomically. Makes the folder (0700) if it is missing.
pub fn save_credentials(path: &Path, credentials: &Credentials) -> Result<(), SourceError> {
    save_credentials_with(path, credentials, None)
}

/// [`save_credentials`], keeping the token in `tokens` (and out of the file) when there is one.
pub fn save_credentials_with(
    path: &Path,
    credentials: &Credentials,
    tokens: Option<&dyn TokenStore>,
) -> Result<(), SourceError> {
    let token = match tokens {
        Some(store) => {
            store.save(&credentials.token)?;
            None
        }
        None => Some(credentials.token.clone()),
    };
    write_stored(
        path,
        &Stored {
            token,
            device_id: credentials.device_id.clone(),
            device_name: credentials.device_name.clone(),
            fingerprint: credentials.fingerprint.clone(),
            addresses: credentials.addresses.clone(),
            // Pairing again keeps the choice already made.
            source: saved_source(path),
        },
    )
}

/// The source name for another computer's daemon.
pub const SOURCE_REMOTE: &str = "remote";
/// The source name for this Mac's own daemon.
pub const SOURCE_DAEMON: &str = "daemon";

/// The source the user chose in Settings › Paired devices (`remote` or `daemon`), kept in the credentials
/// file beside the pairing it goes with. `None` when the file is missing, unreadable or has no choice.
#[must_use]
pub fn saved_source(path: &Path) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let name = value.get("source")?.as_str()?;
    matches!(name, SOURCE_REMOTE | SOURCE_DAEMON).then(|| name.to_owned())
}

/// Record the user's choice of source in the credentials file at `path`, keeping everything else
/// in it. Fails when there is no credentials file: a choice only follows a pairing.
pub fn set_saved_source(path: &Path, source: &str) -> Result<(), SourceError> {
    let bytes = std::fs::read(path)
        .map_err(|err| SourceError(format!("cannot read {}: {err}", path.display())))?;
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|err| {
        SourceError(format!(
            "{} is not a credentials file: {err}",
            path.display()
        ))
    })?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| SourceError(format!("{} is not a credentials file", path.display())))?;
    object.insert("source".to_owned(), source.into());
    let text = serde_json::to_vec_pretty(&value)
        .map_err(|err| SourceError(format!("encoding the credentials: {err}")))?;
    write_private(path, &text)
}

/// Whether a binary built with `built` (`OT_APP_SOURCE`) has a daemon of its own to switch back
/// to. A remote-built binary has no "this Mac".
#[must_use]
pub fn can_use_this_mac(built: Option<&str>) -> bool {
    built == Some(SOURCE_DAEMON)
}

/// The `OT_SOURCE` value an app starts with, when the environment does not set one: the user's
/// saved choice (`remote` always; `daemon` only where the build has a daemon), else what the build
/// baked in. `OT_SOURCE` in the environment is never overridden: callers ask this only when it is unset.
#[must_use]
pub fn default_source(built: Option<&str>, saved: Option<&str>) -> Option<String> {
    match saved {
        Some(SOURCE_REMOTE) => Some(SOURCE_REMOTE.to_owned()),
        Some(SOURCE_DAEMON) if can_use_this_mac(built) => Some(SOURCE_DAEMON.to_owned()),
        _ => built.map(str::to_owned),
    }
}

/// Write `text` to `path`, mode 0600, atomically; makes the folder (0700) if it is missing.
pub(crate) fn write_private(path: &Path, text: &[u8]) -> Result<(), SourceError> {
    use std::io::Write as _;
    let io =
        |what: &str, err: std::io::Error| SourceError(format!("{what} {}: {err}", path.display()));
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        private_dir(dir).map_err(|err| io("creating the folder of", err))?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut file = private_file(&tmp).map_err(|err| io("writing", err))?;
    file.write_all(text)
        .and_then(|()| file.write_all(b"\n"))
        .and_then(|()| file.sync_all())
        .map_err(|err| io("writing", err))?;
    std::fs::rename(&tmp, path).map_err(|err| io("saving", err))
}

fn write_stored(path: &Path, stored: &Stored) -> Result<(), SourceError> {
    let text = serde_json::to_vec_pretty(stored)
        .map_err(|err| SourceError(format!("encoding the credentials: {err}")))?;
    write_private(path, &text)
}

/// Make `dir` (and its parents) readable by the owner only, when it does not exist yet.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Create (or truncate) `path` for writing, readable by the owner only.
fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// The permission bits of `path` that other users could use, if the platform has them.
#[cfg(unix)]
fn others_can_read(path: &Path, meta: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    let _ = path;
    let mode = meta.permissions().mode() & 0o777;
    (mode & 0o077 != 0).then_some(mode)
}

/// Windows keeps a file in the user's profile private by its folder's ACL; there is no mode to check.
#[cfg(not(unix))]
fn others_can_read(_path: &Path, _meta: &std::fs::Metadata) -> Option<u32> {
    None
}

/// Read the credentials at `path`; refuses a file other users can read.
pub fn load_credentials(path: &Path) -> Result<Credentials, SourceError> {
    load_credentials_with(path, None)
}

/// [`load_credentials`], taking the token from `tokens` when there is one. A token still in the
/// file (written before the store was used) is moved into the store and dropped from the file.
pub fn load_credentials_with(
    path: &Path,
    tokens: Option<&dyn TokenStore>,
) -> Result<Credentials, SourceError> {
    let meta = std::fs::metadata(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            SourceError(format!(
                "no credentials at {}. Pair this machine first: turn phone access on for the daemon (`ot phone-access on`), run `ot pair --payload-only` there, then start this app with OT_SOURCE=remote and OT_PAIRING_PAYLOAD set to that code",
                path.display()
            ))
        } else {
            SourceError(format!("cannot read {}: {err}", path.display()))
        }
    })?;
    if let Some(mode) = others_can_read(path, &meta) {
        return error(format!(
            "{} holds a device token but is accessible to other users (mode {mode:o}); run `chmod 600 {}`",
            path.display(),
            path.display()
        ));
    }
    let bytes = std::fs::read(path)
        .map_err(|err| SourceError(format!("cannot read {}: {err}", path.display())))?;
    let mut stored: Stored = serde_json::from_slice(&bytes).map_err(|err| {
        SourceError(format!(
            "{} is not a credentials file: {err}",
            path.display()
        ))
    })?;
    if stored.addresses.is_empty()
        || ot_client::normalize_fingerprint(&stored.fingerprint).is_none()
    {
        return error(format!(
            "{} is missing the daemon's addresses or certificate fingerprint; pair again",
            path.display()
        ));
    }
    let token = match (stored.token.take(), tokens) {
        (Some(token), Some(store)) => {
            store.save(&token)?;
            // Best effort: the store has the token now, and a failed rewrite is retried next time.
            let _ = write_stored(path, &stored);
            token
        }
        (Some(token), None) => token,
        (None, Some(store)) => store.load()?.ok_or_else(|| {
            SourceError(format!(
                "the device token for {} is missing from the Keychain; pair again",
                path.display()
            ))
        })?,
        (None, None) => {
            return error(format!(
                "{} has no device token; pair again",
                path.display()
            ));
        }
    };
    Ok(Credentials {
        token,
        device_id: stored.device_id,
        device_name: stored.device_name,
        fingerprint: stored.fingerprint,
        addresses: stored.addresses,
    })
}

/// What `credentials` connect to.
#[must_use]
pub fn remote_source(credentials: &Credentials) -> Source {
    Source::Remote {
        addresses: credentials.addresses.clone(),
        fingerprint: credentials.fingerprint.clone(),
        token: credentials.token.clone(),
        credentials_path: None,
    }
}

/// `source`, when remote, told which file holds its credentials, so each connect can keep the
/// daemon's current addresses in it.
#[must_use]
pub fn with_credentials_path(source: Source, path: &Path) -> Source {
    match source {
        Source::Remote {
            addresses,
            fingerprint,
            token,
            ..
        } => Source::Remote {
            addresses,
            fingerprint,
            token,
            credentials_path: Some(path.to_owned()),
        },
        other => other,
    }
}

/// Exchange a pairing code for credentials, blocking. Call it before a tokio runtime is running
/// (a launcher's `main`), not from async code.
pub fn pair_blocking(payload_text: &str, device_name: &str) -> Result<Credentials, SourceError> {
    let payload = PairingPayload::parse(payload_text)
        .map_err(|err| SourceError(format!("OT_PAIRING_PAYLOAD: {err}")))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| SourceError(format!("starting a runtime to pair: {err}")))?;
    let effect = pairing::Effect::Complete {
        payload,
        device_name: device_name.to_owned(),
    };
    match runtime.block_on(pairing::complete(effect)) {
        pairing::Event::Succeeded(credentials) => Ok(credentials),
        pairing::Event::Failed(message) => error(message),
        _ => error("pairing ended without a result"),
    }
}

/// Choose the [`Source`] from `env` (a lookup, so tests need not touch the process environment)
/// and the `home` folder. See the module docs for the variables.
///
/// With `OT_SOURCE=remote` and `OT_PAIRING_PAYLOAD`, this pairs (a network call, blocking) and
/// saves the credentials; see [`pair_blocking`].
pub fn source_from_env(
    env: &dyn Fn(&str) -> Option<String>,
    home: &Path,
) -> Result<Source, SourceError> {
    source_from_env_with(env, home, None)
}

/// [`source_from_env`], keeping the device token in `tokens` when there is one (see
/// [`save_credentials_with`] and [`load_credentials_with`]).
pub fn source_from_env_with(
    env: &dyn Fn(&str) -> Option<String>,
    home: &Path,
    tokens: Option<&dyn TokenStore>,
) -> Result<Source, SourceError> {
    let var = |name: &str| env(name).filter(|value| !value.trim().is_empty());
    match var("OT_SOURCE").as_deref() {
        Some("daemon") => Ok(Source::Daemon {
            socket: var("OTD_SOCKET").map_or_else(|| home.join(DEFAULT_SOCKET), PathBuf::from),
        }),
        Some("remote") => {
            let path = var("OT_REMOTE_CREDENTIALS")
                .map_or_else(|| home.join(DEFAULT_CREDENTIALS), PathBuf::from);
            if let Some(payload) = var("OT_PAIRING_PAYLOAD") {
                let name = var("OT_DEVICE_NAME").unwrap_or_else(|| DEFAULT_DEVICE_NAME.to_owned());
                let credentials = pair_blocking(&payload, &name)?;
                save_credentials_with(&path, &credentials, tokens)?;
                return Ok(with_credentials_path(remote_source(&credentials), &path));
            }
            load_credentials_with(&path, tokens)
                .map(|credentials| with_credentials_path(remote_source(&credentials), &path))
        }
        _ => Ok(Source::Demo(Demo {
            autostart: var("OT_DEMO_AUTOSTART").is_some(),
            start_on_run: var("OT_DEMO_START_ON_RUN").is_some(),
            lines_per_second: var("OT_DEMO_LINES_PER_SECOND")
                .and_then(|n| n.parse().ok())
                .unwrap_or(200),
            onboarding: var("OT_DEMO_ONBOARDING")
                .map(|list| DemoOnboarding::parse(&list))
                .unwrap_or_default(),
            ..Demo::default()
        })),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    fn credentials() -> Credentials {
        Credentials {
            token: format!(
                "{}.{}",
                "0196a3d4-0000-7000-8000-000000000000",
                "ab".repeat(32)
            ),
            device_id: "0196a3d4-0000-7000-8000-000000000000".to_owned(),
            device_name: "Desktop".to_owned(),
            fingerprint: "cd".repeat(32),
            addresses: vec!["192.168.1.20:7420".to_owned(), "mac.ts.net:7420".to_owned()],
        }
    }

    #[test]
    fn nothing_set_shows_demo_data() {
        let source = source_from_env(&env_of(&[]), Path::new("/home/u"));
        assert!(matches!(source, Ok(Source::Demo(_))), "{source:?}");
        let tuned = source_from_env(
            &env_of(&[
                ("OT_DEMO_LINES_PER_SECOND", "50"),
                ("OT_DEMO_AUTOSTART", "1"),
            ]),
            Path::new("/home/u"),
        );
        assert!(
            matches!(&tuned, Ok(Source::Demo(d)) if d.lines_per_second == 50 && d.autostart),
            "{tuned:?}"
        );
    }

    #[test]
    fn daemon_uses_the_socket_or_the_default() {
        let home = Path::new("/home/u");
        assert_eq!(
            source_from_env(&env_of(&[("OT_SOURCE", "daemon")]), home),
            Ok(Source::Daemon {
                socket: PathBuf::from("/home/u/.openthrottle/apex/otd.sock")
            })
        );
        assert_eq!(
            source_from_env(
                &env_of(&[("OT_SOURCE", "daemon"), ("OTD_SOCKET", "/run/otd.sock")]),
                home
            ),
            Ok(Source::Daemon {
                socket: PathBuf::from("/run/otd.sock")
            })
        );
    }

    #[cfg(unix)]
    #[test]
    fn remote_connects_with_the_stored_credentials() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("sub/remote.json");
        save_credentials(&path, &credentials())?;
        assert_eq!(
            std::fs::metadata(&path)?.permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(path.parent().unwrap_or(dir.path()))?
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(load_credentials(&path)?, credentials());

        let source = source_from_env(
            &env_of(&[
                ("OT_SOURCE", "remote"),
                ("OT_REMOTE_CREDENTIALS", &path.display().to_string()),
            ]),
            Path::new("/nonexistent"),
        )?;
        let Source::Remote {
            addresses,
            fingerprint,
            token,
            ..
        } = &source
        else {
            anyhow::bail!("not remote: {source:?}");
        };
        assert_eq!(addresses, &credentials().addresses);
        assert_eq!(fingerprint, &credentials().fingerprint);
        assert_eq!(token, &credentials().token);
        // The token never reaches a log.
        assert!(!format!("{source:?}").contains(&credentials().token));
        Ok(())
    }

    #[test]
    fn the_default_credentials_path_is_under_home() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        save_credentials(&home.path().join(DEFAULT_CREDENTIALS), &credentials())?;
        let source = source_from_env(&env_of(&[("OT_SOURCE", "remote")]), home.path())?;
        assert!(matches!(source, Source::Remote { .. }));
        Ok(())
    }

    #[test]
    fn remote_without_credentials_says_how_to_pair() {
        let home = tempfile::tempdir().map(|d| d.keep());
        let home = home.unwrap_or_default();
        let err = source_from_env(&env_of(&[("OT_SOURCE", "remote")]), &home)
            .err()
            .map(|e| e.0)
            .unwrap_or_default();
        assert!(
            err.contains("ot phone-access on") && err.contains("OT_PAIRING_PAYLOAD"),
            "{err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_credentials_file_other_users_can_read_is_refused() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("remote.json");
        save_credentials(&path, &credentials())?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))?;
        let err = load_credentials(&path)
            .err()
            .map(|e| e.0)
            .unwrap_or_default();
        assert!(err.contains("chmod 600"), "{err}");
        assert!(!err.contains(&credentials().token));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        std::fs::write(&path, "{\"token\":\"x\"}")?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        assert!(
            load_credentials(&path).is_err(),
            "an incomplete file is refused"
        );
        Ok(())
    }

    /// A [`TokenStore`] in memory, standing in for the Keychain.
    #[derive(Default)]
    struct MemoryTokens(std::sync::Mutex<Option<String>>);

    impl TokenStore for MemoryTokens {
        fn save(&self, token: &str) -> Result<(), SourceError> {
            *self.0.lock().map_err(|_| SourceError("poisoned".into()))? = Some(token.to_owned());
            Ok(())
        }

        fn load(&self) -> Result<Option<String>, SourceError> {
            Ok(self
                .0
                .lock()
                .map_err(|_| SourceError("poisoned".into()))?
                .clone())
        }
    }

    #[test]
    fn a_token_store_keeps_the_token_out_of_the_file() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("remote.json");
        let tokens = MemoryTokens::default();
        save_credentials_with(&path, &credentials(), Some(&tokens))?;
        let text = std::fs::read_to_string(&path)?;
        assert!(!text.contains(&credentials().token), "{text}");
        assert!(!text.contains("\"token\""), "{text}");
        assert_eq!(tokens.load()?, Some(credentials().token));
        assert_eq!(load_credentials_with(&path, Some(&tokens))?, credentials());

        let source = source_from_env_with(
            &env_of(&[
                ("OT_SOURCE", "remote"),
                ("OT_REMOTE_CREDENTIALS", &path.display().to_string()),
            ]),
            Path::new("/nonexistent"),
            Some(&tokens),
        )?;
        assert!(matches!(&source, Source::Remote { token, .. } if *token == credentials().token));

        // Without the token (the store was wiped, or no store is given), pair again.
        let err = load_credentials(&path)
            .err()
            .map(|e| e.0)
            .unwrap_or_default();
        assert!(err.contains("pair again"), "{err}");
        let empty = MemoryTokens::default();
        let err = load_credentials_with(&path, Some(&empty))
            .err()
            .map(|e| e.0)
            .unwrap_or_default();
        assert!(
            err.contains("Keychain") && err.contains("pair again"),
            "{err}"
        );
        Ok(())
    }

    #[test]
    fn a_token_left_in_the_file_moves_into_the_store() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("remote.json");
        save_credentials(&path, &credentials())?;
        let tokens = MemoryTokens::default();
        assert_eq!(load_credentials_with(&path, Some(&tokens))?, credentials());
        assert_eq!(tokens.load()?, Some(credentials().token));
        let text = std::fs::read_to_string(&path)?;
        assert!(!text.contains(&credentials().token), "{text}");
        assert_eq!(load_credentials_with(&path, Some(&tokens))?, credentials());
        Ok(())
    }

    #[test]
    fn a_bad_pairing_payload_is_refused_before_any_network_call() {
        let err = pair_blocking("https://example.com", "Desktop")
            .err()
            .map(|e| e.0)
            .unwrap_or_default();
        assert!(err.contains("OT_PAIRING_PAYLOAD"), "{err}");
    }

    #[test]
    fn a_saved_choice_switches_a_built_source_and_back() {
        // A daemon-built app (the installed Mac app) follows the saved choice both ways.
        assert_eq!(
            default_source(Some("daemon"), None).as_deref(),
            Some("daemon")
        );
        assert_eq!(
            default_source(Some("daemon"), Some("remote")).as_deref(),
            Some("remote")
        );
        assert_eq!(
            default_source(Some("daemon"), Some("daemon")).as_deref(),
            Some("daemon")
        );
        // A remote-built app has no "this Mac": a saved daemon choice is ignored.
        assert!(!can_use_this_mac(Some("remote")));
        assert_eq!(
            default_source(Some("remote"), Some("daemon")).as_deref(),
            Some("remote")
        );
        // An unbuilt binary (cargo run) follows a saved remote choice, else shows demo data.
        assert_eq!(
            default_source(None, Some("remote")).as_deref(),
            Some("remote")
        );
        assert_eq!(default_source(None, None), None);
    }

    #[test]
    fn the_environment_wins_over_the_saved_choice() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("remote.json");
        save_credentials(&path, &credentials()).unwrap();
        set_saved_source(&path, SOURCE_REMOTE).unwrap();
        assert_eq!(saved_source(&path).as_deref(), Some("remote"));
        // `OT_SOURCE=daemon` selects the daemon whatever the file says: the launcher falls back to
        // `default_source` only when the variable is unset, and source_from_env reads it first.
        let source = source_from_env(&env_of(&[("OT_SOURCE", "daemon")]), home.path());
        assert!(matches!(source, Ok(Source::Daemon { .. })), "{source:?}");
        let source = source_from_env(
            &env_of(&[
                ("OT_SOURCE", "remote"),
                ("OT_REMOTE_CREDENTIALS", path.to_str().unwrap()),
            ]),
            home.path(),
        );
        assert!(matches!(source, Ok(Source::Remote { .. })), "{source:?}");
    }

    #[test]
    fn the_choice_is_kept_in_the_credentials_file() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("remote.json");
        assert!(set_saved_source(&path, SOURCE_DAEMON).is_err());
        save_credentials(&path, &credentials()).unwrap();
        assert_eq!(saved_source(&path), None);
        set_saved_source(&path, SOURCE_DAEMON).unwrap();
        assert_eq!(saved_source(&path).as_deref(), Some("daemon"));
        // The pairing is intact and still loads; pairing again keeps the choice.
        assert_eq!(load_credentials(&path).unwrap(), credentials());
        save_credentials(&path, &credentials()).unwrap();
        assert_eq!(saved_source(&path).as_deref(), Some("daemon"));
        #[cfg(unix)]
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
