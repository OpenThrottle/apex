use serde::Deserialize;

use crate::Version;
use crate::feed::Release;

/// What a download is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetKind {
    /// The desktop app (a DMG on macOS).
    App,
    /// A tarball of `otd`, `ot` and `ot-mcp`.
    Cli,
    #[serde(other)]
    Other,
}

/// An operating system and CPU architecture, spelled as `release.json` does (`macos`, `linux`,
/// `windows`; `arm64`, `x86_64`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Platform {
    pub os: String,
    pub arch: String,
}

impl Platform {
    pub fn new(os: &str, arch: &str) -> Self {
        Self {
            os: os.to_owned(),
            arch: arch.to_owned(),
        }
    }

    /// The platform this binary was built for.
    pub fn current() -> Self {
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            other => other,
        };
        Self::new(std::env::consts::OS, arch)
    }
}

/// One file of an update for this platform, with where to fetch it and what to check it against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub kind: AssetKind,
    pub name: String,
    /// The size `release.json` states, in bytes.
    pub size: u64,
    pub url: String,
    pub sums_url: String,
    pub sig_url: String,
}

/// A release resolved for one platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub version: Version,
    pub release: Release,
    pub notes: String,
    pub assets: Vec<Asset>,
}

impl Update {
    pub fn asset(&self, kind: AssetKind) -> Option<&Asset> {
        self.assets.iter().find(|a| a.kind == kind)
    }
}

/// `release.json`.
#[derive(Debug, Deserialize)]
pub(crate) struct Manifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    pub platforms: Vec<ManifestPlatform>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ManifestPlatform {
    pub os: String,
    pub arch: String,
    pub assets: Vec<ManifestAsset>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ManifestAsset {
    pub kind: AssetKind,
    pub name: String,
    pub size: u64,
}
