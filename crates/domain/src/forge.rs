//! Forge kinds and which one a git host belongs to.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A kind of code forge. `Forgejo` also covers Gitea, which shares its API and CLIs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ForgeKind {
    GitHub,
    GitLab,
    Bitbucket,
    Forgejo,
    AzureDevOps,
}

/// Text that is not the string form of a [`ForgeKind`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown forge kind {0:?}")]
pub struct ForgeKindParseError(pub String);

impl ForgeKind {
    /// Every kind, in a stable order.
    pub const ALL: [Self; 5] = [
        Self::GitHub,
        Self::GitLab,
        Self::Bitbucket,
        Self::Forgejo,
        Self::AzureDevOps,
    ];

    /// The stored and wire form: `github`, `gitlab`, `bitbucket`, `forgejo` or `azureDevOps`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
            Self::Bitbucket => "bitbucket",
            Self::Forgejo => "forgejo",
            Self::AzureDevOps => "azureDevOps",
        }
    }

    /// The name a person reads.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::GitLab => "GitLab",
            Self::Bitbucket => "Bitbucket",
            Self::Forgejo => "Forgejo",
            Self::AzureDevOps => "Azure DevOps",
        }
    }
}

impl fmt::Display for ForgeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ForgeKind {
    type Err = ForgeKindParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| ForgeKindParseError(s.to_owned()))
    }
}

impl Serialize for ForgeKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ForgeKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// The forge a git host belongs to. `mappings` (lower-cased host to kind, the `forge.hostMappings`
/// setting) are checked first, so they can add self-hosted hosts and override a built-in; then the
/// built-ins. An unknown host is `None`: it is never assumed to be GitHub.
#[must_use]
pub fn forge_kind_for_host(
    host: &str,
    mappings: &BTreeMap<String, ForgeKind>,
) -> Option<ForgeKind> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    // A remote's authority may still carry credentials or a port.
    let host = host.rsplit_once('@').map_or(host.as_str(), |(_, h)| h);
    let host = host.split_once(':').map_or(host, |(h, _)| h);
    if let Some(kind) = mappings.get(host) {
        return Some(*kind);
    }
    match host {
        "github.com" => Some(ForgeKind::GitHub),
        "gitlab.com" => Some(ForgeKind::GitLab),
        "bitbucket.org" => Some(ForgeKind::Bitbucket),
        "codeberg.org" => Some(ForgeKind::Forgejo),
        "dev.azure.com" | "ssh.dev.azure.com" => Some(ForgeKind::AzureDevOps),
        h if h.ends_with(".visualstudio.com") => Some(ForgeKind::AzureDevOps),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_forms_are_stable_and_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let forms = ["github", "gitlab", "bitbucket", "forgejo", "azureDevOps"];
        for (kind, form) in ForgeKind::ALL.into_iter().zip(forms) {
            assert_eq!(kind.as_str(), form);
            assert_eq!(form.parse::<ForgeKind>()?, kind);
            assert_eq!(serde_json::to_string(&kind)?, format!("\"{form}\""));
            assert_eq!(
                serde_json::from_str::<ForgeKind>(&format!("\"{form}\""))?,
                kind
            );
        }
        assert!("svn".parse::<ForgeKind>().is_err());
        assert!(serde_json::from_str::<ForgeKind>("\"GitHub\"").is_err());
        Ok(())
    }

    #[test]
    fn built_in_hosts() {
        let none = BTreeMap::new();
        for (host, want) in [
            ("github.com", Some(ForgeKind::GitHub)),
            ("GitHub.com", Some(ForgeKind::GitHub)),
            ("gitlab.com", Some(ForgeKind::GitLab)),
            ("bitbucket.org", Some(ForgeKind::Bitbucket)),
            ("codeberg.org", Some(ForgeKind::Forgejo)),
            ("dev.azure.com", Some(ForgeKind::AzureDevOps)),
            ("ssh.dev.azure.com", Some(ForgeKind::AzureDevOps)),
            ("acme.visualstudio.com", Some(ForgeKind::AzureDevOps)),
            ("git.corp.example", None),
            ("notgithub.com", None),
            ("visualstudio.com", None),
        ] {
            assert_eq!(forge_kind_for_host(host, &none), want, "{host}");
        }
    }

    #[test]
    fn mappings_add_hosts_and_override_built_ins() {
        let mappings = BTreeMap::from([
            ("git.corp.example".to_owned(), ForgeKind::GitLab),
            ("github.com".to_owned(), ForgeKind::Forgejo),
        ]);
        assert_eq!(
            forge_kind_for_host("Git.Corp.Example", &mappings),
            Some(ForgeKind::GitLab)
        );
        assert_eq!(
            forge_kind_for_host("github.com", &mappings),
            Some(ForgeKind::Forgejo)
        );
        assert_eq!(
            forge_kind_for_host("gitlab.com", &mappings),
            Some(ForgeKind::GitLab)
        );
        assert_eq!(forge_kind_for_host("other.example", &mappings), None);
    }
}
