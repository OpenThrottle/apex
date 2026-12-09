//! `cargo xtask local-signing`: a self-signed code-signing identity for this Mac's own builds.
//!
//! macOS ties a privacy grant (Screen Recording, Accessibility, …) to an app's designated
//! requirement. For an ad-hoc signature that is the binary's hash, so every rebuild is a new app to
//! macOS: System Settings still shows the switch on, and the app is asked again. Signed with a
//! certificate, the requirement is the bundle id plus the certificate, which stays the same from
//! build to build.
//!
//! The identity lives in its own keychain under `~/.openthrottle/signing/`, beside the password
//! that unlocks it, so signing never prompts and the login keychain and the keychain search list
//! are left alone. It is not trusted by anything and cannot be notarized: a build signed with it is
//! as undistributable as an ad-hoc one.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use crate::workspace;

/// The certificate's common name, which is what `codesign --sign` looks up.
pub(crate) const IDENTITY: &str = "OpenThrottle Local Signing";
const KEYCHAIN: &str = "local.keychain-db";
const PASSWORD: &str = "password";
/// The system LibreSSL: the PKCS#12 files Homebrew's OpenSSL 3 writes are not ones `security`
/// can import.
const OPENSSL: &str = "/usr/bin/openssl";
const CERT_CONFIG: &str = "\
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = OpenThrottle Local Signing
[ext]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
";

/// `~/.openthrottle/signing`.
fn dir() -> anyhow::Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join(".openthrottle/signing"))
}

/// The keychain holding the identity, unlocked and ready to sign with, when
/// `cargo xtask local-signing` has made one.
pub(crate) fn keychain() -> anyhow::Result<Option<PathBuf>> {
    if !cfg!(target_os = "macos") {
        return Ok(None);
    }
    let dir = dir()?;
    let keychain = dir.join(KEYCHAIN);
    if !keychain.is_file() {
        return Ok(None);
    }
    let password = fs::read_to_string(dir.join(PASSWORD))
        .with_context(|| format!("reading the keychain password in {}", dir.display()))?;
    // A keychain locks again at logout, so unlock it before each use.
    security(&["unlock-keychain", "-p", password.trim()], &keychain)?;
    Ok(Some(keychain))
}

/// Create the keychain and the identity in it. Does nothing when they already exist: a new
/// certificate would make macOS forget every grant given to builds signed with the old one.
pub(crate) fn run() -> anyhow::Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("local-signing makes a macOS code-signing identity; there is nothing to do here");
    }
    let dir = dir()?;
    let keychain = dir.join(KEYCHAIN);
    if keychain.is_file() {
        println!(
            "{IDENTITY} already exists in {}; package-dioxus and package-macos sign with it",
            keychain.display()
        );
        return Ok(());
    }
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    private(&dir, 0o700)?;

    let password = random_hex(16)?;
    let password_file = dir.join(PASSWORD);
    fs::write(&password_file, &password)
        .with_context(|| format!("writing {}", password_file.display()))?;
    private(&password_file, 0o600)?;

    let scratch = tempfile::tempdir().context("creating a scratch directory")?;
    let p12 = make_identity(scratch.path())?;
    if let Err(err) = fill_keychain(&keychain, &password, &p12) {
        // Leave nothing half-made behind, or the next run would take it for finished.
        let _ = Command::new("security")
            .arg("delete-keychain")
            .arg(&keychain)
            .output();
        return Err(err);
    }
    println!("created {IDENTITY} in {}", keychain.display());
    println!(
        "package-dioxus and package-macos now sign with it; set APPLE_SIGNING_IDENTITY=- for an ad-hoc build"
    );
    println!(
        "macOS asks once more for each privacy grant on the first build signed this way, then remembers it"
    );
    Ok(())
}

/// A self-signed code-signing certificate and its key as a PKCS#12 file in `scratch`.
fn make_identity(scratch: &Path) -> anyhow::Result<PathBuf> {
    let config = scratch.join("cert.cnf");
    let key = scratch.join("key.pem");
    let cert = scratch.join("cert.pem");
    let p12 = scratch.join("identity.p12");
    fs::write(&config, CERT_CONFIG)?;
    workspace::output(
        Command::new(OPENSSL)
            .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes"])
            .args(["-days", "7300", "-config"])
            .arg(&config)
            .arg("-keyout")
            .arg(&key)
            .arg("-out")
            .arg(&cert),
    )?;
    workspace::output(
        Command::new(OPENSSL)
            .args(["pkcs12", "-export", "-name", IDENTITY])
            .args(["-passout", &format!("pass:{P12_PASSPHRASE}"), "-inkey"])
            .arg(&key)
            .arg("-in")
            .arg(&cert)
            .arg("-out")
            .arg(&p12),
    )?;
    Ok(p12)
}

/// Guards the PKCS#12 file only while it sits in the scratch directory; `security import` refuses
/// an empty one.
const P12_PASSPHRASE: &str = "openthrottle";

fn fill_keychain(keychain: &Path, password: &str, p12: &Path) -> anyhow::Result<()> {
    security(&["create-keychain", "-p", password], keychain)?;
    // No arguments: never lock on a timer or on sleep.
    security(&["set-keychain-settings"], keychain)?;
    security(&["unlock-keychain", "-p", password], keychain)?;
    workspace::output(
        Command::new("security")
            .arg("import")
            .arg(p12)
            .arg("-k")
            .arg(keychain)
            .args(["-P", P12_PASSPHRASE, "-T", "/usr/bin/codesign"]),
    )?;
    // Let Apple's tools use the key without a dialog.
    security(
        &[
            "set-key-partition-list",
            "-S",
            "apple-tool:,apple:",
            "-s",
            "-k",
            password,
        ],
        keychain,
    )
}

/// `security <args> <keychain>`, quiet unless it fails.
fn security(args: &[&str], keychain: &Path) -> anyhow::Result<()> {
    workspace::output(Command::new("security").args(args).arg(keychain)).map(drop)
}

fn random_hex(bytes: usize) -> anyhow::Result<String> {
    let mut buffer = vec![0_u8; bytes];
    fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut buffer))
        .context("reading /dev/urandom")?;
    Ok(buffer.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(unix)]
fn private(path: &Path, mode: u32) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .with_context(|| format!("restricting {}", path.display()))
}

#[cfg(not(unix))]
fn private(_path: &Path, _mode: u32) -> anyhow::Result<()> {
    Ok(())
}
