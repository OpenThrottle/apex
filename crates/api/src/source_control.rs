//! Wire types for `sourceControl.status`: what Settings > Source control shows (OT plan 9be2c046).

use std::collections::BTreeMap;

use ot_domain::{ForgeKind, SettingSource, SettingsScope};
use serde::{Deserialize, Serialize};

/// A setting's effective value in one scope and the layer it came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resolved<T> {
    pub value: T,
    pub source: SettingSource,
}

/// Whether a version control system can be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VcsState {
    Available,
    /// Not supported yet.
    ComingSoon,
    /// Supported but not installed (or it does not run).
    Unavailable,
}

/// One version control system.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsRow {
    /// `Git` or `Jujutsu`.
    pub name: String,
    /// The installed version, when it is installed.
    pub version: Option<String>,
    pub state: VcsState,
}

/// Whether a forge's CLI (or Bitbucket's saved login) is signed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ForgeAuth {
    Yes,
    No,
    /// Could not be told.
    Unknown,
}

/// One forge: what this machine has for it, and whether it is switched on in the scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeRow {
    pub kind: ForgeKind,
    pub display_name: String,
    /// The CLI used (`gh`), when a usable one is installed. Bitbucket has none.
    pub cli: Option<String>,
    pub version: Option<String>,
    pub authenticated: ForgeAuth,
    /// The signed-in login, when known.
    pub account: Option<String>,
    /// What is missing or what to do; `None` when all is well.
    pub reason: Option<String>,
    /// The forge signs in with a saved credential rather than a CLI (Bitbucket).
    pub needs_credential: bool,
    /// A credential is saved (for the shown repository, or the host's).
    pub credential_set: bool,
    /// The 1Password reference its token is saved as; `None` for a token itself, or none.
    #[serde(default)]
    pub credential_reference: Option<String>,
    /// `forge.<kind>.enabled`, resolved for the scope.
    pub enabled: Resolved<bool>,
}

/// What `sourceControl.status` returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceControlStatus {
    /// The scope the values are resolved for.
    pub scope: SettingsScope,
    pub version_control: Vec<VcsRow>,
    pub forges: Vec<ForgeRow>,
    /// `forge.hostMappings`: self-hosted host to forge kind.
    pub host_mappings: Resolved<BTreeMap<String, ForgeKind>>,
    /// `forge.kind`: the repository's forge, when forced (repository scope only).
    pub forge_kind: Resolved<Option<ForgeKind>>,
    /// The forge the repository resolves to (its `forge.kind`, else its remote's host); `None` at
    /// All repositories scope or when no forge can be chosen (no remote, an unmapped host).
    #[serde(default)]
    pub detected_kind: Option<ForgeKind>,
    /// `sourceControl.remote`.
    pub remote: Resolved<String>,
    /// `sourceControl.draft`.
    pub draft: Resolved<bool>,
    /// `sourceControl.baseBranch`; `None` is the repository's default branch.
    pub base_branch: Resolved<Option<String>>,
    /// `sourceControl.autoPull`. An older daemon does not send it, and does not pull.
    #[serde(default = "auto_pull_off")]
    pub auto_pull: Resolved<bool>,
}

fn auto_pull_off() -> Resolved<bool> {
    Resolved {
        value: false,
        source: SettingSource::Default,
    }
}
