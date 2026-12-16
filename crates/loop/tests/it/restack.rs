//! Restacking (OT plan 01a27fb1): the pull request watch sees a loop's pull request merge and
//! moves the pull request stacked on it onto the default branch, against real git repositories
//! (a bare remote, the primary checkout, the child's worktree) and a fake forge.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use ot_loop::{
    FakeForge, ForgeRegistry, PrWatchConfig, PullRequestState, PullRequestWatcher, WatchReport,
};
use ot_store::Store;
use ot_store::domain::{
    CheckoutKind, NewCheckout, NewPlan, NewRepository, PlanId, RunId, RunStatus,
};
use tokio_util::sync::CancellationToken;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn commit(dir: &Path, file: &str, text: &str) -> String {
    std::fs::write(dir.join(file), text).expect("write");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", &format!("edit {file}")]);
    git(dir, &["rev-parse", "HEAD"])
}

struct Stack {
    _dir: tempfile::TempDir,
    store: Store,
    forge: Arc<FakeForge>,
    remote: PathBuf,
    primary: PathBuf,
    worktree: PathBuf,
    child_plan: PlanId,
    child_run: RunId,
    child_tip: String,
    repository: ot_store::domain::RepositoryId,
}

impl Stack {
    /// `parent` (one commit, PR 1) and `child` (one commit on it, PR 2, a worktree of its own);
    /// then the parent squash-merges into `main`: a new commit with the parent's tree, plus
    /// `main_extra` when given, which changes `p.txt` and so conflicts with the child.
    async fn build(main_extra: Option<&str>, tree_validated: bool) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let remote = dir.path().join("remote.git");
        let primary = dir.path().join("app");
        let worktree = dir.path().join("wt-child");
        std::fs::create_dir_all(&remote)?;
        git(&remote, &["init", "--bare", "-b", "main"]);
        git(
            dir.path(),
            &["clone", remote.to_str().expect("utf8"), "app"],
        );
        git(&primary, &["checkout", "-b", "main"]);
        commit(&primary, "base.txt", "1\n2\n3\n");
        git(&primary, &["push", "-u", "origin", "main"]);

        git(&primary, &["checkout", "-b", "parent"]);
        let parent_tip = commit(&primary, "p.txt", "one\ntwo\nthree\n");
        git(&primary, &["push", "origin", "parent"]);

        git(&primary, &["checkout", "-b", "child"]);
        std::fs::write(primary.join("c.txt"), "child\n")?;
        let child_tip = commit(&primary, "p.txt", "one\ntwo\nthree\nfour\n");
        git(&primary, &["push", "origin", "child"]);
        let child_tree = git(&primary, &["rev-parse", "child^{tree}"]);

        git(&primary, &["checkout", "main"]);
        git(
            primary.parent().expect("parent"),
            &[
                "-C",
                primary.to_str().expect("utf8"),
                "worktree",
                "add",
                worktree.to_str().expect("utf8"),
                "child",
            ],
        );
        // The squash: the parent's tree under a new commit.
        git(&primary, &["checkout", "parent", "--", "p.txt"]);
        if let Some(extra) = main_extra {
            std::fs::write(primary.join("p.txt"), extra)?;
        }
        git(&primary, &["add", "."]);
        git(&primary, &["commit", "-m", "feat: parent (#1)"]);
        git(&primary, &["push", "origin", "main"]);

        let store = Store::open(&dir.path().join("otd.db")).await?;
        let repository = store
            .register_repository(NewRepository {
                name: "app".to_owned(),
                remote_url: Some("https://github.com/acme/app".to_owned()),
                default_branch: Some("main".to_owned()),
                ..NewRepository::default()
            })
            .await?;
        store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: primary.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;

        let parent_plan = Self::plan(&store, &repository.id.to_string()).await?;
        let parent_run = store
            .register_run(
                parent_plan,
                "claude".to_owned(),
                "m".to_owned(),
                "parent".to_owned(),
            )
            .await?;
        store
            .set_run_base(parent_run.id, "origin/main", "0000")
            .await?;
        store
            .settle_run(
                parent_run.id,
                RunStatus::Completed,
                Some(&parent_tip),
                Some(1),
                None,
                None,
            )
            .await?;

