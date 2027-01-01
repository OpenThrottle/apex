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
    /// The release's `SHA256SUMS` does not list an archive for the host's system.
    #[error("OpenThrottle {version} has no build for {system} yet, so nothing was installed")]
    NoBuild { version: String, system: String },
    /// There is no `SHA256SUMS`: a `-dev` build, say, was never released.
    #[error(
        "OpenThrottle {version} has no published release, so nothing was installed (no SHA256SUMS in {place})"
    )]
    NoRelease { version: String, place: String },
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

/// A host's operating system and processor, spelled as release files are (`macos`, `linux`; `arm64`,
/// `x86_64`). Whether a release has a build for it is in that release's `SHA256SUMS`, not here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform {
    os: &'static str,
    arch: &'static str,
}

impl Platform {
    /// Read the output of `uname -sm`: Linux or macOS, on arm64 or x86_64.
    pub fn parse_uname(text: &str) -> Result<Self, ReleaseError> {
        let mut words = text.split_whitespace();
        let (os, arch) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let known_os = match os {
            "Linux" => Some("linux"),
            "Darwin" => Some("macos"),
            _ => None,
        };
        let known_arch = match arch {
            "arm64" | "aarch64" => Some("arm64"),
            "x86_64" | "amd64" => Some("x86_64"),
            _ => None,
        };
        match (known_os, known_arch) {
            (Some(os), Some(arch)) => Ok(Self { os, arch }),
            _ => Err(ReleaseError::Unsupported(format!(
                "no OpenThrottle build for {} {}: it runs on macOS and Linux (arm64, x86_64)",
                if os.is_empty() { "?" } else { os },
                if arch.is_empty() { "?" } else { arch }
            ))),
        }
    }

    /// `linux-x86_64`, `macos-arm64`, …
    #[must_use]
    pub fn slug(self) -> String {
        format!("{}-{}", self.os, self.arch)
    }

    /// The archive for `version`: `ot-cli-1.2.3-macos-arm64.tar.gz`, holding `otd`, `ot` and `ot-mcp`.
    /// `.github/workflows/release.yml` and `release-assets.sh` make it.
    #[must_use]
    pub fn asset(self, version: &str) -> String {
        format!("ot-cli-{version}-{}.tar.gz", self.slug())
    }

    /// The system in words: `macOS (arm64)`.
    fn named(self) -> String {
        let os = if self.os == "macos" { "macOS" } else { "Linux" };
        format!("{os} ({})", self.arch)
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

    /// The address or folder, for a message.
    fn place(&self) -> String {
        match self {
            Self::Url(base) => base.clone(),
            Self::Dir(dir) => dir.display().to_string(),
        }
    }

    /// The file `name`, or `None` when the source answers that it has no such file.
    async fn fetch(&self, name: &str) -> Result<Option<Vec<u8>>, ReleaseError> {
        let fetch = |why: String| ReleaseError::Fetch {
            name: name.to_owned(),
            why,
        };
        match self {
            Self::Dir(dir) => match tokio::fs::read(dir.join(name)).await {
                Ok(bytes) => Ok(Some(bytes)),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(err) => Err(fetch(err.to_string())),
            },
            Self::Url(base) => {
                let mut curl = Command::new("curl");
                ot_platform::process::no_window(curl.as_std_mut());
                let output = curl
                    .args(["-fsSL", "--proto", "=https", "--max-time", "600"])
                    .args(["--max-filesize", &MAX_BYTES.to_string()])
                    .arg(format!("{base}/{name}"))
                    .kill_on_drop(true)
                    .output()
                    .await
                    .map_err(|err| fetch(format!("could not run curl: {err}")))?;
                if output.status.success() {
                    return Ok(Some(output.stdout));
                }
                let said = String::from_utf8_lossy(&output.stderr);
                if is_not_found(output.status.code(), &said) {
                    return Ok(None);
                }
                Err(fetch(said.trim().to_owned()))
            }
        }
    }
}

/// Whether a failed `curl -f` says that the server answered 404. Any other failure (no network, a
/// 403, a 500) says nothing about what was released.
fn is_not_found(code: Option<i32>, stderr: &str) -> bool {
    const HTTP_ERROR: i32 = 22;
    code == Some(HTTP_ERROR) && stderr.trim_end().ends_with("error: 404")
}

/// A release archive that passed its checksum.
#[derive(Debug)]
pub struct Archive {
    pub name: String,
    pub bytes: Vec<u8>,
}

impl ReleaseSource {
    /// Fetch the release's checksums, then the archive they list for `platform`, and check the one
    /// against the other. An archive that is not listed is never asked for. Nothing unverified is
    /// returned.
    pub async fn download(
        &self,
        platform: Platform,
        version: &str,
    ) -> Result<Archive, ReleaseError> {
        let name = platform.asset(version);
        let sums = self
            .fetch(SUMS_FILE)
            .await?
            .ok_or_else(|| ReleaseError::NoRelease {
                version: version.to_owned(),
                place: self.place(),
            })?;
        let expected = listed_sum(&String::from_utf8_lossy(&sums), &name).ok_or_else(|| {
            ReleaseError::NoBuild {
                version: version.to_owned(),
                system: platform.named(),
            }
        })?;
        let bytes = self
            .fetch(&name)
            .await?
            .ok_or_else(|| ReleaseError::Fetch {
                name: name.clone(),
                why: format!("SHA256SUMS lists it, but it is not in {}", self.place()),
            })?;
        verify_checksum(expected, &name, &bytes)?;
        Ok(Archive { name, bytes })
    }
}

/// The SHA-256 that `sums` (`<sha256>  <name>` per line) lists for `name`.
fn listed_sum(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        let file = file.trim().trim_start_matches('*');
        (file == name).then(|| hash.trim().to_lowercase())
    })
}

