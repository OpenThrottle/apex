//! The importer against a real migrated SQLite file and a synthetic v1 snapshot, so no Postgres is
//! needed. `a_live_import_matches_v1` is the exception: it reads the developer's v1 database and
//! is ignored unless asked for (`cargo nextest run -p ot-import --run-ignored all`).

use ot_import::v1::{self, Snapshot};
use ot_import::{Checkouts, Summary, import_with};
use ot_search::{DIMS, Index};
use ot_store::Store;
use ot_store::domain::{SearchSource, project_color_for};
use sqlx::Row;

type Result = anyhow::Result<()>;

/// The importer on a snapshot whose checkout paths are not on this disk.
async fn import(store: &Store, snapshot: &Snapshot) -> anyhow::Result<Summary> {
    import_with(store, snapshot, Checkouts::Trust).await
}

/// Where v1 has the repository.
const WIDGETS: &str = if cfg!(windows) {
    "C:/work/widgets"
} else {
    "/work/widgets"
};

fn id(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

fn unit(axis: usize) -> Vec<f32> {
    let mut vector = vec![0.0; DIMS];
    vector[axis] = 1.0;
    vector
}

fn plan(n: u32, title: &str) -> v1::Plan {
    v1::Plan {
        id: id(n),
        title: title.to_owned(),
        description: Some("the description".to_owned()),
        status: "IN_PROGRESS".to_owned(),
        author: "matt".to_owned(),
        category: "feature".to_owned(),
        summary: None,
        assignee: None,
        repository_id: Some(id(900)),
        project_id: None,
        run_config: Some(r#"{"a":1}"#.to_owned()),
        job_run_hooks: Some("{}".to_owned()),
        created_at: 1_000,
        updated_at: 2_000,
        completed_at: None,
        deleted: false,
    }
}

fn plan_tag(plan: u32, tag: &str, dimension: &str, source: &str) -> v1::PlanTag {
    v1::PlanTag {
        plan_id: id(plan),
        tag: tag.to_owned(),
        dimension: dimension.to_owned(),
        source: source.to_owned(),
        created_at: 3_000,
    }
}

fn task(n: u32, plan: u32, title: &str, parent: Option<u32>) -> v1::Task {
    v1::Task {
        id: id(n),
        plan_id: id(plan),
        title: title.to_owned(),
        description: None,
        category: None,
        status: "SCHEDULED".to_owned(),
        summary: Some("a summary".to_owned()),
        assignee: None,
        requirements: r#"["one"]"#.to_owned(),
        wave: Some(0),
        parent_task_id: parent.map(id),
        skill_slug: None,
        sort_order: i64::from(n),
        created_at: 1_000,
        updated_at: 2_000,
        completed_at: None,
        deleted: false,
    }
}

fn artifact(
    n: u32,
    session: u32,
    kind: &str,
    lifecycle: &str,
    payload: &str,
    at: i64,
) -> v1::Artifact {
    v1::Artifact {
        id: id(n),
        session_id: id(session),
        kind: kind.to_owned(),
        lifecycle: Some(lifecycle.to_owned()),
        payload: payload.to_owned(),
        produced_at: at,
    }
}

fn subject(n: u32, session: u32, plan: u32, task: Option<u32>) -> v1::Subject {
    v1::Subject {
        id: id(n),
        session_id: id(session),
        plan_id: id(plan),
        task_id: task.map(id),
        attached_at: i64::from(n),
    }
}

/// Two plans (one soft-deleted), three tasks, a run, sessions, output, a ledger, a note, vectors.
fn snapshot() -> Snapshot {
    let mut deleted = plan(2, "gone");
    deleted.deleted = true;
    Snapshot {
        projects: vec![],
        project_repositories: vec![],
        repositories: vec![v1::Repository {
            id: id(900),
            name: "Acme/Widgets".to_owned(),
            remote_url: Some("https://github.com/Acme/Widgets".to_owned()),
            default_branch: Some("main".to_owned()),
            created_at: 1,
            updated_at: 2,
            deleted: false,
        }],
        checkouts: vec![v1::Checkout {
            id: id(910),
            repository_id: id(900),
            kind: "primary".to_owned(),
            path: WIDGETS.to_owned(),
            display_name: "widgets".to_owned(),
            foreign_skill_injection: true,
            created_at: 1,
            updated_at: 2,
            deleted: false,
        }],
        plans: vec![plan(1, "Ship the widget"), deleted],
        plan_tags: vec![
            plan_tag(1, "follow-up", "domain", "agent"),
            plan_tag(1, "review", "phase", "human"),
            // Its plan is soft-deleted, so it is not imported.
            plan_tag(2, "follow-up", "domain", "agent"),
            // Not a slug v2 (or v1's own constraint) accepts.
            plan_tag(1, "Not A Slug", "domain", "agent"),
        ],
        tasks: vec![
            // The child comes first: the parent link must not depend on order.
            task(11, 1, "Child", Some(10)),
            task(10, 1, "Parent", None),
            task(12, 2, "Orphan of a deleted plan", None),
        ],
        runs: vec![
            v1::Run {
                id: id(20),
                plan_id: id(1),
                driver: "claude".to_owned(),
                status: "IN_PROGRESS".to_owned(),
                model: None,
                branch: Some("feat/x".to_owned()),
                checkout_id: Some(id(910)),
                cancel_requested_at: None,
                last_heartbeat_at: Some(1_500),
                settled_reason: None,
                created_at: 1_100,
                updated_at: 1_600,
            },
            v1::Run {
                id: id(21),
                plan_id: id(1),
                driver: "claude".to_owned(),
                status: "COMPLETED".to_owned(),
                model: Some("opus".to_owned()),
                branch: None,
                checkout_id: None,
                cancel_requested_at: None,
                last_heartbeat_at: None,
                settled_reason: None,
                created_at: 1_100,
                updated_at: 1_900,
            },
        ],
        sessions: vec![
            v1::Session {
                id: id(30),
                plan_run_id: Some(id(21)),
                model: Some("opus".to_owned()),
                started_at: 1_000,
                ended_at: None,
            },
            v1::Session {
                id: id(31),
                plan_run_id: None,
                model: None,
                started_at: 1_100,
                ended_at: Some(1_200),
            },
        ],
        subjects: vec![
            subject(40, 30, 1, Some(10)),
            subject(41, 30, 1, Some(11)),
            subject(42, 31, 1, None),
        ],
        artifacts: vec![
            artifact(
                50,
                30,
                "git_commit",
                "landed",
                r#"{"repo":"acme/widgets","sha":"a1","landedSha":"b2"}"#,
                10,
            ),
            artifact(
                51,
                31,
                "git_commit",
                "landed",
                r#"{"repo":"Acme/Widgets","sha":"b2"}"#,
                20,
            ),
            artifact(
                52,
                30,
                "git_commit",
                "created",
                r#"{"repo":"Acme/Widgets","sha":"c3"}"#,
                30,
            ),
            artifact(
                53,
                30,
                "pull_request",
                "merged",
                r#"{"repo":"Acme/Widgets","number":7}"#,
                40,
            ),
            artifact(54, 30, "status_change", "none", r#"{"to":"COMPLETED"}"#, 50),
        ],
        output: vec![
            v1::Output {
                id: id(60),
                plan_id: id(1),
                task_id: Some(id(10)),
                iteration: Some(1),
                content: "first".to_owned(),
                created_at: 1_000,
            },
            v1::Output {
                id: id(61),
                plan_id: id(1),
                task_id: None,
                iteration: None,
                content: "second".to_owned(),
                created_at: 1_001,
            },
        ],
        notes: vec![v1::Note {
            id: id(70),
            content: "remember the milk".to_owned(),
            author: Some("matt".to_owned()),
            created_at: 5,
            updated_at: 6,
            deleted: false,
        }],
        messages: vec![v1::Message {
            id: id(80),
            plan_id: id(1),
            kind: "STEER".to_owned(),
            body: "go left".to_owned(),
            status: "DELIVERED".to_owned(),
            plan_run_id: Some(id(21)),
            delivered_to_task_id: None,
            delivered_at: None,
            created_at: 7,
            updated_at: 8,
        }],
        conversation_groups: vec![],
        conversations: vec![],
        conversation_messages: vec![],
        agent_accounts: vec![],
        account_links: vec![],
        scheduled_jobs: vec![],
        scheduled_job_runs: vec![],
        plan_embeddings: vec![v1::Embedding {
            entity_id: id(1),
            content: "Ship the **widget** with `ot-widget`".to_owned(),
            model: Some("nomic-embed-text-v1.5".to_owned()),
            vector: Some(unit(0)),
        }],
        task_embeddings: vec![
            v1::Embedding {
                entity_id: id(10),
                content: "Parent".to_owned(),
                model: Some("nomic-embed-text-v1.5".to_owned()),
                vector: Some(unit(1)),
            },
            v1::Embedding {
                entity_id: id(11),
                content: "Child".to_owned(),
                model: Some("some-other-model".to_owned()),
                vector: Some(unit(2)),
            },
            v1::Embedding {
                entity_id: id(12),
                content: "Orphan".to_owned(),
                model: Some("nomic-embed-text-v1.5".to_owned()),
                vector: Some(unit(3)),
            },
        ],
    }
}

fn conversation(n: u32, title: Option<&str>, status: &str, pinned: bool) -> v1::Conversation {
    v1::Conversation {
        id: id(n),
        title: title.map(str::to_owned),
        status: status.to_owned(),
        pinned,
        group_id: None,
        model_provider: Some("openai".to_owned()),
        model_name: Some("opus".to_owned()),
        metadata: Some(r#"{"claudeSessionId":"sess-1"}"#.to_owned()),
        created_at: 100,
        updated_at: 900,
        deleted_at: (status == "deleted").then_some(950),
    }
}

fn message(n: u32, chat: u32, role: &str, order: i64, content: &str) -> v1::ConversationMessage {
    v1::ConversationMessage {
        id: id(n),
        conversation_id: id(chat),
        role: role.to_owned(),
        content: content.to_owned(),
        sort_order: order,
        tool_metadata: None,
        created_at: 100 + order * 10,
    }
}

fn chat_snapshot() -> Snapshot {
    let mut with_tools = message(1_102, 1_000, "assistant", 2, "Read it.\n\nAll done.");
    with_tools.tool_metadata = Some(
        serde_json::json!({"events": [
            {"delta": "", "kind": "text", "metadata": {"bodyOffset": 0}},
            {"delta": "hmm", "kind": "thinking", "metadata": null},
            {"delta": "", "kind": "tool_call", "metadata": {"callId": "c1", "name": "Read"}},
            {"delta": "", "kind": "tool_call", "metadata": {"callId": "c1", "name": "Read", "toolCall": {"path": "a.rs"}}},
            {"delta": "", "kind": "tool_result", "metadata": {"callId": "c1", "isError": false, "toolCall": "fn main() {}"}},
            {"delta": "", "kind": "text", "metadata": {"bodyOffset": 9}},
            {"delta": "", "kind": "usage", "metadata": {"totalCostUsd": 0.5}},
        ]})
        .to_string(),
    );
    let mut failed = message(1_104, 1_000, "assistant", 4, "");
    failed.tool_metadata = Some(
        serde_json::json!({"events": [
            {"delta": "", "kind": "usage", "metadata": {"error": "rate limited", "deniedActions": ["Bash"]}},
        ]})
        .to_string(),
    );
    Snapshot {
        conversations: vec![
            conversation(1_000, Some("Two turns"), "active", false),
            conversation(1_001, Some("Pinned one"), "active", true),
            conversation(1_002, None, "deleted", false),
            conversation(1_003, Some("Archived"), "archived", false),
        ],
        conversation_messages: vec![
            message(1_101, 1_000, "user", 1, "read a.rs"),
            with_tools,
            message(1_103, 1_000, "user", 3, "now break it"),
            failed,
            message(1_110, 1_001, "user", 1, "hi"),
            message(1_111, 1_001, "assistant", 2, "hello"),
            message(1_120, 1_002, "user", 1, "forget this chat"),
            message(1_121, 1_002, "assistant", 2, "ok"),
            message(1_122, 1_002, "system", 3, "noise"),
            message(1_130, 9_999, "user", 1, "orphan"),
        ],
        ..Snapshot::default()
    }
}

async fn chat_counts(store: &Store) -> anyhow::Result<(i64, i64, i64)> {
    let one = |sql: &'static str| async move {
        sqlx::query_scalar::<_, i64>(sql)
            .fetch_one(store.pool())
            .await
    };
    Ok((
        one("SELECT count(*) FROM chats").await?,
        one("SELECT count(*) FROM chat_turns").await?,
        one("SELECT count(*) FROM chat_events").await?,
    ))
}

/// Each v1 backend's chat keeps its driver; resume ids survive for the drivers apex has.
#[tokio::test]
async fn each_backend_keeps_its_driver_and_only_registered_ones_resume() -> Result {
    let (_dir, store) = open().await?;
    // (chat, provider, metadata, expected driver, expected resume id)
    let cases: [(u32, &str, &str, &str, Option<&str>); 6] = [
        (
            2_001,
            "openai",
            r#"{"claudeSessionId":"c-1"}"#,
            "claude",
            Some("c-1"),
        ),
        (
            2_002,
            "openai",
            r#"{"codexSessionId":"thread-1"}"#,
            "codex",
            Some("thread-1"),
        ),
        (
            2_003,
            "openai",
            r#"{"antigravitySessionId":"conv-1"}"#,
            "antigravity",
            Some("conv-1"),
        ),
        (
            2_004,
            "openai",
            r#"{"cursorSessionId":"cur-1"}"#,
            "cursor",
            Some("cur-1"),
        ),
        (
            2_005,
            "grok",
            r#"{"grokSessionId":"g-1"}"#,
            "grok",
            Some("g-1"),
        ),
        (
            2_006,
            "opencode",
            r#"{"opencodeSessionId":"o-1"}"#,
            "opencode",
            Some("o-1"),
        ),
    ];
    let mut snapshot = Snapshot::default();
    for (n, provider, metadata, _, _) in cases {
        let mut chat = conversation(n, Some("c"), "active", false);
        chat.model_provider = Some(provider.to_owned());
        chat.metadata = Some(metadata.to_owned());
        snapshot.conversations.push(chat);
    }
    import(&store, &snapshot).await?;
    for (n, _, _, driver, resume) in cases {
        let row = sqlx::query("SELECT driver, (SELECT session_id FROM chat_sessions s WHERE s.chat_id = chats.id ORDER BY s.seq DESC LIMIT 1) AS resume_session_id FROM chats WHERE id = ?1")
            .bind(id(n))
            .fetch_one(store.pool())
            .await?;
        assert_eq!(row.try_get::<String, _>("driver")?, driver, "chat {n}");
        assert_eq!(
            row.try_get::<Option<String>, _>("resume_session_id")?
                .as_deref(),
            resume,
            "chat {n}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn v1_conversations_become_chats_with_turns_and_events_and_re_import_is_idempotent() -> Result
{
    let (_dir, store) = open().await?;
    let summary = import(&store, &chat_snapshot()).await?;
    assert_accounted(&summary);
    let counts = chat_counts(&store).await?;
    // 4 chats; 2 + 1 + 1 turns; events: (turnAdded + 5 mapped + turnUpdated) for the tool turn
    // (text, thinking, toolCall, toolResult, text), (added + permissionDenied + updated) for the
    // failed one, 3 each for the two plain ones.
    assert_eq!(counts, (4, 4, 7 + 3 + 3 + 3));
    let conversations = summary.table("agent_conversations").expect("a row");
    assert_eq!((conversations.v1, conversations.imported), (4, 4));
    let messages = summary.table("agent_conversation_messages").expect("a row");
    assert_eq!(
        (messages.v1, messages.imported, messages.skipped_total()),
        (10, 8, 2)
    );

    // Pinned, deleted and archived chats.
    let row = sqlx::query("SELECT pinned, title_set_by_user, driver, model, access, targets, (SELECT session_id FROM chat_sessions s WHERE s.chat_id = chats.id ORDER BY s.seq DESC LIMIT 1) AS resume_session_id, deleted_at, created_at, updated_at FROM chats WHERE id = ?1")
        .bind(id(1_001))
        .fetch_one(store.pool())
        .await?;
    assert_eq!(row.try_get::<i64, _>("pinned")?, 1);
    assert_eq!(row.try_get::<i64, _>("title_set_by_user")?, 1);
    assert_eq!(row.try_get::<String, _>("driver")?, "claude");
    assert_eq!(
        row.try_get::<Option<String>, _>("model")?.as_deref(),
        Some("opus")
    );
    assert_eq!(row.try_get::<String, _>("access")?, "supervised");
    assert_eq!(row.try_get::<String, _>("targets")?, "[]");
    assert_eq!(
        row.try_get::<Option<String>, _>("resume_session_id")?
            .as_deref(),
        Some("sess-1")
    );
    assert_eq!(row.try_get::<Option<i64>, _>("deleted_at")?, None);
    assert_eq!(row.try_get::<i64, _>("updated_at")?, 900);
    let deleted = sqlx::query("SELECT title, deleted_at FROM chats WHERE id = ?1")
        .bind(id(1_002))
        .fetch_one(store.pool())
        .await?;
    assert_eq!(deleted.try_get::<Option<i64>, _>("deleted_at")?, Some(950));
    assert_eq!(
        deleted.try_get::<String, _>("title")?,
        "forget this chat",
        "a missing title comes from the first prompt"
    );
    let archived: Option<i64> = sqlx::query_scalar("SELECT deleted_at FROM chats WHERE id = ?1")
        .bind(id(1_003))
        .fetch_one(store.pool())
        .await?;
    assert_eq!(archived, None, "archived is imported as active");

    // The two-turn chat: ids, order, statuses.
    let turns = sqlx::query("SELECT id, seq, prompt, status, outcome, cost_usd, finished_at FROM chat_turns WHERE chat_id = ?1 ORDER BY seq")
        .bind(id(1_000))
        .fetch_all(store.pool())
        .await?;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].try_get::<String, _>("id")?, id(1_101));
    assert_eq!(turns[0].try_get::<String, _>("status")?, "COMPLETED");
    assert_eq!(turns[0].try_get::<Option<f64>, _>("cost_usd")?, Some(0.5));
    assert_eq!(turns[1].try_get::<String, _>("id")?, id(1_103));
    assert_eq!(turns[1].try_get::<String, _>("status")?, "FAILED");
    assert_eq!(
        turns[1].try_get::<Option<String>, _>("outcome")?.as_deref(),
        Some("rate limited")
    );

    let kinds: Vec<String> =
        sqlx::query_scalar("SELECT kind FROM chat_events WHERE chat_id = ?1 ORDER BY id")
            .bind(id(1_000))
            .fetch_all(store.pool())
            .await?;
    assert_eq!(
        kinds,
        [
            "turnAdded",
            "text",
            "thinking",
            "toolCall",
            "toolResult",
            "text",
            "turnUpdated",
            "turnAdded",
            "permissionDenied",
            "turnUpdated"
        ]
    );
    let call: String = sqlx::query_scalar(
        "SELECT payload FROM chat_events WHERE chat_id = ?1 AND kind = 'toolCall'",
    )
    .bind(id(1_000))
    .fetch_one(store.pool())
    .await?;
    let call: serde_json::Value = serde_json::from_str(&call)?;
    assert_eq!(call["name"], "Read");
    assert_eq!(call["input"]["path"], "a.rs");
    // The turn payloads decode as the daemon's own type.
    let updated: String = sqlx::query_scalar(
        "SELECT payload FROM chat_events WHERE turn_id = ?1 AND kind = 'turnUpdated'",
    )
    .bind(id(1_103))
    .fetch_one(store.pool())
    .await?;
    let updated: serde_json::Value = serde_json::from_str(&updated)?;
    let turn: ot_store::domain::ChatTurn = serde_json::from_value(updated["turn"].clone())?;
    assert_eq!(turn.status, ot_store::domain::TurnStatus::Failed);

    // Re-running changes nothing.
    let again = import(&store, &chat_snapshot()).await?;
    assert_accounted(&again);
    assert_eq!(chat_counts(&store).await?, counts);
    Ok(())
}

fn agent_account(n: u32, provider: &str, external: &str, kind: &str) -> v1::AgentAccount {
    v1::AgentAccount {
        id: id(n),
        provider: provider.to_owned(),
        external_account_id: external.to_owned(),
        credential_kind: kind.to_owned(),
        email: Some("you@org.com".to_owned()),
        org_id: Some("org-1".to_owned()),
        org_name: Some("Org".to_owned()),
        plan: Some("max".to_owned()),
        first_seen_at: 1_000,
        last_seen_at: 2_000,
    }
}

fn billed(message: u32, account: u32) -> v1::AccountLink {
    v1::AccountLink {
        message_id: id(message),
        agent_account_id: id(account),
    }
}

#[tokio::test]
async fn v1_agent_accounts_land_with_their_ids_and_chat_turns_keep_their_account() -> Result {
    let (_dir, store) = open().await?;
    // The same codex key already exists in v2 under another id.
    let v2_codex = store
        .upsert_agent_account(&ot_store::domain::AgentAccountIdentity {
            provider: "codex".to_owned(),
            external_account_id: "api_key".to_owned(),
            credential_kind: ot_store::domain::CredentialKind::ApiKey,
            email: None,
            org_id: None,
            org_name: None,
            plan: None,
        })
        .await?;
    let mut snapshot = chat_snapshot();
    snapshot.agent_accounts = vec![
        agent_account(2_000, "claude", "org-1:you@org.com", "subscription"),
        // Another v1 user's row for the same login, and the v2 codex key.
        agent_account(2_001, "claude", "org-1:you@org.com", "subscription"),
        agent_account(2_002, "codex", "api_key", "api_key"),
        v1::AgentAccount {
            id: "not-a-uuid".to_owned(),
            ..agent_account(0, "claude", "x", "unknown")
        },
        agent_account(2_004, "antigravity", "me@example.com", "something-new"),
    ];
    snapshot.account_links = vec![
        // The first turn of the tool chat, on the first claude row.
        billed(1_102, 2_000),
        // The second turn names no usage row: v1 never stamped it.
        // The pinned chat's reply names the duplicate, which follows the kept row.
        billed(1_111, 2_001),
        // A usage row for an account that is not imported leaves the turn unattributed.
        billed(1_121, 2_003),
    ];
    let summary = import(&store, &snapshot).await?;
    assert_accounted(&summary);
    let table = summary.table("agent_accounts").expect("a row");
    assert_eq!(
        (
            table.v1,
            table.imported,
            table.merged,
            table.skipped_total()
        ),
        (5, 2, 2, 1)
    );

    let kept: (String, String, Option<String>, Option<String>, i64, i64) = sqlx::query_as(
        "SELECT id, credential_kind, email, plan, first_seen_at, last_seen_at
         FROM agent_accounts WHERE id = ?1",
    )
    .bind(id(2_000))
    .fetch_one(store.pool())
    .await?;
    assert_eq!(kept.1, "subscription");
    assert_eq!(kept.2.as_deref(), Some("you@org.com"));
    assert_eq!(kept.3.as_deref(), Some("max"));
    assert_eq!((kept.4, kept.5), (1_000, 2_000));
    let unknown: String =
        sqlx::query_scalar("SELECT credential_kind FROM agent_accounts WHERE id = ?1")
            .bind(id(2_004))
            .fetch_one(store.pool())
            .await?;
    assert_eq!(unknown, "unknown", "a kind v2 does not know");
    assert_eq!(
        store.list_agent_accounts().await?.len(),
        3,
        "two v1 rows and the v2 key; the duplicates merged"
    );

    let account_of = |turn: u32| {
        let store = store.clone();
        async move {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT agent_account_id FROM chat_turns WHERE id = ?1",
            )
            .bind(id(turn))
            .fetch_one(store.pool())
            .await
        }
    };
    assert_eq!(account_of(1_101).await?, Some(id(2_000)));
    assert_eq!(account_of(1_103).await?, None);
    assert_eq!(account_of(1_110).await?, Some(id(2_000)));
    assert_eq!(account_of(1_120).await?, None);
    // The turn events the apps replay carry the account.
    let updated: String = sqlx::query_scalar(
        "SELECT payload FROM chat_events WHERE turn_id = ?1 AND kind = 'turnUpdated'",
    )
    .bind(id(1_101))
    .fetch_one(store.pool())
    .await?;
    let turn: ot_store::domain::ChatTurn = serde_json::from_value(
        serde_json::from_str::<serde_json::Value>(&updated)?["turn"].clone(),
    )?;
    assert_eq!(
        turn.agent_account.map(|a| a.label()).as_deref(),
        Some("Claude Max: you@org.com")
    );
    // The turn read back through the store has it too.
    let read = store
        .get_chat_turn(id(1_101).parse()?)
        .await?
        .expect("turn");
    assert_eq!(
        read.agent_account.map(|a| a.id.to_string()),
        Some(id(2_000))
    );
    // The v2 key was left as it was.
    assert_eq!(
        store.get_agent_account(v2_codex.id).await?,
        Some(v2_codex.clone())
    );

    // v1 wins for an imported row; re-running adds nothing.
    let mut changed = snapshot.clone();
    changed.agent_accounts[0].plan = Some("team".to_owned());
    let again = import(&store, &changed).await?;
    assert_accounted(&again);
    assert_eq!(store.list_agent_accounts().await?.len(), 3);
    let plan: Option<String> = sqlx::query_scalar("SELECT plan FROM agent_accounts WHERE id = ?1")
        .bind(id(2_000))
        .fetch_one(store.pool())
        .await?;
    assert_eq!(plan.as_deref(), Some("team"));
    assert_eq!(account_of(1_101).await?, Some(id(2_000)));
    Ok(())
}

async fn open() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("apex.db")).await?;
    Ok((dir, store))
}

async fn count(store: &Store, table: &str) -> anyhow::Result<i64> {
    let sql = match table {
        "plans" => "SELECT count(*) FROM plans",
        "tasks" => "SELECT count(*) FROM tasks",
        "plan_runs" => "SELECT count(*) FROM plan_runs",
        "work_sessions" => "SELECT count(*) FROM work_sessions",
        "plan_output" => "SELECT count(*) FROM plan_output",
        "work_artifacts" => "SELECT count(*) FROM work_artifacts",
        "work_artifact_subjects" => "SELECT count(*) FROM work_artifact_subjects",
        "notes" => "SELECT count(*) FROM notes",
        "plan_messages" => "SELECT count(*) FROM plan_messages",
        "plan_tags" => "SELECT count(*) FROM plan_tags",
        "repositories" => "SELECT count(*) FROM repositories",
        "repository_checkouts" => "SELECT count(*) FROM repository_checkouts",
        other => anyhow::bail!("unlisted table {other}"),
    };
    Ok(sqlx::query_scalar(sql).fetch_one(store.pool()).await?)
}

const TABLES: &[&str] = &[
    "plans",
    "tasks",
    "plan_runs",
    "work_sessions",
    "plan_output",
    "work_artifacts",
    "work_artifact_subjects",
    "notes",
    "plan_messages",
    "plan_tags",
    "repositories",
    "repository_checkouts",
];

async fn counts(store: &Store) -> anyhow::Result<Vec<i64>> {
    let mut all = Vec::new();
    for table in TABLES {
        all.push(count(store, table).await?);
    }
    Ok(all)
}

fn assert_accounted(summary: &Summary) {
    for table in &summary.tables {
        assert_eq!(
            table.v1,
            table.imported + table.merged + table.skipped_total(),
            "{table:?}"
        );
    }
}

#[tokio::test]
async fn a_v1_snapshot_lands_with_v1_ids_and_every_row_accounted_for() -> Result {
    let (_dir, store) = open().await?;
    let summary = import(&store, &snapshot()).await?;
    assert_accounted(&summary);
    println!("{summary}");

    // Ids are v1's.
    let status: String = sqlx::query_scalar("SELECT status FROM plans WHERE id = ?1")
        .bind(id(1))
        .fetch_one(store.pool())
        .await?;
    assert_eq!(status, "IN_PROGRESS");
    let task = sqlx::query("SELECT status, parent_task_id, wave FROM tasks WHERE id = ?1")
        .bind(id(11))
        .fetch_one(store.pool())
        .await?;
    assert_eq!(
        task.try_get::<String, _>("status")?,
        "PENDING",
        "SCHEDULED maps to PENDING"
    );
    assert_eq!(
        task.try_get::<Option<String>, _>("parent_task_id")?,
        Some(id(10))
    );
    assert_eq!(
        task.try_get::<Option<i64>, _>("wave")?,
        None,
        "wave 0 is unassigned"
    );

    // The soft-deleted plan and its task were left out, and said so.
    assert_eq!(count(&store, "plans").await?, 1);
    assert_eq!(count(&store, "tasks").await?, 2);
    assert_eq!(summary.table("tasks").map(|t| t.skipped_total()), Some(1));

    // A run v1 still has open is not adopted as live work.
    let run = sqlx::query(
        "SELECT status, checkout, checkout_id, settled_at FROM plan_runs WHERE id = ?1",
    )
    .bind(id(20))
    .fetch_one(store.pool())
    .await?;
    assert_eq!(run.try_get::<String, _>("status")?, "STALE");
    assert_eq!(
        run.try_get::<Option<String>, _>("checkout")?.as_deref(),
        Some(WIDGETS)
    );
    assert_eq!(
        run.try_get::<Option<String>, _>("checkout_id")?,
        Some(id(910))
    );
    assert_eq!(run.try_get::<Option<i64>, _>("settled_at")?, Some(1_600));

    // One session, two tasks: two rows, the first under the session's id, both closed.
    assert_eq!(count(&store, "work_sessions").await?, 2);
    let open: i64 = sqlx::query_scalar("SELECT count(*) FROM work_sessions WHERE ended_at IS NULL")
        .fetch_one(store.pool())
        .await?;
    assert_eq!(open, 0);
    assert_eq!(
        summary.table("work_sessions").map(|t| t.skipped_total()),
        Some(1),
        "plan-level only"
    );

    // The two sessions that recorded the same landed commit became one artifact with both
    // subjects; the work commit and the status change were not carried over.
    assert_eq!(count(&store, "work_artifacts").await?, 2);
    let commit =
        sqlx::query("SELECT id, sha, run_id FROM work_artifacts WHERE kind = 'git_commit'")
            .fetch_one(store.pool())
            .await?;
    assert_eq!(commit.try_get::<String, _>("id")?, id(50));
    assert_eq!(
        commit.try_get::<Option<String>, _>("sha")?.as_deref(),
        Some("b2")
    );
    assert_eq!(commit.try_get::<Option<String>, _>("run_id")?, Some(id(21)));
    assert_eq!(summary.table("work_artifacts").map(|t| t.merged), Some(1));

    assert_eq!(count(&store, "plan_output").await?, 2);
    assert_eq!(count(&store, "notes").await?, 1);
    assert_eq!(count(&store, "plan_messages").await?, 1);
    Ok(())
}

#[tokio::test]
async fn plan_tags_keep_v1s_shape_and_v1_wins_only_for_imported_plans() -> Result {
    let (_dir, store) = open().await?;
    let summary = import(&store, &snapshot()).await?;
    let tags = summary.table("plan_tags").expect("a plan_tags row");
    assert_eq!((tags.v1, tags.imported, tags.skipped_total()), (4, 2, 2));
    assert_eq!(tags.skipped.get("its plan was not imported"), Some(&1));
    assert_accounted(&summary);

    let plan: ot_store::domain::PlanId = id(1).parse()?;
    let stored = store.plan_tags(plan).await?;
    let shape: Vec<_> = stored
        .iter()
        .map(|t| (t.tag.as_str(), t.dimension.as_str(), t.source.as_str()))
        .collect();
    assert_eq!(
        shape,
        vec![
            ("follow-up", "domain", "agent"),
            ("review", "phase", "human")
        ]
    );

    // A v2-created plan with a tag, and an extra tag on the imported plan.
    let mine = store
        .create_plan(ot_store::domain::NewPlan {
            title: "mine".to_owned(),
            author: "me".to_owned(),
            category: "feature".to_owned(),
            tags: vec![ot_store::domain::NewPlanTag::new("follow-up")],
            ..Default::default()
        })
        .await?;
    sqlx::query(
        "INSERT INTO plan_tags (plan_id, tag, dimension, source, created_at)
         VALUES (?1, 'added-in-v2', 'domain', 'human', 1)",
    )
    .bind(id(1))
    .execute(store.pool())
    .await?;

    // v1 drops `review` and changes `follow-up`'s source: the imported plan ends up with v1's tags.
    let mut changed = snapshot();
    changed.plan_tags.remove(1);
    changed.plan_tags[0].source = "human".to_owned();
    let summary = import(&store, &changed).await?;
    assert_accounted(&summary);
    let shape: Vec<_> = store
        .plan_tags(plan)
        .await?
        .into_iter()
        .map(|t| (t.tag, t.source.as_str().to_owned()))
        .collect();
    assert_eq!(shape, vec![("follow-up".to_owned(), "human".to_owned())]);
    // The v2-created plan is untouched.
    assert_eq!(store.plan_tags(mine.id).await?.len(), 1);
    assert_eq!(count(&store, "plan_tags").await?, 2);
    Ok(())
}

#[tokio::test]
async fn stored_vectors_are_indexed_not_recomputed_and_the_dirty_marks_cleared() -> Result {
    let (_dir, store) = open().await?;
    import(&store, &snapshot()).await?;
    let index = Index::open(store.pool().clone()).await?;

    let plan = index.get(SearchSource::Plan, &id(1)).await?;
    assert!(plan.is_some_and(|indexed| indexed.embedded));
    let parent = index.get(SearchSource::Task, &id(10)).await?;
    assert!(parent.is_some_and(|indexed| indexed.embedded));
    // A vector from another model is not trusted, and an entity that was not imported is absent.
    assert!(
        !index
            .get(SearchSource::Task, &id(11))
            .await?
            .is_some_and(|i| i.embedded)
    );
    assert!(index.get(SearchSource::Task, &id(12)).await?.is_none());

    // The imported vector answers a query vector that points the same way.
    let hits = index.search("zzz", Some(&unit(1)), &[], false, 3).await?;
    assert_eq!(hits.first().map(|hit| hit.id.clone()), Some(id(10)));
    assert!(hits[0].similarity.is_some_and(|s| s > 0.999));

    // What was embedded is no longer queued for the daemon to embed; the rest still is.
    let still: Vec<(SearchSource, String)> = store
        .search_dirty_batch(100)
        .await?
        .into_iter()
        .map(|d| (d.source, d.id))
        .collect();
    assert!(!still.contains(&(SearchSource::Plan, id(1))));
    assert!(!still.contains(&(SearchSource::Task, id(10))));
    assert!(
        still.contains(&(SearchSource::Task, id(11))),
        "no usable vector: left for the daemon"
    );
    assert!(
        still.contains(&(SearchSource::Note, id(70))),
        "v1 never embedded notes"
    );
    Ok(())
}

#[tokio::test]
async fn an_imported_chunk_with_markdown_yields_a_plain_snippet() -> Result {
    let (_dir, store) = open().await?;
    import(&store, &snapshot()).await?;
    let index = Index::open(store.pool().clone()).await?;

    // The plan's v1 chunk is the best match for a query vector along its axis.
    let hits = index
        .search("zzz", Some(&unit(0)), &[SearchSource::Plan], false, 1)
        .await?;
    assert_eq!(hits.first().map(|hit| hit.id.clone()), Some(id(1)));
    // The chunk opens with the plan's title, which the snippet leaves to the hit's title.
    assert_eq!(hits[0].snippet, "with ot-widget");
    Ok(())
}

#[tokio::test]
async fn importing_twice_changes_nothing_and_adds_no_duplicates() -> Result {
    let (_dir, store) = open().await?;
    let first = import(&store, &snapshot()).await?;
    let after_first = counts(&store).await?;
    let second = import(&store, &snapshot()).await?;
    assert_eq!(counts(&store).await?, after_first);
    assert_eq!(first, second);
    assert_accounted(&second);

    let index = Index::open(store.pool().clone()).await?;
    assert_eq!(
        index.count().await?,
        2,
        "the plan and the parent; the child has no usable vector"
    );
    // The unchanged re-run did not queue the embedded entities for the daemon again.
    let dirty: Vec<String> = store
        .search_dirty_batch(100)
        .await?
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert!(!dirty.contains(&id(1)) && !dirty.contains(&id(10)));
    Ok(())
}

#[tokio::test]
async fn v1_wins_for_imported_rows_and_v2_rows_are_never_touched() -> Result {
    let (_dir, store) = open().await?;
    import(&store, &snapshot()).await?;

    // A user edits an imported plan in v2, and creates rows of their own.
    let mine = "01900000-0000-7000-8000-000000000001";
    for statement in [
        format!(
            "UPDATE plans SET title = 'edited in v2' WHERE id = '{}'",
            id(1)
        ),
        format!(
            "UPDATE notes SET content = 'edited in v2' WHERE id = '{}'",
            id(70)
        ),
        format!(
            "INSERT INTO plans (id, title, author, category, created_at, updated_at) VALUES ('{mine}', 'mine', 'me', 'feature', 1, 1)"
        ),
        format!(
            "INSERT INTO tasks (id, plan_id, title, sort_order, created_at, updated_at) VALUES ('{mine}', '{}', 'my task under a v1 plan', 99, 1, 1)",
            id(1)
        ),
        format!(
            "INSERT INTO plan_output (plan_id, content, created_at) VALUES ('{}', 'v2 narration', 5)",
            id(1)
        ),
        format!(
            "INSERT INTO notes (id, content, created_at, updated_at) VALUES ('{mine}', 'my note', 1, 1)"
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(store.pool())
            .await?;
    }
    let mut changed = snapshot();
    changed.plans[0].title = "Ship the widget, renamed in v1".to_owned();
    let fingerprint = "SELECT title || '|' || author || '|' || category || '|' || status || '|' || created_at || '|' || updated_at FROM plans WHERE id = ?1";
    let before_mine: String = sqlx::query_scalar(fingerprint)
        .bind(mine)
        .fetch_one(store.pool())
        .await?;
    let summary = import(&store, &changed).await?;

    let title: String = sqlx::query_scalar("SELECT title FROM plans WHERE id = ?1")
        .bind(id(1))
        .fetch_one(store.pool())
        .await?;
    assert_eq!(title, "Ship the widget, renamed in v1", "v1 wins");
    let note: String = sqlx::query_scalar("SELECT content FROM notes WHERE id = ?1")
        .bind(id(70))
        .fetch_one(store.pool())
        .await?;
    assert_eq!(note, "remember the milk", "v1 wins");

    // Everything v2 made is exactly as it was.
    let after_mine: String = sqlx::query_scalar(fingerprint)
        .bind(mine)
        .fetch_one(store.pool())
        .await?;
    assert_eq!(before_mine, after_mine);
    assert_eq!(count(&store, "plans").await?, 2);
    assert_eq!(count(&store, "tasks").await?, 3);
    let own_output: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM plan_output WHERE v1_id IS NULL AND content = 'v2 narration'",
    )
    .fetch_one(store.pool())
    .await?;
    assert_eq!(own_output, 1);
    assert_eq!(count(&store, "plan_output").await?, 3);
    let own_note: String = sqlx::query_scalar("SELECT content FROM notes WHERE id = ?1")
        .bind(mine)
        .fetch_one(store.pool())
        .await?;
    assert_eq!(own_note, "my note");

    assert_accounted(&summary);
    Ok(())
}

#[tokio::test]
async fn a_remote_v2_already_registered_keeps_its_row_and_v1_follows_it() -> Result {
    let (_dir, store) = open().await?;
    let mine = "01900000-0000-7000-8000-000000000002";
    sqlx::query("INSERT INTO repositories (id, name, remote_url, created_at, updated_at) VALUES (?1, 'hand registered', 'https://github.com/Acme/Widgets', 1, 1)")
        .bind(mine)
        .execute(store.pool())
        .await?;
    // v2 also recorded the landed commit itself, under its own id.
    sqlx::query("INSERT INTO work_artifacts (id, kind, repository_id, external_key, sha, created_at) VALUES (?1, 'git_commit', ?1, 'b2', 'b2', 1)")
        .bind(mine)
        .execute(store.pool())
        .await?;
    let summary = import(&store, &snapshot()).await?;
    assert_eq!(count(&store, "repositories").await?, 1);
    let name: String = sqlx::query_scalar("SELECT name FROM repositories")
        .fetch_one(store.pool())
        .await?;
    assert_eq!(name, "hand registered");
    // v1's checkout and ledger rows attach to the v2 repository.
    let owner: String = sqlx::query_scalar("SELECT repository_id FROM repository_checkouts")
        .fetch_one(store.pool())
        .await?;
    assert_eq!(owner, mine);
    let artifact_owner: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT repository_id FROM work_artifacts")
            .fetch_all(store.pool())
            .await?;
    assert_eq!(artifact_owner, [mine]);
    // The commit v2 recorded is kept; v1's two records of it were skipped, not merged into it.
    let commits: Vec<String> =
        sqlx::query_scalar("SELECT id FROM work_artifacts WHERE kind = 'git_commit'")
            .fetch_all(store.pool())
            .await?;
    assert_eq!(commits, [mine]);
    let table = summary
        .table("work_artifacts")
        .ok_or_else(|| anyhow::anyhow!("no table"))?;
    assert_eq!(
        table.skipped.get("already recorded in v2 (v2 row kept)"),
        Some(&2),
        "{table:?}"
    );
    assert_accounted(&summary);
    Ok(())
}

fn checkout(n: u32, kind: &str, path: &std::path::Path, created_at: i64) -> v1::Checkout {
    v1::Checkout {
        id: id(n),
        repository_id: id(900),
        kind: kind.to_owned(),
        path: path.to_string_lossy().into_owned(),
        display_name: format!("checkout {n}"),
        foreign_skill_injection: false,
        created_at,
        updated_at: created_at,
        deleted: false,
    }
}

/// A git work tree whose `origin` is `origin`.
fn git_repo(path: &std::path::Path, origin: Option<&str>) -> Result {
    std::fs::create_dir_all(path)?;
    let run = |args: &[&str]| -> Result {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(path)
            .args(args)
            .output()?;
        anyhow::ensure!(out.status.success(), "git {args:?}: {out:?}");
        Ok(())
    };
    run(&["init", "-q"])?;
    if let Some(origin) = origin {
        run(&["remote", "add", "origin", origin])?;
    }
    Ok(())
}

/// How the store writes the path of a checkout.
fn stored(path: &std::path::Path) -> anyhow::Result<String> {
    Ok(ot_store::domain::normalize_path(&path.to_string_lossy())?)
}

async fn checkouts_of(store: &Store) -> anyhow::Result<Vec<(String, String)>> {
    let rows = sqlx::query("SELECT path, kind FROM repository_checkouts ORDER BY path")
        .fetch_all(store.pool())
        .await?;
    rows.iter()
        .map(|row| Ok((row.try_get("path")?, row.try_get("kind")?)))
        .collect()
}

/// v1 let OpenThrottle/monorepo register its parent folder as a second primary: it is not a git
/// repository, so only the real clone is imported as the primary.
#[tokio::test]
async fn a_primary_that_is_not_a_git_work_tree_is_skipped_and_the_real_one_kept() -> Result {
    let (dir, store) = open().await?;
    let parent = dir.path().join("openthrottle");
    let clone = parent.join("monorepo");
    git_repo(&clone, Some("git@github.com:Acme/Widgets.git"))?;
    let mut snapshot = snapshot();
    snapshot.checkouts = vec![
        checkout(910, "primary", &parent, 1),
        checkout(911, "primary", &clone, 2),
    ];
    let summary = import_with(&store, &snapshot, Checkouts::Verify).await?;
    assert_eq!(
        checkouts_of(&store).await?,
        [(stored(&clone)?, "primary".to_owned())]
    );
    let table = summary
        .table("repository_checkouts")
        .ok_or_else(|| anyhow::anyhow!("no table"))?;
    assert_eq!(table.imported, 1);
    let reasons: Vec<&String> = table.skipped.keys().collect();
    assert_eq!(reasons.len(), 1, "{table:?}");
    assert!(
        reasons[0].contains(&*parent.to_string_lossy())
            && reasons[0].contains("not a git repository"),
        "{reasons:?}"
    );
    assert_accounted(&summary);
    // Running again changes nothing.
    import_with(&store, &snapshot, Checkouts::Verify).await?;
    assert_eq!(checkouts_of(&store).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_primary_with_another_repositorys_origin_or_a_missing_folder_is_skipped() -> Result {
    let (dir, store) = open().await?;
    let other = dir.path().join("other");
    git_repo(&other, Some("https://github.com/Acme/Else.git"))?;
    let matching = dir.path().join("matching");
    git_repo(&matching, Some("https://github.com/acme/widgets.git"))?;
    let mut snapshot = snapshot();
    snapshot.checkouts = vec![
        checkout(910, "primary", &other, 1),
        checkout(911, "primary", &dir.path().join("gone"), 2),
        checkout(912, "primary", &matching, 3),
    ];
    let summary = import_with(&store, &snapshot, Checkouts::Verify).await?;
    assert_eq!(
        checkouts_of(&store).await?,
        [(stored(&matching)?, "primary".to_owned())]
    );
    let table = summary
        .table("repository_checkouts")
        .ok_or_else(|| anyhow::anyhow!("no table"))?;
    assert_eq!(table.skipped_total(), 2, "{table:?}");
    assert!(table.skipped.keys().any(|why| why.contains("has origin")));
    assert!(table.skipped.keys().any(|why| why.contains("not a folder")));
    assert_accounted(&summary);
    Ok(())
}

/// Two valid primaries for one repository import as one primary and one worktree, and a primary v2
/// already has keeps its place.
#[tokio::test]
async fn two_valid_primaries_import_as_one_primary_and_a_worktree() -> Result {
    let (dir, store) = open().await?;
    let (first, second) = (dir.path().join("first"), dir.path().join("second"));
    git_repo(&first, Some("https://github.com/acme/widgets"))?;
    git_repo(&second, Some("https://github.com/acme/widgets"))?;
    let mut snapshot = snapshot();
    snapshot.checkouts = vec![
        checkout(910, "primary", &first, 1),
        checkout(911, "primary", &second, 2),
    ];
    let summary = import_with(&store, &snapshot, Checkouts::Verify).await?;
    assert_eq!(
        checkouts_of(&store).await?,
        [
            (stored(&first)?, "primary".to_owned()),
            (stored(&second)?, "worktree".to_owned()),
        ]
    );
    let table = summary
        .table("repository_checkouts")
        .ok_or_else(|| anyhow::anyhow!("no table"))?;
    assert_eq!(table.imported, 2);
    assert_eq!(table.warnings.len(), 1, "{table:?}");
    assert!(table.warnings[0].contains("worktree"));
    assert_accounted(&summary);
    // Again: the same answer, and still one primary.
    import_with(&store, &snapshot, Checkouts::Verify).await?;
    let primaries: i64 =
        sqlx::query_scalar("SELECT count(*) FROM repository_checkouts WHERE kind = 'primary'")
            .fetch_one(store.pool())
            .await?;
    assert_eq!(primaries, 1);

    // A primary already in v2 (made by hand) is kept; v1's valid primary comes in as a worktree.
    let (_dir, store) = open().await?;
    let third = _dir.path().join("third");
    git_repo(&third, Some("https://github.com/acme/widgets"))?;
    let mut only = snapshot.clone();
    only.checkouts = vec![checkout(913, "primary", &third, 3)];
    import_with(
        &store,
        &snapshot_with_v2_primary(&store, &third).await?,
        Checkouts::Trust,
    )
    .await?;
    import_with(&store, &only, Checkouts::Verify).await?;
    let kinds: Vec<(String, String)> = checkouts_of(&store).await?;
    assert_eq!(
        kinds.iter().filter(|(_, kind)| kind == "primary").count(),
        1
    );
    Ok(())
}

/// Registers a v2 primary for the repository v1 will also import, and returns an empty snapshot
/// (nothing to write) so the call above is a no-op import.
async fn snapshot_with_v2_primary(
    store: &Store,
    _path: &std::path::Path,
) -> anyhow::Result<Snapshot> {
    let mut snapshot = snapshot();
    snapshot.checkouts = Vec::new();
    // The repository is imported by the first run; its by-hand primary follows.
    import_with(store, &snapshot, Checkouts::Trust).await?;
    sqlx::query(
        "INSERT INTO repository_checkouts (id, repository_id, kind, path, display_name, \
         foreign_skill_injection_enabled, created_at, updated_at) \
         VALUES (?2, ?1, 'primary', '/v2/primary', 'v2', 0, 1, 1)",
    )
    .bind(id(900))
    .bind(id(999))
    .execute(store.pool())
    .await?;
    Ok(snapshot)
}

/// Counts the real v1 database and the importer's result for it. Needs v1's Postgres.
#[tokio::test]
#[ignore = "reads the developer's v1 Postgres on localhost:6010"]
async fn a_live_import_matches_v1() -> Result {
    let repo =
        std::path::PathBuf::from(std::env::var("HOME")?).join("Development/openthrottle/monorepo");
    let pool = v1::connect_read_only(v1::options_from_repo(&repo)?).await?;
    let snapshot = v1::read(&pool).await?;
    let live_plans: i64 = sqlx::query_scalar("SELECT count(*) FROM plans WHERE deleted_at IS NULL")
        .fetch_one(&pool)
        .await?;
    let (_dir, store) = open().await?;
    let first = import(&store, &snapshot).await?;
    let after_first = counts(&store).await?;
    import(&store, &snapshot).await?;
    assert_eq!(
        counts(&store).await?,
        after_first,
        "a second run adds nothing"
    );
    assert_eq!(count(&store, "plans").await?, live_plans);
    let live_tags: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM plan_tags t JOIN plans p ON p.id = t.plan_id WHERE p.deleted_at IS NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(count(&store, "plan_tags").await?, live_tags);
    assert_accounted(&first);
    Ok(())
}

fn repository(n: u32, name: &str, deleted: bool) -> v1::Repository {
    v1::Repository {
        id: id(n),
        name: name.to_owned(),
        remote_url: None,
        default_branch: None,
        created_at: 1,
        updated_at: 2,
        deleted,
    }
}

fn project(n: u32, name: &str, deleted: bool) -> v1::Project {
    v1::Project {
        id: id(n),
        name: name.to_owned(),
        description: Some(format!("about {name}")),
        created_at: 10,
        updated_at: 20,
        deleted,
    }
}

fn link(project: u32, repository: u32) -> v1::ProjectRepository {
    v1::ProjectRepository {
        project_id: id(project),
        repository_id: id(repository),
        created_at: 30,
    }
}

/// `snapshot()` plus projects: 800 and 801 are live, 802 deleted; repository 901 is live and 902
/// deleted. Plan 1 is in project 800 on repository 900 (linked); plan 3 is in 800 but on 901,
/// which v1 never linked to it; plan 4 has no project; plan 5's project was deleted.
fn project_snapshot() -> Snapshot {
    let mut snapshot = snapshot();
    snapshot
        .repositories
        .push(repository(901, "Acme/Gadgets", false));
    snapshot
        .repositories
        .push(repository(902, "Acme/Gone", true));
    snapshot.projects = vec![
        project(800, "OpenThrottle Apex", false),
        project(801, "Gadgets", false),
        project(802, "Retired", true),
    ];
    snapshot.project_repositories = vec![
        link(800, 900),
        link(800, 902), // a deleted repository
        link(801, 901),
        link(802, 900), // a deleted project
    ];
    snapshot.plans[0].project_id = Some(id(800));
    let mut off_project = plan(3, "On a repository outside its project");
    off_project.repository_id = Some(id(901));
    off_project.project_id = Some(id(800));
    let mut loose = plan(4, "No project");
    loose.repository_id = None;
    let mut orphan = plan(5, "Its project was deleted");
    orphan.project_id = Some(id(802));
    snapshot.plans.extend([off_project, loose, orphan]);
    snapshot
}

async fn links(store: &Store, project: &str) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT repository_id FROM project_repositories WHERE project_id = ?1 ORDER BY repository_id",
    )
    .bind(project)
    .fetch_all(store.pool())
    .await?)
}

