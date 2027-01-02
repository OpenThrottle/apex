//! Test helpers shared by this crate's modules: a temp repo with an identity, and `git` run
//! synchronously.

use std::path::Path;

/// Run `git -C dir <args>` with a test identity and return its stdout; a failure panics.
pub(crate) fn sh(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A repository on `main` with one commit (`a` containing "a\n") and a test identity.
pub(crate) fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    sh(dir.path(), &["init", "-q", "-b", "main"]);
    sh(dir.path(), &["config", "user.name", "t"]);
    sh(dir.path(), &["config", "user.email", "t@example.com"]);
    sh(dir.path(), &["config", "commit.gpgsign", "false"]);
    // Git for Windows sets it, and a test says which line ends it expects.
    sh(dir.path(), &["config", "core.autocrlf", "false"]);
    write(dir.path(), "a", "a\n");
    sh(dir.path(), &["add", "--", "a"]);
    sh(dir.path(), &["commit", "-q", "-m", "a"]);
    dir
}

pub(crate) fn write(dir: &Path, name: &str, content: &str) {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("mkdir");
    }
    std::fs::write(path, content).expect("write");
}

/// A bare repository to use as a remote.
pub(crate) fn bare() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    sh(dir.path(), &["init", "-q", "--bare", "-b", "main"]);
    dir
}
