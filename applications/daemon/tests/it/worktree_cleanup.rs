//! Worktree cleanup (OT plan 4ae66d2c) through a real `otd`: `worktrees.cleanupPreview`, `cleanupNow` and
//! `worktrees.cleanupLog` and the scheduled `worktree_reap` pass.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{
    CheckoutKind, InactiveDays, NewCheckout, NewPlan, NewRepository, Patch, Repository, RunStatus,
    SettingsScope, WorktreeSettingsPatch,
};
use ot_client::{CleanupAction, CleanupPolicy, Client, OtApiClient, WorktreeCleanupEntry, codes};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

struct Repo {
    repository: Repository,
    worktree: PathBuf,
    worktree_id: ot_client::domain::CheckoutId,
}

/// A repository whose worktree `ot/done` is already in origin's main, registered as managed.
async fn merged_worktree(client: &Client, root: &Path) -> anyhow::Result<Repo> {
    let origin = root.join("origin.git");
    let primary = root.join("primary");
    let worktree = root.join("worktrees").join("done");
    for dir in [&origin, &primary] {
        std::fs::create_dir_all(dir)?;
    }
    git(&origin, &["init", "--bare", "-b", "main"])?;
    git(&primary, &["init", "-b", "main"])?;
    git(
        &primary,
        &["remote", "add", "origin", &origin.to_string_lossy()],
    )?;
    git(&primary, &["commit", "--allow-empty", "-m", "chore: init"])?;
    git(&primary, &["push", "-u", "origin", "main"])?;
    git(
        &primary,
        &[
            "worktree",
            "add",
            "-b",
            "ot/done",
            &worktree.to_string_lossy(),
        ],
    )?;
    git(&worktree, &["commit", "--allow-empty", "-m", "feat: done"])?;
    // Lands by a merge commit: a fast-forwarded tip is indistinguishable from an empty branch.
    git(
        &primary,
        &["merge", "--no-ff", "-m", "merge done", "ot/done"],
    )?;
    git(&primary, &["push", "origin", "main"])?;

    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            default_branch: Some("main".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: primary.to_string_lossy().into_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let checkout = client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Worktree,
            path: worktree.to_string_lossy().into_owned(),
            branch: Some("ot/done".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: true,
        })
        .await?;
    Ok(Repo {
        repository,
        worktree,
        worktree_id: checkout.id,
    })
}

