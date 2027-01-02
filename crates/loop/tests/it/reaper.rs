//! Worktree cleanup (OT plan 4ae66d2c) over real temporary git repositories, a fake forge and a temporary
//! store: the three policies, every guard, dry run, the branch and a folder already gone.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use ot_git::loop_config::list_hash;
use ot_loop::{FakeForge, ForgeRegistry, Pick, PullRequestState, ReapMode, Reaper, ReaperConfig};
use ot_store::domain::{
    ChatAccess, Checkout, CheckoutKind, InactiveDays, NewChat, NewChatTurn, NewCheckout, NewPlan,
    NewRepository, NewTask, Patch, PlanId, Repository, RunId, RunStatus, SettingKey, SettingsScope,
    UnixMillis, WorktreeCommandKind, WorktreeSettingsPatch,
};
use ot_store::{CleanupAction, CleanupPolicy, Store, WorktreeCleanupEntry};
use tokio_util::sync::CancellationToken;

static CANCEL: std::sync::LazyLock<CancellationToken> =
    std::sync::LazyLock::new(CancellationToken::new);
const HOUR: i64 = 60 * 60 * 1000;
const DAY: i64 = 24 * HOUR;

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

fn commit(dir: &Path, message: &str) -> anyhow::Result<String> {
    git(dir, &["commit", "--allow-empty", "-m", message])?;
    git(dir, &["rev-parse", "HEAD"])
}

fn branch_exists(primary: &Path, branch: &str) -> bool {
    git(
        primary,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .is_ok()
}

struct Fixture {
    _root: tempfile::TempDir,
    primary: PathBuf,
    worktrees: PathBuf,
    store: Store,
    repository: Repository,
    primary_checkout: Checkout,
    forge: Arc<FakeForge>,
    reaper: Reaper,
}

async fn fixture() -> anyhow::Result<Fixture> {
    fixture_with(FakeForge::default()).await
}

async fn fixture_with(forge: FakeForge) -> anyhow::Result<Fixture> {
    let root = tempfile::tempdir()?;
    let origin = root.path().join("origin.git");
    let primary = root.path().join("primary");
    let worktrees = root.path().join("worktrees");
    std::fs::create_dir_all(&origin)?;
    std::fs::create_dir_all(&primary)?;
    std::fs::create_dir_all(&worktrees)?;
    git(&origin, &["init", "--bare", "-b", "main"])?;
    git(&primary, &["init", "-b", "main"])?;
    git(
        &primary,
        &["remote", "add", "origin", &origin.to_string_lossy()],
    )?;
    commit(&primary, "chore: init")?;
    git(&primary, &["push", "-u", "origin", "main"])?;

    let store = Store::open(&root.path().join("otd.db")).await?;
    let repository = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            default_branch: Some("main".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    let primary_checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: primary.to_string_lossy().into_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let forge = Arc::new(forge);
    let registry = Arc::new(ForgeRegistry::fake_with(store.clone(), forge.clone()));
    let mut config = ReaperConfig::new(ot_store::domain::WorktreeSettings::default());
    config.unreferenced_grace = std::time::Duration::ZERO;
    config.worktree_caches = Some(root.path().join("caches"));
    let reaper = Reaper::new(store.clone(), registry, config);
    Ok(Fixture {
        _root: root,
        primary,
        worktrees,
        store,
        repository,
        primary_checkout,
        forge,
        reaper,
    })
}

impl Fixture {
    /// A worktree on a new branch, registered as managed or not.
    async fn worktree(&self, name: &str, managed: bool) -> anyhow::Result<Checkout> {
        let path = self.worktrees.join(name);
        let branch = format!("ot/{name}");
        git(
            &self.primary,
            &["worktree", "add", "-b", &branch, &path.to_string_lossy()],
        )?;
        Ok(self
            .store
            .register_checkout(NewCheckout {
                repository_id: self.repository.id,
                kind: CheckoutKind::Worktree,
                path: path.to_string_lossy().into_owned(),
                branch: Some(branch),
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed,
            })
            .await?)
    }

    async fn settings(&self, patch: WorktreeSettingsPatch) -> anyhow::Result<()> {
        self.store
            .set_worktree_settings(SettingsScope::Global, patch)
            .await?;
        Ok(())
    }

    async fn reap(
        &self,
        mode: ReapMode,
        now: UnixMillis,
    ) -> anyhow::Result<Vec<WorktreeCleanupEntry>> {
        Ok(self
            .reaper
            .reap(
                SettingsScope::Repository(self.repository.id),
                mode,
                now,
                &CancellationToken::new(),
            )
            .await?)
    }

    async fn apply_at(&self, offset_millis: i64) -> anyhow::Result<Vec<WorktreeCleanupEntry>> {
        self.reap(
            ReapMode::Apply,
            UnixMillis::now().plus_millis(offset_millis),
        )
        .await
    }

    async fn plan(&self) -> anyhow::Result<PlanId> {
        Ok(self
            .store
            .create_plan(NewPlan {
                title: "p".to_owned(),
                author: "visormatt".to_owned(),
                category: "spike".to_owned(),
                ..NewPlan::default()
            })
            .await?
            .id)
    }

    /// An open run of a new plan working in `checkout`.
    async fn run_in(&self, checkout: &Checkout) -> anyhow::Result<(PlanId, RunId)> {
        let plan_id = self.plan().await?;
        let run = self
            .store
            .register_run(plan_id, "claude".to_owned(), None, None)
            .await?;
        self.store.set_run_checkout(run.id, &checkout.path).await?;
        Ok((plan_id, run.id))
    }

    async fn chat_on(&self, checkout: &Checkout) -> anyhow::Result<ot_store::domain::ChatId> {
        Ok(self
            .store
            .create_chat(NewChat {
                id: None,
                title: "c".to_owned(),
                title_set_by_user: false,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::default(),
                targets: vec![checkout.id],
            })
            .await?
            .id)
    }

    async fn registered(&self, checkout: &Checkout) -> anyhow::Result<bool> {
        Ok(self.store.get_checkout(checkout.id).await?.is_some())
    }

    async fn kinds(&self) -> anyhow::Result<Vec<String>> {
        Ok(self
            .store
            .worktree_decisions(None, None, 50)
            .await?
            .into_iter()
            .rev()
            .map(|event| {
                let kind = match event.entry.action {
                    CleanupAction::Removed => "removed",
                    CleanupAction::Refused => "refused",
                    CleanupAction::WouldRemove => "wouldRemove",
                    CleanupAction::WouldFree => "wouldFree",
                    CleanupAction::Freed => "freed",
                };
                format!("worktree.{kind}")
            })
            .collect())
    }
}

fn on(delete: bool, merged: bool, days: Option<u32>) -> WorktreeSettingsPatch {
    WorktreeSettingsPatch {
        delete_with_deleted: Patch::Set(delete),
        delete_merged: Patch::Set(merged),
        inactive_days: days.map_or(Patch::Set(InactiveDays::Off), |days| {
            Patch::Set(InactiveDays::Days(days))
        }),
        ..WorktreeSettingsPatch::default()
    }
}

fn only(entries: &[WorktreeCleanupEntry]) -> anyhow::Result<&WorktreeCleanupEntry> {
    anyhow::ensure!(entries.len() == 1, "expected one entry, got {entries:?}");
    Ok(&entries[0])
}

#[tokio::test]
async fn nothing_is_touched_while_every_policy_is_off() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let wt = fx.worktree("quiet", true).await?;
    assert!(fx.apply_at(400 * DAY).await?.is_empty());
    assert!(Path::new(&wt.path).is_dir());
    Ok(())
}

#[tokio::test]
async fn a_deleted_plan_frees_its_worktree_but_a_live_one_does_not() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(true, false, None)).await?;
    let wt = fx.worktree("plan", true).await?;
    let (plan_id, run_id) = fx.run_in(&wt).await?;
    fx.store
        .settle_run(run_id, RunStatus::Completed, None, None, None, None)
        .await?;

    // The plan and its run still exist.
    assert!(fx.apply_at(2 * HOUR).await?.is_empty());
    assert!(fx.registered(&wt).await?);

    fx.store.delete_plan(plan_id).await?;
    let entries = fx.apply_at(2 * HOUR).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.policy, CleanupPolicy::Deleted);
    assert_eq!(entry.action, CleanupAction::Removed);
    assert_eq!(entry.checkout_id, wt.id);
    assert!(!Path::new(&wt.path).exists());
    assert!(!fx.registered(&wt).await?);
    // The branch stays unless "also delete merged branches" is on.
    assert!(branch_exists(&fx.primary, "ot/plan"));
    assert_eq!(fx.kinds().await?, ["worktree.removed"]);
    Ok(())
}

