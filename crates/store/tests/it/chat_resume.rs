//! A thread's resume after a usage limit (plan 01a29ab9): set, taken once, dropped by a send, an
//! archive or a cancel, and set by itself with `chat.autoResume` on.

use ot_api::domain::{
    ChatAccess, ChatId, ChatRunOutcome, ChatTurn, CheckoutId, CheckoutKind, NewChat, NewChatTurn,
    NewCheckout, NewProject, NewRepository, RESUME_DELAY_MS, SettingKey, SettingsScope, TurnStatus,
    UnixMillis,
};
use ot_store::{Store, StoreError};

const HOUR_SECS: i64 = 60 * 60;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn chat(store: &Store) -> anyhow::Result<ChatId> {
    chat_on(store, CheckoutId::new_v7()).await
}

async fn chat_on(store: &Store, target: CheckoutId) -> anyhow::Result<ChatId> {
    Ok(store
        .create_chat(NewChat {
            id: None,
            title: "limited".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: vec![target],
        })
        .await?
        .id)
}

async fn send(store: &Store, chat_id: ChatId) -> anyhow::Result<ChatTurn> {
    Ok(store
        .send_chat_turn(NewChatTurn {
            chat_id,
            prompt: "go".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: true,
            subject: None,
            attachments: Vec::new(),
        })
        .await?)
}

/// A turn of the chat that stopped on a limit resetting at `resets_at` (Unix seconds).
async fn limited(store: &Store, chat_id: ChatId, resets_at: Option<i64>) -> anyhow::Result<()> {
    let turn = send(store, chat_id).await?;
    store.start_chat_turn(turn.id).await?;
    let payload = serde_json::json!({
        "kind": "finished",
        "outcome": serde_json::to_value(ChatRunOutcome::UsageLimited {
            window: Some("5h".to_owned()),
            resets_at,
        })?,
    });
    store
        .append_chat_event(chat_id, Some(turn.id), "finished", &payload)
        .await?;
    store
        .finish_chat_turn(turn.id, TurnStatus::Failed, Some("usage limit"), None)
        .await?;
    Ok(())
}

async fn resume_at(store: &Store, id: ChatId) -> anyhow::Result<Option<UnixMillis>> {
    Ok(store.get_chat(id).await?.and_then(|chat| chat.resume_at))
}

fn in_secs(secs: i64) -> i64 {
    UnixMillis::now().0 / 1000 + secs
}

fn invalid<T: std::fmt::Debug>(result: Result<T, StoreError>) -> bool {
    matches!(result, Err(StoreError::Invalid(_)))
}

#[tokio::test]
async fn a_resume_is_a_minute_after_the_reset_and_taken_once() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let id = chat(&store).await?;
    let reset = in_secs(HOUR_SECS);
    limited(&store, id, Some(reset)).await?;
    assert_eq!(resume_at(&store, id).await?, None, "off by default");

    let chat = store.resume_chat_at_reset(id).await?;
    let at = UnixMillis(reset * 1000 + RESUME_DELAY_MS);
    assert_eq!(chat.resume_at, Some(at));
    assert_eq!(store.next_resume().await?, Some(at));

    assert!(
        store
            .take_due_resumes(UnixMillis(at.0 - 1))
            .await?
            .is_empty()
    );
    assert_eq!(store.take_due_resumes(at).await?, vec![id]);
    assert!(store.take_due_resumes(at).await?.is_empty(), "never twice");
    assert_eq!(resume_at(&store, id).await?, None);
    assert_eq!(store.next_resume().await?, None);
    Ok(())
}

#[tokio::test]
async fn a_resume_survives_reopening_the_store() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("otd.db");
    let id = {
        let store = Store::open(&path).await?;
        let id = chat(&store).await?;
        limited(&store, id, Some(in_secs(HOUR_SECS))).await?;
        store.resume_chat_at_reset(id).await?;
        id
    };
    let store = Store::open(&path).await?;
    let at = resume_at(&store, id).await?.expect("kept");
    assert_eq!(store.take_due_resumes(at).await?, vec![id]);
    Ok(())
}

