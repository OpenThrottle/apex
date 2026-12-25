//! Tests of `scripts/install/install.sh` against a fake release folder (`OT_INSTALL_RELEASE_DIR`).
//! The three binaries are stand-in shell scripts, so no build is needed.

// The helpers are test code too, which `allow-unwrap-in-tests` does not see.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sha2::{Digest as _, Sha256};

const SCRIPT: &str = "../scripts/install/install.sh";

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(SCRIPT)
}

fn run(program: &str, args: &[&str], dir: &Path) {
    let status = Command::new(program)
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success(), "{program} {args:?}");
}

fn platform() -> (&'static str, &'static str) {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    (os, arch)
}

/// Whether this machine's `minisign` can make and check the release's kind of signature.
fn has_minisign() -> bool {
    Command::new("minisign")
        .arg("-h")
        .output()
        .is_ok_and(|out| {
            [out.stdout, out.stderr]
                .iter()
                .any(|text| String::from_utf8_lossy(text).contains("SLH-DSA"))
        })
}

struct Fake {
    dir: tempfile::TempDir,
    public_key: Option<String>,
}

impl Fake {
    /// Stable 1.9.0, Nightly 1.10.0 and a draft 2.0.0, listed out of order.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let release = dir.path().join("release");
        std::fs::create_dir_all(&release).unwrap();
        let public_key = has_minisign().then(|| {
            run(
                "minisign",
                &["-G", "-W", "-f", "-p", "key.pub", "-s", "key"],
                dir.path(),
            );
            let text = std::fs::read_to_string(dir.path().join("key.pub")).unwrap();
            text.lines().nth(1).unwrap().to_owned()
        });
        let entry = |tag: &str, draft: bool, prerelease: bool| {
            format!(
                r#"{{"url":"x","tag_name":"{tag}","name":"{tag}","draft":{draft},"prerelease":{prerelease},"body":"notes, with \"tag_name\": \"v9.9.9\""}}"#
            )
        };
        std::fs::write(
            release.join("releases.json"),
            format!(
                "[{},{},{}]",
                entry("v1.9.0", false, false),
                entry("v2.0.0", true, false),
                entry("v1.10.0", false, true),
            ),
        )
        .unwrap();
        let fake = Self { dir, public_key };
        fake.publish("1.9.0");
        fake.publish("1.10.0");
        fake
    }

    fn publish(&self, version: &str) {
        let bins = self.dir.path().join("bins");
        std::fs::create_dir_all(&bins).unwrap();
        for name in ["otd", "ot", "ot-mcp"] {
            let path = bins.join(name);
            std::fs::write(
                &path,
                format!("#!/bin/sh\n[ \"$1\" = service ] && exit 2\necho {name} {version}\n"),
            )
            .unwrap();
            run("chmod", &["755", name], &bins);
        }
        let out = self.dir.path().join("release").join(format!("v{version}"));
        std::fs::create_dir_all(&out).unwrap();
        let (os, arch) = platform();
        let tarball = format!("ot-cli-{version}-{os}-{arch}.tar.gz");
        let path = out.join(&tarball);
        run(
            "tar",
            &[
                "-czf",
                path.to_str().unwrap(),
                "-C",
                bins.to_str().unwrap(),
                "otd",
                "ot",
                "ot-mcp",
            ],
            &out,
        );
        let hash: String = Sha256::digest(std::fs::read(&path).unwrap())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        std::fs::write(out.join("SHA256SUMS"), format!("{hash}  {tarball}\n")).unwrap();
        if self.public_key.is_some() {
            let key = self.dir.path().join("key");
            run(
                "minisign",
                &[
                    "-S",
                    "-s",
                    key.to_str().unwrap(),
                    "-m",
                    "SHA256SUMS",
                    "-x",
                    "SHA256SUMS.sig",
                ],
                &out,
            );
        }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn prefix(&self) -> PathBuf {
        self.dir.path().join("a prefix")
    }

    fn install(&self, args: &[&str]) -> Output {
        std::fs::create_dir_all(self.home()).unwrap();
        let mut command = Command::new("sh");
        command
            .arg(script())
            .arg("--prefix")
            .arg(self.prefix())
            .args(args)
            .env("HOME", self.home())
            .env_remove("SUDO_USER")
            .env("OT_INSTALL_RELEASE_DIR", self.dir.path().join("release"));
        if let Some(key) = &self.public_key {
            command.env("OT_INSTALL_PUBLIC_KEY", key);
        }
        command.output().unwrap()
    }

    fn marker(&self) -> PathBuf {
        self.home().join(".openthrottle/apex/install-method")
    }

    fn version_of(&self, name: &str) -> String {
        let out = Command::new(self.prefix().join("bin").join(name))
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn installed(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.prefix().join("bin")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn installs_the_track_s_newest_release_and_uninstalls_it() {
    let fake = Fake::new();
    let out = fake.install(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(fake.installed(), ["ot", "ot-mcp", "otd"]);
    for name in ["otd", "ot", "ot-mcp"] {
        assert_eq!(fake.version_of(name), format!("{name} 1.9.0"));
    }
    assert_eq!(std::fs::read_to_string(fake.marker()).unwrap(), "script\n");
    let printed = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(printed.contains("ot daemon start") && printed.contains("ot doctor"));

    let out = fake.install(&["--nightly"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(fake.version_of("ot"), "ot 1.10.0");

    let out = fake.install(&["--uninstall"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(fake.installed().is_empty());
    assert!(!fake.marker().exists());
}

#[test]
fn a_tampered_tarball_installs_nothing() {
    let fake = Fake::new();
    let (os, arch) = platform();
    let tarball = fake
        .dir
        .path()
        .join(format!("release/v1.9.0/ot-cli-1.9.0-{os}-{arch}.tar.gz"));
    let mut bytes = std::fs::read(&tarball).unwrap();
    bytes.push(0);
    std::fs::write(&tarball, bytes).unwrap();

    let out = fake.install(&[]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("checksum"), "{}", stderr(&out));
    assert!(fake.installed().is_empty());
    assert!(!fake.marker().exists());
}

#[test]
fn a_changed_checksum_list_fails_the_signature() {
    let fake = Fake::new();
    if fake.public_key.is_none() {
        return;
    }
    let sums = fake.dir.path().join("release/v1.9.0/SHA256SUMS");
    let mut text = std::fs::read_to_string(&sums).unwrap();
    text.push_str("0000  extra\n");
    std::fs::write(&sums, text).unwrap();

    let out = fake.install(&[]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("signature"), "{}", stderr(&out));
    assert!(fake.installed().is_empty());
}

#[test]
fn a_link_it_did_not_make_is_left_alone() {
    let fake = Fake::new();
    let bin = fake.prefix().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink("/nowhere/ot", bin.join("ot")).unwrap();

    let out = fake.install(&[]);
    assert!(!out.status.success());
    assert_eq!(fake.installed(), ["ot"]);
    // Nothing of its own is there, so uninstalling removes nothing either.
    assert!(fake.install(&["--uninstall"]).status.success());
    assert_eq!(fake.installed(), ["ot"]);
}

#[test]
fn refuses_root_without_a_prefix() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("id"), "#!/bin/sh\necho 0\n").unwrap();
    run("chmod", &["755", "id"], dir.path());
    let path = format!(
        "{}:{}",
        dir.path().display(),
        std::env::var("PATH").unwrap()
    );
    let out = Command::new("sh")
        .arg(script())
        .env("PATH", path)
        .env("HOME", dir.path())
        .env("OT_INSTALL_RELEASE_DIR", dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("root"), "{}", stderr(&out));
}

#[test]
fn both_scripts_carry_the_committed_signing_key() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let public = std::fs::read_to_string(root.join("keys/update.pub")).unwrap();
    let key = public.lines().nth(1).unwrap();
    for name in ["scripts/install/install.sh", "scripts/install/install.ps1"] {
        let text = std::fs::read_to_string(root.join(name)).unwrap();
        assert!(text.contains(key), "{name}");
    }
}

#[test]
fn shellcheck_passes() {
    // Checked wherever shellcheck is installed.
    let Ok(out) = Command::new("shellcheck").arg(script()).output() else {
        return;
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}