#[tokio::test]
async fn a_deleted_chat_frees_its_worktree_only_after_a_day() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(true, false, None)).await?;
    let wt = fx.worktree("chat", true).await?;
    let chat = fx.chat_on(&wt).await?;

    // A live chat keeps it, however long ago it was made.
    assert!(fx.apply_at(3 * DAY).await?.is_empty());

    fx.store.delete_chat(chat).await?;
    // Deleted an hour ago in the reaper's clock: an undo must still find the folder.
    assert!(fx.apply_at(HOUR).await?.is_empty());
    assert!(Path::new(&wt.path).is_dir());

    let entries = fx.apply_at(25 * HOUR).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.policy, CleanupPolicy::Deleted);
    assert_eq!(entry.action, CleanupAction::Removed);
    assert!(!Path::new(&wt.path).exists());
    Ok(())
}

#[tokio::test]
async fn a_brand_new_unreferenced_worktree_is_not_called_deleted() -> anyhow::Result<()> {
    let mut fx = fixture().await?;
    let mut config = ReaperConfig::new(ot_store::domain::WorktreeSettings::default());
    config.unreferenced_grace = std::time::Duration::from_secs(3600);
    let registry = Arc::new(ForgeRegistry::fake_with(fx.store.clone(), fx.forge.clone()));
    fx.reaper = Reaper::new(fx.store.clone(), registry, config);
    fx.settings(on(true, false, None)).await?;
    let wt = fx.worktree("fresh", true).await?;
    assert!(fx.apply_at(0).await?.is_empty());
    assert!(fx.registered(&wt).await?);
    Ok(())
}

#[tokio::test]
async fn a_merged_pull_request_whose_head_is_the_tip_counts_even_squashed() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, true, None)).await?;
    let wt = fx.worktree("squashed", true).await?;
    let tip = commit(Path::new(&wt.path), "feat: work")?;

    // No pull request, and the work is not in main: not merged.
    assert!(fx.apply_at(HOUR).await?.is_empty());
    // An open one is not merged either.
    fx.forge
        .set_pull_request("ot/squashed", PullRequestState::Open, &tip);
    assert!(fx.apply_at(HOUR).await?.is_empty());

    fx.forge
        .set_pull_request("ot/squashed", PullRequestState::Merged, &tip);
    let entries = fx.apply_at(HOUR).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.policy, CleanupPolicy::Merged);
    assert_eq!(entry.action, CleanupAction::Removed);
    assert!(!Path::new(&wt.path).exists());
    assert!(
        branch_exists(&fx.primary, "ot/squashed"),
        "branch kept by default"
    );
    Ok(())
}

/// Git refuses to remove a folder with an untracked file in it, and a run leaves its hooks behind
/// in one. Settings that are somebody else's still keep the worktree.
#[tokio::test]
async fn the_runs_own_hook_settings_do_not_keep_a_merged_worktree() -> anyhow::Result<()> {
    let fx = fixture().await?;
    git(&fx.primary, &["config", "core.excludesFile", "none"])?;
    fx.settings(on(false, true, None)).await?;
    for (name, body, action) in [
        ("ours", "'/ot' hook session-start", CleanupAction::Removed),
        ("theirs", "my own settings", CleanupAction::Refused),
    ] {
        let wt = fx.worktree(name, true).await?;
        let path = Path::new(&wt.path);
        let tip = commit(path, "feat: work")?;
        std::fs::create_dir_all(path.join(".claude"))?;
        std::fs::write(path.join(".claude/settings.local.json"), body)?;
        fx.forge
            .set_pull_request(&format!("ot/{name}"), PullRequestState::Merged, &tip);
        let entries = fx.apply_at(HOUR).await?;
        assert_eq!(only(&entries)?.action, action, "{name}: {entries:?}");
        assert_eq!(path.exists(), action == CleanupAction::Refused, "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn commits_after_the_merged_head_keep_the_worktree() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, true, None)).await?;
    let wt = fx.worktree("late", true).await?;
    let merged_head = commit(Path::new(&wt.path), "feat: merged part")?;
    commit(Path::new(&wt.path), "feat: after the merge")?;
    fx.forge
        .set_pull_request("ot/late", PullRequestState::Merged, merged_head);
    assert!(fx.apply_at(HOUR).await?.is_empty());
    assert!(Path::new(&wt.path).is_dir());
    Ok(())
}

#[tokio::test]
async fn a_tip_behind_the_merged_head_counts() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, true, None)).await?;
    let wt = fx.worktree("behind", true).await?;
    commit(Path::new(&wt.path), "feat: one")?;
    let head = commit(Path::new(&wt.path), "feat: two")?;
    // The local branch was reset back; the pull request's head is ahead of it.
    git(Path::new(&wt.path), &["reset", "--hard", "HEAD~1"])?;
    fx.forge
        .set_pull_request("ot/behind", PullRequestState::Merged, head);
    let entries = fx.apply_at(HOUR).await?;
    assert_eq!(only(&entries)?.action, CleanupAction::Removed);
    Ok(())
}

#[tokio::test]
async fn without_gh_a_branch_in_the_remote_default_counts_as_merged() -> anyhow::Result<()> {
    let fx = fixture_with(FakeForge::unreachable()).await?;
    fx.settings(on(false, true, None)).await?;
    let merged = fx.worktree("landed", true).await?;
    let unmerged = fx.worktree("pending", true).await?;
    // A branch with no commits of its own sits on main's first-parent line: not merged.
    let empty = fx.worktree("empty", true).await?;
    commit(Path::new(&merged.path), "feat: landed")?;
    commit(Path::new(&unmerged.path), "feat: pending")?;
    // The first branch lands on origin's main by a merge commit, without a pull request.
    git(
        &fx.primary,
        &["merge", "--no-ff", "-m", "merge landed", "ot/landed"],
    )?;
    git(&fx.primary, &["push", "origin", "main"])?;

    let entries = fx.apply_at(HOUR).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.checkout_id, merged.id);
    assert_eq!(entry.policy, CleanupPolicy::Merged);
    assert_eq!(entry.action, CleanupAction::Removed);
    assert!(Path::new(&unmerged.path).is_dir());
    assert!(Path::new(&empty.path).is_dir());
    Ok(())
}

#[tokio::test]
async fn merged_branches_are_deleted_only_when_asked_and_proven() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(WorktreeSettingsPatch {
        delete_merged_branches: Patch::Set(true),
        ..on(false, true, None)
    })
    .await?;

    // A squash merge: the branch is not in main's history, so only `-D` removes it, and only the
    // merged pull request licenses that.
    let squashed = fx.worktree("squash", true).await?;
    let tip = commit(Path::new(&squashed.path), "feat: squashed")?;
    fx.forge
        .set_pull_request("ot/squash", PullRequestState::Merged, tip);
    let entries = fx.apply_at(HOUR).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.action, CleanupAction::Removed);
    assert!(
        entry.reason.contains("branch ot/squash deleted"),
        "{}",
        entry.reason
    );
    assert!(!branch_exists(&fx.primary, "ot/squash"));

    // Merged by ancestry (a merge commit), no gh: `-d` is enough.
    let fx = fixture_with(FakeForge::unreachable()).await?;
    fx.settings(WorktreeSettingsPatch {
        delete_merged_branches: Patch::Set(true),
        ..on(false, true, None)
    })
    .await?;
    let landed = fx.worktree("ff", true).await?;
    commit(Path::new(&landed.path), "feat: ff")?;
    git(
        &fx.primary,
        &["merge", "--no-ff", "-m", "merge ff", "ot/ff"],
    )?;
    git(&fx.primary, &["push", "origin", "main"])?;
    let entries = fx.apply_at(HOUR).await?;
    assert_eq!(only(&entries)?.action, CleanupAction::Removed);
    assert!(!branch_exists(&fx.primary, "ot/ff"));

    // Deleting is off for a worktree removed by another policy: the branch is kept.
    let fx = fixture().await?;
    fx.settings(WorktreeSettingsPatch {
        delete_merged_branches: Patch::Set(true),
        ..on(false, false, Some(7))
    })
    .await?;
    let idle = fx.worktree("idle", true).await?;
    commit(Path::new(&idle.path), "feat: unmerged")?;
    let entries = fx.apply_at(8 * DAY).await?;
    assert_eq!(only(&entries)?.action, CleanupAction::Removed);
    assert!(
        branch_exists(&fx.primary, "ot/idle"),
        "unmerged branch kept"
    );
    Ok(())
}

#[tokio::test]
async fn an_inactive_worktree_goes_after_n_days() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(7))).await?;
    let wt = fx.worktree("old", true).await?;
    let busy = fx.worktree("busy", true).await?;
    let (_, run_id) = fx.run_in(&busy).await?;
    fx.store
        .settle_run(run_id, RunStatus::Completed, None, None, None, None)
        .await?;

    // Six days in: nothing is old enough.
    assert!(fx.apply_at(6 * DAY).await?.is_empty());

    // Eight days in: both were last touched just now, so both are idle for eight days.
    let entries = fx.apply_at(8 * DAY).await?;
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().all(|e| e.policy == CleanupPolicy::Inactive));
    assert!(entries.iter().all(|e| e.action == CleanupAction::Removed));
    assert!(!Path::new(&wt.path).exists());
    assert!(!Path::new(&busy.path).exists());
    Ok(())
}

