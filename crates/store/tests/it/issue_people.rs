//! The people kept for a repository's issue pickers.

use ot_store::domain::{IssueUser, NewRepository, UnixMillis};
use ot_store::{IssuePeople, Store};

#[tokio::test]
async fn people_are_kept_per_repository_until_forgotten() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("otd.db");
    let store = Store::open(&path).await?;
    let mut ids = Vec::new();
    for name in ["app", "site"] {
        let repository = NewRepository {
            name: name.to_owned(),
            ..NewRepository::default()
        };
        ids.push(store.register_repository(repository).await?.id);
    }
    let listing = |login: &str| IssuePeople {
        tracker: "linear ENG".to_owned(),
        people: vec![IssueUser::named(login)],
        read_at: UnixMillis(7),
    };
    assert_eq!(store.issue_people(ids[0]).await?, None);
    store.keep_issue_people(ids[0], &listing("old")).await?;
    store.keep_issue_people(ids[0], &listing("alice")).await?;
    store.keep_issue_people(ids[1], &listing("bob")).await?;
    drop(store);

    let store = Store::open(&path).await?;
    assert_eq!(store.issue_people(ids[0]).await?, Some(listing("alice")));
    store.forget_issue_people(Some(ids[0])).await?;
    assert_eq!(store.issue_people(ids[0]).await?, None);
    assert_eq!(store.issue_people(ids[1]).await?, Some(listing("bob")));
    store.forget_issue_people(None).await?;
    assert_eq!(store.issue_people(ids[1]).await?, None);

    // They go with their repository.
    store.keep_issue_people(ids[1], &listing("bob")).await?;
    store.delete_repository(ids[1]).await?;
    assert_eq!(store.issue_people(ids[1]).await?, None);
    Ok(())
}
