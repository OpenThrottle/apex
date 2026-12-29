//! The `otd` on a host: look, install a matching release, start it, mint a token.
//!
//! Everything is a command run over the host's [`Ssh`] master in batch mode, wrapped in `sh -c` so
//! the user's login shell (fish, say) does not matter. Nothing here stores a password; nothing
//! beyond `otd` and `ot` is installed (the archive also holds `ot-mcp`), and no Node.

use std::time::Duration;

use crate::{Platform, ReleaseError, ReleaseSource, Ssh, SshError, Target, shell_quote};

/// Where the host keeps what is installed, relative to its home folder.
pub const REMOTE_BIN: &str = ".openthrottle/bin";
const QUICK: Duration = Duration::from_secs(30);
const INSTALL: Duration = Duration::from_secs(300);

/// Why a host's runtime could not be made ready.
#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error(transparent)]
    Ssh(#[from] SshError),
    #[error(transparent)]
    Release(#[from] ReleaseError),
    /// The host answered, but not as expected.
    #[error("{0}")]
    Remote(String),
}

/// What is installed on the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Installed {
    /// `otd` and `ot` both run and are the expected version.
    Current,
    /// Nothing runs from the install folder.
    Missing,
    /// Something runs, at another version.
    Different(String),
}

/// What [`inspect`] found.
#[derive(Clone, Debug)]
pub struct Inspection {
    pub platform: Platform,
    pub installed: Installed,
}

/// What [`ensure`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ensured {
    pub platform: Platform,
    /// A release build was copied over (it was missing, or at another version).
    pub installed: bool,
    /// The version that was replaced, if one was there.
    pub replaced: Option<String>,
}

fn sh(script: &str) -> String {
    format!("sh -c {}", shell_quote(script))
}

/// The last word of `otd 1.2.3` (`otd --version`'s line).
fn version_of(line: &str) -> Option<String> {
    let word = line.split_whitespace().last()?;
    word.chars().next().filter(char::is_ascii_digit)?;
    Some(word.to_owned())
}

/// Look at the host without changing it: its platform, and whether the right `otd` is installed.
pub async fn inspect(
    ssh: &Ssh,
    target: &Target,
    expected_version: &str,
) -> Result<Inspection, RuntimeError> {
    let uname = ssh.run(target, &sh("uname -sm"), None, QUICK).await?;
    let platform = Platform::parse_uname(&uname)?;
    let found = ssh
        .run(
            target,
            &sh(&format!(
                "d=\"$HOME/{REMOTE_BIN}\"; \
                 \"$d/otd\" --version 2>/dev/null || echo none; \
                 \"$d/ot\" --version 2>/dev/null || echo none; true"
            )),
            None,
            QUICK,
        )
        .await?;
    let mut lines = found.lines();
    let otd = lines.next().and_then(version_of);
    let ot = lines.next().and_then(version_of);
    let installed = match (otd, ot) {
        (Some(a), Some(b)) if a == expected_version && b == expected_version => Installed::Current,
        (None, None) => Installed::Missing,
        (Some(a), _) if a != expected_version => Installed::Different(a),
        (_, Some(b)) if b != expected_version => Installed::Different(b),
        // One of the two is there and the other is not: install both afresh.
        _ => Installed::Missing,
    };
    Ok(Inspection {
        platform,
        installed,
    })
}

/// Make the host's runtime the expected version: reuse it when it is, otherwise fetch the release
/// build for the host's platform, check it against the release's checksums *here* (so nothing
/// unverified reaches the host), unpack it into place and check it runs. A running `otd` of the
/// old version is stopped first.
pub async fn ensure(
    ssh: &Ssh,
    target: &Target,
    expected_version: &str,
    source: &ReleaseSource,
) -> Result<Ensured, RuntimeError> {
    let found = inspect(ssh, target, expected_version).await?;
    let replaced = match found.installed {
        Installed::Current => {
            return Ok(Ensured {
                platform: found.platform,
                installed: false,
                replaced: None,
            });
        }
        Installed::Missing => None,
        Installed::Different(version) => Some(version),
    };
    let archive = source.download(found.platform, expected_version).await?;
    let script = format!(
        "set -e; d=\"$HOME/{REMOTE_BIN}\"; mkdir -p \"$d\"; t=\"$d/.install.$$\"; \
         rm -rf \"$t\"; mkdir \"$t\"; trap 'rm -rf \"$t\"' EXIT; \
         tar xzf - -C \"$t\"; test -f \"$t/otd\"; test -f \"$t/ot\"; \
         chmod 755 \"$t/otd\" \"$t/ot\"; \
         if [ -x \"$d/ot\" ]; then \"$d/ot\" daemon stop >/dev/null 2>&1 || true; fi; \
         mv -f \"$t/otd\" \"$d/otd\"; mv -f \"$t/ot\" \"$d/ot\""
    );
    ssh.run(target, &sh(&script), Some(&archive.bytes), INSTALL)
        .await?;
    let after = inspect(ssh, target, expected_version).await?;
    if after.installed != Installed::Current {
        return Err(RuntimeError::Remote(format!(
            "installed {} on {} but its otd does not report version {expected_version}: {:?}",
            archive.name,
            target.display(),
            after.installed
        )));
    }
    Ok(Ensured {
        platform: found.platform,
        installed: true,
        replaced,
    })
}