async fn merged_policy(client: &Client, scope: SettingsScope) -> anyhow::Result<()> {
    client
        .settings_worktrees_set(
            scope,
            WorktreeSettingsPatch {
                delete_merged: Patch::Set(true),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    Ok(())
}

fn only(entries: &[WorktreeCleanupEntry]) -> anyhow::Result<&WorktreeCleanupEntry> {
    anyhow::ensure!(entries.len() == 1, "expected one entry, got {entries:?}");
    Ok(&entries[0])
}

#[tokio::test]
async fn preview_reports_without_removing_and_cleanup_now_removes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_with(dir.path(), FAST, &["--forge", "fake"]).await?;
    let client = otd.unix().await?;
    let repo = merged_worktree(&client, dir.path()).await?;

    // Every policy is off by default: nothing is picked.
    let none = client
        .worktrees_cleanup_preview(SettingsScope::Global)
        .await?;
    assert!(none.is_empty());

    merged_policy(&client, SettingsScope::Global).await?;
    let preview = client
        .worktrees_cleanup_preview(SettingsScope::Global)
        .await?;
    let entry = only(&preview)?;
    assert_eq!(entry.checkout_id, repo.worktree_id);
    assert_eq!(entry.repository_id, repo.repository.id);
    assert_eq!(entry.branch.as_deref(), Some("ot/done"));
    assert_eq!(entry.policy, CleanupPolicy::Merged);
    assert_eq!(entry.action, CleanupAction::WouldRemove);
    assert!(!entry.reason.is_empty());
    assert!(repo.worktree.is_dir(), "a preview removes nothing");
    assert_eq!(
        client
            .worktrees_cleanup_preview(SettingsScope::Repository(repo.repository.id))
            .await?,
        preview
    );

    // A dirty worktree is previewed as refused, with the guard's reason.
    std::fs::write(repo.worktree.join("notes.txt"), "mine")?;
    let dirty = client
        .worktrees_cleanup_preview(SettingsScope::Global)
        .await?;
    assert_eq!(only(&dirty)?.action, CleanupAction::Refused);
    assert!(only(&dirty)?.reason.contains("uncommitted"));
    std::fs::remove_file(repo.worktree.join("notes.txt"))?;

    // Dry run turns cleanupNow into a report as well.
    client
        .settings_worktrees_set(
            SettingsScope::Repository(repo.repository.id),
            WorktreeSettingsPatch {
                dry_run: Patch::Set(true),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    let dry = client
        .worktrees_cleanup_now(SettingsScope::Repository(repo.repository.id))
        .await?;
    assert_eq!(only(&dry)?.action, CleanupAction::WouldRemove);
    assert!(repo.worktree.is_dir());

    client
        .settings_worktrees_set(
            SettingsScope::Repository(repo.repository.id),
            WorktreeSettingsPatch {
                dry_run: Patch::Clear,
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    let done = client.worktrees_cleanup_now(SettingsScope::Global).await?;
    assert_eq!(only(&done)?.action, CleanupAction::Removed);
    assert!(!repo.worktree.exists());
    assert!(
        client
            .checkout_list(Some(repo.repository.id))
            .await?
            .iter()
            .all(|c| c.kind == CheckoutKind::Primary)
    );
    Ok(())
}

#[tokio::test]
async fn the_cleanup_log_lists_decisions_newest_first_and_pages() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_with(dir.path(), FAST, &["--forge", "fake"]).await?;
    let client = otd.unix().await?;
    let repo = merged_worktree(&client, dir.path()).await?;
    let scope = SettingsScope::Repository(repo.repository.id);
    merged_policy(&client, SettingsScope::Global).await?;

    let empty = client
        .worktrees_cleanup_log(SettingsScope::Global, None, None)
        .await?;
    assert!(empty.items.is_empty() && empty.next.is_none());

    // Three passes: a dry run (wouldRemove), a dirty worktree (refused), then the removal.
    let dry = |on| WorktreeSettingsPatch {
        dry_run: if on { Patch::Set(true) } else { Patch::Clear },
        ..WorktreeSettingsPatch::default()
    };
    client.settings_worktrees_set(scope, dry(true)).await?;
    client.worktrees_cleanup_now(scope).await?;
    client.settings_worktrees_set(scope, dry(false)).await?;
    std::fs::write(repo.worktree.join("notes.txt"), "mine")?;
    client.worktrees_cleanup_now(scope).await?;
    std::fs::remove_file(repo.worktree.join("notes.txt"))?;
    client.worktrees_cleanup_now(scope).await?;

    let all = client
        .worktrees_cleanup_log(SettingsScope::Global, None, None)
        .await?;
    let actions: Vec<_> = all.items.iter().map(|e| e.entry.action).collect();
    assert_eq!(
        actions,
        [
            CleanupAction::Removed,
            CleanupAction::Refused,
            CleanupAction::WouldRemove
        ]
    );
    assert!(all.next.is_none());
    assert!(all.items.windows(2).all(|w| w[0].event_id > w[1].event_id));
    assert_eq!(all.items[0].entry.checkout_id, repo.worktree_id);
    assert_eq!(all.items[0].entry.repository_id, repo.repository.id);

    // A small limit pages through the same rows via `next`.
    let first = client
        .worktrees_cleanup_log(SettingsScope::Global, None, Some(2))
        .await?;
    assert_eq!(first.items, all.items[..2]);
    let next = first.next.clone();
    assert!(next.is_some());
    let second = client
        .worktrees_cleanup_log(SettingsScope::Global, next, Some(2))
        .await?;
    assert_eq!(second.items, all.items[2..]);
    assert!(second.next.is_none());

    // A repository scope keeps that repository's decisions only.
    assert_eq!(
        client.worktrees_cleanup_log(scope, None, None).await?.items,
        all.items
    );
    let other = client
        .repository_register(NewRepository {
            name: "other".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let none = client
        .worktrees_cleanup_log(SettingsScope::Repository(other.id), None, None)
        .await?;
    assert!(none.items.is_empty());

    let missing = client
        .worktrees_cleanup_log(
            SettingsScope::Repository(ot_client::domain::RepositoryId::new_v7()),
            None,
            None,
        )
        .await;
    assert!(is_code(&missing, codes::NOT_FOUND));
    Ok(())
}

#[tokio::test]
async fn an_unknown_repository_is_not_found() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let result = client
        .worktrees_cleanup_preview(SettingsScope::Repository(
            ot_client::domain::RepositoryId::new_v7(),
        ))
        .await;
    assert!(is_code(&result, codes::NOT_FOUND));
    Ok(())
}

#[tokio::test]
async fn the_automation_pass_removes_what_policies_pick() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_with(
        dir.path(),
        FAST,
        &[
            "--forge",
            "fake",
            "--reap-first-ms",
            "300",
            "--reap-every-ms",
            "300",
        ],
    )
    .await?;
    let client = otd.unix().await?;
    let repo = merged_worktree(&client, dir.path()).await?;
    merged_policy(&client, SettingsScope::Repository(repo.repository.id)).await?;
    // An unrelated global setting must not matter.
    client
        .settings_worktrees_set(
            SettingsScope::Global,
            WorktreeSettingsPatch {
                inactive_days: Patch::Set(InactiveDays::Off),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    // The folder goes first and the checkout is deregistered just after: wait for both.
    loop {
        let left = client.checkout_list(Some(repo.repository.id)).await?;
        if !repo.worktree.exists() && left.iter().all(|c| c.kind == CheckoutKind::Primary) {
            break;
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the automation pass never removed and deregistered the worktree"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

#[tokio::test]
async fn a_finished_runs_target_is_freed_by_cleanup_now_with_every_policy_off() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_with(dir.path(), FAST, &["--forge", "fake"]).await?;
    let client = otd.unix().await?;
    let repo = merged_worktree(&client, dir.path()).await?;
    // The run settled COMPLETED in the worktree, which keeps its target/ out of git's sight.
    let plan = client
        .plan_create(NewPlan {
            title: "p".to_owned(),
            author: "a".to_owned(),
            category: "c".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let run = client
        .run_register(plan.id, None, None, Some("claude".to_owned()))
        .await?;
    client
        .run_set_checkout(run.id, repo.worktree.to_string_lossy().into_owned())
        .await?;
    client
        .run_settle(run.id, RunStatus::Completed, None, None, None)
        .await?;
    std::fs::write(repo.worktree.join(".gitignore"), "/target\n")?;
    git(&repo.worktree, &["add", ".gitignore"])?;
    git(&repo.worktree, &["commit", "-m", "chore: ignore target"])?;
    std::fs::create_dir_all(repo.worktree.join("target/debug"))?;
    std::fs::write(repo.worktree.join("target/debug/x"), "built")?;

    let preview = client
        .worktrees_cleanup_preview(SettingsScope::Global)
        .await?;
    let entry = only(&preview)?;
    assert_eq!(entry.policy, CleanupPolicy::BuildOutput);
    assert_eq!(entry.action, CleanupAction::WouldFree);
    assert!(repo.worktree.join("target").is_dir());

    let done = client.worktrees_cleanup_now(SettingsScope::Global).await?;
    assert_eq!(only(&done)?.action, CleanupAction::Freed);
    assert!(!repo.worktree.join("target").exists());
    assert!(repo.worktree.join(".gitignore").is_file());
    assert!(
        client
            .checkout_list(Some(repo.repository.id))
            .await?
            .iter()
            .any(|c| c.id == repo.worktree_id)
    );
    Ok(())
}