#[tokio::test]
async fn a_recent_chat_turn_counts_as_activity() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(7))).await?;
    let wt = fx.worktree("talked", true).await?;
    let chat = fx.chat_on(&wt).await?;
    let turn = fx
        .store
        .append_turn(NewChatTurn {
            chat_id: chat,
            prompt: "hi".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::default(),
            targets: vec![wt.id],
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    fx.store.start_chat_turn(turn.id).await?;
    fx.store
        .finish_chat_turn(turn.id, ot_store::domain::TurnStatus::Completed, None, None)
        .await?;
    // The turn ended just now. Seven days after the worktree was made, it is as old as the turn.
    assert!(fx.apply_at(6 * DAY).await?.is_empty());
    assert_eq!(
        only(&fx.apply_at(8 * DAY).await?)?.action,
        CleanupAction::Removed
    );
    Ok(())
}

fn pick() -> Pick {
    Pick::new(CleanupPolicy::Inactive, "test")
}

async fn force_remove(
    fx: &Fixture,
    id: ot_store::domain::CheckoutId,
) -> anyhow::Result<WorktreeCleanupEntry> {
    let entries = fx
        .reaper
        .remove_checkout(
            id,
            pick(),
            ReapMode::Apply,
            UnixMillis::now(),
            &CancellationToken::new(),
        )
        .await?;
    Ok(only(&entries)?.clone())
}

#[tokio::test]
async fn an_unmanaged_worktree_is_never_removed() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(true, true, Some(1))).await?;
    let wt = fx.worktree("by-hand", false).await?;
    // The policies never even look at it.
    assert!(fx.apply_at(400 * DAY).await?.is_empty());
    // And asked directly, the guard refuses.
    let entry = force_remove(&fx, wt.id).await?;
    assert_eq!(entry.action, CleanupAction::Refused);
    assert!(entry.reason.contains("did not create"), "{}", entry.reason);
    assert!(Path::new(&wt.path).is_dir());
    assert!(fx.registered(&wt).await?);
    Ok(())
}

#[tokio::test]
async fn a_primary_checkout_is_never_removed() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(true, true, Some(1))).await?;
    assert!(fx.apply_at(400 * DAY).await?.is_empty());
    let entry = force_remove(&fx, fx.primary_checkout.id).await?;
    assert_eq!(entry.action, CleanupAction::Refused);
    assert!(entry.reason.contains("primary"), "{}", entry.reason);
    assert!(fx.primary.join(".git").exists());
    Ok(())
}

#[tokio::test]
async fn a_second_clone_is_never_removed() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(true, true, Some(1))).await?;
    let folder = fx.worktrees.join("scratch-clone");
    std::fs::create_dir_all(&folder)?;
    git(&folder, &["init", "-b", "main"])?;
    let clone = fx
        .store
        .register_checkout(NewCheckout {
            repository_id: fx.repository.id,
            kind: CheckoutKind::Clone,
            path: folder.to_string_lossy().into_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    // The policies never look at it, however old.
    assert!(fx.apply_at(400 * DAY).await?.is_empty());
    let entry = force_remove(&fx, clone.id).await?;
    assert_eq!(entry.action, CleanupAction::Refused);
    assert!(entry.reason.contains("clone"), "{}", entry.reason);
    assert!(folder.join(".git").exists());
    assert!(fx.registered(&clone).await?);
    Ok(())
}

#[tokio::test]
async fn a_dirty_worktree_is_refused_and_the_refusal_is_recorded_once() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(1))).await?;
    let wt = fx.worktree("dirty", true).await?;
    std::fs::write(Path::new(&wt.path).join("scratch.txt"), "unsaved")?;

    let entries = fx.apply_at(2 * DAY).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.action, CleanupAction::Refused);
    assert!(entry.reason.contains("uncommitted"), "{}", entry.reason);
    assert!(Path::new(&wt.path).is_dir());

    // The next hourly pass reaches the same verdict and does not write it again.
    assert_eq!(
        only(&fx.apply_at(2 * DAY).await?)?.action,
        CleanupAction::Refused
    );
    assert_eq!(fx.kinds().await?, ["worktree.refused"]);

    // Cleaned up, it goes.
    std::fs::remove_file(Path::new(&wt.path).join("scratch.txt"))?;
    assert_eq!(
        only(&fx.apply_at(2 * DAY).await?)?.action,
        CleanupAction::Removed
    );
    assert_eq!(fx.kinds().await?, ["worktree.refused", "worktree.removed"]);
    Ok(())
}

#[tokio::test]
async fn a_worktree_an_unsettled_run_uses_is_refused() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(1))).await?;
    let wt = fx.worktree("running", true).await?;
    let (_, run_id) = fx.run_in(&wt).await?;

    let entries = fx.apply_at(30 * DAY).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.action, CleanupAction::Refused);
    assert!(entry.reason.contains("plan run"), "{}", entry.reason);
    assert!(Path::new(&wt.path).is_dir());

    // The same guard holds when only the path names the checkout.
    fx.store
        .settle_run(run_id, RunStatus::Completed, None, None, None, None)
        .await?;
    assert_eq!(
        only(&fx.apply_at(30 * DAY).await?)?.action,
        CleanupAction::Removed
    );
    Ok(())
}

#[tokio::test]
async fn a_worktree_whose_settle_script_is_waiting_or_running_is_refused() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let checkout = fx.worktree("settling", true).await?;
    let chat = fx
        .store
        .create_chat(NewChat {
            id: None,
            title: "c".to_owned(),
            title_set_by_user: true,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: vec![checkout.id],
        })
        .await?;
    fx.store
        .settle_chat(chat.id, ot_store::domain::ChatSettledBy::User)
        .await?;
    let try_remove = || {
        fx.reaper.remove_checkout(
            checkout.id,
            Pick::new(CleanupPolicy::Inactive, "old"),
            ReapMode::Apply,
            UnixMillis::now(),
            &CANCEL,
        )
    };
    let refused = |entry: &WorktreeCleanupEntry| {
        entry.action == CleanupAction::Refused && entry.reason.contains("when a thread settles")
    };
    // Settled, and not acted on yet.
    assert!(refused(only(&try_remove().await?)?));
    let due = fx.store.due_settles().await?;
    let script = ot_store::SettleScript {
        checkout_id: checkout.id,
        action_id: ot_store::domain::ProjectActionId::new_v7(),
        action_name: "Clean".to_owned(),
    };
    assert!(fx.store.claim_settle(due[0], &[script]).await?);
    assert!(refused(only(&try_remove().await?)?), "waiting");
    let jobs = ot_jobs::Jobs::new(fx.store.pool().clone(), Duration::from_secs(30));
    let lease = jobs
        .claim("w")
        .await?
        .ok_or_else(|| anyhow::anyhow!("no job"))?;
    assert!(refused(only(&try_remove().await?)?), "running");
    assert!(Path::new(&checkout.path).is_dir());
    jobs.complete(&lease).await?;
    assert_eq!(only(&try_remove().await?)?.action, CleanupAction::Removed);
    Ok(())
}

#[tokio::test]
async fn a_running_chat_turn_refuses_removal() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(1))).await?;
    let wt = fx.worktree("typing", true).await?;
    let chat = fx.chat_on(&wt).await?;
    let turn = fx
        .store
        .append_turn(NewChatTurn {
            chat_id: chat,
            prompt: "go".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::default(),
            targets: vec![wt.id],
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    fx.store.start_chat_turn(turn.id).await?;

    let entries = fx.apply_at(30 * DAY).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.action, CleanupAction::Refused);
    assert!(entry.reason.contains("chat turn"), "{}", entry.reason);
    assert!(Path::new(&wt.path).is_dir());

    // A queued turn counts as much as a running one.
    fx.store
        .finish_chat_turn(turn.id, ot_store::domain::TurnStatus::Completed, None, None)
        .await?;
    fx.store
        .append_turn(NewChatTurn {
            chat_id: chat,
            prompt: "again".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::default(),
            targets: vec![wt.id],
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    assert_eq!(
        only(&fx.apply_at(30 * DAY).await?)?.action,
        CleanupAction::Refused
    );
    Ok(())
}

#[tokio::test]
async fn an_automation_commands_worktree_is_left_to_its_automation() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(true, false, None)).await?;
    let wt = fx.worktree("command", true).await?;
    let run = command_in(&fx, &wt).await?;
    assert!(
        fx.apply_at(30 * DAY).await?.is_empty(),
        "no chat or plan run uses it, but a command does"
    );
    // By age it is picked, and refused while the command runs.
    fx.settings(on(true, false, Some(1))).await?;
    let entries = fx.apply_at(30 * DAY).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.action, CleanupAction::Refused);
    assert!(
        entry.reason.contains("automation command"),
        "{}",
        entry.reason
    );
    end_command(&fx, run).await?;
    let entries = fx.apply_at(30 * DAY).await?;
    assert_eq!(only(&entries)?.action, CleanupAction::Removed);
    Ok(())
}