/// Start the host's `otd` socket-only (no TCP), detached, and wait until it answers. Does nothing
/// when one already runs.
pub async fn start(ssh: &Ssh, target: &Target) -> Result<(), RuntimeError> {
    let out = ssh
        .run(
            target,
            &sh(&format!(
                "d=\"$HOME/{REMOTE_BIN}\"; \
                 nohup \"$d/ot\" daemon start --otd \"$d/otd\" -- --sign-in off </dev/null 2>&1"
            )),
            None,
            Duration::from_secs(90),
        )
        .await?;
    tracing::debug!(host = %target.display(), out = %out.trim(), "started otd");
    Ok(())
}

/// Run `ot pair --local-token` on the host: it makes a device token for `name` with `scopes` (a
/// comma-separated list), turning on a loopback-only listener if there is none, and prints one JSON
/// object. Being able to SSH in is being that user, so no code is asked.
pub async fn mint(
    ssh: &Ssh,
    target: &Target,
    name: &str,
    scopes: &str,
) -> Result<String, RuntimeError> {
    let out = ssh
        .run(
            target,
            &sh(&format!(
                "\"$HOME/{REMOTE_BIN}/ot\" pair --local-token --name {} --scopes {}",
                shell_quote(name),
                shell_quote(scopes)
            )),
            None,
            Duration::from_secs(60),
        )
        .await?;
    Ok(out)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::sha256_hex;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    /// A stand-in `ssh` that runs the remote command here, with `home` as the host's home. It knows
    /// nothing of an `otd` that runs here, as a host does not.
    fn fake_ssh(dir: &Path, home: &Path) -> Ssh {
        let bin = dir.join("fake-ssh");
        let script = format!(
            "#!/bin/sh\nfor v in $(env | sed -n 's/^\\(OTD_[A-Z_]*\\)=.*/\\1/p'); do unset \"$v\"; done\nHOME='{}'; export HOME\ncase \" $* \" in *\" -O \"*) exit 0;; esac\nfor last; do :; done\nexec sh -c \"$last\"\n",
            home.display()
        );
        std::fs::write(&bin, script).unwrap_or_else(|e| panic!("{e}"));
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755))
            .unwrap_or_else(|e| panic!("{e}"));
        Ssh::new(dir.join("control")).with_bin(bin)
    }

    /// A release folder for this machine's platform holding what a published archive holds;
    /// each program reports `version`.
    fn release(dir: &Path, version: &str, lie_about_the_sum: bool) -> Option<ReleaseSource> {
        let uname = std::process::Command::new("uname")
            .arg("-sm")
            .output()
            .ok()?;
        let platform = Platform::parse_uname(&String::from_utf8_lossy(&uname.stdout)).ok()?;
        let stage = dir.join("stage");
        std::fs::create_dir_all(&stage).ok()?;
        for name in ["otd", "ot", "ot-mcp"] {
            let path = stage.join(name);
            std::fs::write(
                &path,
                format!("#!/bin/sh\ncase \"$1\" in --version) echo \"{name} {version}\";; esac\n"),
            )
            .ok()?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).ok()?;
        }
        let rel = dir.join("release");
        std::fs::create_dir_all(&rel).ok()?;
        let asset = platform.asset(version);
        let status = std::process::Command::new("tar")
            .arg("czf")
            .arg(rel.join(&asset))
            .args(["-C"])
            .arg(&stage)
            .args(["otd", "ot", "ot-mcp"])
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }
        let bytes = std::fs::read(rel.join(&asset)).ok()?;
        let sum = if lie_about_the_sum {
            "0".repeat(64)
        } else {
            sha256_hex(&bytes)
        };
        std::fs::write(rel.join("SHA256SUMS"), format!("{sum}  {asset}\n")).ok()?;
        Some(ReleaseSource::Dir(rel))
    }

    /// The files in the host's install folder.
    fn installed(home: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(home.join(REMOTE_BIN)).unwrap_or_else(|e| panic!("{e}"));
        let mut names: Vec<String> = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn target() -> Target {
        Target::parse("testhost").unwrap_or_else(|e| panic!("{e}"))
    }

    #[tokio::test]
    async fn a_missing_runtime_is_installed_and_then_reused() {
        let tmp = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap_or_else(|e| panic!("{e}"));
        let Some(source) = release(tmp.path(), "9.9.9", false) else {
            return; // no tar, or a platform releases are not built for
        };
        let ssh = fake_ssh(tmp.path(), &home);
        let found = inspect(&ssh, &target(), "9.9.9")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(found.installed, Installed::Missing);
        let first = ensure(&ssh, &target(), "9.9.9", &source)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(first.installed && first.replaced.is_none());
        assert_eq!(installed(&home), ["ot", "otd"], "and not ot-mcp");
        let second = ensure(&ssh, &target(), "9.9.9", &source)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(!second.installed, "a matching otd is reused");
    }

    #[tokio::test]
    async fn a_version_mismatch_installs_the_matching_build_over_it() {
        let tmp = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap_or_else(|e| panic!("{e}"));
        let old_dir = tmp.path().join("old");
        let Some(old) = release(&old_dir, "1.0.0", false) else {
            return;
        };
        let Some(new) = release(tmp.path(), "2.0.0", false) else {
            return;
        };
        let ssh = fake_ssh(tmp.path(), &home);
        ensure(&ssh, &target(), "1.0.0", &old)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let found = inspect(&ssh, &target(), "2.0.0")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(found.installed, Installed::Different("1.0.0".to_owned()));
        let done = ensure(&ssh, &target(), "2.0.0", &new)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(done.installed);
        assert_eq!(done.replaced.as_deref(), Some("1.0.0"));
        let found = inspect(&ssh, &target(), "2.0.0")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(found.installed, Installed::Current);
    }

    #[tokio::test]
    async fn a_checksum_mismatch_refuses_and_touches_nothing_on_the_host() {
        let tmp = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap_or_else(|e| panic!("{e}"));
        let Some(source) = release(tmp.path(), "9.9.9", true) else {
            return;
        };
        let ssh = fake_ssh(tmp.path(), &home);
        let err = ensure(&ssh, &target(), "9.9.9", &source)
            .await
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(err.contains("checksum mismatch"), "{err}");
        assert!(!home.join(REMOTE_BIN).exists(), "nothing was installed");
    }

    #[tokio::test]
    async fn a_release_without_this_system_installs_nothing() {
        let tmp = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap_or_else(|e| panic!("{e}"));
        let Some(source) = release(tmp.path(), "9.9.9", false) else {
            return;
        };
        std::fs::write(
            tmp.path().join("release/SHA256SUMS"),
            format!("{}  release.json\n", "0".repeat(64)),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let ssh = fake_ssh(tmp.path(), &home);
        let err = ensure(&ssh, &target(), "9.9.9", &source).await.err();
        assert!(
            matches!(
                err,
                Some(RuntimeError::Release(ReleaseError::NoBuild { .. }))
            ),
            "{err:?}"
        );
        assert!(!home.join(REMOTE_BIN).exists(), "nothing was installed");
    }

    /// The real thing: both macOS archives of a published release from the default address, and this
    /// Mac's own installed. No `otd` is started.
    #[tokio::test]
    #[ignore = "downloads a published release (about 100 MB); needs a Mac"]
    async fn a_published_release_downloads_and_installs() {
        const VERSION: &str = "0.1.24";
        let source = ReleaseSource::for_version(VERSION).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            source,
            ReleaseSource::Url(
                "https://github.com/openthrottle/apex/releases/download/v0.1.24".to_owned()
            ),
            "unset OT_SSH_RELEASE_URL"
        );
        for (uname, name) in [
            ("Darwin arm64", "ot-cli-0.1.24-macos-arm64.tar.gz"),
            ("Darwin x86_64", "ot-cli-0.1.24-macos-x86_64.tar.gz"),
        ] {
            let platform = Platform::parse_uname(uname).unwrap_or_else(|e| panic!("{e}"));
            let archive = source
                .download(platform, VERSION)
                .await
                .unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(archive.name, name);
            println!(
                "{name}: {} bytes, sha256 {}",
                archive.bytes.len(),
                sha256_hex(&archive.bytes)
            );
        }
        let never = ReleaseSource::for_version("0.0.0-dev").unwrap_or_else(|e| panic!("{e}"));
        let mac = Platform::parse_uname("Darwin arm64").unwrap_or_else(|e| panic!("{e}"));
        let err = never.download(mac, "0.0.0-dev").await;
        assert!(
            matches!(err, Err(ReleaseError::NoRelease { .. })),
            "{err:?}"
        );

        let tmp = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap_or_else(|e| panic!("{e}"));
        let ssh = fake_ssh(tmp.path(), &home);
        let done = ensure(&ssh, &target(), VERSION, &source)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(done.installed);
        assert_eq!(installed(&home), ["ot", "otd"]);
        let found = inspect(&ssh, &target(), VERSION)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(found.installed, Installed::Current);
        println!("installed {VERSION} for {}", found.platform.slug());
    }
}