async fn plan_project(store: &Store, plan: u32) -> anyhow::Result<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT project_id FROM plans WHERE id = ?1")
            .bind(id(plan))
            .fetch_one(store.pool())
            .await?,
    )
}

#[tokio::test]
async fn projects_links_and_plan_projects_land_with_v1_ids() -> Result {
    let (_dir, store) = open().await?;
    let summary = import(&store, &project_snapshot()).await?;
    assert_accounted(&summary);

    let projects = summary
        .table("projects")
        .ok_or_else(|| anyhow::anyhow!("no projects table"))?;
    assert_eq!((projects.v1, projects.imported), (3, 2), "{projects:?}");
    assert_eq!(projects.skipped_total(), 1);

    // Live projects only, under v1's ids, with the seeded colour and no pinned abbreviation.
    let rows = sqlx::query("SELECT id, name, description, abbreviation, color, avatar_version, created_at, updated_at FROM projects ORDER BY id")
        .fetch_all(store.pool())
        .await?;
    assert_eq!(rows.len(), 2);
    let first = &rows[0];
    assert_eq!(first.try_get::<String, _>("id")?, id(800));
    assert_eq!(first.try_get::<String, _>("name")?, "OpenThrottle Apex");
    assert_eq!(
        first
            .try_get::<Option<String>, _>("description")?
            .as_deref(),
        Some("about OpenThrottle Apex")
    );
    assert_eq!(first.try_get::<Option<String>, _>("abbreviation")?, None);
    assert_eq!(
        first.try_get::<String, _>("color")?,
        project_color_for(&id(800)).as_str()
    );
    assert_eq!(first.try_get::<i64, _>("avatar_version")?, 0);
    assert_eq!(first.try_get::<i64, _>("created_at")?, 10);
    assert_eq!(first.try_get::<i64, _>("updated_at")?, 20);

    // Links to a deleted repository or from a deleted project are skipped and counted; the
    // off-project plan's repository was linked, with a warning.
    assert_eq!(links(&store, &id(800)).await?, [id(900), id(901)]);
    assert_eq!(links(&store, &id(801)).await?, [id(901)]);
    assert!(links(&store, &id(802)).await?.is_empty());
    let table = summary
        .table("project_repositories")
        .ok_or_else(|| anyhow::anyhow!("no links table"))?;
    assert_eq!((table.v1, table.imported), (4, 2), "{table:?}");
    assert_eq!(
        table.skipped.get("its repository was not imported"),
        Some(&1)
    );
    assert_eq!(table.skipped.get("its project was not imported"), Some(&1));
    assert_eq!(
        table.warnings,
        [format!(
            "linked repository {} to project {} for plan {}",
            id(901),
            id(800),
            id(3)
        )]
    );
    assert!(summary.to_string().contains("warning: linked repository"));

    // Plans: in a project, with the repository kept, without one, and one whose project is gone.
    assert_eq!(plan_project(&store, 1).await?, Some(id(800)));
    assert_eq!(plan_project(&store, 3).await?, Some(id(800)));
    assert_eq!(plan_project(&store, 4).await?, None);
    assert_eq!(plan_project(&store, 5).await?, None);
    let kept: Option<String> = sqlx::query_scalar("SELECT repository_id FROM plans WHERE id = ?1")
        .bind(id(3))
        .fetch_one(store.pool())
        .await?;
    assert_eq!(kept, Some(id(901)), "the plan keeps its repository too");
    Ok(())
}