/// An automation command run in `wt` that has not settled.
async fn command_in(
    fx: &Fixture,
    wt: &Checkout,
) -> anyhow::Result<ot_api::domain::AutomationRunId> {
    let new = serde_json::from_value(serde_json::json!({
        "name": "Build",
        "action": {"kind": "command", "command": "make"},
        "workspace": {
            "kind": "checkout", "repositoryId": fx.repository.id, "checkoutId": wt.id,
        },
        "spec": {"kind": "interval", "every": 30, "unit": "minutes"},
        "timezone": "UTC",
        "enabled": true,
    }))?;
    let now = UnixMillis::now();
    let automation = fx.store.create_automation(new, now).await?;
    let run = ot_api::domain::AutomationRunId::new_v7();
    let trigger = ot_store::domain::AutomationRunTrigger::RunNow;
    fx.store
        .fire_command(automation.id, run, trigger, now, now)
        .await?;
    Ok(run)
}

async fn end_command(fx: &Fixture, run: ot_api::domain::AutomationRunId) -> anyhow::Result<()> {
    let end = ot_store::CommandEnd {
        status: ot_store::domain::AutomationRunStatus::Completed,
        exit_code: Some(0),
        outcome: None,
    };
    fx.store
        .settle_command_run(run, &end, UnixMillis::now())
        .await?;
    Ok(())
}

#[tokio::test]
async fn dry_run_reports_and_removes_nothing() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(WorktreeSettingsPatch {
        dry_run: Patch::Set(true),
        ..on(false, false, Some(1))
    })
    .await?;
    let wt = fx.worktree("rehearsal", true).await?;

    let entries = fx.apply_at(3 * DAY).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.action, CleanupAction::WouldRemove);
    assert!(Path::new(&wt.path).is_dir());
    assert!(fx.registered(&wt).await?);
    assert!(branch_exists(&fx.primary, "ot/rehearsal"));
    assert_eq!(fx.kinds().await?, ["worktree.wouldRemove"]);
    Ok(())
}

#[tokio::test]
async fn a_preview_removes_and_records_nothing() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(1))).await?;
    let wt = fx.worktree("peek", true).await?;
    let dirty = fx.worktree("peek-dirty", true).await?;
    std::fs::write(Path::new(&dirty.path).join("x"), "x")?;

    let entries = fx
        .reap(ReapMode::Preview, UnixMillis::now().plus_millis(3 * DAY))
        .await?;
    assert_eq!(entries.len(), 2);
    let by_id = |id| entries.iter().find(|e| e.checkout_id == id);
    assert_eq!(
        by_id(wt.id).map(|e| e.action),
        Some(CleanupAction::WouldRemove)
    );
    assert_eq!(
        by_id(dirty.id).map(|e| e.action),
        Some(CleanupAction::Refused)
    );
    assert!(Path::new(&wt.path).is_dir());
    assert!(fx.kinds().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_folder_that_is_already_gone_is_just_deregistered_and_pruned() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(1))).await?;
    let wt = fx.worktree("vanished", true).await?;
    std::fs::remove_dir_all(&wt.path)?;
    assert!(git(&fx.primary, &["worktree", "list", "--porcelain"])?.contains("vanished"));

    let entries = fx.apply_at(3 * DAY).await?;
    assert_eq!(only(&entries)?.action, CleanupAction::Removed);
    assert!(!fx.registered(&wt).await?);
    assert!(!git(&fx.primary, &["worktree", "list", "--porcelain"])?.contains("vanished"));
    assert!(branch_exists(&fx.primary, "ot/vanished"));
    Ok(())
}

/// A settled run of a new plan in `checkout` with one task and one commit, kept by its task ref
/// as the runner keeps it: the ref's name.
async fn task_commit_in(fx: &Fixture, checkout: &Checkout) -> anyhow::Result<(PlanId, String)> {
    let (plan_id, run_id) = fx.run_in(checkout).await?;
    let task = fx.store.create_task(NewTask::new(plan_id, "Do it")).await?;
    let sha = commit(Path::new(&checkout.path), "feat: the task's work")?;
    let name = format!("refs/openthrottle/tasks/{}/{sha}", task.id);
    git(Path::new(&checkout.path), &["update-ref", &name, &sha])?;
    fx.store
        .record_task_commit(plan_id, task.id, Some(run_id), fx.repository.id, &sha)
        .await?;
    fx.store
        .settle_run(run_id, RunStatus::Completed, None, None, None, None)
        .await?;
    Ok((plan_id, name))
}

fn ref_exists(primary: &Path, name: &str) -> bool {
    git(primary, &["rev-parse", "--verify", "--quiet", name]).is_ok()
}

#[tokio::test]
async fn a_removed_worktree_takes_its_task_refs_and_a_deleted_plans_with_it() -> anyhow::Result<()>
{
    let fx = fixture().await?;
    let removed = fx.worktree("reviewed", true).await?;
    let (_, its_ref) = task_commit_in(&fx, &removed).await?;
    let other = fx.worktree("still-reviewing", true).await?;
    let (_, others_ref) = task_commit_in(&fx, &other).await?;
    let deleted = fx.worktree("deleted", true).await?;
    let (deleted_plan, deleted_ref) = task_commit_in(&fx, &deleted).await?;
    fx.store.delete_plan(deleted_plan).await?;
    for name in [&its_ref, &others_ref, &deleted_ref] {
        assert!(ref_exists(&fx.primary, name), "{name}");
    }

    assert_eq!(
        force_remove(&fx, removed.id).await?.action,
        CleanupAction::Removed
    );
    assert!(!ref_exists(&fx.primary, &its_ref));
    // A deleted plan has no commit rows left to name its refs: they go by their missing task.
    assert!(!ref_exists(&fx.primary, &deleted_ref));
    // Another worktree's live task keeps its commit for review.
    assert!(ref_exists(&fx.primary, &others_ref));
    Ok(())
}

/// Commit a `teardown` list, so that new worktrees check it out, and approve it if asked.
async fn teardown(fx: &Fixture, command: &str, approved: bool) -> anyhow::Result<()> {
    let dir = fx.primary.join(".openthrottle");
    std::fs::create_dir_all(&dir)?;
    let config = serde_json::json!({ "teardown": { "commands": [command] } });
    std::fs::write(dir.join("worktree.json"), config.to_string())?;
    git(&fx.primary, &["add", "-A"])?;
    commit(&fx.primary, "chore: teardown")?;
    if approved {
        let hash = list_hash(&[command.to_owned()]);
        fx.store
            .approve_worktree_command(
                fx.repository.id,
                WorktreeCommandKind::WorktreeTeardown,
                &hash,
                command,
            )
            .await?;
    }
    Ok(())
}

/// Leaves a mark beside the primary checkout, from inside the worktree while it is still there.
const MARK: &str = r#"test -f .openthrottle/worktree.json && { cygpath -m "$PWD" 2>/dev/null || pwd -P; } > "$OT_REPO_PATH/../torn-down""#;

#[tokio::test]
async fn an_approved_teardown_runs_in_the_worktree_before_it_is_removed() -> anyhow::Result<()> {
    let fx = fixture().await?;
    teardown(&fx, MARK, true).await?;
    let wt = fx.worktree("torn", true).await?;
    let path = ot_platform::files::canonicalize(Path::new(&wt.path))?;

    let entry = force_remove(&fx, wt.id).await?;
    assert_eq!(entry.action, CleanupAction::Removed, "{}", entry.reason);
    let mark = std::fs::read_to_string(fx.primary.join("../torn-down"))?;
    assert_eq!(Path::new(mark.trim()), path);
    assert!(!path.exists());
    Ok(())
}

#[tokio::test]
async fn an_unapproved_teardown_keeps_the_worktree_and_says_why() -> anyhow::Result<()> {
    let fx = fixture().await?;
    teardown(&fx, MARK, false).await?;
    let wt = fx.worktree("unapproved", true).await?;

    let entry = force_remove(&fx, wt.id).await?;
    assert_eq!(entry.action, CleanupAction::Refused);
    assert!(entry.reason.contains("not approved"), "{}", entry.reason);
    assert!(!fx.primary.join("../torn-down").exists());
    assert!(Path::new(&wt.path).is_dir());
    assert!(fx.registered(&wt).await?);
    assert_eq!(fx.kinds().await?, ["worktree.refused"]);
    Ok(())
}

#[tokio::test]
async fn a_failing_teardown_keeps_the_worktree() -> anyhow::Result<()> {
    let fx = fixture().await?;
    teardown(&fx, "echo still-running; exit 1", true).await?;
    let wt = fx.worktree("failing", true).await?;

    let entry = force_remove(&fx, wt.id).await?;
    assert_eq!(entry.action, CleanupAction::Refused);
    assert!(entry.reason.contains("still-running"), "{}", entry.reason);
    assert!(Path::new(&wt.path).is_dir());
    assert!(fx.registered(&wt).await?);
    Ok(())
}

