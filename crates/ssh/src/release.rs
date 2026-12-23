//! The release build to install on a host, and proof it is the one that was published.

use std::path::PathBuf;

use sha2::{Digest as _, Sha256};
use tokio::process::Command;

/// Where release builds come from, overriding the default (an `https://` base URL, or a folder).
const RELEASE_ENV: &str = "OT_SSH_RELEASE_URL";
/// The default base: GitHub's release of the version being installed.
const DEFAULT_BASE: &str = "https://github.com/openthrottle/apex/releases/download";
/// The file listing every asset's SHA-256, in the form `sha256sum` writes.
const SUMS_FILE: &str = "SHA256SUMS";
/// The largest download accepted.
const MAX_BYTES: u64 = 200 * 1024 * 1024;

/// Why a release build could not be fetched or trusted.
#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    #[error("{0}")]
    Unsupported(String),
    #[error("could not download {name}: {why}")]
    Fetch { name: String, why: String },
    #[error("the release has no checksum for {0}, so it was not installed")]
    NoChecksum(String),
    #[error(
        "checksum mismatch for {name}: the release lists {expected} but the download is {actual}. Nothing was installed"
    )]
    Mismatch {
        name: String,
        expected: String,
        actual: String,
    },
    #[error("{0} is not an https:// address or a folder; refusing to download over plain http")]
    Insecure(String),
}

/// A host's operating system and processor, as far as releases are built for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform {
    os: &'static str,
    arch: &'static str,
}

impl Platform {
    /// Read the output of `uname -sm`: Linux on x86_64 or aarch64, macOS on arm64.
    pub fn parse_uname(text: &str) -> Result<Self, ReleaseError> {
        let mut words = text.split_whitespace();
        let (os, arch) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let unsupported = || {
            ReleaseError::Unsupported(format!(
                "no OpenThrottle build for {} {}: it runs on Linux (x86_64, aarch64) and macOS (arm64)",
                if os.is_empty() { "?" } else { os },
                if arch.is_empty() { "?" } else { arch }
            ))
        };
        match (os, arch) {
            ("Linux", "x86_64" | "amd64") => Ok(Self {
                os: "linux",
                arch: "x86_64",
            }),
            ("Linux", "aarch64" | "arm64") => Ok(Self {
                os: "linux",
                arch: "aarch64",
            }),
            ("Darwin", "arm64") => Ok(Self {
                os: "macos",
                arch: "aarch64",
            }),
            _ => Err(unsupported()),
        }
    }

    /// `linux-x86_64`, `macos-aarch64`, …
    #[must_use]
    pub fn slug(self) -> String {
        format!("{}-{}", self.os, self.arch)
    }

    /// The archive for `version`: `otd-1.2.3-linux-x86_64.tar.gz`, holding `otd` and `ot`.
    #[must_use]
    pub fn asset(self, version: &str) -> String {
        format!("otd-{version}-{}.tar.gz", self.slug())
    }
}

/// Where to fetch release files from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReleaseSource {
    /// `<base>/<name>` over https.
    Url(String),
    /// A folder holding the files.
    Dir(PathBuf),
}

impl ReleaseSource {
    /// `$OT_SSH_RELEASE_URL` (an https base or a folder), else the version's GitHub release.
    pub fn for_version(version: &str) -> Result<Self, ReleaseError> {
        match std::env::var(RELEASE_ENV).ok().filter(|v| !v.is_empty()) {
            Some(value) => Self::parse(&value),
            None => Ok(Self::Url(format!("{DEFAULT_BASE}/v{version}"))),
        }
    }

    pub fn parse(value: &str) -> Result<Self, ReleaseError> {
        if value.starts_with("https://") {
            Ok(Self::Url(value.trim_end_matches('/').to_owned()))
        } else if value.contains("://") {
            Err(ReleaseError::Insecure(value.to_owned()))
        } else {
            Ok(Self::Dir(PathBuf::from(value)))
        }
    }