#[tokio::test]
async fn importing_projects_twice_is_stable() -> Result {
    let (_dir, store) = open().await?;
    let first = import(&store, &project_snapshot()).await?;
    let snapshot_rows = |store: &Store| {
        let pool = store.pool().clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT id || color || ifnull(abbreviation, '-') FROM projects ORDER BY id",
            )
            .fetch_all(&pool)
            .await
        }
    };
    let rows = snapshot_rows(&store).await?;
    let all_links = sqlx::query_scalar::<_, String>(
        "SELECT project_id || repository_id FROM project_repositories ORDER BY 1",
    );
    let before: Vec<String> = all_links.fetch_all(store.pool()).await?;
    let second = import(&store, &project_snapshot()).await?;
    assert_eq!(first, second, "same summary, warnings included");
    assert_eq!(snapshot_rows(&store).await?, rows);
    let after: Vec<String> = sqlx::query_scalar(
        "SELECT project_id || repository_id FROM project_repositories ORDER BY 1",
    )
    .fetch_all(store.pool())
    .await?;
    assert_eq!(before, after);
    assert_eq!(before.len(), 3);
    Ok(())
}

#[tokio::test]
async fn v1_wins_for_imported_projects_but_apex_owns_colour_and_abbreviation() -> Result {
    let (_dir, store) = open().await?;
    import(&store, &project_snapshot()).await?;

    // In apex: a project of its own with a link, and edits to an imported one.
    let mine = "01900000-0000-7000-8000-0000000000aa";
    let extra = "01900000-0000-7000-8000-0000000000bb";
    for statement in [
        format!(
            "INSERT INTO projects (id, name, color, abbreviation, created_at, updated_at) VALUES ('{mine}', 'mine', '#123456', 'MY', 1, 1)"
        ),
        format!(
            "INSERT INTO repositories (id, name, created_at, updated_at) VALUES ('{extra}', 'mine/extra', 1, 1)"
        ),
        format!(
            "INSERT INTO project_repositories (project_id, repository_id, created_at) VALUES ('{mine}', '{}', 1)",
            id(900)
        ),
        format!(
            "INSERT INTO project_repositories (project_id, repository_id, created_at) VALUES ('{mine}', '{extra}', 1)"
        ),
        // Apex edits to an imported project: a v1-owned field, and the apex-owned ones.
        format!(
            "UPDATE projects SET name = 'edited in apex', color = '#ABCDEF', abbreviation = 'ZZ' WHERE id = '{}'",
            id(800)
        ),
        // And a link v1 does not have.
        format!(
            "INSERT INTO project_repositories (project_id, repository_id, created_at) VALUES ('{}', '{extra}', 1)",
            id(801)
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(store.pool())
            .await?;
    }

    let mut changed = project_snapshot();
    changed.projects[0].name = "OpenThrottle Apex, renamed in v1".to_owned();
    // v1 unlinks repository 901 from project 801 and 900 from 800.
    changed.project_repositories = vec![link(800, 902), link(802, 900)];
    changed.plans[0].project_id = None;
    changed.plans[2].project_id = None;
    let summary = import(&store, &changed).await?;
    assert_accounted(&summary);

    let (name, color, abbreviation): (String, String, Option<String>) =
        sqlx::query_as("SELECT name, color, abbreviation FROM projects WHERE id = ?1")
            .bind(id(800))
            .fetch_one(store.pool())
            .await?;
    assert_eq!(name, "OpenThrottle Apex, renamed in v1", "v1 wins");
    assert_eq!(color, "#ABCDEF", "the colour the user chose is kept");
    assert_eq!(abbreviation.as_deref(), Some("ZZ"), "and the abbreviation");

    // Imported projects' links now match v1's (none), including the one added in apex ...
    assert!(links(&store, &id(800)).await?.is_empty());
    assert!(links(&store, &id(801)).await?.is_empty());
    // ... and the project made in apex, with its links, is exactly as it was.
    assert_eq!(links(&store, mine).await?, [id(900), extra.to_owned()]);
    let (name, color, abbreviation): (String, String, Option<String>) =
        sqlx::query_as("SELECT name, color, abbreviation FROM projects WHERE id = ?1")
            .bind(mine)
            .fetch_one(store.pool())
            .await?;
    assert_eq!(
        (name.as_str(), color.as_str(), abbreviation.as_deref()),
        ("mine", "#123456", Some("MY"))
    );
    assert_eq!(count(&store, "plans").await?, 4);
    assert_eq!(
        plan_project(&store, 1).await?,
        None,
        "v1 moved the plan out"
    );
    Ok(())
}

fn job(n: u32, name: &str, cron: &str, checkout: Option<u32>) -> v1::ScheduledJob {
    v1::ScheduledJob {
        id: id(n),
        name: name.to_owned(),
        prompt: format!("Prompt of {name}"),
        driver_id: "claude".to_owned(),
        model: Some("sonnet".to_owned()),
        schedule_kind: "cron".to_owned(),
        cron_pattern: Some(cron.to_owned()),
        interval_ms: None,
        run_at: None,
        timezone: Some("Europe/London".to_owned()),
        timeout_ms: None,
        enabled: true,
        misfire_policy: "skip".to_owned(),
        repository_checkout_id: checkout.map(id),
        cwd: None,
        webhook: None,
        last_run_at: Some(5_000),
        created_at: 1_000,
        updated_at: 2_000,
        deleted: false,
    }
}

fn job_run(n: u32, job: u32, status: &str, trigger: &str) -> v1::ScheduledJobRun {
    v1::ScheduledJobRun {
        id: id(n),
        job_id: id(job),
        status: status.to_owned(),
        trigger: trigger.to_owned(),
        exit_code: None,
        error_message: None,
        repository_checkout_id: Some(id(910)),
        resolved_cwd: Some(WIDGETS.to_owned()),
        usage_limit_type: None,
        usage_limit_resets_at: None,
        scheduled_for: Some(3_000),
        started_at: Some(3_100),
        finished_at: Some(3_900),
        created_at: 3_050,
    }
}

/// The repository and checkout of [`snapshot`] plus one job per cron mapping and the ways a job is
/// left out.
fn automation_snapshot() -> Snapshot {
    let daily = job(2_000, "Daily digest", "30 9 * * *", Some(910));
    let weekdays = job(2_001, "Weekday close", "0 17 * * 1-5", Some(910));
    let mut every_15 = job(2_002, "Poll", "*/15 * * * *", Some(910));
    every_15.misfire_policy = "catch_up_once".to_owned();
    every_15.timeout_ms = Some(600_000);
    let hourly = job(2_003, "Six hourly", "0 */6 * * *", Some(910));
    let mut monthly = job(2_004, "Monthly", "0 3 1 * *", Some(910));
    monthly.timezone = Some("Not/AZone".to_owned());
    monthly.enabled = false;
    let every_minute = job(2_008, "Busy loop", "* * * * *", Some(910));
    let mut cwd_only = job(2_005, "Legacy cwd", "0 1 * * *", None);
    cwd_only.cwd = Some("/somewhere".to_owned());
    let mut deleted = job(2_006, "Gone", "0 1 * * *", Some(910));
    deleted.deleted = true;
    let unknown_checkout = job(2_007, "Unknown checkout", "0 1 * * *", Some(999));

    let mut failed = job_run(3_001, 2_000, "failed", "manual");
    failed.exit_code = Some(1);
    let mut limited = job_run(3_002, 2_000, "usage_limited", "resume");
    limited.usage_limit_type = Some("five_hour".to_owned());
    limited.usage_limit_resets_at = Some(7_000_000);
    let mut errored = job_run(3_003, 2_001, "failed", "schedule");
    errored.error_message = Some("timed out".to_owned());
    errored.repository_checkout_id = None;
    errored.resolved_cwd = None;
    Snapshot {
        scheduled_jobs: vec![
            daily,
            weekdays,
            every_15,
            hourly,
            monthly,
            every_minute,
            cwd_only,
            deleted,
            unknown_checkout,
        ],
        scheduled_job_runs: vec![
            job_run(3_000, 2_000, "succeeded", "schedule"),
            failed,
            limited,
            errored,
            job_run(3_004, 2_001, "running", "schedule"),
            job_run(3_005, 2_002, "missed", "schedule"),
            job_run(3_006, 2_002, "no_op", "webhook"),
            job_run(3_007, 2_005, "succeeded", "schedule"),
        ],
        ..snapshot()
    }
}

async fn automation_row(store: &Store, n: u32) -> anyhow::Result<sqlx::sqlite::SqliteRow> {
    Ok(sqlx::query("SELECT * FROM automations WHERE id = ?1")
        .bind(id(n))
        .fetch_one(store.pool())
        .await?)
}

#[tokio::test]
async fn v1_scheduled_jobs_import_disabled_with_their_cron_mapped_and_runs_as_history() -> Result {
    let (_dir, store) = open().await?;
    let summary = import(&store, &automation_snapshot()).await?;
    assert_accounted(&summary);

    let jobs = summary
        .table("scheduled_agent_jobs")
        .ok_or(anyhow::anyhow!("no jobs table"))?;
    assert_eq!((jobs.v1, jobs.imported, jobs.skipped_total()), (9, 6, 3));
    assert!(jobs.skipped.keys().any(|r| r.contains("working directory")));
    assert!(jobs.skipped.contains_key("deleted in v1"));
    assert!(jobs.skipped.contains_key("its checkout was not imported"));
    let detail = jobs.detail.as_deref().unwrap_or_default();
    assert!(detail.contains("all disabled"), "{detail}");
    assert!(jobs.warnings.iter().any(|w| w.contains("placeholder")));
    assert!(summary.to_string().contains("all disabled"));

    // The v1 id, the repository of the checkout, and disabled with nothing to fire.
    let daily = automation_row(&store, 2_000).await?;
    assert_eq!(daily.get::<String, _>("repository_id"), id(900));
    assert_eq!(daily.get::<Option<String>, _>("checkout_id"), Some(id(910)));
    assert_eq!(daily.get::<i64, _>("new_worktree"), 0);
    assert_eq!(daily.get::<i64, _>("enabled"), 0);
    assert_eq!(daily.get::<Option<i64>, _>("next_fire_at"), None);
    assert_eq!(daily.get::<i64, _>("anchor_at"), 1_000);
    assert_eq!(daily.get::<String, _>("destination"), "newChat");
    assert_eq!(daily.get::<String, _>("access"), "supervised");
    assert_eq!(daily.get::<String, _>("driver"), "claude");
    assert_eq!(
        daily.get::<Option<String>, _>("model").as_deref(),
        Some("sonnet")
    );
    assert_eq!(daily.get::<String, _>("timezone"), "Europe/London");
    assert_eq!(daily.get::<i64, _>("timeout_minutes"), 15);
    assert_eq!(daily.get::<String, _>("misfire"), "skip");
    assert_eq!(daily.get::<Option<i64>, _>("last_fired_at"), Some(5_000));
    assert_eq!(daily.get::<Option<String>, _>("imported_cron"), None);

    let spec = |row: &sqlx::sqlite::SqliteRow| -> serde_json::Value {
        serde_json::from_str(&row.get::<String, _>("spec")).unwrap_or_default()
    };
    assert_eq!(
        spec(&daily),
        serde_json::json!({"kind": "atTime", "time": "09:30",
            "weekdays": ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]})
    );
    assert_eq!(
        spec(&automation_row(&store, 2_001).await?),
        serde_json::json!({"kind": "atTime", "time": "17:00",
            "weekdays": ["mon", "tue", "wed", "thu", "fri"]})
    );
    let poll = automation_row(&store, 2_002).await?;
    assert_eq!(
        spec(&poll),
        serde_json::json!({"kind": "interval", "every": 15, "unit": "minutes"})
    );
    assert_eq!(poll.get::<String, _>("misfire"), "runOnce");
    assert_eq!(poll.get::<i64, _>("timeout_minutes"), 10);
    assert_eq!(
        spec(&automation_row(&store, 2_003).await?),
        serde_json::json!({"kind": "interval", "every": 6, "unit": "hours"})
    );
    // A pattern the kinds cannot say imports as a real cron spec (still disabled), and UTC stands
    // in for a zone apex cannot read.
    let monthly = automation_row(&store, 2_004).await?;
    assert_eq!(monthly.get::<Option<String>, _>("imported_cron"), None);
    assert_eq!(
        spec(&monthly),
        serde_json::json!({"kind": "cron", "expression": "0 3 1 * *"})
    );
    assert_eq!(monthly.get::<String, _>("timezone"), "UTC");
    assert_eq!(monthly.get::<i64, _>("enabled"), 0);
    assert_eq!(monthly.get::<Option<i64>, _>("next_fire_at"), None);
    // The fallback, for a cron apex refuses: a placeholder spec and the original pattern.
    let busy = automation_row(&store, 2_008).await?;
    assert_eq!(
        busy.get::<Option<String>, _>("imported_cron").as_deref(),
        Some("* * * * *")
    );
    assert_eq!(
        spec(&busy),
        serde_json::json!({"kind": "interval", "every": 1, "unit": "days"})
    );
    assert_eq!(busy.get::<i64, _>("enabled"), 0);
    for left_out in [2_005, 2_006, 2_007] {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM automations WHERE id = ?1")
            .bind(id(left_out))
            .fetch_one(store.pool())
            .await?;
        assert_eq!(n, 0);
    }

    // Runs are history: no chat or turn, v1's statuses as D11's, the open one interrupted.
    let runs = summary
        .table("scheduled_agent_job_runs")
        .ok_or(anyhow::anyhow!("no runs table"))?;
    assert_eq!((runs.v1, runs.imported, runs.skipped_total()), (8, 7, 1));
    assert!(runs.warnings.iter().any(|w| w.contains("INTERRUPTED")));
    let history: Vec<(String, String, String, Option<String>)> =
        sqlx::query("SELECT id, status, trigger, outcome FROM automation_runs ORDER BY id")
            .fetch_all(store.pool())
            .await?
            .iter()
            .map(|r| {
                (
                    r.get("id"),
                    r.get("status"),
                    r.get("trigger"),
                    r.get("outcome"),
                )
            })
            .collect();
    let status = |n: u32| {
        history
            .iter()
            .find(|row| row.0 == id(n))
            .map(|row| (row.1.as_str(), row.2.as_str(), row.3.as_deref()))
    };
    assert_eq!(status(3_000), Some(("COMPLETED", "schedule", None)));
    assert_eq!(
        status(3_001),
        Some(("FAILED", "runNow", Some("the agent exited with code 1")))
    );
    assert_eq!(
        status(3_002).map(|r| (r.0, r.1)),
        Some(("USAGE_LIMITED", "schedule"))
    );
    assert_eq!(
        status(3_003),
        Some(("FAILED", "schedule", Some("timed out")))
    );
    assert_eq!(status(3_004).map(|r| r.0), Some("INTERRUPTED"));
    assert_eq!(status(3_005).map(|r| r.0), Some("SKIPPED"));
    assert_eq!(status(3_006), Some(("COMPLETED", "schedule", None)));
    assert_eq!(status(3_007), None);
    let limited = sqlx::query("SELECT * FROM automation_runs WHERE id = ?1")
        .bind(id(3_002))
        .fetch_one(store.pool())
        .await?;
    assert_eq!(
        limited
            .get::<Option<String>, _>("usage_limit_window")
            .as_deref(),
        Some("five_hour")
    );
    assert_eq!(
        limited.get::<Option<i64>, _>("usage_limit_resets_at"),
        Some(7_000)
    );
    assert_eq!(limited.get::<Option<String>, _>("chat_id"), None);
    assert_eq!(limited.get::<Option<String>, _>("turn_id"), None);
    assert_eq!(
        limited.get::<Option<String>, _>("checkout_id"),
        Some(id(910))
    );
    assert_eq!(
        limited.get::<Option<String>, _>("checkout_path").as_deref(),
        Some(WIDGETS)
    );
    assert_eq!(limited.get::<i64, _>("scheduled_for"), 3_000);
    Ok(())
}