#[tokio::test]
async fn a_worktree_changed_while_its_teardown_ran_is_kept() -> anyhow::Result<()> {
    let fx = fixture().await?;
    teardown(&fx, "echo unsaved > scratch.txt", true).await?;
    let wt = fx.worktree("changed", true).await?;

    let entry = force_remove(&fx, wt.id).await?;
    assert_eq!(entry.action, CleanupAction::Refused);
    assert!(entry.reason.contains("uncommitted"), "{}", entry.reason);
    assert!(Path::new(&wt.path).join("scratch.txt").exists());
    Ok(())
}

#[tokio::test]
async fn the_repository_is_not_locked_while_a_teardown_runs() -> anyhow::Result<()> {
    let fx = fixture().await?;
    // Runs until the test lets it go.
    teardown(
        &fx,
        r#"touch "$OT_REPO_PATH/../started"; while [ ! -e "$OT_REPO_PATH/../release" ]; do sleep 0.05; done"#,
        true,
    )
    .await?;
    let wt = fx.worktree("slow", true).await?;
    let removal = force_remove(&fx, wt.id);
    let meanwhile = async {
        let started = fx.primary.join("../started");
        tokio::time::timeout(Duration::from_secs(30), async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        let locked = tokio::time::timeout(
            Duration::from_secs(5),
            ot_git::lock_repository(&fx.primary, &CancellationToken::new()),
        )
        .await;
        // Released whatever happened, so a failure does not hang the test.
        std::fs::write(fx.primary.join("../release"), "")?;
        drop(locked??);
        anyhow::Ok(())
    };
    let (entry, meanwhile) = tokio::join!(removal, meanwhile);
    meanwhile?;
    assert_eq!(entry?.action, CleanupAction::Removed);
    Ok(())
}

#[tokio::test]
async fn a_missing_folder_has_nothing_to_tear_down_and_is_pruned() -> anyhow::Result<()> {
    let fx = fixture().await?;
    teardown(&fx, MARK, false).await?;
    let wt = fx.worktree("gone", true).await?;
    std::fs::remove_dir_all(&wt.path)?;

    let entry = force_remove(&fx, wt.id).await?;
    assert_eq!(entry.action, CleanupAction::Removed, "{}", entry.reason);
    assert!(!fx.registered(&wt).await?);
    assert!(!git(&fx.primary, &["worktree", "list", "--porcelain"])?.contains("gone"));
    Ok(())
}

#[tokio::test]
async fn repository_settings_override_the_global_ones() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(1))).await?;
    let wt = fx.worktree("overridden", true).await?;
    fx.store
        .set_worktree_settings(
            SettingsScope::Repository(fx.repository.id),
            WorktreeSettingsPatch {
                inactive_days: Patch::Set(InactiveDays::Off),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    assert!(fx.apply_at(30 * DAY).await?.is_empty());
    assert!(Path::new(&wt.path).is_dir());
    Ok(())
}

#[tokio::test]
async fn a_projects_policy_and_scope_reach_its_repository() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let wt = fx.worktree("followed", true).await?;
    let project = |name: &str| {
        fx.store.create_project(ot_store::domain::NewProject {
            name: name.to_owned(),
            ..Default::default()
        })
    };
    let (first, second) = (
        project("a").await?.project.id,
        project("b").await?.project.id,
    );
    for id in [first, second] {
        fx.store.link_repository(id, fx.repository.id).await?;
    }
    fx.store
        .set_worktree_settings(SettingsScope::Project(first), on(false, false, Some(1)))
        .await?;
    let reap = async |project| {
        fx.reaper
            .reap(
                SettingsScope::Project(project),
                ReapMode::Apply,
                UnixMillis::now().plus_millis(2 * DAY),
                &CancellationToken::new(),
            )
            .await
    };
    // The repository follows the first project, so the second one's scope does not hold it.
    assert!(reap(second).await?.is_empty());
    let entries = reap(first).await?;
    assert_eq!(only(&entries)?.checkout_id, wt.id);
    assert!(!Path::new(&wt.path).exists());

    // The log filters by repositories: that one's, or none.
    let none = fx.store.worktree_decisions(Some(&[]), None, 50).await?;
    assert!(none.is_empty());
    let own = [fx.repository.id];
    let events = fx.store.worktree_decisions(Some(&own), None, 50).await?;
    assert_eq!(events.len(), 1);
    Ok(())
}

/// Two repositories' worktrees in one thread folder on one branch, listed on a chat's targets
/// (OT plan a2a61f62, decision 8).
struct Thread {
    folder: PathBuf,
    first: Checkout,
    second: Checkout,
    second_primary: PathBuf,
}

async fn thread(fx: &Fixture) -> anyhow::Result<Thread> {
    let base = fx
        .worktrees
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let second_primary = base.join("lib");
    std::fs::create_dir_all(&second_primary)?;
    git(&second_primary, &["init", "-b", "main"])?;
    commit(&second_primary, "chore: init")?;
    let lib = fx
        .store
        .register_repository(NewRepository {
            name: "lib".to_owned(),
            default_branch: Some("main".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    fx.store
        .register_checkout(NewCheckout {
            repository_id: lib.id,
            kind: CheckoutKind::Primary,
            path: second_primary.to_string_lossy().into_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let folder = fx.worktrees.join("chat-cross");
    std::fs::create_dir_all(&folder)?;
    let mut made = Vec::new();
    for (repository, primary, name) in [
        (fx.repository.id, &fx.primary, "app"),
        (lib.id, &second_primary, "lib"),
    ] {
        let path = folder.join(name);
        git(
            primary,
            &[
                "worktree",
                "add",
                "-b",
                "chat/cross",
                &path.to_string_lossy(),
            ],
        )?;
        made.push(
            fx.store
                .register_checkout(NewCheckout {
                    repository_id: repository,
                    kind: CheckoutKind::Worktree,
                    path: path.to_string_lossy().into_owned(),
                    branch: Some("chat/cross".to_owned()),
                    display_name: None,
                    foreign_skill_injection_enabled: false,
                    managed: true,
                })
                .await?,
        );
    }
    let chat = fx
        .store
        .create_chat(NewChat {
            id: None,
            title: "cross".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::default(),
            targets: Vec::new(),
        })
        .await?;
    let turn = fx
        .store
        .send_chat_turn(NewChatTurn {
            chat_id: chat.id,
            prompt: "go".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::default(),
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    let ids: Vec<_> = made.iter().map(|c| c.id).collect();
    fx.store
        .set_turn_targets_in_folder(turn.id, &ids, Some(&folder.to_string_lossy()))
        .await?;
    fx.store.start_chat_turn(turn.id).await?;
    fx.store
        .finish_chat_turn(turn.id, ot_store::domain::TurnStatus::Completed, None, None)
        .await?;
    let second = made.pop().ok_or_else(|| anyhow::anyhow!("two"))?;
    let first = made.pop().ok_or_else(|| anyhow::anyhow!("two"))?;
    Ok(Thread {
        folder,
        first,
        second,
        second_primary,
    })
}

#[tokio::test]
async fn a_dirty_worktree_keeps_the_whole_thread_and_is_reported_once() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(1))).await?;
    let t = thread(&fx).await?;
    std::fs::write(Path::new(&t.second.path).join("scratch.txt"), "unsaved")?;

    // Every repository is in scope: the thread is decided once, not once per worktree.
    let entries = fx
        .reaper
        .reap(
            SettingsScope::Global,
            ReapMode::Apply,
            UnixMillis::now().plus_millis(2 * DAY),
            &CancellationToken::new(),
        )
        .await?;
    let entry = only(&entries)?;
    assert_eq!(entry.action, CleanupAction::Refused);
    assert!(
        entry.reason.contains("lib: it has uncommitted"),
        "{}",
        entry.reason
    );
    assert_eq!(entry.thread_checkout_ids, vec![t.first.id, t.second.id]);
    for checkout in [&t.first, &t.second] {
        assert!(Path::new(&checkout.path).is_dir());
        assert!(fx.registered(checkout).await?);
    }
    Ok(())
}

#[tokio::test]
async fn a_clean_thread_is_removed_together_with_its_folder() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(1))).await?;
    let t = thread(&fx).await?;

    let entries = fx
        .reaper
        .reap(
            SettingsScope::Global,
            ReapMode::Apply,
            UnixMillis::now().plus_millis(2 * DAY),
            &CancellationToken::new(),
        )
        .await?;
    let entry = only(&entries)?;
    assert_eq!(entry.action, CleanupAction::Removed, "{}", entry.reason);
    assert_eq!(entry.thread_checkout_ids, vec![t.first.id, t.second.id]);
    for checkout in [&t.first, &t.second] {
        assert!(!Path::new(&checkout.path).exists());
        assert!(!fx.registered(checkout).await?);
    }
    assert!(!t.folder.exists());
    // Their branch stays: nothing proved it merged.
    assert!(branch_exists(&fx.primary, "chat/cross"));
    assert!(branch_exists(&t.second_primary, "chat/cross"));
    Ok(())
}

#[tokio::test]
async fn a_thread_member_goes_only_when_its_own_repositorys_policy_picks_it() -> anyhow::Result<()>
{
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(1))).await?;
    let t = thread(&fx).await?;
    // The second repository never reaps by inactivity; the first one does.
    fx.store
        .set_worktree_settings(
            SettingsScope::Repository(t.second.repository_id),
            WorktreeSettingsPatch {
                inactive_days: Patch::Set(InactiveDays::Off),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;

    let entries = fx
        .reaper
        .reap(
            SettingsScope::Global,
            ReapMode::Apply,
            UnixMillis::now().plus_millis(2 * DAY),
            &CancellationToken::new(),
        )
        .await?;
    let entry = only(&entries)?;
    assert_eq!(entry.action, CleanupAction::Removed, "{}", entry.reason);
    assert_eq!(entry.checkout_id, t.first.id);
    assert!(entry.reason.contains("kept in lib"), "{}", entry.reason);
    assert!(!Path::new(&t.first.path).exists());
    assert!(!fx.registered(&t.first).await?);
    assert!(Path::new(&t.second.path).is_dir());
    assert!(fx.registered(&t.second).await?);

    // Once its own policy agrees, the other one goes too.
    fx.store
        .set_worktree_settings(
            SettingsScope::Repository(t.second.repository_id),
            WorktreeSettingsPatch {
                inactive_days: Patch::Set(InactiveDays::Days(1)),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    let entries = fx
        .reaper
        .reap(
            SettingsScope::Global,
            ReapMode::Apply,
            UnixMillis::now().plus_millis(2 * DAY),
            &CancellationToken::new(),
        )
        .await?;
    let entry = only(&entries)?;
    assert_eq!(entry.action, CleanupAction::Removed, "{}", entry.reason);
    assert!(!fx.registered(&t.second).await?);
    assert!(!t.folder.exists());
    Ok(())
}

/// A managed worktree whose run completed and opened a pull request: a loop slot's warm worktree.
async fn kept(fx: &Fixture, name: &str, pr: Option<i64>) -> anyhow::Result<Checkout> {
    let wt = fx.worktree(name, true).await?;
    let (_, run_id) = fx.run_in(&wt).await?;
    let head = git(Path::new(&wt.path), &["rev-parse", "HEAD"])?;
    fx.store
        .settle_run(
            run_id,
            RunStatus::Completed,
            pr.map(|_| head.as_str()),
            pr,
            None,
            None,
        )
        .await?;
    Ok(wt)
}

#[tokio::test]
async fn a_loop_slots_kept_worktree_is_left_alone_by_every_policy() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(true, true, Some(7))).await?;
    let slot = kept(&fx, "slot", Some(7)).await?;
    // The same age and merged-ness, but no pull request on record: an ordinary worktree.
    let plain = kept(&fx, "plain", None).await?;
    // Its branch is merged (it is main's tip) and it is 40 days idle: the merged and inactive
    // policies would both take it.
    let entries = fx.apply_at(40 * DAY).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.checkout_id, plain.id);
    assert_eq!(entry.action, CleanupAction::Removed);
    assert!(fx.registered(&slot).await?);
    assert!(Path::new(&slot.path).exists());
    Ok(())
}

