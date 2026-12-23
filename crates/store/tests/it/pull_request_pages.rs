//! Saved pull request views, draft review comments and viewed marks (migration 0135, plan
//! 01a2a1b0): they live in the database file, so they survive otd restarting.

use ot_api::domain::{
    NewDraftReviewComment, NewRepository, PullRequestChecksState, PullRequestFilter,
    PullRequestSort, PullRequestSortOrder, PullRequestStateFilter, Repository, ReviewLineSide,
};
use ot_store::{Store, StoreError};

async fn repository(store: &Store, name: &str) -> anyhow::Result<Repository> {
    Ok(store
        .register_repository(NewRepository {
            name: name.to_owned(),
            remote_url: Some(format!("https://github.com/acme/{name}")),
            ..NewRepository::default()
        })
        .await?)
}

fn draft(repository: &Repository, number: u64, body: &str) -> NewDraftReviewComment {
    NewDraftReviewComment {
        repository_id: repository.id,
        number,
        head_sha: "abc123".to_owned(),
        path: "src/lib.rs".to_owned(),
        line: 7,
        side: ReviewLineSide::Right,
        body: body.to_owned(),
    }
}

#[tokio::test]
async fn views_drafts_and_viewed_marks_survive_a_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("otd.db");
    let (repo, view_id, draft_id) = {
        let store = Store::open(&path).await?;
        let repo = repository(&store, "app").await?;
        let filter = PullRequestFilter {
            state: PullRequestStateFilter::All,
            author: Some("alice".to_owned()),
            review_requested: Some("me".to_owned()),
            repository_ids: vec![repo.id],
            labels: vec!["bug".to_owned()],
            text: Some("crash".to_owned()),
            checks: Some(PullRequestChecksState::Failing),
        };
        let view = store
            .save_pull_request_view(
                None,
                "  Mine  ",
                &filter,
                PullRequestSort::Title,
                PullRequestSortOrder::Ascending,
            )
            .await?;
        assert_eq!(view.name, "Mine");
        let comment = store
            .add_draft_review_comment(draft(&repo, 15, "Why?"))
            .await?;
        store
            .mark_pull_request_file_viewed(repo.id, 15, "src/lib.rs", "hash-1")
            .await?;
        (repo, view.id, comment.id)
    };

    let store = Store::open(&path).await?;
    let views = store.list_pull_request_views().await?;
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].id, view_id);
    assert_eq!(views[0].filter.author.as_deref(), Some("alice"));
    assert_eq!(views[0].filter.repository_ids, vec![repo.id]);
    assert_eq!(views[0].sort, PullRequestSort::Title);
    assert_eq!(views[0].order, PullRequestSortOrder::Ascending);

    let drafts = store.list_draft_review_comments(repo.id, 15).await?;
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].id, draft_id);
    assert_eq!(
        (drafts[0].head_sha.as_str(), drafts[0].line, drafts[0].side),
        ("abc123", 7, ReviewLineSide::Right)
    );
    assert!(
        store
            .list_draft_review_comments(repo.id, 16)
            .await?
            .is_empty()
    );

    let viewed = store.list_pull_request_viewed_files(repo.id, 15).await?;
    assert_eq!(viewed.len(), 1);
    assert_eq!(
        (viewed[0].path.as_str(), viewed[0].hash.as_str()),
        ("src/lib.rs", "hash-1")
    );
    Ok(())
}