/// Check that the SHA-256 of `bytes` is `expected`.
fn verify_checksum(expected: String, name: &str, bytes: &[u8]) -> Result<(), ReleaseError> {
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

    fn platform(uname: &str) -> Platform {
        Platform::parse_uname(uname).unwrap_or_else(|e| panic!("{e}"))
    }

    /// Every system asked for, by its `uname -sm`, and its archive. Literal on purpose: these are the
    /// names of published files.
    const ARCHIVES: [(&str, &str); 4] = [
        ("Darwin arm64\n", "ot-cli-0.1.24-macos-arm64.tar.gz"),
        ("Darwin x86_64\n", "ot-cli-0.1.24-macos-x86_64.tar.gz"),
        ("Linux aarch64\n", "ot-cli-0.1.24-linux-arm64.tar.gz"),
        ("Linux x86_64\n", "ot-cli-0.1.24-linux-x86_64.tar.gz"),
    ];

    #[test]
    fn each_system_asks_for_the_archive_releases_publish() {
        for (uname, archive) in ARCHIVES {
            assert_eq!(platform(uname).asset("0.1.24"), archive);
        }
        for uname in ["FreeBSD amd64", "Linux riscv64", "Darwin", ""] {
            assert!(Platform::parse_uname(uname).is_err(), "{uname}");
        }
    }

    /// The names are made in two places in `.github/`; both must be the ones asked for here.
    #[test]
    fn the_release_workflow_and_its_script_make_the_archives_asked_for() {
        let read = |path: &str| {
            let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.github/");
            std::fs::read_to_string(format!("{root}{path}"))
                .unwrap_or_else(|e| panic!("{path}: {e}"))
        };
        // What follows `before` on its line in `text`, up to `after`.
        let between = |text: &str, before: &str, after: &str| {
            text.lines()
                .find_map(|line| {
                    let (_, rest) = line.split_once(before)?;
                    Some(rest.split_once(after)?.0.to_owned())
                })
                .unwrap_or_else(|| panic!("no line with {before:?} … {after:?}"))
        };

        let script = read("scripts/release-assets.sh");
        let listed = between(&script, "  cli=\"", "\"");
        for (uname, archive) in ARCHIVES {
            let name = listed
                .replace("$version", "0.1.24")
                .replace("$platform", &platform(uname).slug());
            assert_eq!(name, archive, "release-assets.sh lists {listed}");
        }

        let workflow = read("workflows/release.yml");
        let made = between(&workflow, "-czf \"$out/", "\"");
        let published = workflow
            .lines()
            .find_map(|line| line.trim().strip_prefix("PLATFORMS: "))
            .unwrap_or_else(|| panic!("no PLATFORMS in release.yml"));
        for (uname, archive) in &ARCHIVES[..2] {
            let platform = platform(uname);
            let name = made
                .replace("${VERSION#v}", "0.1.24")
                .replace("$ARCH", platform.arch);
            assert_eq!(name, *archive, "release.yml makes {made}");
            assert!(
                published.split(' ').any(|p| p == platform.slug()),
                "release.yml publishes {published}"
            );
        }
    }

    fn folder(files: &[(&str, &[u8])]) -> (tempfile::TempDir, ReleaseSource) {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        for (name, bytes) in files {
            std::fs::write(dir.path().join(name), bytes).unwrap_or_else(|e| panic!("{e}"));
        }
        let source = ReleaseSource::Dir(dir.path().to_owned());
        (dir, source)
    }

    #[tokio::test]
    async fn only_a_listed_archive_with_the_listed_checksum_is_returned() {
        let name = "ot-cli-0.1.24-macos-arm64.tar.gz";
        let mac = platform("Darwin arm64");
        let sums = format!("{}  {name}\n", sha256_hex(b"the build"));

        let (_dir, source) = folder(&[(SUMS_FILE, sums.as_bytes()), (name, b"the build")]);
        let archive = source.download(mac, "0.1.24").await;
        assert!(archive.is_ok_and(|a| a.name == name && a.bytes == b"the build"));

        let (_dir, source) = folder(&[(SUMS_FILE, sums.as_bytes()), (name, b"tampered")]);
        let err = source.download(mac, "0.1.24").await.err();
        let said = err.map(|e| e.to_string()).unwrap_or_default();
        assert!(
            said.contains("checksum mismatch")
                && said.contains(&sha256_hex(b"the build"))
                && said.contains(&sha256_hex(b"tampered"))
                && said.contains("Nothing was installed"),
            "{said}"
        );
    }

    /// The archives are not in the folder, so asking for one would be a `Fetch` error.
    #[tokio::test]
    async fn a_system_without_a_build_is_named_before_its_archive_is_asked_for() {
        let sums = format!("{}  ot-cli-0.1.24-macos-arm64.tar.gz\n", "0".repeat(64));
        let (_dir, source) = folder(&[(SUMS_FILE, sums.as_bytes())]);
        for (uname, said) in [
            (
                "Linux x86_64",
                "OpenThrottle 0.1.24 has no build for Linux (x86_64) yet, so nothing was installed",
            ),
            (
                "Darwin x86_64",
                "OpenThrottle 0.1.24 has no build for macOS (x86_64) yet, so nothing was installed",
            ),
        ] {
            let err = source.download(platform(uname), "0.1.24").await.err();
            assert_eq!(err.map(|e| e.to_string()).as_deref(), Some(said));
        }
        // One that is listed is asked for.
        let err = source.download(platform("Darwin arm64"), "0.1.24").await;
        assert!(matches!(err, Err(ReleaseError::Fetch { .. })), "{err:?}");
    }

    #[tokio::test]
    async fn a_version_that_was_never_released_says_so() {
        let (_dir, source) = folder(&[]);
        let err = source
            .download(platform("Darwin arm64"), "0.1.0-dev")
            .await
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(
            err.starts_with("OpenThrottle 0.1.0-dev has no published release, so nothing was"),
            "{err}"
        );
    }

    #[test]
    fn only_a_404_means_there_is_no_such_file() {
        let not_found = "curl: (22) The requested URL returned error: 404\n";
        assert!(is_not_found(Some(22), not_found));
        let forbidden = "curl: (22) The requested URL returned error: 403\n";
        assert!(!is_not_found(Some(22), forbidden));
        assert!(!is_not_found(Some(6), "curl: (6) Could not resolve host"));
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
