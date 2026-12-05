//! A chat's pull requests, one per repository (OT plan a2a61f62, decision 12).

use ot_api::domain::{
    ChatListView, CheckoutId, CheckoutKind, NewChat, NewCheckout, NewRepository, Repository,
};
use ot_store::{ChatStreamItem, Store, StoreError};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn repository(
    store: &Store,
    name: &str,
    path: &str,
) -> anyhow::Result<(Repository, CheckoutId)> {
    let repository = store
        .register_repository(NewRepository {
            name: name.to_owned(),
            remote_url: Some(format!("https://github.com/acme/{name}")),
            ..NewRepository::default()
        })
        .await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: path.to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok((repository, checkout.id))
}

fn chat(targets: Vec<CheckoutId>) -> NewChat {
    NewChat {
        id: None,
        title: "t".to_owned(),
        title_set_by_user: true,
        driver: "claude".to_owned(),
        model: None,
        effort: None,
        access: ot_api::domain::ChatAccess::Supervised,
        targets,
    }
}

#[tokio::test]
async fn one_pull_request_per_repository_is_upserted_and_listed_oldest_first() -> anyhow::Result<()>
{
    let (_dir, store) = store().await?;
    let (app, app_checkout) = repository(&store, "app", "/w/app").await?;
    let (lib, lib_checkout) = repository(&store, "lib", "/w/lib").await?;
    let chat = store
        .create_chat(chat(vec![app_checkout, lib_checkout]))
        .await?;
    let mut list = store.subscribe_chat_list();

    let first = store
        .upsert_chat_pull_request(
            chat.id,
            app.id,
            "https://github.com/acme/app/pull/1",
            Some(1),
        )
        .await?;
    assert_eq!((first.number, first.repository_id), (Some(1), app.id));
    store
        .upsert_chat_pull_request(
            chat.id,
            lib.id,
            "https://github.com/acme/lib/pull/4",
            Some(4),
        )
        .await?;
    // The same repository again replaces its row.
    store
        .upsert_chat_pull_request(
            chat.id,
            app.id,
            "https://github.com/acme/app/pull/2",
            Some(2),
        )
        .await?;

    let listed = store.chat_pull_requests(chat.id).await?;
    assert_eq!(
        listed.iter().map(|pr| pr.url.as_str()).collect::<Vec<_>>(),
        [
            "https://github.com/acme/app/pull/2",
            "https://github.com/acme/lib/pull/4"
        ]
    );
    let read = store
        .get_chat(chat.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(read.pull_requests, listed);

    // Each write told the chat list.
    let mut heard = 0;
    while let Ok(item) = list.try_recv() {
        if matches!(item, ChatStreamItem::ListChanged(_)) {
            heard += 1;
        }
    }
    assert!(heard >= 3, "heard {heard}");

    // The page of chats carries them too.
    let page = store.page_chats(None, 10, ChatListView::Active).await?;
    assert_eq!(page.items[0].pull_requests, listed);

    assert!(matches!(
        store
            .upsert_chat_pull_request(chat.id, ot_api::domain::RepositoryId::new_v7(), "u", None)
            .await
            .err(),
        Some(StoreError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_detected_url_goes_to_the_target_whose_remote_it_sits_under() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (app, app_checkout) = repository(&store, "app", "/w/app").await?;
    let (lib, lib_checkout) = repository(&store, "lib", "/w/lib").await?;
    let chat = store
        .create_chat(chat(vec![app_checkout, lib_checkout]))
        .await?;

    store
        .set_chat_pr_url(chat.id, "https://github.com/acme/lib/pull/3")
        .await?;
    // Another host or repository falls to the first target.
    store
        .set_chat_pr_url(chat.id, "https://git.example.com/x/y/pull/9")
        .await?;
    let by_repository: Vec<_> = store
        .chat_pull_requests(chat.id)
        .await?
        .into_iter()
        .map(|pr| (pr.repository_id, pr.url))
        .collect();
    assert!(by_repository.contains(&(lib.id, "https://github.com/acme/lib/pull/3".to_owned())));
    assert!(by_repository.contains(&(app.id, "https://git.example.com/x/y/pull/9".to_owned())));

    // A chat with no registered target keeps nothing.
    let loose = store.create_chat(chat_without_targets()).await?;
    let unchanged = store
        .set_chat_pr_url(loose.id, "https://github.com/acme/app/pull/1")
        .await?;
    assert!(unchanged.pull_requests.is_empty());
    Ok(())
}

fn chat_without_targets() -> NewChat {
    chat(vec![CheckoutId::new_v7()])
}
