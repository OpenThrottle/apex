//! Reviewing one task's work (plan 01a263bd): its commits' diffs (`task.changes`) and the
//! reviewer's line comments, sent to the agent as a batch, and the review gate (`taskReview.*`).
//!
//! The commits are those the OT Loop recorded as it made them (`task_commits`), which its refs keep
//! alive past the squash. Work from before that, or by hand, is found by its `Task-Id:` footer on
//! the branch of the plan's latest run; a squash naming several tasks is no one task's.

use std::path::PathBuf;

use ot_api::domain::{
    NewTaskReviewComment, RepositoryId, Task, TaskId, TaskReviewComment, TaskReviewCommentId,
    TaskReviewRound, UnixMillis, parse_commit_footers,
};
use ot_api::{ApiError, RepoDiff, RpcResult, TaskChanges, TaskCommit, TaskReview};
use ot_git::{
    Git, GitError, LoggedCommit, commits, commits_naming, diff_commit, diff_commit_ignoring,
};
use ot_store::StoreError;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::chat_git::repo_diff;
use crate::rpc::store_error;

fn git_error(err: GitError) -> ApiError {
    ApiError::Internal(format!("could not read the task's commits: {err}"))
}

impl Service {
    async fn reviewed_task(&self, id: TaskId) -> RpcResult<Task> {
        Ok(self
            .store
            .get_task(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("task".to_owned()))?)
    }

    /// Where `repository`'s git is read: its primary checkout.
    async fn task_repository_dir(&self, repository: RepositoryId) -> RpcResult<PathBuf> {
        Ok(self.primary_path_of(repository).await?.ok_or_else(|| {
            ApiError::Invalid(
                "the task's repository has no primary checkout to read its commits from".to_owned(),
            )
        })?)
    }

    /// The task's commits, newest first, and the folder to read them in; none when it has no work.
    async fn task_commits(
        &self,
        task: &Task,
        git: &Git,
        cancel: &CancellationToken,
    ) -> RpcResult<Option<(PathBuf, Vec<LoggedCommit>)>> {
        let recorded = self
            .store
            .task_commits(task.id)
            .await
            .map_err(store_error)?;
        let (dir, mut found) = if let Some(last) = recorded.last() {
            let dir = self.task_repository_dir(last.repository_id).await?;
            let shas: Vec<&str> = recorded
                .iter()
                .filter(|c| c.repository_id == last.repository_id)
                .map(|c| c.sha.as_str())
                .collect();
            let found = commits(git, &dir, &shas, cancel).await.map_err(git_error)?;
            (dir, found)
        } else {
            let runs = self
                .store
                .list_runs(task.plan_id)
                .await
                .map_err(store_error)?;
            // Newest first.
            let Some((run, branch)) = runs
                .iter()
                .find_map(|run| Some((run, run.branch.as_deref().filter(|b| !b.is_empty())?)))
            else {
                return Ok(None);
            };
            let repository = match self.store.resolve_run_target(task.plan_id).await {
                Ok(target) => target.repository.id,
                Err(StoreError::Refused(_)) => return Ok(None),
                Err(err) => return Err(store_error(err)),
            };
            let dir = self.task_repository_dir(repository).await?;
            let footer = format!("Task-Id: {}", task.id);
            let mut found =
                commits_naming(git, &dir, branch, run.base_sha.as_deref(), &footer, cancel)
                    .await
                    .map_err(git_error)?;
            found.retain(|c| parse_commit_footers(&c.message).task_ids == [task.id]);
            (dir, found)
        };
        found.reverse();
        Ok((!found.is_empty()).then_some((dir, found)))
    }

    pub(crate) async fn task_changes(
        &self,
        id: TaskId,
        sha: Option<String>,
        ignore_whitespace: bool,
    ) -> RpcResult<TaskChanges> {
        let task = self.reviewed_task(id).await?;
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        let Some((dir, found)) = self.task_commits(&task, &git, &cancel).await? else {
            return match sha {
                None => Ok(TaskChanges::default()),
                Some(_) => Err(ApiError::NotFound("commit".to_owned()).into()),
            };
        };
        let chosen = match &sha {
            None => &found[0],
            Some(sha) => found
                .iter()
                .find(|c| c.sha.eq_ignore_ascii_case(sha))
                .ok_or_else(|| ApiError::NotFound("commit".to_owned()))?,
        };
        let diff: RepoDiff = repo_diff(
            diff_commit_ignoring(&git, &dir, &chosen.sha, ignore_whitespace, &cancel)
                .await
                .map_err(git_error)?,
        );
        Ok(TaskChanges {
            sha: Some(chosen.sha.clone()),
            diff,
            commits: found
                .into_iter()
                .map(|c| TaskCommit {
                    sha: c.sha,
                    subject: c.subject,
                    at: UnixMillis(c.committed_at.saturating_mul(1000)),
                })
                .collect(),
        })
    }