#[tokio::test]
async fn importing_scheduled_jobs_twice_is_stable_and_v1_rearms_nothing() -> Result {
    let (_dir, store) = open().await?;
    let first = import(&store, &automation_snapshot()).await?;
    let counts = |store: &Store| {
        let pool = store.pool().clone();
        async move {
            let automations: i64 = sqlx::query_scalar("SELECT count(*) FROM automations")
                .fetch_one(&pool)
                .await?;
            let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM automation_runs")
                .fetch_one(&pool)
                .await?;
            anyhow::Ok((automations, runs))
        }
    };
    assert_eq!(counts(&store).await?, (6, 7));

    // Someone enabled an imported automation in apex; the next run puts v1's state back.
    sqlx::query("UPDATE automations SET enabled = 1, next_fire_at = 9_999 WHERE id = ?1")
        .bind(id(2_000))
        .execute(store.pool())
        .await?;
    let second = import(&store, &automation_snapshot()).await?;
    assert_eq!(counts(&store).await?, (6, 7));
    assert_accounted(&second);
    let row = automation_row(&store, 2_000).await?;
    assert_eq!(row.get::<i64, _>("enabled"), 0);
    assert_eq!(row.get::<Option<i64>, _>("next_fire_at"), None);
    let detail = |summary: &Summary| {
        summary
            .table("scheduled_agent_jobs")
            .and_then(|t| t.detail.clone())
            .unwrap_or_default()
    };
    assert!(
        detail(&first).contains("6 new, 0 updated"),
        "{}",
        detail(&first)
    );
    assert!(
        detail(&second).contains("0 new, 6 updated"),
        "{}",
        detail(&second)
    );
    Ok(())
}