#[tokio::test]
async fn only_as_many_kept_worktrees_as_loop_slots_are_spared() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(7))).await?;
    fx.store
        .set_setting(
            SettingsScope::Global,
            SettingKey::LoopsMaxConcurrent,
            &serde_json::json!(1),
        )
        .await?;
    let first = kept(&fx, "first", Some(1)).await?;
    let second = kept(&fx, "second", Some(2)).await?;
    let entries = fx.apply_at(40 * DAY).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.action, CleanupAction::Removed);
    let survivors = [fx.registered(&first).await?, fx.registered(&second).await?];
    assert_eq!(
        survivors.iter().filter(|alive| **alive).count(),
        1,
        "{survivors:?}"
    );
    Ok(())
}

/// A worktree with a built `target/` and a tracked file, whose latest run settled `COMPLETED`
/// (with a pull request when `pr` is given). `target/` is gitignored, as in a real repository.
async fn built(fx: &Fixture, name: &str, pr: Option<i64>) -> anyhow::Result<Checkout> {
    let wt = kept(fx, name, pr).await?;
    let dir = Path::new(&wt.path);
    std::fs::write(dir.join("notes.txt"), "tracked")?;
    std::fs::write(dir.join(".gitignore"), "/target\n")?;
    git(dir, &["add", "."])?;
    commit_all(dir)?;
    std::fs::create_dir_all(dir.join("target/debug/deps"))?;
    std::fs::write(dir.join("target/debug/deps/libx.rlib"), vec![0_u8; 4096])?;
    Ok(wt)
}

fn commit_all(dir: &Path) -> anyhow::Result<()> {
    git(dir, &["commit", "-m", "chore: tracked file"])?;
    Ok(())
}

fn has_target(wt: &Checkout) -> bool {
    Path::new(&wt.path).join("target").exists()
}

#[tokio::test]
async fn a_finished_worktree_beyond_the_slots_loses_its_target_and_keeps_the_rest()
-> anyhow::Result<()> {
    let fx = fixture().await?;
    // Every removal policy is off.
    fx.settings(on(false, false, None)).await?;
    let wt = built(&fx, "done", None).await?;

    let entries = fx.apply_at(HOUR).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.policy, CleanupPolicy::BuildOutput);
    assert_eq!(entry.action, CleanupAction::Freed);
    assert!(entry.reason.contains("target/"), "{}", entry.reason);
    assert!(!has_target(&wt));
    assert!(Path::new(&wt.path).join("notes.txt").is_file());
    assert!(fx.registered(&wt).await?);
    assert!(branch_exists(&fx.primary, "ot/done"));
    assert_eq!(fx.kinds().await?, ["worktree.freed"]);
    // Nothing left to free: the next pass is quiet.
    assert!(fx.apply_at(2 * HOUR).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_target_noindex_folder_is_freed_like_target() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, None)).await?;
    let wt = built(&fx, "noindex", None).await?;
    let dir = Path::new(&wt.path);
    // A repository that sets `build.target-dir = "target.noindex"` to keep Spotlight out.
    std::fs::rename(dir.join("target"), dir.join("target.noindex"))?;
    std::fs::write(dir.join(".gitignore"), "/target\n/target.noindex\n")?;
    git(dir, &["add", "."])?;
    git(dir, &["commit", "-m", "chore: ignore target.noindex"])?;

    let entries = fx.apply_at(HOUR).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.action, CleanupAction::Freed);
    assert!(entry.reason.contains("target.noindex/"), "{}", entry.reason);
    assert!(!dir.join("target.noindex").exists());
    assert!(dir.join("notes.txt").is_file());
    Ok(())
}

#[tokio::test]
async fn a_slot_beyond_the_kept_ones_with_a_pull_request_is_freed_too() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, None)).await?;
    fx.store
        .set_setting(
            SettingsScope::Global,
            SettingKey::LoopsMaxConcurrent,
            &serde_json::json!(1),
        )
        .await?;
    let first = built(&fx, "first", Some(1)).await?;
    let second = built(&fx, "second", Some(2)).await?;
    let entries = fx.apply_at(HOUR).await?;
    assert_eq!(only(&entries)?.action, CleanupAction::Freed);
    let targets = [has_target(&first), has_target(&second)];
    assert_eq!(targets.iter().filter(|t| **t).count(), 1, "{targets:?}");
    assert!(fx.registered(&first).await? && fx.registered(&second).await?);
    Ok(())
}

#[tokio::test]
async fn a_kept_slot_keeps_its_target() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, None)).await?;
    let slot = built(&fx, "slot", Some(7)).await?;
    assert!(fx.apply_at(HOUR).await?.is_empty());
    assert!(has_target(&slot));
    Ok(())
}

#[tokio::test]
async fn a_worktree_that_is_unsettled_failed_dirty_or_in_a_chat_keeps_its_target()
-> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, None)).await?;

    let running = built(&fx, "running", None).await?;
    fx.run_in(&running).await?;

    let failed = fx.worktree("failed", true).await?;
    let (_, run_id) = fx.run_in(&failed).await?;
    fx.store
        .settle_run(run_id, RunStatus::Failed, None, None, None, None)
        .await?;
    std::fs::create_dir_all(Path::new(&failed.path).join("target"))?;
    std::fs::write(Path::new(&failed.path).join(".gitignore"), "/target\n")?;

    let dirty = built(&fx, "dirty", None).await?;
    std::fs::write(Path::new(&dirty.path).join("notes.txt"), "edited")?;

    let chatty = built(&fx, "chatty", None).await?;
    fx.chat_on(&chatty).await?;

    assert!(fx.apply_at(HOUR).await?.is_empty());
    for wt in [&running, &failed, &dirty, &chatty] {
        assert!(has_target(wt), "{}", wt.path);
    }
    Ok(())
}