    pub(crate) async fn task_review_get(&self, task_id: TaskId) -> RpcResult<TaskReview> {
        self.reviewed_task(task_id).await?;
        Ok(TaskReview {
            comments: self
                .store
                .task_review_comments(task_id)
                .await
                .map_err(store_error)?,
            rounds: self
                .store
                .task_review_rounds(task_id)
                .await
                .map_err(store_error)?,
            send_refusal: self
                .store
                .task_review_send_refusal(task_id)
                .await
                .map_err(store_error)?,
        })
    }

    pub(crate) async fn task_review_send(&self, task_id: TaskId) -> RpcResult<TaskReviewRound> {
        let task = self.reviewed_task(task_id).await?;
        let drafts: Vec<TaskReviewComment> = self
            .store
            .task_review_comments(task_id)
            .await
            .map_err(store_error)?
            .into_iter()
            .filter(|comment| comment.round_id.is_none())
            .collect();
        let order = match self.diff_order(&task, &drafts).await {
            Ok(order) => order,
            // The order is a nicety: a repository that cannot be read still gets its comments.
            Err(err) => {
                tracing::warn!(task = %task_id, %err, "could not read the order of a review's files");
                Vec::new()
            }
        };
        self.store
            .send_task_review(task_id, &order)
            .await
            .map_err(store_error)
    }

    /// The files of the commits `comments` are on, as their diffs list them, oldest commit first.
    async fn diff_order(
        &self,
        task: &Task,
        comments: &[TaskReviewComment],
    ) -> RpcResult<Vec<(String, String)>> {
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        let Some((dir, found)) = self.task_commits(task, &git, &cancel).await? else {
            return Ok(Vec::new());
        };
        let mut order = Vec::new();
        for commit in found.iter().rev() {
            if comments.iter().any(|c| c.commit_sha == commit.sha) {
                let diff = diff_commit(&git, &dir, &commit.sha, &cancel)
                    .await
                    .map_err(git_error)?;
                order.extend(
                    repo_diff(diff)
                        .files
                        .into_iter()
                        .map(|file| (commit.sha.clone(), file.path)),
                );
            }
        }
        Ok(order)
    }