fn group(n: u32, name: &str, sort_order: i64) -> v1::ConversationGroup {
    v1::ConversationGroup {
        id: id(n),
        name: name.to_owned(),
        sort_order,
        created_at: 10 + i64::from(n),
        updated_at: 20 + i64::from(n),
    }
}

#[tokio::test]
async fn v1_chat_groups_and_each_chats_group_are_imported() -> Result {
    let (_dir, store) = open().await?;
    let mut grouped = conversation(2_001, Some("Grouped"), "active", false);
    grouped.group_id = Some(id(2_100));
    let mut both = conversation(2_002, Some("Pinned and grouped"), "active", true);
    both.group_id = Some(id(2_101));
    let mut dangling = conversation(2_003, Some("Dangling"), "active", true);
    dangling.group_id = Some(id(2_999));
    let mut under_empty = conversation(2_004, Some("Nameless group"), "active", false);
    under_empty.group_id = Some(id(2_102));
    let snapshot = Snapshot {
        conversation_groups: vec![
            group(2_100, "  Work  ", 2_000),
            group(2_101, "Home", 1_000),
            group(2_102, "   ", 3_000),
        ],
        conversations: vec![
            grouped,
            both,
            dangling,
            under_empty,
            conversation(2_005, Some("Plain"), "active", false),
        ],
        ..Snapshot::default()
    };
    let summary = import(&store, &snapshot).await?;
    assert_accounted(&summary);
    let groups = summary.table("agent_conversation_groups").expect("a row");
    assert_eq!(
        (groups.v1, groups.imported, groups.skipped_total()),
        (3, 2, 1)
    );

    let rows = sqlx::query(
        "SELECT id, name, sort_order, created_at, updated_at FROM chat_groups ORDER BY sort_order",
    )
    .fetch_all(store.pool())
    .await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].try_get::<String, _>("id")?, id(2_101));
    assert_eq!(rows[0].try_get::<String, _>("name")?, "Home");
    assert_eq!(rows[1].try_get::<String, _>("name")?, "Work", "trimmed");
    assert_eq!(rows[1].try_get::<i64, _>("sort_order")?, 2_000);
    assert_eq!(rows[1].try_get::<i64, _>("created_at")?, 10 + 2_100);
    assert_eq!(rows[1].try_get::<i64, _>("updated_at")?, 20 + 2_100);

    let placement = |chat: u32| {
        let store = &store;
        async move {
            let row = sqlx::query("SELECT group_id, pinned FROM chats WHERE id = ?1")
                .bind(id(chat))
                .fetch_one(store.pool())
                .await?;
            Ok::<_, anyhow::Error>((
                row.try_get::<Option<String>, _>("group_id")?,
                row.try_get::<i64, _>("pinned")?,
            ))
        }
    };
    assert_eq!(placement(2_001).await?, (Some(id(2_100)), 0));
    assert_eq!(
        placement(2_002).await?,
        (Some(id(2_101)), 0),
        "the group stays, the pin goes"
    );
    assert_eq!(
        placement(2_003).await?,
        (None, 1),
        "a dangling group id imports ungrouped, still pinned"
    );
    assert_eq!(placement(2_004).await?, (None, 0), "its group was skipped");
    assert_eq!(placement(2_005).await?, (None, 0));

    // A re-run is idempotent, and v1's new placement wins.
    let mut moved = snapshot.clone();
    moved.conversations[0].group_id = None;
    moved.conversation_groups[0].name = "Office".to_owned();
    import(&store, &moved).await?;
    assert_eq!(placement(2_001).await?, (None, 0));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM chat_groups")
        .fetch_one(store.pool())
        .await?;
    assert_eq!(count, 2);
    let name: String = sqlx::query_scalar("SELECT name FROM chat_groups WHERE id = ?1")
        .bind(id(2_100))
        .fetch_one(store.pool())
        .await?;
    assert_eq!(name, "Office");
    Ok(())
}