#[tokio::test]
async fn preview_and_dry_run_report_the_target_and_delete_nothing() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, None)).await?;
    let wt = built(&fx, "rehearsal", None).await?;

    let preview = fx.reap(ReapMode::Preview, UnixMillis::now()).await?;
    let entry = only(&preview)?;
    assert_eq!(entry.action, CleanupAction::WouldFree);
    assert_eq!(entry.policy, CleanupPolicy::BuildOutput);
    assert!(has_target(&wt));
    assert!(fx.kinds().await?.is_empty());

    fx.settings(WorktreeSettingsPatch {
        dry_run: Patch::Set(true),
        ..on(false, false, None)
    })
    .await?;
    let entries = fx.apply_at(HOUR).await?;
    assert_eq!(only(&entries)?.action, CleanupAction::WouldFree);
    assert!(has_target(&wt));
    assert_eq!(fx.kinds().await?, ["worktree.wouldFree"]);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_target_is_neither_followed_nor_removed() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, None)).await?;
    let wt = built(&fx, "linked", None).await?;
    let dir = Path::new(&wt.path);
    let elsewhere = fx.worktrees.join("elsewhere");
    std::fs::create_dir_all(&elsewhere)?;
    std::fs::write(elsewhere.join("keep.bin"), "x")?;
    std::fs::remove_dir_all(dir.join("target"))?;
    std::os::unix::fs::symlink(&elsewhere, dir.join("target"))?;

    assert!(fx.apply_at(HOUR).await?.is_empty());
    assert!(elsewhere.join("keep.bin").is_file());
    assert!(std::fs::symlink_metadata(dir.join("target"))?.is_symlink());
    Ok(())
}

#[tokio::test]
async fn a_worktree_a_policy_removes_needs_no_separate_target_entry() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(1))).await?;
    let wt = built(&fx, "stale", None).await?;
    let entries = fx.apply_at(30 * DAY).await?;
    let entry = only(&entries)?;
    assert_eq!(entry.action, CleanupAction::Removed);
    assert!(!Path::new(&wt.path).exists());
    Ok(())
}

/// Cleanup removes the clone cache of a repository that is gone, and one nothing used for a month;
/// a preview, or a pass over one repository, leaves both.
#[tokio::test]
async fn unused_clone_caches_are_removed() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let caches = fx._root.path().join("caches");
    let own = caches.join(fx.repository.id.to_string());
    let gone = caches.join("00000000-0000-7000-8000-000000000001");
    for cache in [&own, &gone] {
        std::fs::create_dir_all(cache.join("tree"))?;
        std::fs::write(cache.join("state.json"), "{}")?;
    }
    let now = UnixMillis::now();
    let month = now.plus_millis(31 * 24 * 60 * 60 * 1000);
    let cancel = CancellationToken::new();
    let one = SettingsScope::Repository(fx.repository.id);
    for (scope, mode) in [
        (SettingsScope::Global, ReapMode::Preview),
        (one, ReapMode::Apply),
    ] {
        fx.reaper.reap(scope, mode, month, &cancel).await?;
        assert!(own.is_dir() && gone.is_dir());
    }
    let all = SettingsScope::Global;
    fx.reaper.reap(all, ReapMode::Apply, now, &cancel).await?;
    assert!(own.is_dir() && !gone.exists());
    fx.reaper.reap(all, ReapMode::Apply, month, &cancel).await?;
    assert!(!own.exists() && caches.is_dir());
    Ok(())
}

// ----- slimming a worktree kept for its local changes (plan 01a2bf4f, decision 14) -----

const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# a cache";

/// A file of `megabytes` that takes no disk space, in a new folder.
fn heavy(file: &Path, megabytes: u64) -> anyhow::Result<()> {
    std::fs::create_dir_all(file.parent().unwrap_or(file))?;
    std::fs::File::create(file)?.set_len(megabytes << 20)?;
    Ok(())
}

fn tagged(dir: &Path) -> anyhow::Result<()> {
    heavy(&dir.join("debug/app"), 1)?;
    std::fs::write(dir.join("CACHEDIR.TAG"), TAG)?;
    Ok(())
}

/// A worktree with an edit to a tracked file, an untracked one, an ignored `.env`, packages at two
/// depths and a tagged build folder.
async fn edited(fx: &Fixture, name: &str) -> anyhow::Result<Checkout> {
    let wt = fx.worktree(name, true).await?;
    fill(Path::new(&wt.path))?;
    Ok(wt)
}

fn fill(dir: &Path) -> anyhow::Result<()> {
    std::fs::write(dir.join(".gitignore"), "node_modules\n/target\n.env\n")?;
    std::fs::write(dir.join("code.rs"), "fn main() {}")?;
    git(dir, &["add", "."])?;
    commit(dir, "feat: code")?;
    std::fs::write(dir.join("code.rs"), "fn main() { edited() }")?;
    std::fs::write(dir.join("notes.txt"), "untracked")?;
    std::fs::write(dir.join(".env"), "TOKEN=1")?;
    heavy(&dir.join("node_modules/a/index.js"), 60)?;
    heavy(&dir.join("packages/web/node_modules/b/index.js"), 70)?;
    tagged(&dir.join("target"))
}

fn slimmed(entries: &[WorktreeCleanupEntry]) -> anyhow::Result<&WorktreeCleanupEntry> {
    let [refused, freed] = entries else {
        anyhow::bail!("expected a refusal and what was freed, got {entries:?}");
    };
    assert_eq!(refused.action, CleanupAction::Refused);
    assert!(refused.reason.contains("uncommitted"), "{}", refused.reason);
    assert_eq!(refused.checkout_id, freed.checkout_id);
    assert_eq!(refused.policy, freed.policy);
    Ok(freed)
}

fn freed_paths(entry: &WorktreeCleanupEntry) -> Vec<&str> {
    entry.freed.iter().map(|f| f.path.as_str()).collect()
}

async fn slimming() -> anyhow::Result<Fixture> {
    let fx = fixture().await?;
    fx.settings(on(false, false, Some(1))).await?;
    Ok(fx)
}

#[tokio::test]
async fn a_kept_worktree_loses_its_packages_and_caches_and_keeps_the_rest() -> anyhow::Result<()> {
    let fx = slimming().await?;
    let wt = edited(&fx, "edited").await?;
    let dir = Path::new(&wt.path);

    let entries = fx.apply_at(2 * DAY).await?;
    let freed = slimmed(&entries)?;
    assert_eq!(freed.action, CleanupAction::Freed);
    assert_eq!(
        freed_paths(freed),
        ["node_modules", "packages/web/node_modules", "target"]
    );
    assert_eq!(freed.freed[0].bytes, 60 << 20);
    assert!(
        freed.reason.contains("node_modules (60.0 MB)"),
        "{}",
        freed.reason
    );
    for gone in ["node_modules", "packages/web/node_modules", "target"] {
        assert!(!dir.join(gone).exists(), "{gone}");
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("code.rs"))?,
        "fn main() { edited() }"
    );
    assert_eq!(std::fs::read_to_string(dir.join("notes.txt"))?, "untracked");
    assert_eq!(std::fs::read_to_string(dir.join(".env"))?, "TOKEN=1");
    assert!(fx.registered(&wt).await?);
    assert_eq!(fx.kinds().await?, ["worktree.refused", "worktree.freed"]);

    // Nothing is left to free: the next pass only refuses, and does not write that again.
    assert_eq!(
        only(&fx.apply_at(2 * DAY).await?)?.action,
        CleanupAction::Refused
    );
    assert_eq!(fx.kinds().await?, ["worktree.refused", "worktree.freed"]);

    // Installed again and freed again: the same folder and size, and still recorded.
    heavy(&dir.join("node_modules/a/index.js"), 60)?;
    slimmed(&fx.apply_at(2 * DAY).await?)?;
    heavy(&dir.join("node_modules/a/index.js"), 60)?;
    slimmed(&fx.apply_at(2 * DAY).await?)?;
    assert_eq!(fx.kinds().await?.len(), 4);
    Ok(())
}

