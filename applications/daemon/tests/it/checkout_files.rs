//! `checkout.listFiles` through a real `otd`: tracked and untracked files are listed, ignored ones
//! are not.

use std::path::Path;
use std::process::Command;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{CheckoutId, CheckoutKind, NewCheckout, NewRepository};
use ot_client::{OtApiClient, codes};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

#[tokio::test]
async fn lists_tracked_and_untracked_files_but_not_ignored_ones() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;

    let repo_dir = dir.path().join("app");
    std::fs::create_dir_all(repo_dir.join("src"))?;
    git(&repo_dir, &["init", "-q", "-b", "main"]);
    std::fs::write(repo_dir.join(".gitignore"), "target/\n*.log\n")?;
    std::fs::write(repo_dir.join("src/lib.rs"), "")?;
    git(&repo_dir, &["add", "."]);
    git(&repo_dir, &["commit", "-q", "-m", "init"]);
    std::fs::write(repo_dir.join("notes 1.md"), "untracked")?;
    std::fs::write(repo_dir.join("debug.log"), "ignored")?;
    std::fs::create_dir_all(repo_dir.join("target"))?;
    std::fs::write(repo_dir.join("target/out"), "ignored")?;

    let repo = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = client
        .checkout_register(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: repo_dir.to_string_lossy().into_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;

    let files = client.checkout_list_files(checkout.id).await?;
    assert_eq!(files.paths, [".gitignore", "notes 1.md", "src/lib.rs"]);
    assert!(!files.truncated);

    let unknown = client.checkout_list_files(CheckoutId::new_v7()).await;
    assert!(is_code(&unknown, codes::NOT_FOUND), "{unknown:?}");
    Ok(())
}
