//! A chat's sequence of agent sessions (plan 01a2344c), and migration 0030 carrying the old single
//! session over.

use std::path::Path;
use std::str::FromStr;

use ot_api::domain::{AgentSessionEnd, ChatAccess, CheckoutId, NewChat, NewChatTurn, TurnStatus};
use ot_store::{KIND_AGENT_SESSION_STARTED, Store, StoreError};
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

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

fn turn(chat_id: ot_api::domain::ChatId, enqueue: bool) -> NewChatTurn {
    NewChatTurn {
        chat_id,
        prompt: "p".to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: Vec::new(),
        enqueue,
        subject: None,
        attachments: Vec::new(),
    }
}

#[tokio::test]
async fn the_latest_session_is_the_one_the_chat_resumes() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat()).await?;
    assert!(store.agent_sessions(chat.id).await?.is_empty());
    assert_eq!(chat.resume_session_id, None);

    // The first SessionStarted opens the first session; a later one replaces its id.
    store.set_chat_resume_session(chat.id, "s-1").await?;
    store.set_chat_resume_session(chat.id, "s-1b").await?;
    let sessions = store.agent_sessions(chat.id).await?;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].seq, 1);
    assert_eq!(sessions[0].session_id.as_deref(), Some("s-1b"));
    assert_eq!(sessions[0].after_turn_seq, 0);
    assert_eq!(sessions[0].end_reason, None);
    let got = store.get_chat(chat.id).await?.expect("exists");
    assert_eq!(got.resume_session_id.as_deref(), Some("s-1b"));
    assert!(matches!(
        store
            .set_chat_resume_session(ot_api::domain::ChatId::new_v7(), "x")
            .await,
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_new_session_starts_after_the_last_turn_that_ran() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat()).await?;
    let first = store.append_turn(turn(chat.id, true)).await?;
    store.start_chat_turn(first.id).await?;
    store.set_chat_resume_session(chat.id, "s-1").await?;
    store
        .finish_chat_turn(first.id, TurnStatus::Completed, None, None)
        .await?;
    // A follow-up still queued runs in the new session.
    let queued = store.append_turn(turn(chat.id, false)).await?;
    let before = store.latest_chat_event_id(chat.id).await?;

    let (ended, started) = store
        .begin_agent_session(chat.id, AgentSessionEnd::Cleared, false, None)
        .await?;
    assert_eq!(
        (ended.seq, ended.end_reason),
        (1, Some(AgentSessionEnd::Cleared))
    );
    assert!(ended.ended_at.is_some());
    assert_eq!(started.seq, 2);
    assert_eq!(started.after_turn_seq, first.seq);
    assert!(started.after_turn_seq < queued.seq);
    assert_eq!(started.session_id, None);
    assert_eq!(
        store
            .get_chat(chat.id)
            .await?
            .expect("exists")
            .resume_session_id,
        None
    );

    // The divider is a chat-level event carrying both sessions.
    let events = store.chat_events_after(chat.id, before, 10).await?;
    let event = events
        .iter()
        .find(|e| e.kind == KIND_AGENT_SESSION_STARTED)
        .expect("an agentSessionStarted event");
    assert_eq!(event.turn_id, None);
    assert_eq!(event.payload["ended"]["endReason"], "cleared");
    assert_eq!(event.payload["started"]["seq"], 2);

    // A restart carries the driver session over; a compaction keeps its summary.
    store.set_chat_resume_session(chat.id, "s-2").await?;
    let (_, restarted) = store
        .begin_agent_session(chat.id, AgentSessionEnd::Restarted, true, None)
        .await?;
    assert_eq!(restarted.session_id.as_deref(), Some("s-2"));
    let (_, compacted) = store
        .begin_agent_session(chat.id, AgentSessionEnd::Compacted, false, Some("the gist"))
        .await?;
    assert_eq!(compacted.summary.as_deref(), Some("the gist"));
    let all = store.agent_sessions(chat.id).await?;
    assert_eq!(all.iter().map(|s| s.seq).collect::<Vec<_>>(), [1, 2, 3, 4]);
    assert_eq!(
        all.iter().map(|s| s.end_reason).collect::<Vec<_>>(),
        [
            Some(AgentSessionEnd::Cleared),
            Some(AgentSessionEnd::Restarted),
            Some(AgentSessionEnd::Compacted),
            None
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_chat_that_never_ran_gets_an_empty_first_session_to_end() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat()).await?;
    let (ended, started) = store
        .begin_agent_session(chat.id, AgentSessionEnd::Cleared, true, None)
        .await?;
    assert_eq!((ended.seq, ended.session_id), (1, None));
    assert_eq!((started.seq, started.session_id), (2, None));
    Ok(())
}

#[tokio::test]
async fn migration_0030_keeps_each_chats_session_as_its_first() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let options = SqliteConnectOptions::from_str("sqlite:")?
        .filename(dir.path().join("t.db"))
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    let migrator = Migrator::new(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../databases/openthrottle/migrations"
    )))
    .await?;
    migrator.run_to(29, &pool).await?;
    for (id, resume) in [
        ("00000000-0000-0000-0000-000000000001", Some("sess")),
        ("00000000-0000-0000-0000-000000000002", None),
    ] {
        sqlx::query(
            "INSERT INTO chats (id, title, driver, resume_session_id, created_at, updated_at)
             VALUES (?1, 't', 'claude', ?2, 7, 7)",
        )
        .bind(id)
        .bind(resume)
        .execute(&pool)
        .await?;
    }
    migrator.run(&pool).await?;
    let rows: Vec<(String, i64, Option<String>, i64, i64)> = sqlx::query_as(
        "SELECT chat_id, seq, session_id, after_turn_seq, started_at FROM chat_sessions",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        rows,
        [(
            "00000000-0000-0000-0000-000000000001".to_owned(),
            1,
            Some("sess".to_owned()),
            0,
            7
        )]
    );
    Ok(())
}