#[tokio::test]
async fn a_send_an_archive_a_delete_or_cancel_drops_it() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let reset = Some(in_secs(HOUR_SECS));

    let sent = chat(&store).await?;
    limited(&store, sent, reset).await?;
    store.resume_chat_at_reset(sent).await?;
    send(&store, sent).await?;
    assert_eq!(resume_at(&store, sent).await?, None, "the user carried on");

    let archived = chat(&store).await?;
    limited(&store, archived, reset).await?;
    store.resume_chat_at_reset(archived).await?;
    store.archive_chat(archived).await?;
    assert_eq!(resume_at(&store, archived).await?, None);
    assert!(invalid(store.resume_chat_at_reset(archived).await));

    let deleted = chat(&store).await?;
    limited(&store, deleted, reset).await?;
    store.resume_chat_at_reset(deleted).await?;
    store.delete_chat(deleted).await?;
    assert_eq!(resume_at(&store, deleted).await?, None);

    let cancelled = chat(&store).await?;
    limited(&store, cancelled, reset).await?;
    store.resume_chat_at_reset(cancelled).await?;
    assert_eq!(store.cancel_chat_resume(cancelled).await?.resume_at, None);
    assert_eq!(store.next_resume().await?, None);
    Ok(())
}

#[tokio::test]
async fn only_a_known_reset_within_a_day_can_be_waited_for() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let fresh = chat(&store).await?;
    assert!(invalid(store.resume_chat_at_reset(fresh).await), "no turn");

    let unknown = chat(&store).await?;
    limited(&store, unknown, None).await?;
    assert!(invalid(store.resume_chat_at_reset(unknown).await));
    assert_eq!(
        store.latest_usage_limit(unknown).await?,
        Some((Some("5h".to_owned()), None))
    );

    let weekly = chat(&store).await?;
    limited(&store, weekly, Some(in_secs(3 * 24 * HOUR_SECS))).await?;
    assert!(invalid(store.resume_chat_at_reset(weekly).await));

    let failed = chat(&store).await?;
    let turn = send(&store, failed).await?;
    store.start_chat_turn(turn.id).await?;
    store
        .finish_chat_turn(turn.id, TurnStatus::Failed, Some("boom"), None)
        .await?;
    assert!(
        invalid(store.resume_chat_at_reset(failed).await),
        "not a limit"
    );
    assert_eq!(store.latest_usage_limit(failed).await?, None);
    Ok(())
}

#[tokio::test]
async fn auto_resume_sets_it_without_asking() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    store
        .set_setting(
            SettingsScope::Global,
            SettingKey::ChatAutoResume,
            &serde_json::Value::Bool(true),
        )
        .await?;
    let id = chat(&store).await?;
    let reset = in_secs(2 * HOUR_SECS);
    limited(&store, id, Some(reset)).await?;
    assert_eq!(
        resume_at(&store, id).await?,
        Some(UnixMillis(reset * 1000 + RESUME_DELAY_MS))
    );

    // A weekly window or an unknown reset gets none.
    let weekly = chat(&store).await?;
    limited(&store, weekly, Some(in_secs(3 * 24 * HOUR_SECS))).await?;
    assert_eq!(resume_at(&store, weekly).await?, None);
    let unknown = chat(&store).await?;
    limited(&store, unknown, None).await?;
    assert_eq!(resume_at(&store, unknown).await?, None);
    Ok(())
}

/// OT plan 01a2bf4f: the setting of the thread's first repository decides, its project's when it
/// has none of its own.
#[tokio::test]
async fn auto_resume_off_for_a_project_leaves_only_its_threads_waiting() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mut checkouts = Vec::new();
    for name in ["quiet", "loud"] {
        let repository = store
            .register_repository(NewRepository {
                name: name.to_owned(),
                ..NewRepository::default()
            })
            .await?;
        let checkout = store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: format!("/work/{name}"),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        checkouts.push((repository.id, checkout.id));
    }
    let project = store
        .create_project(NewProject {
            name: "Quiet".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project
        .id;
    store.link_repository(project, checkouts[0].0).await?;
    let key = SettingKey::ChatAutoResume;
    for (scope, on) in [
        (SettingsScope::Global, true),
        (SettingsScope::Project(project), false),
    ] {
        store.set_setting(scope, key, &on.into()).await?;
    }

    let reset = in_secs(2 * HOUR_SECS);
    let quiet = chat_on(&store, checkouts[0].1).await?;
    limited(&store, quiet, Some(reset)).await?;
    assert_eq!(resume_at(&store, quiet).await?, None);
    let loud = chat_on(&store, checkouts[1].1).await?;
    limited(&store, loud, Some(reset)).await?;
    assert!(resume_at(&store, loud).await?.is_some());

    // The repository's own value wins over its project's.
    store
        .set_setting(SettingsScope::Repository(checkouts[0].0), key, &true.into())
        .await?;
    let again = chat_on(&store, checkouts[0].1).await?;
    limited(&store, again, Some(reset)).await?;
    assert!(resume_at(&store, again).await?.is_some());
    Ok(())
}
