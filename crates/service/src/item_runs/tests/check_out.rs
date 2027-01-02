//! "Check out the pull request" for a command run, on real git repositories.

use std::process::Command;

use ot_api::domain::WorktreeCommandKind;
use ot_git::loop_config::list_hash;

use super::*;

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()?;
    let error = String::from_utf8_lossy(&out.stderr);
    anyhow::ensure!(out.status.success(), "git {args:?}: {error}");
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The `setup` list of a worktree: it writes `word` to `setup.log`.
fn setup(rig: &Rig, word: &str) -> String {
    format!(
        "echo {word} >> '{}'",
        rig.dir.path().join("setup.log").display()
    )
}

fn write_setup(primary: &Path, command: &str) -> anyhow::Result<()> {
    std::fs::create_dir_all(primary.join(".openthrottle"))?;
    std::fs::write(
        primary.join(".openthrottle/worktree.json"),
        json!({"setup": {"commands": [command]}}).to_string(),
    )?;
    Ok(())
}

impl Rig {
    fn primary(&self) -> std::path::PathBuf {
        self.dir.path().join("primary")
    }

    /// A primary checkout with an approved setup list, and an `origin` that serves pull request
    /// `number`'s head, which changes the list when `changes_setup`. Returns the head commit.
    async fn with_pull_ref(&self, number: u64, changes_setup: bool) -> anyhow::Result<String> {
        let (origin, primary) = (self.dir.path().join("origin.git"), self.primary());
        for dir in [&origin, &primary] {
            std::fs::create_dir_all(dir)?;
        }
        git(&origin, &["init", "-q", "--bare", "-b", "main"])?;
        git(&primary, &["init", "-q", "-b", "main"])?;
        let approved = setup(self, "approved");
        write_setup(&primary, &approved)?;
        git(&primary, &["add", "-A"])?;
        git(&primary, &["commit", "-q", "-m", "first"])?;
        git(
            &primary,
            &["remote", "add", "origin", &origin.to_string_lossy()],
        )?;
        git(&primary, &["push", "-q", "origin", "main"])?;
        git(&primary, &["checkout", "-q", "--detach"])?;
        if changes_setup {
            write_setup(&primary, &setup(self, "changed"))?;
        }
        std::fs::write(primary.join("pull.txt"), "theirs")?;
        git(&primary, &["add", "-A"])?;
        git(&primary, &["commit", "-q", "-m", "the pull request"])?;
        let head = git(&primary, &["rev-parse", "HEAD"])?;
        for to in [format!("refs/pull/{number}/head"), "refs/heads/fix".into()] {
            git(&primary, &["push", "-q", "origin", &format!("HEAD:{to}")])?;
        }
        git(&primary, &["checkout", "-q", "main"])?;
        // Only a fetch brings it back.
        git(&primary, &["update-ref", "-d", "refs/remotes/origin/fix"])?;

        let store = &self.service.store;
        store
            .register_checkout(NewCheckout {
                repository_id: self.repository,
                kind: CheckoutKind::Primary,
                path: ot_platform::files::canonicalize(&primary)?
                    .display()
                    .to_string(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        store
            .approve_worktree_command(
                self.repository,
                WorktreeCommandKind::WorktreeSetup,
                &list_hash(std::slice::from_ref(&approved)),
                &approved,
            )
            .await?;
        Ok(head)
    }

    async fn checks_out(&self, from_forks: bool, line: &str) -> anyhow::Result<Automation> {
        self.with_draft(
            check_out(from_forks),
            json!({
                "action": {"kind": "command", "command": line},
                "overlap": {"kind": "queue"},
            }),
        )
        .await
    }

    fn open_pull(&self, number: u64, from_fork: Option<bool>) {
        let pull = RepositoryPullRequest {
            number,
            branch: "fix".to_owned(),
            draft: Some(false),
            from_fork,
            ..RepositoryPullRequest::default()
        };
        let now = self.service.now().0;
        self.fake
            .open_pull_request_by(pull, IssueUser::named("bob"), now);
    }

    /// The run once it has settled.
    async fn settled(&self, run: AutomationRunId) -> anyhow::Result<AutomationRun> {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let found = self.service.store.get_automation_run(run).await?;
                let found = found.ok_or_else(|| anyhow::anyhow!("no run"))?;
                if !found.status.is_open() {
                    return Ok(found);
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?
    }

    fn setups(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("setup.log")).unwrap_or_default()
    }

    /// The pull request heads fetched so far.
    fn fetched(&self) -> anyhow::Result<String> {
        git(
            &self.primary(),
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/remotes/origin/pr",
            ],
        )
    }
}

fn check_out(from_forks: bool) -> serde_json::Value {
    json!({
        "kind": "pullRequestOpened", "authors": {"kind": "anyone"},
        "checkOut": true, "fromForks": from_forks,
    })
}

#[tokio::test]
async fn a_command_starts_at_the_head_and_a_changed_setup_list_waits_for_approval()
-> anyhow::Result<()> {
    for changes_setup in [false, true] {
        let rig = Rig::today().await?;
        let head = rig.with_pull_ref(71, changes_setup).await?;
        let automation = rig
            .checks_out(false, "git rev-parse HEAD > head.txt")
            .await?;
        rig.wait(1);
        rig.open_pull(71, Some(false));
        rig.start_pass().await;
        let run = rig.settled(rig.run(&automation).await?.id).await?;
        assert_eq!(run.status, AutomationRunStatus::Completed, "{run:?}");
        let folder = run.checkout_path.expect("its worktree");
        let folder = Path::new(&folder);
        assert_eq!(
            std::fs::read_to_string(folder.join("head.txt"))?.trim(),
            head
        );
        // A plain push does not go to the pull request's branch.
        let upstream = git(
            folder,
            &["rev-parse", "--symbolic-full-name", "@{upstream}"],
        )?;
        assert_eq!(upstream, "refs/remotes/origin/pr/71");

        let log = run.command.and_then(|c| c.log_path).expect("a log");
        let log = std::fs::read_to_string(log)?;
        let unapproved = log.contains("setup list that is not approved");
        assert_eq!(unapproved, changes_setup, "{log}");
        let ran = if changes_setup { "" } else { "approved\n" };
        assert_eq!(rig.setups(), ran);
    }
    Ok(())
}

#[tokio::test]
async fn one_that_may_be_from_a_fork_is_skipped_before_any_fetch_or_setup() -> anyhow::Result<()> {
    for (from_fork, why) in [(Some(true), "is from a fork"), (None, "does not say")] {
        let rig = Rig::today().await?;
        rig.with_pull_ref(71, false).await?;
        let refuses = rig.checks_out(false, "true").await?;
        rig.wait(1);
        rig.open_pull(71, from_fork);
        rig.start_pass().await;
        let run = rig.run(&refuses).await?;
        assert_eq!(run.status, AutomationRunStatus::Skipped);
        let outcome = run.outcome.unwrap_or_default();
        assert!(
            outcome.contains(why) && outcome.contains("Also from forks"),
            "{outcome}"
        );
        assert_eq!(rig.state(&refuses, "71").await?, "skipped");
        // Nor when a person asks for it.
        let by_hand = rig
            .service
            .automation_run_now(refuses.id, Some("71".to_owned()))
            .await;
        let refused = by_hand.expect_err("a fork");
        assert!(refused.message().contains("Also from forks"), "{refused}");
        assert_eq!(rig.runs(&refuses).await?.len(), 1);
        assert_eq!((rig.fetched()?, rig.setups()), Default::default());

        let allows = rig.checks_out(true, "test -e pull.txt").await?;
        let started = rig
            .service
            .automation_run_now(allows.id, Some("71".to_owned()))
            .await?;
        let run = rig.settled(started.run.id).await?;
        assert_eq!(run.status, AutomationRunStatus::Completed, "{run:?}");
        assert_eq!(rig.setups(), "approved\n");
    }
    Ok(())
}

#[tokio::test]
async fn a_run_that_waited_is_judged_again_when_it_starts() -> anyhow::Result<()> {
    let rig = Rig::today().await?;
    rig.with_pull_ref(71, false).await?;
    let hold = rig.dir.path().join("hold");
    std::fs::write(&hold, "")?;
    let line = format!("while [ -e '{}' ]; do sleep 0.1; done", hold.display());
    let automation = rig.checks_out(true, &line).await?;
    let store = &rig.service.store;
    rig.wait(1);
    rig.open_pull(71, Some(true));
    rig.start_pass().await;
    rig.open_pull(72, Some(true));
    rig.start_pass().await;
    let runs = rig.runs(&automation).await?;
    assert_eq!(keys(&runs), ["71", "72"]);
    assert_eq!(runs[1].status, AutomationRunStatus::Queued);

    let mut draft = automation.draft.clone();
    draft.spec = serde_json::from_value(check_out(false))?;
    store
        .update_automation(automation.id, draft, rig.service.now())
        .await?;
    std::fs::remove_file(&hold)?;
    let first = rig.settled(runs[0].id).await?;
    assert_eq!(first.status, AutomationRunStatus::Completed, "{first:?}");
    rig.service.scheduler_tick(rig.service.now()).await?;
    let second = rig.settled(runs[1].id).await?;
    assert_eq!(second.status, AutomationRunStatus::Skipped, "{second:?}");
    assert_eq!(rig.fetched()?, "refs/remotes/origin/pr/71");
    Ok(())
}

#[test]
fn only_azures_own_branches_are_fetched_by_name() {
    let base = |service, from_fork| {
        let pull = PullRequestDetail {
            number: 7,
            head: Some(PullRequestRef {
                name: "fix".to_owned(),
                sha: None,
            }),
            from_fork,
            ..PullRequestDetail::default()
        };
        let item = Item::PullRequest(RepositoryId::new_v7(), service, Box::new(pull));
        item.pull_base().map(|(base, _)| base).unwrap_or_default()
    };
    let (azure, github) = (IssueTrackerKind::AzureDevOps, IssueTrackerKind::GitHub);
    assert_eq!(
        base(azure, Some(false)),
        "+refs/heads/fix:refs/remotes/origin/pr/7"
    );
    for (service, from_fork) in [(azure, Some(true)), (azure, None), (github, Some(false))] {
        assert_eq!(base(service, from_fork), "refs/pull/7/head");
    }
}