#[tokio::test]
async fn a_session_cannot_change_under_a_turn_in_flight() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat()).await?;
    let running = store.append_turn(turn(chat.id, true)).await?;
    for reason in AgentSessionEnd::ALL {
        assert!(matches!(
            store
                .begin_agent_session(chat.id, reason, false, None)
                .await,
            Err(StoreError::Invalid(_))
        ));
    }
    store.start_chat_turn(running.id).await?;
    store
        .finish_chat_turn(running.id, TurnStatus::Completed, None, None)
        .await?;
    store
        .begin_agent_session(chat.id, AgentSessionEnd::Cleared, false, None)
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_switch_begins_a_session_under_the_new_driver_and_never_resumes_the_old_id()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat()).await?;
    let first = store.append_turn(turn(chat.id, true)).await?;
    store.start_chat_turn(first.id).await?;
    store
        .set_chat_resume_session(chat.id, "claude-session")
        .await?;

    // Refused while the turn is in flight, and nothing changes.
    assert!(matches!(
        store.switch_agent_session(chat.id, "codex").await,
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(
        store.get_chat(chat.id).await?.expect("exists").driver,
        "claude"
    );
    store
        .finish_chat_turn(first.id, TurnStatus::Completed, None, None)
        .await?;

    let (ended, started) = store.switch_agent_session(chat.id, "codex").await?;
    assert_eq!(ended.driver, "claude");
    assert_eq!(ended.end_reason, Some(AgentSessionEnd::Switched));
    assert_eq!(started.driver, "codex");
    assert_eq!(started.session_id, None);
    assert_eq!(started.after_turn_seq, first.seq);
    let got = store.get_chat(chat.id).await?.expect("exists");
    assert_eq!(got.driver, "codex");
    assert_eq!(
        got.resume_session_id, None,
        "codex never resumes a Claude id"
    );

    // The new driver's id lands on the new session.
    store
        .set_chat_resume_session(chat.id, "codex-session")
        .await?;
    let sessions = store.agent_sessions(chat.id).await?;
    assert_eq!(
        sessions
            .iter()
            .map(|s| (s.driver.as_str(), s.session_id.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("claude", Some("claude-session")),
            ("codex", Some("codex-session"))
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_session_id_is_hidden_from_a_driver_that_did_not_make_it() -> anyhow::Result<()> {
    let (dir, store) = store().await?;
    let chat = store.create_chat(new_chat()).await?;
    store
        .set_chat_resume_session(chat.id, "claude-session")
        .await?;
    // A driver changed under a session, as a bug or a hand edit could leave it.
    let pool = SqlitePoolOptions::new()
        .connect_with(SqliteConnectOptions::new().filename(dir.path().join("otd.db")))
        .await?;
    sqlx::query("UPDATE chats SET driver = 'codex' WHERE id = ?1")
        .bind(chat.id.to_string())
        .execute(&pool)
        .await?;
    let got = store.get_chat(chat.id).await?.expect("exists");
    assert_eq!(got.resume_session_id, None);
    Ok(())
}