    async fn fetch(&self, name: &str) -> Result<Vec<u8>, ReleaseError> {
        let fetch = |why: String| ReleaseError::Fetch {
            name: name.to_owned(),
            why,
        };
        match self {
            Self::Dir(dir) => tokio::fs::read(dir.join(name))
                .await
                .map_err(|err| fetch(err.to_string())),
            Self::Url(base) => {
                let output = Command::new("curl")
                    .args(["-fsSL", "--proto", "=https", "--max-time", "600"])
                    .args(["--max-filesize", &MAX_BYTES.to_string()])
                    .arg(format!("{base}/{name}"))
                    .kill_on_drop(true)
                    .output()
                    .await
                    .map_err(|err| fetch(format!("could not run curl: {err}")))?;
                if output.status.success() {
                    Ok(output.stdout)
                } else {
                    Err(fetch(
                        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
                    ))
                }
            }
        }
    }
}

/// A release archive that passed its checksum.
#[derive(Debug)]
pub struct Archive {
    pub name: String,
    pub bytes: Vec<u8>,
}

impl ReleaseSource {
    /// Fetch the archive for `platform` and the release's checksums, and check the one against the
    /// other. Nothing unverified is returned.
    pub async fn download(
        &self,
        platform: Platform,
        version: &str,
    ) -> Result<Archive, ReleaseError> {
        let name = platform.asset(version);
        let sums = self.fetch(SUMS_FILE).await?;
        let bytes = self.fetch(&name).await?;
        verify_checksum(&String::from_utf8_lossy(&sums), &name, &bytes)?;
        Ok(Archive { name, bytes })
    }
}

/// Check `bytes` against the line for `name` in `sums` (`<sha256>  <name>` per line).
pub fn verify_checksum(sums: &str, name: &str, bytes: &[u8]) -> Result<(), ReleaseError> {
    let expected = sums
        .lines()
        .filter_map(|line| {
            let (hash, file) = line.split_once(char::is_whitespace)?;
            let file = file.trim().trim_start_matches('*');
            (file == name).then(|| hash.trim().to_lowercase())
        })
        .next()
        .ok_or_else(|| ReleaseError::NoChecksum(name.to_owned()))?;
    let actual = hex(&Sha256::digest(bytes));
    if expected == actual {
        Ok(())
    } else {
        Err(ReleaseError::Mismatch {
            name: name.to_owned(),
            expected,
            actual,
        })
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// The SHA-256 of `bytes` as lowercase hex (for writing a checksums file).
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_platforms_releases_are_built_for_are_read() {
        let p = |t| Platform::parse_uname(t).map(|p| p.slug());
        assert_eq!(p("Linux x86_64\n").ok().as_deref(), Some("linux-x86_64"));
        assert_eq!(p("Linux aarch64").ok().as_deref(), Some("linux-aarch64"));
        assert_eq!(p("Darwin arm64").ok().as_deref(), Some("macos-aarch64"));
        assert!(p("Darwin x86_64").is_err());
        assert!(p("FreeBSD amd64").is_err());
        assert!(p("").is_err());
    }

    #[test]
    fn a_matching_checksum_passes_and_a_changed_file_is_refused_with_both_sums() {
        let bytes = b"otd build";
        let sums = format!("{}  otd-1-linux-x86_64.tar.gz\n", sha256_hex(bytes));
        assert!(verify_checksum(&sums, "otd-1-linux-x86_64.tar.gz", bytes).is_ok());
        let err = verify_checksum(&sums, "otd-1-linux-x86_64.tar.gz", b"tampered")
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(
            err.contains("checksum mismatch") && err.contains("Nothing was installed"),
            "{err}"
        );
        assert!(matches!(
            verify_checksum(&sums, "other.tar.gz", bytes),
            Err(ReleaseError::NoChecksum(_))
        ));
    }

    #[test]
    fn plain_http_is_never_a_source() {
        assert!(matches!(
            ReleaseSource::parse("http://example.com/x"),
            Err(ReleaseError::Insecure(_))
        ));
        assert!(matches!(
            ReleaseSource::parse("https://example.com/x/"),
            Ok(ReleaseSource::Url(u)) if u == "https://example.com/x"
        ));
        assert!(matches!(
            ReleaseSource::parse("/tmp/rel"),
            Ok(ReleaseSource::Dir(_))
        ));
    }
}