#[tokio::test]
async fn a_folder_that_cannot_be_made_again_is_kept() -> anyhow::Result<()> {
    let fx = slimming().await?;
    let wt = fx.worktree("careful", true).await?;
    let dir = Path::new(&wt.path);
    std::fs::write(
        dir.join(".gitignore"),
        "/contents/node_modules/*\n/tracked/node_modules\n\
         /repo/node_modules\n/bare/node_modules\n/link/node_modules\n/small/node_modules\n\
         /untagged\n/linked-tag\n/negated/*\n!/negated/node_modules\n",
    )?;
    let big = |name: &str| heavy(&dir.join(name).join("node_modules/x/big"), 60);
    // Not ignored at all, only its contents ignored, and ignored but taken back.
    for name in [
        "plain", "contents", "negated", "tracked", "repo", "bare", "small",
    ] {
        big(name)?;
    }
    std::fs::write(dir.join("tracked/node_modules/x/patch.js"), "patched")?;
    git(dir, &["add", "-f", "tracked/node_modules/x/patch.js"])?;
    // A repository of its own, a bare one.
    git(&dir.join("repo/node_modules/x"), &["init"])?;
    git(
        &dir.join("bare/node_modules/x"),
        &["init", "--bare", "lib.git"],
    )?;
    // Hard links to a store: deleting them frees nothing.
    std::fs::remove_file(dir.join("small/node_modules/x/big"))?;
    let store = fx.worktrees.join("store");
    heavy(&store.join("big"), 60)?;
    std::fs::hard_link(store.join("big"), dir.join("small/node_modules/x/big"))?;
    // Ignored folders whose tag is not one.
    heavy(&dir.join("untagged/app"), 60)?;
    std::fs::write(
        dir.join("untagged/CACHEDIR.TAG"),
        "Signature: something else",
    )?;
    heavy(&dir.join("linked-tag/app"), 60)?;
    #[cfg(unix)]
    {
        std::fs::write(store.join("tag"), TAG)?;
        std::os::unix::fs::symlink(store.join("tag"), dir.join("linked-tag/CACHEDIR.TAG"))?;
        std::fs::create_dir_all(dir.join("link"))?;
        std::os::unix::fs::symlink(&store, dir.join("link/node_modules"))?;
    }

    let entries = fx.apply_at(2 * DAY).await?;
    assert_eq!(only(&entries)?.action, CleanupAction::Refused);
    for name in [
        "plain", "contents", "negated", "tracked", "repo", "bare", "small",
    ] {
        assert!(dir.join(name).join("node_modules/x").is_dir(), "{name}");
    }
    assert!(dir.join("untagged/app").exists() && dir.join("linked-tag/app").exists());
    assert!(store.join("big").exists());
    #[cfg(unix)]
    assert!(dir.join("link/node_modules").is_symlink());
    Ok(())
}

#[tokio::test]
async fn a_tracked_file_under_another_case_of_the_name_keeps_the_folder() -> anyhow::Result<()> {
    let fx = slimming().await?;
    let wt = fx.worktree("case", true).await?;
    let dir = Path::new(&wt.path);
    std::fs::write(dir.join(".gitignore"), "/target\n")?;
    tagged(&dir.join("target"))?;
    // As a checkout on a case-insensitive disk has it: `Target/keep` in the index.
    let blob = git(dir, &["hash-object", "-w", ".gitignore"])?;
    git(
        dir,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{blob},Target/keep"),
        ],
    )?;
    assert_eq!(
        only(&fx.apply_at(2 * DAY).await?)?.action,
        CleanupAction::Refused
    );
    assert!(has_target(&wt));
    Ok(())
}

#[tokio::test]
async fn links_that_are_all_inside_the_folder_count_once() -> anyhow::Result<()> {
    let fx = slimming().await?;
    let wt = fx.worktree("links", true).await?;
    let dir = Path::new(&wt.path);
    std::fs::write(dir.join(".gitignore"), "node_modules\n")?;
    heavy(&dir.join("node_modules/a/big"), 60)?;
    std::fs::hard_link(
        dir.join("node_modules/a/big"),
        dir.join("node_modules/again"),
    )?;
    let entries = fx.apply_at(2 * DAY).await?;
    assert_eq!(slimmed(&entries)?.freed[0].bytes, 60 << 20);
    Ok(())
}

#[tokio::test]
async fn a_worktree_in_use_or_that_no_policy_picked_is_not_slimmed() -> anyhow::Result<()> {
    let fx = slimming().await?;
    let untouched = |wt: &Checkout| {
        let dir = Path::new(&wt.path);
        dir.join("node_modules/a/index.js").exists() && has_target(wt)
    };
    // Too recent for the policy.
    let wt = edited(&fx, "used").await?;
    assert!(fx.apply_at(HOUR).await?.is_empty());
    assert!(untouched(&wt));

    // An unsettled run, then a queued turn.
    let (_, run_id) = fx.run_in(&wt).await?;
    assert_eq!(
        only(&fx.apply_at(2 * DAY).await?)?.action,
        CleanupAction::Refused
    );
    assert!(untouched(&wt));
    fx.store
        .settle_run(run_id, RunStatus::Failed, None, None, None, None)
        .await?;
    let chat = fx.chat_on(&wt).await?;
    let turn = queued(&fx, chat, &wt).await?;
    assert_eq!(
        only(&fx.apply_at(2 * DAY).await?)?.action,
        CleanupAction::Refused
    );
    assert!(untouched(&wt));

    // An automation command, in a worktree that is dirty too.
    let commanded = edited(&fx, "commanded").await?;
    let command = command_in(&fx, &commanded).await?;
    fx.apply_at(2 * DAY).await?;
    assert!(untouched(&commanded));
    end_command(&fx, command).await?;

    // Made by hand: no policy looks at it.
    let by_hand = fx.worktree("by-hand", false).await?;
    fill(Path::new(&by_hand.path))?;
    fx.store.start_chat_turn(turn).await?;
    fx.store
        .finish_chat_turn(turn, ot_store::domain::TurnStatus::Completed, None, None)
        .await?;
    // Idle again, its thread does not hold it any more than it holds a clean one.
    let entries = fx.apply_at(2 * DAY).await?;
    assert!(
        entries
            .iter()
            .any(|e| e.checkout_id == wt.id && !e.freed.is_empty())
    );
    assert!(!untouched(&wt) && !untouched(&commanded) && untouched(&by_hand));
    Ok(())
}

async fn queued(
    fx: &Fixture,
    chat: ot_store::domain::ChatId,
    wt: &Checkout,
) -> anyhow::Result<ot_store::domain::ChatTurnId> {
    Ok(fx
        .store
        .append_turn(NewChatTurn {
            chat_id: chat,
            prompt: "go".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::default(),
            targets: vec![wt.id],
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?
        .id)
}

#[tokio::test]
async fn preview_and_dry_run_list_what_would_be_freed_and_delete_nothing() -> anyhow::Result<()> {
    let fx = slimming().await?;
    let wt = edited(&fx, "rehearsed").await?;
    let whole = |wt: &Checkout| {
        Path::new(&wt.path).join("node_modules/a/index.js").exists() && has_target(wt)
    };
    let at = UnixMillis::now().plus_millis(2 * DAY);
    let entries = fx.reap(ReapMode::Preview, at).await?;
    let would = slimmed(&entries)?;
    assert_eq!(would.action, CleanupAction::WouldFree);
    assert_eq!(would.freed.len(), 3);
    assert!(
        would.reason.contains("packages/web/node_modules (70.0 MB)"),
        "{}",
        would.reason
    );
    assert!(whole(&wt) && fx.kinds().await?.is_empty());

    fx.settings(WorktreeSettingsPatch {
        dry_run: Patch::Set(true),
        ..WorktreeSettingsPatch::default()
    })
    .await?;
    // Two hourly passes: the same pair of decisions is written once.
    for _ in 0..2 {
        let entries = fx.reap(ReapMode::Apply, at).await?;
        assert_eq!(slimmed(&entries)?.action, CleanupAction::WouldFree);
    }
    assert!(whole(&wt));
    assert_eq!(
        fx.kinds().await?,
        ["worktree.refused", "worktree.wouldFree"]
    );
    Ok(())
}

#[tokio::test]
async fn the_thread_is_told_to_install_packages_again() -> anyhow::Result<()> {
    let fx = slimming().await?;
    let t = thread(&fx).await?;
    // Only one of the thread's two worktrees has changes: they are kept, and slimmed, together.
    fill(Path::new(&t.second.path))?;
    let first = Path::new(&t.first.path);
    std::fs::write(first.join(".gitignore"), "/target\n")?;
    git(first, &["add", "."])?;
    commit(first, "chore: ignore")?;
    tagged(&first.join("target"))?;

    let entries = fx
        .reaper
        .reap(
            SettingsScope::Global,
            ReapMode::Apply,
            UnixMillis::now().plus_millis(2 * DAY),
            &CancellationToken::new(),
        )
        .await?;
    let freed = slimmed(&entries)?;
    assert_eq!(freed.freed.len(), 4);
    assert!(freed.reason.contains("app: target"), "{}", freed.reason);
    assert!(!has_target(&t.first) && !has_target(&t.second));

    let chats = fx.store.chats_on_checkout(t.first.id).await?;
    let [(chat, Some(turn))] = chats.as_slice() else {
        anyhow::bail!("one thread with a turn, got {chats:?}");
    };
    let warnings: Vec<_> = fx
        .store
        .chat_events_after(*chat, 0, 1000)
        .await?
        .into_iter()
        .filter(|event| event.kind == "warning")
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].turn_id, Some(*turn));
    let message = warnings[0].payload["message"].as_str().unwrap_or_default();
    assert!(message.contains("installed again"), "{message}");
    assert!(message.contains("and 1 more"), "{message}");
    Ok(())
}
