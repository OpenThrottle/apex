//! Browser profiles (plan 01a27bad-f70c): names, folder overrides, exactly one default, and a
//! thread's choice of one.

use ot_api::domain::{BrowserProfileId, ChatAccess, CheckoutId, NewChat};
use ot_store::{Store, StoreError};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

fn new_chat() -> NewChat {
    NewChat {
        id: None,
        title: "c".to_owned(),
        title_set_by_user: false,
        driver: "claude".to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: vec![CheckoutId::new_v7()],
    }
}

#[tokio::test]
async fn profiles_are_named_uniquely_and_live_under_browser_profiles_by_default()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let work = store.create_browser_profile("  Work ", None).await?;
    assert_eq!(work.name, "Work");
    assert!(!work.is_default && !work.original);
    assert_eq!(work.folder, None);
    assert_eq!(
        work.default_folder(),
        format!("~/.openthrottle/browser-profiles/{}", work.id)
    );
    let test = store
        .create_browser_profile("Test account", Some("/tmp/ot-test-profile"))
        .await?;
    assert_eq!(test.folder.as_deref(), Some("/tmp/ot-test-profile"));

    for (name, folder) in [("work", None), ("", None), ("Other", Some("relative"))] {
        assert!(
            matches!(
                store.create_browser_profile(name, folder).await,
                Err(StoreError::Invalid(_))
            ),
            "{name:?} {folder:?}"
        );
    }
    assert!(matches!(
        store.rename_browser_profile(test.id, "WORK").await,
        Err(StoreError::Invalid(_))
    ));
    let renamed = store.rename_browser_profile(work.id, "Work (old)").await?;
    assert_eq!(renamed.name, "Work (old)");
    // Renaming to its own name in another case is fine.
    store.rename_browser_profile(work.id, "work (OLD)").await?;

    let names: Vec<_> = store
        .browser_profiles()
        .await?
        .into_iter()
        .map(|profile| profile.name)
        .collect();
    assert_eq!(names, ["Default", "work (OLD)", "Test account"]);
    assert!(matches!(
        store
            .rename_browser_profile(BrowserProfileId::new_v7(), "x")
            .await,
        Err(StoreError::NotFound("browser profile"))
    ));
    Ok(())
}

#[tokio::test]
async fn there_is_always_one_default_and_it_cannot_be_deleted() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let original = store.default_browser_profile().await?;
    let work = store.create_browser_profile("Work", None).await?;

    assert!(matches!(
        store.delete_browser_profile(original.id).await,
        Err(StoreError::Invalid(_))
    ));
    let made = store.set_default_browser_profile(work.id).await?;
    assert!(made.is_default);
    assert_eq!(store.default_browser_profile().await?.id, work.id);
    let defaults = store
        .browser_profiles()
        .await?
        .into_iter()
        .filter(|profile| profile.is_default)
        .count();
    assert_eq!(defaults, 1);

    assert!(matches!(
        store.delete_browser_profile(work.id).await,
        Err(StoreError::Invalid(_))
    ));
    // Once it is not the default, the original profile may go too.
    store.delete_browser_profile(original.id).await?;
    assert_eq!(store.browser_profiles().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_thread_picks_a_profile_and_goes_back_to_the_default_when_it_is_deleted()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat()).await?;
    assert_eq!(chat.browser_profile_id, None);
    let work = store.create_browser_profile("Work", None).await?;

    let picked = store
        .set_chat_browser_profile(chat.id, Some(work.id))
        .await?;
    assert_eq!(picked.browser_profile_id, Some(work.id));
    assert_eq!(picked.updated_at, chat.updated_at);
    assert!(matches!(
        store
            .set_chat_browser_profile(chat.id, Some(BrowserProfileId::new_v7()))
            .await,
        Err(StoreError::NotFound("browser profile"))
    ));

    store.delete_browser_profile(work.id).await?;
    let after = store
        .get_chat(chat.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("the chat is gone"))?;
    assert_eq!(after.browser_profile_id, None);

    let cleared = store.set_chat_browser_profile(chat.id, None).await?;
    assert_eq!(cleared.browser_profile_id, None);
    Ok(())
}