#[tokio::test]
async fn a_v1_webhook_trigger_imports_as_a_disabled_webhook_automation_without_secrets() -> Result {
    let (_dir, store) = open().await?;
    let mut hook = job(2_000, "On push", "30 9 * * *", Some(910));
    hook.webhook = Some(v1::WebhookTrigger {
        signature_preset: "github".to_owned(),
        timestamp_tolerance_seconds: 300,
        filters: r#"[{"op":"equals","path":"header:x-github-event","value":"push"},
            {"op":"prefix","path":"ref","value":"refs/"}]"#
            .to_owned(),
        delivery_id_header: Some("X-GitHub-Delivery".to_owned()),
        coalesce_window_ms: 30_000,
        rate_limit_per_minute: 5,
    });
    let snap = Snapshot {
        scheduled_jobs: vec![hook],
        ..snapshot()
    };
    let summary = import(&store, &snap).await?;
    let jobs = summary
        .table("scheduled_agent_jobs")
        .ok_or(anyhow::anyhow!("no jobs table"))?;
    assert!(jobs.warnings.iter().any(|w| w.contains("never imported")));
    assert!(
        jobs.warnings
            .iter()
            .any(|w| w.contains("filters use an operator"))
    );

    let row = automation_row(&store, 2_000).await?;
    assert_eq!(row.get::<i64, _>("enabled"), 0);
    assert_eq!(row.get::<Option<i64>, _>("next_fire_at"), None);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&row.get::<String, _>("spec"))?,
        serde_json::json!({"kind": "webhook"})
    );
    let config: String = sqlx::query_scalar("SELECT config FROM automation_webhook_imports")
        .fetch_one(store.pool())
        .await?;
    let config: serde_json::Value = serde_json::from_str(&config)?;
    assert_eq!(config["preset"], "github");
    assert_eq!(config["conditions"].as_array().map(Vec::len), Some(1));
    assert_eq!(config["dedupeKey"]["path"], "X-GitHub-Delivery");
    assert_eq!(config["coalesceWindowSecs"], 30);
    assert_eq!(config["ratePerMinute"], 5);
    // No endpoint, token or secret came across.
    let endpoints: i64 = sqlx::query_scalar("SELECT count(*) FROM automation_webhooks")
        .fetch_one(store.pool())
        .await?;
    assert_eq!(endpoints, 0);

    // A second run adds nothing.
    import(&store, &snap).await?;
    let imports: i64 = sqlx::query_scalar("SELECT count(*) FROM automation_webhook_imports")
        .fetch_one(store.pool())
        .await?;
    let automations: i64 = sqlx::query_scalar("SELECT count(*) FROM automations WHERE id = ?1")
        .bind(id(2_000))
        .fetch_one(store.pool())
        .await?;
    assert_eq!((imports, automations), (1, 1));
    Ok(())
}