    pub(crate) async fn task_review_approve(&self, task_id: TaskId) -> RpcResult<Task> {
        self.store
            .approve_task_review(task_id)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn task_review_add_comment(
        &self,
        task_id: TaskId,
        comment: NewTaskReviewComment,
    ) -> RpcResult<TaskReviewComment> {
        let task = self.reviewed_task(task_id).await?;
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        let known = self
            .task_commits(&task, &git, &cancel)
            .await?
            .is_some_and(|(_, found)| found.iter().any(|c| c.sha == comment.commit_sha));
        if !known {
            return Err(ApiError::Invalid(format!(
                "{} is not one of the task's commits",
                comment.commit_sha
            ))
            .into());
        }
        self.store
            .add_task_review_comment(task_id, &comment)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn task_review_update_comment(
        &self,
        id: TaskReviewCommentId,
        body: &str,
    ) -> RpcResult<TaskReviewComment> {
        self.store
            .update_task_review_comment(id, body)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn task_review_delete_comment(
        &self,
        id: TaskReviewCommentId,
    ) -> RpcResult<()> {
        self.store
            .delete_task_review_comment(id)
            .await
            .map_err(store_error)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use super::*;
    use crate::Config;
    use ot_api::domain::{CheckoutKind, NewCheckout, NewPlan, NewRepository, NewTask, ReviewSide};

    fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
        let out = Command::new("git").arg("-C").arg(dir).args(args).output()?;
        anyhow::ensure!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        repo: PathBuf,
        service: Service,
        repository: RepositoryId,
        task: Task,
        other: Task,
    }

    impl Fixture {
        async fn new() -> anyhow::Result<Self> {
            let dir = tempfile::tempdir()?;
            let repo = dir.path().join("repo");
            std::fs::create_dir_all(&repo)?;
            git(&repo, &["init", "-q", "-b", "main"])?;
            for (key, value) in [
                ("user.name", "t"),
                ("user.email", "t@example.com"),
                ("commit.gpgsign", "false"),
            ] {
                git(&repo, &["config", key, value])?;
            }
            git(&repo, &["commit", "-q", "--allow-empty", "-m", "start"])?;
            let config = Config {
                model_dir: dir.path().join("no-model"),
                ..Config::default()
            };
            let service = Service::open(&dir.path().join("otd.db"), config).await?;
            let store = &service.store;
            let repository = store
                .register_repository(NewRepository {
                    name: "app".to_owned(),
                    ..NewRepository::default()
                })
                .await?
                .id;
            store
                .register_checkout(NewCheckout {
                    repository_id: repository,
                    kind: CheckoutKind::Primary,
                    path: repo.to_string_lossy().into_owned(),
                    branch: None,
                    display_name: None,
                    foreign_skill_injection_enabled: false,
                    managed: false,
                })
                .await?;
            let plan = store
                .create_plan(NewPlan {
                    title: "Review".to_owned(),
                    author: "a".to_owned(),
                    category: "c".to_owned(),
                    repository_id: Some(repository.to_string()),
                    ..NewPlan::default()
                })
                .await?;
            let task = store.create_task(NewTask::new(plan.id, "One")).await?;
            let other = store.create_task(NewTask::new(plan.id, "Two")).await?;
            Ok(Self {
                _dir: dir,
                repo,
                service,
                repository,
                task,
                other,
            })
        }

        fn commit(&self, name: &str, text: &str, message: &str) -> anyhow::Result<String> {
            std::fs::write(self.repo.join(name), text)?;
            git(&self.repo, &["add", "-A"])?;
            git(&self.repo, &["commit", "-q", "-m", message])?;
            git(&self.repo, &["rev-parse", "HEAD"])
        }

        async fn changes(&self, sha: Option<&str>) -> RpcResult<TaskChanges> {
            self.service
                .task_changes(self.task.id, sha.map(str::to_owned), false)
                .await
        }
    }

    #[tokio::test]
    async fn the_newest_recorded_commit_is_shown_and_another_can_be_picked() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        assert_eq!(f.changes(None).await?, TaskChanges::default());

        let one = f.commit("a.txt", "a\n", "feat: one")?;
        let two = f.commit("a.txt", "b\n", "fix: two")?;
        for sha in [&one, &two] {
            f.service
                .store
                .record_task_commit(f.task.plan_id, f.task.id, None, f.repository, sha)
                .await?;
        }
        let newest = f.changes(None).await?;
        let subjects: Vec<&str> = newest.commits.iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects, ["fix: two", "feat: one"]);
        assert_eq!(newest.sha.as_deref(), Some(two.as_str()));
        let file = &newest.diff.files[0];
        assert_eq!((file.additions, file.deletions), (1, 1));
        assert!(!file.fingerprint.is_empty());

        let first = f.changes(Some(&one)).await?;
        assert_eq!(first.sha.as_deref(), Some(one.as_str()));
        assert_eq!(first.diff.files[0].deletions, 0);

        let stray = f.commit("b.txt", "b\n", "chore: not this task's")?;
        assert!(f.changes(Some(&stray)).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn without_recorded_commits_the_branchs_footers_say_which_are_the_tasks()
    -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        git(&f.repo, &["checkout", "-q", "-b", "ot/x"])?;
        let footer = format!("Plan-Id: {}\nTask-Id: {}", f.task.plan_id, f.task.id);
        let mine = f.commit("a.txt", "a\n", &format!("feat: mine\n\n{footer}"))?;
        f.commit(
            "b.txt",
            "b\n",
            &format!("feat: both\n\n{footer}\nTask-Id: {}", f.other.id),
        )?;
        f.commit(
            "c.txt",
            "c\n",
            &format!("feat: theirs\n\nTask-Id: {}", f.other.id),
        )?;
        git(&f.repo, &["checkout", "-q", "main"])?;
        assert!(f.changes(None).await?.commits.is_empty(), "no run yet");

        f.service
            .store
            .register_run(
                f.task.plan_id,
                "claude".to_owned(),
                None,
                Some("ot/x".to_owned()),
            )
            .await?;
        let found = f.changes(None).await?;
        let shas: Vec<&str> = found.commits.iter().map(|c| c.sha.as_str()).collect();
        assert_eq!(
            shas,
            [mine.as_str()],
            "a squash naming two tasks is left out"
        );
        assert_eq!(found.diff.files[0].path, "a.txt");
        Ok(())
    }

    #[tokio::test]
    async fn a_comment_is_only_taken_on_one_of_the_tasks_commits() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        let sha = f.commit("a.txt", "a\n", "feat: one")?;
        let comment = NewTaskReviewComment {
            commit_sha: sha.clone(),
            path: "a.txt".to_owned(),
            side: ReviewSide::New,
            line: 1,
            line_text: "a".to_owned(),
            body: "Why?".to_owned(),
        };
        let add = || {
            f.service
                .task_review_add_comment(f.task.id, comment.clone())
        };
        assert!(add().await.is_err(), "not the task's yet");
        f.service
            .store
            .record_task_commit(f.task.plan_id, f.task.id, None, f.repository, &sha)
            .await?;
        let added = add().await?;
        assert_eq!(
            f.service.task_review_get(f.task.id).await?.comments,
            std::slice::from_ref(&added)
        );
        f.service
            .task_review_update_comment(added.id, "Why not?")
            .await?;
        f.service.task_review_delete_comment(added.id).await?;
        assert!(
            f.service
                .task_review_get(f.task.id)
                .await?
                .comments
                .is_empty()
        );
        Ok(())
    }
}
