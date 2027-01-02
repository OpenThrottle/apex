//! What the daemon reports about itself (`system.info`).

use ot_domain::UnixMillis;

use crate::{PathInfo, PhoneAccess};
use serde::{Deserialize, Serialize};

/// The daemon's self-report, behind `ot doctor` (ADR-21).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonInfo {
    /// The `otd` version.
    pub version: String,
    pub pid: u32,
    pub started_at: UnixMillis,
    pub uptime_ms: u64,
    /// The folder holding the database, socket and lock file.
    pub data_dir: String,
    /// The latest applied migration's version; `None` for a database with none applied.
    pub schema_version: Option<i64>,
    /// Where the rotating logs are written; `None` when the daemon logs to stderr only.
    pub log_dir: Option<String>,
    pub model: ModelCacheInfo,
    pub paired_devices: PairedDevices,
    /// The phone access setting and whether it is listening (ADR-10, ADR-15).
    #[serde(default)]
    pub phone_access: PhoneAccess,
    /// The PATH the daemon (and so every agent) runs with, and where it came from.
    #[serde(default)]
    pub path: PathInfo,
    /// Where `git` is, found on the daemon's effective PATH; `None` when it is not there.
    #[serde(default)]
    pub git: Option<String>,
    /// Where `gh` is, found on the daemon's effective PATH; `None` when it is not there.
    #[serde(default)]
    pub gh: Option<String>,
    /// The login shell a terminal runs while `terminal.shell` is unset: the account record, then
    /// the daemon's `$SHELL`; `None` when neither names one.
    #[serde(default)]
    pub login_shell: Option<String>,
    /// The release track this build was made for (`stable`, `nightly` or `dev`).
    #[serde(default = "default_track")]
    pub track: crate::version::Track,
    /// How this copy was installed, which decides how it updates.
    #[serde(default = "default_install_method")]
    pub install_method: crate::version::InstallMethod,
    /// Where secrets are kept; `None` from a daemon that does not say.
    #[serde(default)]
    pub secret_store: Option<SecretStoreInfo>,
    /// It has `chat.secrets.add` and `chat.startWithSecrets`; an older daemon does not say.
    #[serde(default)]
    pub takes_secrets: bool,
}

/// The daemon's secret store: the macOS Keychain or Windows Credential Manager.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretStoreInfo {
    /// What a user knows it as.
    pub name: String,
    /// Why it cannot be used; `None` when it answers.
    #[serde(default)]
    pub error: Option<String>,
}

fn default_track() -> crate::version::Track {
    crate::version::Track::Dev
}

fn default_install_method() -> crate::version::InstallMethod {
    crate::version::InstallMethod::Unknown
}

/// The embedding model's cache and whether it is in memory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCacheInfo {
    pub dir: String,
    /// Whether every file the model needs is in `dir`.
    pub present: bool,
    /// Total size of the model files in `dir`, in bytes; 0 when absent.
    pub size_bytes: u64,
    /// Whether the embedder is in memory right now (about 357 MB resident).
    pub loaded: bool,
    /// How long without use before the embedder is dropped from memory, in milliseconds.
    pub idle_drop_ms: u64,
}

/// Phone pairing (ADR-10, ADR-15): whether the daemon serves it, and how many devices are paired.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedDevices {
    /// Whether the daemon accepts phones: TCP+TLS is on.
    pub supported: bool,
    pub count: u32,
    /// The certificate fingerprint phones pin, when TCP is on.
    #[serde(default)]
    pub fingerprint: Option<String>,
    /// The TCP address the daemon listens on, when TCP is on.
    #[serde(default)]
    pub listen: Option<String>,
}