        let child_plan = Self::plan(&store, &repository.id.to_string()).await?;
        let child_run = store
            .register_run(
                child_plan,
                "claude".to_owned(),
                "m".to_owned(),
                "child".to_owned(),
            )
            .await?;
        store
            .set_run_checkout(child_run.id, worktree.to_str().expect("utf8"))
            .await?;
        store
            .set_run_base(child_run.id, "origin/parent", &parent_tip)
            .await?;
        if tree_validated {
            store
                .set_run_validated_tree(child_run.id, &child_tree)
                .await?;
        }
        store
            .settle_run(
                child_run.id,
                RunStatus::Completed,
                Some(&child_tip),
                Some(2),
                None,
                None,
            )
            .await?;

        let forge = Arc::new(FakeForge::default());
        forge.set_pull_request_state(1, PullRequestState::Merged);
        Ok(Self {
            _dir: dir,
            store,
            forge,
            remote,
            primary,
            worktree,
            child_plan,
            child_run: child_run.id,
            child_tip,
            repository: repository.id,
        })
    }

    /// The repository's final validation list.
    async fn set_final(&self, commands: &[&str]) -> anyhow::Result<()> {
        self.store
            .set_loop_commands_setting(
                self.repository,
                ot_store::domain::LoopCommandsSetting {
                    final_validation: Some(ot_store::domain::LoopCommandList {
                        commands: commands.iter().map(|c| (*c).to_owned()).collect(),
                        timeout_minutes: None,
                    }),
                    ..Default::default()
                },
            )
            .await?;
        Ok(())
    }

    async fn plan(store: &Store, repository: &str) -> anyhow::Result<PlanId> {
        Ok(store
            .create_plan(NewPlan {
                title: "p".to_owned(),
                author: "visormatt".to_owned(),
                category: "feature".to_owned(),
                repository_id: Some(repository.to_owned()),
                ..NewPlan::default()
            })
            .await?
            .id)
    }

    async fn watch(&self) -> anyhow::Result<WatchReport> {
        let registry = Arc::new(ForgeRegistry::fake_with(
            self.store.clone(),
            self.forge.clone(),
        ));
        Ok(
            PullRequestWatcher::new(self.store.clone(), registry, PrWatchConfig::default())
                .watch(&CancellationToken::new())
                .await?,
        )
    }

    fn remote_child(&self) -> String {
        git(&self.remote, &["rev-parse", "refs/heads/child"])
    }

    async fn output(&self) -> anyhow::Result<String> {
        Ok(self
            .store
            .list_output(self.child_plan, 0, None, 100)
            .await?
            .into_iter()
            .map(|chunk| chunk.content)
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

#[tokio::test]
async fn a_merged_parent_restacks_its_child_onto_the_default_branch() -> anyhow::Result<()> {
    let stack = Stack::build(None, true).await?;
    let marker = stack._dir.path().join("final-ran");
    stack
        .set_final(&[&format!("touch {}", marker.display())])
        .await?;
    stack
        .forge
        .set_pull_request_body(2, "## Summary\n\nIt adds.\n\n## Testing\n\nAll green.\n");
    let report = stack.watch().await?;
    // The tree is the validated one: no gate ran, and the body says the pass was carried.
    assert!(!marker.exists());
    let edits = stack.forge.edits();
    assert_eq!(edits.len(), 1);
    assert!(
        edits[0]
            .1
            .contains("tree unchanged by restack: validation from"),
        "{}",
        edits[0].1
    );
    assert!(edits[0].1.contains("All green."), "{}", edits[0].1);
    assert_eq!(
        (report.merged, report.restacked, report.restack_refused),
        (1, 1, 0)
    );

    // Only the child's own commit is left over main, and the tree is the one validated.
    let tip = stack.remote_child();
    assert_ne!(tip, stack.child_tip);
    assert_eq!(
        git(&stack.remote, &["rev-list", "--count", "main..child"]),
        "1"
    );
    assert_eq!(
        git(&stack.remote, &["rev-parse", "child^{tree}"]),
        git(&stack.worktree, &["rev-parse", "HEAD^{tree}"])
    );
    assert_eq!(stack.forge.bases(), vec![(2, "main".to_owned())]);
    let run = stack
        .store
        .get_run(stack.child_run)
        .await?
        .ok_or_else(|| anyhow::anyhow!("run"))?;
    assert_eq!(run.base_branch.as_deref(), Some("origin/main"));
    let output = stack.output().await?;
    assert!(output.contains("[loop] restacked"), "{output}");
    assert!(output.contains("carried forward"), "{output}");

    // A second pass finds nothing left to do.
    assert_eq!(stack.watch().await?.restacked, 0);
    Ok(())
}

#[tokio::test]
async fn a_restack_that_changes_the_tree_runs_the_final_list_before_the_push() -> anyhow::Result<()>
{
    let stack = Stack::build(None, false).await?;
    let marker = stack._dir.path().join("final-ran");
    stack
        .set_final(&[&format!("touch {}", marker.display())])
        .await?;
    assert_eq!(stack.watch().await?.restacked, 1);
    assert!(marker.exists());
    let output = stack.output().await?;
    assert!(output.contains("final validation list passed"), "{output}");
    assert_ne!(stack.remote_child(), stack.child_tip);
    Ok(())
}

#[tokio::test]
async fn a_red_final_list_refuses_the_push() -> anyhow::Result<()> {
    let stack = Stack::build(None, false).await?;
    stack.set_final(&["false"]).await?;
    let report = stack.watch().await?;
    assert_eq!((report.restacked, report.restack_refused), (0, 1));
    assert_eq!(stack.remote_child(), stack.child_tip);
    assert!(stack.forge.bases().is_empty());
    assert_eq!(
        git(&stack.worktree, &["rev-parse", "HEAD"]),
        stack.child_tip
    );
    let output = stack.output().await?;
    assert!(output.contains("[loop] not restacked"), "{output}");
    assert!(output.contains("`false` failed"), "{output}");
    Ok(())
}

#[tokio::test]
async fn a_worktree_that_is_gone_is_made_again() -> anyhow::Result<()> {
    let stack = Stack::build(None, true).await?;
    std::fs::remove_dir_all(&stack.worktree)?;
    assert_eq!(stack.watch().await?.restacked, 1);
    assert!(stack.worktree.is_dir());
    assert_eq!(
        git(&stack.remote, &["rev-list", "--count", "main..child"]),
        "1"
    );
    Ok(())
}

#[tokio::test]
async fn a_conflict_pushes_nothing_and_names_the_files() -> anyhow::Result<()> {
    let stack = Stack::build(Some("ONE\ntwo\nthree\nFOUR\n"), true).await?;
    let report = stack.watch().await?;
    assert_eq!((report.restacked, report.restack_refused), (0, 1));

    assert_eq!(stack.remote_child(), stack.child_tip);
    assert!(stack.forge.bases().is_empty());
    let comments = stack.forge.comments();
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].0, 2);
    assert!(comments[0].1.contains("p.txt"), "{}", comments[0].1);
    let output = stack.output().await?;
    assert!(output.contains("[loop] not restacked"), "{output}");
    assert!(output.contains("p.txt"), "{output}");
    // The rebase was aborted: the worktree is back on its own commit, clean.
    assert_eq!(
        git(&stack.worktree, &["rev-parse", "HEAD"]),
        stack.child_tip
    );
    assert_eq!(git(&stack.worktree, &["status", "--porcelain"]), "");
    let run = stack
        .store
        .get_run(stack.child_run)
        .await?
        .ok_or_else(|| anyhow::anyhow!("run"))?;
    assert_eq!(run.base_branch.as_deref(), Some("origin/parent"));
    let _ = &stack.primary;
    Ok(())
}

#[tokio::test]
async fn a_branch_someone_else_moved_is_refused_not_overwritten() -> anyhow::Result<()> {
    let stack = Stack::build(None, true).await?;
    // A person pushes to the child's branch from another clone.
    let other = stack._dir.path().join("other");
    git(
        stack._dir.path(),
        &[
            "clone",
            "-b",
            "child",
            stack.remote.to_str().expect("utf8"),
            "other",
        ],
    );
    let theirs = commit(&other, "theirs.txt", "mine\n");
    git(&other, &["push", "origin", "child"]);

    let report = stack.watch().await?;
    assert_eq!((report.restacked, report.restack_refused), (0, 1));
    assert_eq!(stack.remote_child(), theirs);
    assert!(stack.forge.bases().is_empty());
    let output = stack.output().await?;
    assert!(output.contains("someone else moved it"), "{output}");
    Ok(())
}
