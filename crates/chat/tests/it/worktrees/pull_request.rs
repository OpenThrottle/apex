//! An automation's prompt run that checks out the pull request it is about (plan a499dbeb, A13).

use ot_chat::worktrees::pull_request_base;
use ot_store::domain::{AutomationRun, ItemAuthors, RunSubject};
use ot_store::{ItemFire, PullHead};

use super::*;

fn checks_out(from_forks: bool) -> AutomationSpec {
    AutomationSpec::PullRequestOpened {
        authors: ItemAuthors::Anyone,
        labels: Vec::new(),
        check_out: true,
        from_forks,
    }
}

impl World {
    /// Serve pull request 7's head as `served` on `origin`, unknown to the primary checkout.
    fn serve_pull(&self, served: &str) -> anyhow::Result<String> {
        git(&self.primary, &["checkout", "-q", "--detach"])?;
        commit(&self.primary, "pull.txt", "theirs")?;
        let head = git(&self.primary, &["rev-parse", "HEAD"])?;
        let refspec = format!("HEAD:{served}");
        git(&self.primary, &["push", "-q", "origin", &refspec])?;
        git(&self.primary, &["checkout", "-q", "main"])?;
        Ok(head)
    }

    async fn checks_out(&self, from_forks: bool) -> anyhow::Result<Automation> {
        let made = self.automation(None).await?;
        let mut draft = made.draft.clone();
        draft.spec = checks_out(from_forks);
        let at = UnixMillis(NOW);
        Ok(self.store.update_automation(made.id, draft, at).await?)
    }

    async fn fire_on_pull(
        &self,
        automation: &Automation,
        base: &str,
        from_fork: bool,
    ) -> anyhow::Result<ChatTurn> {
        let subject = RunSubject::PullRequest {
            repository_id: self.repository,
            number: 7,
            title: "Theirs".to_owned(),
            url: "https://github.com/acme/app/pull/7".to_owned(),
        };
        let item = ItemFire {
            subject: &subject,
            claims: None,
            pull: Some(PullHead {
                base,
                from_fork: Some(from_fork),
            }),
        };
        let trigger = AutomationRunTrigger::RunNow;
        let fired = self
            .store
            .fire_item_automation(automation.id, trigger, "Review", item, UnixMillis(NOW))
            .await?;
        Ok(fired.turn)
    }

    async fn run_of(&self, turn: &ChatTurn) -> anyhow::Result<AutomationRun> {
        let run = self.store.automation_run_for_turn(turn.id).await?;
        run.context("the run")
    }
}

#[tokio::test]
async fn a_prompt_run_starts_at_the_head_and_is_cleaned_up_with_its_branch() -> anyhow::Result<()> {
    for (served, base) in [
        ("refs/pull/7/head", pull_request_base(7, None)),
        ("refs/merge-requests/7/head", pull_request_base(7, None)),
        ("refs/heads/fix", pull_request_base(7, Some("fix"))),
    ] {
        let w = World::new(true).await?;
        let head = w.serve_pull(served)?;
        let automation = w.checks_out(false).await?;
        let turn = w.fire_on_pull(&automation, &base, false).await?;
        run_turn(&w, &Arc::new(Probe::default()), &turn).await?;
        w.act_on_settles().await?;

        let run = w.run_of(&turn).await?;
        let folder = PathBuf::from(run.checkout_path.context("its worktree")?);
        assert_eq!(git(&folder, &["rev-parse", "HEAD"])?, head, "{served}");
        // So a plain push does not go to the pull request's branch.
        let upstream = ["rev-parse", "--symbolic-full-name", "@{upstream}"];
        assert_eq!(git(&folder, &upstream)?, "refs/remotes/origin/pr/7");

        let policy = KeepPolicy {
            keep: 0,
            keep_days: None,
            now: UnixMillis(NOW),
        };
        cleanup_automation(&w.store, &w.git, automation.id, policy).await?;
        assert!(!folder.exists(), "{served}");
        let branches = git(&w.primary, &["branch", "--format=%(refname:short)"])?;
        assert_eq!(branches, "main", "{served}");
    }
    Ok(())
}

#[tokio::test]
async fn forks_turned_off_before_the_turn_starts_skip_the_run_before_any_fetch()
-> anyhow::Result<()> {
    let w = World::new(true).await?;
    w.serve_pull("refs/pull/7/head")?;
    let automation = w.checks_out(true).await?;
    let base = pull_request_base(7, None);
    let turn = w.fire_on_pull(&automation, &base, true).await?;
    let mut draft = automation.draft.clone();
    draft.spec = checks_out(false);
    w.store
        .update_automation(automation.id, draft, UnixMillis(NOW))
        .await?;

    let probe = Arc::new(Probe::default());
    let settled = run_turn(&w, &probe, &turn).await?;
    assert_eq!(settled.status, TurnStatus::Cancelled);
    assert!(probe.requests.lock().expect("unpoisoned").is_empty());
    let run = w.run_of(&turn).await?;
    assert_eq!(run.status, AutomationRunStatus::Skipped);
    let outcome = run.outcome.unwrap_or_default();
    assert!(outcome.contains("Also from forks"), "{outcome}");
    let fetched = git(&w.primary, &["for-each-ref", "refs/remotes/origin/pr"])?;
    assert_eq!(fetched, "");
    assert!(!w.root.exists());
    Ok(())
}