#[tokio::test]
async fn views_are_unique_by_name_and_can_be_replaced_and_deleted() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let filter = PullRequestFilter::default();
    let (sort, order) = (PullRequestSort::Updated, PullRequestSortOrder::Descending);
    let first = store
        .save_pull_request_view(None, "Mine", &filter, sort, order)
        .await?;
    let clash = store
        .save_pull_request_view(None, "mine", &filter, sort, order)
        .await;
    assert!(matches!(clash, Err(StoreError::Invalid(_))), "{clash:?}");
    let blank = store
        .save_pull_request_view(None, "  ", &filter, sort, order)
        .await;
    assert!(matches!(blank, Err(StoreError::Invalid(_))));

    let renamed = store
        .save_pull_request_view(
            Some(first.id),
            "Reviews",
            &PullRequestFilter {
                review_requested: Some("me".to_owned()),
                ..PullRequestFilter::default()
            },
            PullRequestSort::Number,
            order,
        )
        .await?;
    assert_eq!(renamed.id, first.id);
    assert_eq!(renamed.created_at, first.created_at);
    assert_eq!(store.list_pull_request_views().await?.len(), 1);

    store.delete_pull_request_view(first.id).await?;
    assert!(store.list_pull_request_views().await?.is_empty());
    assert!(matches!(
        store.delete_pull_request_view(first.id).await,
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn drafts_are_edited_deleted_cleared_and_go_with_their_repository() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let repo = repository(&store, "app").await?;
    let other = repository(&store, "lib").await?;
    let a = store
        .add_draft_review_comment(draft(&repo, 3, "one"))
        .await?;
    let b = store
        .add_draft_review_comment(draft(&repo, 3, "two"))
        .await?;
    store
        .add_draft_review_comment(draft(&other, 3, "elsewhere"))
        .await?;

    store.edit_draft_review_comment(a.id, "one, edited").await?;
    let bodies: Vec<_> = store
        .list_draft_review_comments(repo.id, 3)
        .await?
        .into_iter()
        .map(|d| d.body)
        .collect();
    assert_eq!(bodies, ["one, edited", "two"]);

    assert!(matches!(
        store.add_draft_review_comment(draft(&repo, 3, "  ")).await,
        Err(StoreError::Invalid(_))
    ));
    store.delete_draft_review_comment(b.id).await?;
    assert!(matches!(
        store.delete_draft_review_comment(b.id).await,
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(store.clear_draft_review_comments(repo.id, 3).await?, 1);
    assert_eq!(
        store.list_draft_review_comments(other.id, 3).await?.len(),
        1
    );
    assert!(matches!(
        store
            .add_draft_review_comment(NewDraftReviewComment {
                repository_id: ot_api::domain::RepositoryId::new_v7(),
                ..draft(&repo, 3, "lost")
            })
            .await,
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_viewed_mark_follows_the_hash_it_was_made_at() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let repo = repository(&store, "app").await?;
    store
        .mark_pull_request_file_viewed(repo.id, 4, "a.rs", "h1")
        .await?;
    store
        .mark_pull_request_file_viewed(repo.id, 4, "b.rs", "h1")
        .await?;
    store
        .mark_pull_request_file_viewed(repo.id, 4, "a.rs", "h2")
        .await?;
    let viewed = store.list_pull_request_viewed_files(repo.id, 4).await?;
    let pairs: Vec<_> = viewed
        .iter()
        .map(|v| (v.path.as_str(), v.hash.as_str()))
        .collect();
    assert_eq!(pairs, [("a.rs", "h2"), ("b.rs", "h1")]);
    assert!(
        store
            .unmark_pull_request_file_viewed(repo.id, 4, "a.rs")
            .await?
    );
    assert!(
        !store
            .unmark_pull_request_file_viewed(repo.id, 4, "a.rs")
            .await?
    );
    assert_eq!(
        store
            .list_pull_request_viewed_files(repo.id, 4)
            .await?
            .len(),
        1
    );
    assert!(
        store
            .list_pull_request_viewed_files(repo.id, 5)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn a_review_guide_is_kept_per_head_commit_and_survives_a_restart() -> anyhow::Result<()> {
    use ot_api::domain::{ReviewGuide, ReviewGuideStep, UnixMillis};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("otd.db");
    let guide = |head: &str, at: i64, why: &str| ReviewGuide {
        repository_id: ot_api::domain::RepositoryId::new_v7(),
        number: 7,
        head_sha: head.to_owned(),
        generator: "test".to_owned(),
        summary: "What it does".to_owned(),
        steps: vec![ReviewGuideStep {
            path: "src/lib.rs".to_owned(),
            hunk: 1,
            why: why.to_owned(),
            look_closely: Some("the condition".to_owned()),
        }],
        created_at: UnixMillis(at),
    };
    let repo = {
        let store = Store::open(&path).await?;
        let repo = repository(&store, "guides").await?;
        let mut first = guide("aaa", 10, "first");
        first.repository_id = repo.id;
        store.save_pull_request_review_guide(&first).await?;
        // The same commit again replaces; another commit is kept beside it and is the newer.
        let mut again = guide("aaa", 20, "again");
        again.repository_id = repo.id;
        store.save_pull_request_review_guide(&again).await?;
        let mut newer = guide("bbb", 30, "newer");
        newer.repository_id = repo.id;
        store.save_pull_request_review_guide(&newer).await?;
        repo
    };
    let store = Store::open(&path).await?;
    let latest = store
        .latest_pull_request_review_guide(repo.id, 7)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no guide"))?;
    assert_eq!(
        (latest.head_sha.as_str(), latest.steps[0].why.as_str()),
        ("bbb", "newer")
    );
    assert!(latest.is_stale(Some("ccc")) && !latest.is_stale(Some("bbb")));
    assert!(
        store
            .latest_pull_request_review_guide(repo.id, 8)
            .await?
            .is_none()
    );
    Ok(())
}
