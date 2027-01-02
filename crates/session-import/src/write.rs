//! The shared writer: a [`Session`] a reader produced becomes a chat, its turns and its events.
//! It knows a source only by [`SessionSource::id`], which is the chat's driver.

use anyhow::Context;
use ot_store::Store;
use ot_store::domain::{
    ChatAccess, ChatId, ChatTurn, ChatTurnId, RepositoryId, TurnStatus, UnixMillis, derive_title,
};
use serde_json::Value;
use sqlx::SqliteConnection;
use tokio_util::sync::CancellationToken;

use crate::Report;
use crate::place::{Placement, Placer};
use crate::source::{Session, SessionMeta, SessionSource, is_plan_run};

/// Import every session `source` finds into `store`, one transaction each. `placer` decides where
/// each chat runs (see [`Placement`]).
///
/// A session is known by (driver, native session id). A chat made by the old
/// the earlier Claude history import (chat id = the session's UUID) is recognised and upgraded in place.
pub async fn import_source(
    store: &Store,
    source: &dyn SessionSource,
    placer: &Placer,
) -> anyhow::Result<Report> {
    import_sessions(store, source, source.find()?, placer, &Control::default()).await
}

/// A recorded model id to the one its driver lists; see [`Control::listed_model`].
pub type ListedModel<'a> = dyn Fn(&str) -> Option<String> + Send + Sync + 'a;

/// The permission mode the source's driver runs a thread of a repository in; see
/// [`Control::default_access`].
pub type DefaultAccess<'a> = dyn Fn(RepositoryId) -> Option<ChatAccess> + Send + Sync + 'a;

/// How a running import is watched and stopped, and what the caller knows that the writer does not.
#[derive(Default)]
pub struct Control<'a> {
    /// Checked between sessions: once cancelled, no further session is started and what was
    /// written stays.
    pub cancel: Option<&'a CancellationToken>,
    /// Called after each session with the report so far (`files` is the sessions read).
    pub on_session: Option<&'a (dyn Fn(&Report) + Send + Sync)>,
    /// A wait after each session (cut short by cancelling); zero in real use, so a test can
    /// cancel an import part-way.
    pub pause: std::time::Duration,
    /// The id the source's driver lists for a model id its sessions record. `None` (also from the
    /// function) keeps the recorded id. Given by the caller: this crate knows no driver.
    pub listed_model: Option<&'a ListedModel<'a>>,
    /// The default permission mode for a new chat in a repository, lowered to what the source's
    /// driver offers. `None` (also from the function) is Supervised, as is every history-only
    /// chat. Given by the caller: this crate knows no driver.
    pub default_access: Option<&'a DefaultAccess<'a>>,
}

impl std::fmt::Debug for Control<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Control")
            .field("cancel", &self.cancel)
            .field("on_session", &self.on_session.is_some())
            .field("pause", &self.pause)
            .field("listed_model", &self.listed_model.is_some())
            .field("default_access", &self.default_access.is_some())
            .finish()
    }
}

/// Import `metas` (found by `source`) into `store`, one transaction each; see [`import_source`].
pub async fn import_sessions(
    store: &Store,
    source: &dyn SessionSource,
    metas: Vec<SessionMeta>,
    placer: &Placer,
    control: &Control<'_>,
) -> anyhow::Result<Report> {
    let mut report = Report::default();
    for meta in metas {
        if control.cancel.is_some_and(CancellationToken::is_cancelled) {
            break;
        }
        import_one(store, source, placer, &meta, control, &mut report).await?;
        report.files += 1;
        if let Some(on_session) = control.on_session {
            on_session(&report);
        }
        if !control.pause.is_zero() {
            match control.cancel {
                Some(cancel) => {
                    tokio::select! {
                        () = tokio::time::sleep(control.pause) => {}
                        () = cancel.cancelled() => {}
                    }
                }
                None => tokio::time::sleep(control.pause).await,
            }
        }
    }
    Ok(report)
}

async fn import_one(
    store: &Store,
    source: &dyn SessionSource,
    placer: &Placer,
    meta: &SessionMeta,
    control: &Control<'_>,
    report: &mut Report,
) -> anyhow::Result<()> {
    {
        let mut session = match source.read(meta) {
            Ok(session) => session,
            Err(err) => {
                report
                    .warnings
                    .push(format!("{}: {err}", meta.path.display()));
                report.skip("unreadable");
                return Ok(());
            }
        };
        if session.bad_lines > 0 {
            report.warnings.push(format!(
                "{}: {} lines were not JSON and were left out",
                meta.path.display(),
                session.bad_lines
            ));
        }
        for note in &session.notes {
            report
                .warnings
                .push(format!("{}: {note}", meta.path.display()));
        }
        if session.unknown_lines > 0 {
            report.warnings.push(format!(
                "{}: {} lines of an unknown type were left out",
                meta.path.display(),
                session.unknown_lines
            ));
        }
        if session.turns.is_empty() {
            report.skip("no prompt in it");
            return Ok(());
        }
        // Before the chat is looked up: one imported earlier is left as it is.
        if is_plan_run(&session.turns[0].prompt) {
            report.skip("a plan run's own session");
            return Ok(());
        }
        if let (Some(listed_model), Some(recorded)) = (control.listed_model, &session.model)
            && let Some(listed) = listed_model(recorded)
        {
            session.model = Some(listed);
        }
        let native = session.id.clone().unwrap_or_else(|| meta.native_id.clone());
        let driver = source.id();
        let known = find_chat(store, driver, &native).await?;
        if matches!(
            known,
            Some(Known {
                continued: true,
                ..
            })
        ) {
            report.skip("continued in apex");
            return Ok(());
        }
        let placement = placer
            .place(store, meta.folder.as_deref())
            .await
            .with_context(|| format!("{}", meta.path.display()))?;
        // Read before the transaction, which holds the write lock.
        let access = match (placement, control.default_access) {
            (Placement::Checkout(id), Some(default_access)) => store
                .get_checkout(id)
                .await?
                .and_then(|checkout| default_access(checkout.repository_id)),
            _ => None,
        }
        .unwrap_or(ChatAccess::Supervised);
        let mut tx = store.pool().begin_with("BEGIN IMMEDIATE").await?;
        // Looked up again under the write lock.
        let known = match known {
            Some(_) => find_chat_in(&mut tx, driver, &native).await?,
            None => None,
        };
        let written = match known {
            Some(known) => {
                if known.continued {
                    report.skip("continued in apex");
                    return Ok(());
                }
                let appended = append(&mut tx, &known, &session)
                    .await
                    .with_context(|| format!("{}", meta.path.display()))?;
                let placed =
                    place_existing(&mut tx, &known, driver, &native, placement, &session).await?;
                if appended.is_none() && !placed && !known.upgrade {
                    report.skip("already imported");
                    return Ok(());
                }
                report.upgraded += usize::from(known.upgrade);
                if let Some(counts) = appended {
                    report.appended += 1;
                    counts
                } else {
                    (0, 0)
                }
            }
            None => {
                report.imported += 1;
                report.history_only += usize::from(matches!(placement, Placement::HistoryOnly(_)));
                insert_new(&mut tx, driver, &native, placement, access, &session)
                    .await
                    .with_context(|| format!("{}", meta.path.display()))?
            }
        };
        tx.commit().await?;
        report.turns += written.0;
        report.events += written.1;
    }
    Ok(())
}

/// An existing chat for a session.
struct Known {
    id: String,
    /// Made by the old the earlier Claude history import: no pair yet.
    upgrade: bool,
    /// Apex ran a turn in it since the import.
    continued: bool,
    imported_turns: i64,
    has_resume: bool,
}

async fn find_chat(store: &Store, driver: &str, native: &str) -> anyhow::Result<Option<Known>> {
    let mut conn = store.pool().acquire().await?;
    find_chat_in(&mut conn, driver, native).await
}

async fn find_chat_in(
    conn: &mut SqliteConnection,
    driver: &str,
    native: &str,
) -> anyhow::Result<Option<Known>> {
    let by_pair: Option<(String, i64)> = sqlx::query_as(
        "SELECT id, import_turn_count FROM chats
         WHERE imported_driver = ?1 AND imported_session_id = ?2",
    )
    .bind(driver)
    .bind(native)
    .fetch_optional(&mut *conn)
    .await?;
    let (id, upgrade, imported_turns) = if let Some((id, count)) = by_pair {
        (id, false, count)
    } else {
        // The old importer used the session's UUID as the chat id.
        let Ok(old) = native.parse::<ChatId>() else {
            return Ok(None);
        };
        let old = old.to_string();
        let found: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM chats WHERE id = ?1 AND driver = ?2 AND imported_driver IS NULL",
        )
        .bind(&old)
        .bind(driver)
        .fetch_optional(&mut *conn)
        .await?;
        if found.is_none() {
            return Ok(None);
        }
        let turns: i64 =
            sqlx::query_scalar("SELECT COALESCE(MAX(seq), 0) FROM chat_turns WHERE chat_id = ?1")
                .bind(&old)
                .fetch_one(&mut *conn)
                .await?;
        (old, true, turns)
    };
    let continued: bool = if upgrade {
        // Imported turns have no job; any turn apex ran has one.
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM chat_turns WHERE chat_id = ?1 AND job_id IS NOT NULL)",
        )
        .bind(&id)
        .fetch_one(&mut *conn)
        .await?
    } else {
        sqlx::query_scalar("SELECT COALESCE(MAX(seq), 0) > ?2 FROM chat_turns WHERE chat_id = ?1")
            .bind(&id)
            .bind(imported_turns)
            .fetch_one(&mut *conn)
            .await?
    };
    let has_resume: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM chat_sessions WHERE chat_id = ?1)")
            .bind(&id)
            .fetch_one(&mut *conn)
            .await?;
    Ok(Some(Known {
        id,
        upgrade,
        continued,
        imported_turns,
        has_resume,
    }))
}

fn targets_json(placement: Placement) -> anyhow::Result<String> {
    Ok(match placement {
        Placement::Checkout(id) => serde_json::to_string(&[id])?,
        Placement::HistoryOnly(_) => "[]".to_owned(),
    })
}

async fn insert_resume(
    conn: &mut SqliteConnection,
    chat_id: &str,
    driver: &str,
    native: &str,
    at: i64,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO chat_sessions (chat_id, seq, session_id, after_turn_seq, started_at, driver)
         VALUES (?1, 1, ?2, 0, ?3, ?4)",
    )
    .bind(chat_id)
    .bind(native)
    .bind(at)
    .bind(driver)
    .execute(conn)
    .await
    .context("chat session")?;
    Ok(())
}

/// A new chat: Settled, in `access`, with the session's own times. Its turns are a record and are
/// written as Supervised whatever `access` is.
async fn insert_new(
    conn: &mut SqliteConnection,
    driver: &str,
    native: &str,
    placement: Placement,
    access: ChatAccess,
    session: &Session,
) -> anyhow::Result<(usize, usize)> {
    let chat_id = ChatId::new_v7();
    let id = chat_id.to_string();
    let title = session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| derive_title(&session.turns[0].prompt));
    let title = if title.is_empty() {
        "Untitled session".to_owned()
    } else {
        title
    };
    let reason = match placement {
        Placement::HistoryOnly(reason) => Some(reason.as_str()),
        Placement::Checkout(_) => None,
    };
    sqlx::query(
        "INSERT INTO chats (id, title, title_set_by_user, pinned, driver, model, effort,
             access, targets, created_at, updated_at, settled_at, settled_by,
             imported_driver, imported_session_id, import_turn_count, import_history_reason)
         VALUES (?1, ?2, 1, 0, ?6, ?3, NULL, ?11, ?7, ?4, ?5, ?5, 'idle',
             ?6, ?8, ?9, ?10)",
    )
    .bind(&id)
    .bind(&title)
    .bind(&session.model)
    .bind(session.created_at)
    .bind(session.updated_at)
    .bind(driver)
    .bind(targets_json(placement)?)
    .bind(native)
    .bind(i64::try_from(session.turns.len())?)
    .bind(reason)
    .bind(access.as_str())
    .execute(&mut *conn)
    .await
    .context("chat")?;
    if matches!(placement, Placement::Checkout(_)) {
        insert_resume(conn, &id, driver, native, session.created_at).await?;
    }
    let events = write_turns(conn, chat_id, session, 0).await?;
    Ok((session.turns.len(), events))
}

/// The turns of `session` the chat does not have yet, never rewriting one it has. `None` when there
/// are none; otherwise the (turns, events) written.
async fn append(
    conn: &mut SqliteConnection,
    known: &Known,
    session: &Session,
) -> anyhow::Result<Option<(usize, usize)>> {
    let from = usize::try_from(known.imported_turns)?;
    if session.turns.len() <= from {
        if known.upgrade {
            // Nothing to add, but the old chat now has its pair.
            mark_upgraded(conn, known, session).await?;
        }
        return Ok(None);
    }
    let chat_id: ChatId = known.id.parse()?;
    let events = write_turns(conn, chat_id, session, from).await?;
    sqlx::query(
        "UPDATE chats SET import_turn_count = ?2, updated_at = MAX(updated_at, ?3) WHERE id = ?1",
    )
    .bind(&known.id)
    .bind(i64::try_from(session.turns.len())?)
    .bind(session.updated_at)
    .execute(&mut *conn)
    .await?;
    if known.upgrade {
        mark_upgraded(conn, known, session).await?;
    }
    Ok(Some((session.turns.len() - from, events)))
}

async fn mark_upgraded(
    conn: &mut SqliteConnection,
    known: &Known,
    session: &Session,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE chats SET imported_driver = driver, imported_session_id = ?2,
             import_turn_count = MAX(import_turn_count, ?3) WHERE id = ?1",
    )
    .bind(&known.id)
    .bind(session.id.as_deref().unwrap_or(&known.id))
    .bind(known.imported_turns.max(0))
    .execute(conn)
    .await?;
    Ok(())
}

/// A chat that has no resume row yet gets one and its target when the folder qualifies now (a
/// past import, or a folder registered since). Returns whether anything changed.
async fn place_existing(
    conn: &mut SqliteConnection,
    known: &Known,
    driver: &str,
    native: &str,
    placement: Placement,
    session: &Session,
) -> anyhow::Result<bool> {
    let Placement::Checkout(_) = placement else {
        if known.upgrade {
            // Keep why it cannot resume, for the UI.
            if let Placement::HistoryOnly(reason) = placement {
                sqlx::query(
                    "UPDATE chats SET import_history_reason = ?2
                     WHERE id = ?1 AND import_history_reason IS NULL",
                )
                .bind(&known.id)
                .bind(reason.as_str())
                .execute(conn)
                .await?;
            }
        }
        return Ok(false);
    };
    if known.has_resume {
        return Ok(false);
    }
    sqlx::query("UPDATE chats SET targets = ?2, import_history_reason = NULL WHERE id = ?1")
        .bind(&known.id)
        .bind(targets_json(placement)?)
        .execute(&mut *conn)
        .await?;
    insert_resume(conn, &known.id, driver, native, session.created_at).await?;
    Ok(true)
}

/// Write turns `from..` of `session`, with their events; returns the events written.
async fn write_turns(
    conn: &mut SqliteConnection,
    chat_id: ChatId,
    session: &Session,
    from: usize,
) -> anyhow::Result<usize> {
    let id = chat_id.to_string();
    let mut events = 0;
    for (index, parsed) in session.turns.iter().enumerate().skip(from) {
        let turn_id = ChatTurnId::new_v7();
        let finished = parsed.items.last().map(|i| i.at);
        let outcome = finished
            .is_none()
            .then(|| "no reply was recorded in the session".to_owned());
        let status = if finished.is_some() {
            TurnStatus::Completed
        } else {
            TurnStatus::Interrupted
        };
        let turn = ChatTurn {
            subject: None,
            id: turn_id,
            chat_id,
            seq: i64::try_from(index)? + 1,
            prompt: parsed.prompt.clone(),
            model: session.model.clone(),
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            status,
            job_id: None,
            outcome,
            cost_usd: None,
            created_at: UnixMillis(parsed.at),
            started_at: Some(UnixMillis(parsed.at)),
            finished_at: finished.map(UnixMillis),
            cancel_requested_at: None,
            agent_account: None,
            kind: Default::default(),
            attachments: Vec::new(),
            app_sent: false,
            goal_step: None,
            steering: false,
        };
        sqlx::query(
            "INSERT INTO chat_turns (id, chat_id, seq, prompt, model, effort, access, targets,
                 status, job_id, outcome, cost_usd, created_at, started_at, finished_at,
                 agent_account_id)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, 'supervised', '[]', ?6, NULL, ?7, NULL, ?8, ?8, ?9,
                 NULL)",
        )
        .bind(turn.id.to_string())
        .bind(&id)
        .bind(turn.seq)
        .bind(&turn.prompt)
        .bind(&turn.model)
        .bind(turn.status.as_str())
        .bind(&turn.outcome)
        .bind(parsed.at)
        .bind(finished)
        .execute(&mut *conn)
        .await
        .context("chat turn")?;
        let added = ChatTurn {
            status: TurnStatus::Queued,
            outcome: None,
            started_at: None,
            finished_at: None,
            ..turn.clone()
        };
        let key = turn.id.to_string();
        insert_event(
            conn,
            &id,
            &key,
            "turnAdded",
            &serde_json::json!({ "turn": added }),
            parsed.at,
        )
        .await?;
        events += 1;
        for item in &parsed.items {
            insert_event(
                conn,
                &id,
                &key,
                item.event.kind(),
                &serde_json::to_value(&item.event)?,
                item.at,
            )
            .await?;
            events += 1;
        }
        insert_event(
            conn,
            &id,
            &key,
            "turnUpdated",
            &serde_json::json!({ "turn": turn }),
            finished.unwrap_or(parsed.at),
        )
        .await?;
        events += 1;
    }
    Ok(events)
}

async fn insert_event(
    conn: &mut SqliteConnection,
    chat_id: &str,
    turn_id: &str,
    kind: &str,
    payload: &Value,
    at: i64,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO chat_events (chat_id, turn_id, kind, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(chat_id)
    .bind(turn_id)
    .bind(kind)
    .bind(payload.to_string())
    .bind(at)
    .execute(conn)
    .await
    .context("chat event")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use ot_git::Git;
    use ot_store::domain::ChatAgentEvent;

    use super::*;
    use crate::source::{Item, SessionMeta, Turn};

    const NATIVE: &str = "2d93ecdd-4de0-4c0e-89ce-d110be2758c1";

    /// One session in `folder` with `turns` turns, as a reader would give it.
    struct Fake {
        folder: Option<PathBuf>,
        turns: usize,
        title: Option<String>,
    }

    impl SessionSource for Fake {
        fn id(&self) -> &'static str {
            "claude"
        }

        fn find(&self) -> anyhow::Result<Vec<SessionMeta>> {
            Ok(vec![SessionMeta {
                native_id: NATIVE.to_owned(),
                folder: self.folder.clone(),
                last_active: None,
                title: None,
                plan_run: false,
                path: PathBuf::from("/nowhere/session.jsonl"),
            }])
        }

        fn read(&self, _: &SessionMeta) -> anyhow::Result<Session> {
            let turns = (0..self.turns)
                .map(|n| Turn {
                    prompt: format!("prompt {n}"),
                    at: 1_000 + i64::try_from(n).unwrap_or(0) * 10,
                    items: vec![Item {
                        at: 1_005 + i64::try_from(n).unwrap_or(0) * 10,
                        event: ChatAgentEvent::Text {
                            text: format!("reply {n}"),
                        },
                    }],
                })
                .collect();
            Ok(Session {
                id: Some(NATIVE.to_owned()),
                title: self.title.clone(),
                model: Some("m".to_owned()),
                turns,
                created_at: 1_000,
                updated_at: 1_000 + i64::try_from(self.turns)?.saturating_sub(1) * 10 + 5,
                bad_lines: 0,
                unknown_lines: 0,
                notes: Vec::new(),
            })
        }
    }

    fn placer() -> Placer {
        Placer::new(Git::new("git"))
    }

    fn git_init(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap_or_default();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .arg(dir)
                .status()
                .is_ok_and(|s| s.success())
        );
    }

    async fn store(dir: &Path) -> anyhow::Result<Store> {
        Ok(Store::open(&dir.join("otd.db")).await?)
    }

    async fn one<T>(store: &Store, sql: &'static str) -> anyhow::Result<T>
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Sqlite>
            + sqlx::Type<sqlx::Sqlite>
            + Send
            + Unpin
            + 'static,
    {
        Ok(sqlx::query_scalar(sql).fetch_one(store.pool()).await?)
    }

    #[tokio::test]
    async fn a_session_in_a_checkout_root_resumes_there_settled_and_supervised()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path().canonicalize()?.join("repo");
        git_init(&repo);
        let store = store(dir.path()).await?;
        let source = Fake {
            folder: Some(repo.clone()),
            turns: 2,
            title: Some("Recorded title".to_owned()),
        };
        let report = import_source(&store, &source, &placer()).await?;
        assert_eq!((report.imported, report.history_only), (1, 0));

        let checkouts = store.list_checkouts(None).await?;
        assert_eq!(checkouts.len(), 1);
        assert_eq!(checkouts[0].path, repo.to_string_lossy());
        let (id, title, access, targets, created, updated, settled, by, driver, pair): (
            String,
            String,
            String,
            String,
            i64,
            i64,
            i64,
            String,
            String,
            String,
        ) = sqlx::query_as(
            "SELECT id, title, access, targets, created_at, updated_at, settled_at, settled_by,
                    imported_driver, imported_session_id FROM chats",
        )
        .fetch_one(store.pool())
        .await
        .map(
            |r: (
                String,
                String,
                String,
                String,
                i64,
                i64,
                i64,
                String,
                String,
                String,
            )| r,
        )?;
        assert_ne!(id, NATIVE);
        assert_eq!(
            (title.as_str(), access.as_str()),
            ("Recorded title", "supervised")
        );
        assert_eq!(targets, serde_json::to_string(&[checkouts[0].id])?);
        assert_eq!((created, updated, settled), (1_000, 1_015, 1_015));
        assert_eq!(
            (by.as_str(), driver.as_str(), pair.as_str()),
            ("idle", "claude", NATIVE)
        );
        let (session_id, session_driver): (String, String) =
            sqlx::query_as("SELECT session_id, driver FROM chat_sessions WHERE chat_id = ?1")
                .bind(&id)
                .fetch_one(store.pool())
                .await?;
        assert_eq!(
            (session_id.as_str(), session_driver.as_str()),
            (NATIVE, "claude")
        );
        Ok(())
    }

    async fn history_only(folder: Option<PathBuf>, reason: &str) -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = store(dir.path()).await?;
        let source = Fake {
            folder,
            turns: 1,
            title: None,
        };
        let report = import_source(&store, &source, &placer()).await?;
        assert_eq!((report.imported, report.history_only), (1, 1));
        let (targets, why, title): (String, String, String) =
            sqlx::query_as("SELECT targets, import_history_reason, title FROM chats")
                .fetch_one(store.pool())
                .await?;
        assert_eq!(
            (targets.as_str(), why.as_str(), title.as_str()),
            ("[]", reason, "prompt 0")
        );
        assert_eq!(
            one::<i64>(&store, "SELECT count(*) FROM chat_sessions").await?,
            0
        );
        assert_eq!(
            one::<i64>(
                &store,
                "SELECT count(*) FROM chats WHERE settled_at IS NOT NULL"
            )
            .await?,
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_missing_folder_is_history_only() -> anyhow::Result<()> {
        history_only(
            Some(PathBuf::from("/nonexistent/ot/session/folder")),
            "folder_gone",
        )
        .await
    }

    #[tokio::test]
    async fn a_subfolder_of_a_checkout_is_history_only() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path().canonicalize()?.join("repo");
        git_init(&repo);
        std::fs::create_dir_all(repo.join("crates/ui"))?;
        history_only(Some(repo.join("crates/ui")), "subfolder").await
    }

    #[tokio::test]
    async fn a_folder_that_is_not_git_is_history_only() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        // Not inside any repository: the temp folder has none above it.
        history_only(Some(dir.path().to_path_buf()), "not_git").await
    }

    #[tokio::test]
    async fn a_rerun_appends_only_new_turns_and_skips_a_continued_chat() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path().canonicalize()?.join("repo");
        git_init(&repo);
        let store = store(dir.path()).await?;
        let at = |turns| Fake {
            folder: Some(repo.clone()),
            turns,
            title: None,
        };
        import_source(&store, &at(2), &placer()).await?;
        let first: Vec<String> = sqlx::query_scalar("SELECT id FROM chat_turns ORDER BY seq")
            .fetch_all(store.pool())
            .await?;

        let same = import_source(&store, &at(2), &placer()).await?;
        assert_eq!((same.imported, same.appended), (0, 0));
        assert!(same.skipped.iter().any(|(r, _)| r == "already imported"));

        let more = import_source(&store, &at(3), &placer()).await?;
        assert_eq!((more.imported, more.appended, more.turns), (0, 1, 1));
        let all: Vec<String> = sqlx::query_scalar("SELECT id FROM chat_turns ORDER BY seq")
            .fetch_all(store.pool())
            .await?;
        assert_eq!(all.len(), 3);
        assert_eq!(all[..2], first[..]);
        assert_eq!(one::<i64>(&store, "SELECT count(*) FROM chats").await?, 1);
        assert_eq!(
            one::<i64>(&store, "SELECT updated_at FROM chats").await?,
            1_025
        );

        // Apex runs a turn of its own.
        sqlx::query(
            "INSERT INTO chat_turns (id, chat_id, seq, prompt, access, targets, status, created_at)
             SELECT ?1, id, 4, 'mine', 'supervised', '[]', 'COMPLETED', 9 FROM chats",
        )
        .bind(ChatTurnId::new_v7().to_string())
        .execute(store.pool())
        .await?;
        let skipped = import_source(&store, &at(5), &placer()).await?;
        assert_eq!((skipped.appended, skipped.imported), (0, 0));
        assert!(
            skipped
                .skipped
                .iter()
                .any(|(r, n)| r == "continued in apex" && *n == 1)
        );
        assert_eq!(
            one::<i64>(&store, "SELECT count(*) FROM chat_turns").await?,
            4
        );
        Ok(())
    }

    /// Import `source`, its driver listing `sonnet` for the recorded `m` when `mapped`.
    async fn import_mapped(store: &Store, source: &Fake, mapped: bool) -> anyhow::Result<Report> {
        let listed = |id: &str| (mapped && id == "m").then(|| "sonnet".to_owned());
        let control = Control {
            listed_model: Some(&listed),
            ..Control::default()
        };
        import_sessions(store, source, source.find()?, &placer(), &control).await
    }

    async fn turn_models(store: &Store) -> anyhow::Result<Vec<String>> {
        Ok(
            sqlx::query_scalar("SELECT model FROM chat_turns ORDER BY seq")
                .fetch_all(store.pool())
                .await?,
        )
    }

    #[tokio::test]
    async fn the_model_is_stored_as_the_driver_lists_it() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = store(dir.path()).await?;
        let source = Fake {
            folder: None,
            turns: 2,
            title: None,
        };
        import_mapped(&store, &source, true).await?;
        assert_eq!(
            one::<String>(&store, "SELECT model FROM chats").await?,
            "sonnet"
        );
        assert_eq!(turn_models(&store).await?, ["sonnet", "sonnet"]);
        // The turn inside the events says the same.
        let in_events: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT json_extract(payload, '$.turn.model') FROM chat_events
             WHERE kind IN ('turnAdded', 'turnUpdated')",
        )
        .fetch_all(store.pool())
        .await?;
        assert_eq!(in_events, ["sonnet"]);
        Ok(())
    }

    #[tokio::test]
    async fn an_unmapped_model_is_kept_and_a_rerun_leaves_existing_turns_on_it()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = store(dir.path()).await?;
        let at = |turns| Fake {
            folder: None,
            turns,
            title: None,
        };
        import_mapped(&store, &at(1), false).await?;
        assert_eq!(one::<String>(&store, "SELECT model FROM chats").await?, "m");
        assert_eq!(turn_models(&store).await?, ["m"]);

        // The driver maps it now: nothing already written changes, only a new turn gets the id.
        import_mapped(&store, &at(1), true).await?;
        assert_eq!(turn_models(&store).await?, ["m"]);
        let more = import_mapped(&store, &at(2), true).await?;
        assert_eq!(more.appended, 1);
        assert_eq!(turn_models(&store).await?, ["m", "sonnet"]);
        assert_eq!(one::<String>(&store, "SELECT model FROM chats").await?, "m");
        Ok(())
    }

    #[tokio::test]
    async fn a_chat_of_the_old_importer_is_upgraded_in_place() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path().canonicalize()?.join("repo");
        git_init(&repo);
        let store = store(dir.path()).await?;
        // What the earlier Claude history import wrote: chat id = session id, no target, no session row.
        sqlx::query(
            "INSERT INTO chats (id, title, title_set_by_user, pinned, driver, access, targets,
                 created_at, updated_at) VALUES (?1, 'Old', 1, 0, 'claude', 'supervised', '[]', 1000, 1005)",
        )
        .bind(NATIVE)
        .execute(store.pool())
        .await?;
        sqlx::query(
            "INSERT INTO chat_turns (id, chat_id, seq, prompt, access, targets, status, created_at)
             VALUES (?1, ?2, 1, 'prompt 0', 'supervised', '[]', 'COMPLETED', 1000)",
        )
        .bind(ChatTurnId::new_v7().to_string())
        .bind(NATIVE)
        .execute(store.pool())
        .await?;
        let source = Fake {
            folder: Some(repo),
            turns: 2,
            title: None,
        };
        let report = import_source(&store, &source, &placer()).await?;
        assert_eq!(
            (report.imported, report.upgraded, report.appended),
            (0, 1, 1)
        );
        assert_eq!(one::<i64>(&store, "SELECT count(*) FROM chats").await?, 1);
        let (id, pair, title, targets): (String, String, String, String) =
            sqlx::query_as("SELECT id, imported_session_id, title, targets FROM chats")
                .fetch_one(store.pool())
                .await?;
        assert_eq!(
            (id.as_str(), pair.as_str(), title.as_str()),
            (NATIVE, NATIVE, "Old")
        );
        assert_ne!(targets, "[]");
        let resume: String =
            sqlx::query_scalar("SELECT session_id FROM chat_sessions WHERE chat_id = ?1")
                .bind(NATIVE)
                .fetch_one(store.pool())
                .await?;
        assert_eq!(resume, NATIVE);
        assert_eq!(
            one::<i64>(&store, "SELECT count(*) FROM chat_turns").await?,
            2
        );

        let again = import_source(&store, &source, &placer()).await?;
        assert_eq!((again.upgraded, again.appended), (0, 0));
        Ok(())
    }

    #[tokio::test]
    async fn import_registers_a_checkout_but_never_touches_a_project() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path().canonicalize()?.join("repo");
        git_init(&repo);
        let store = store(dir.path()).await?;
        let projects = one::<i64>(&store, "SELECT count(*) FROM projects").await?;
        let source = Fake {
            folder: Some(repo),
            turns: 1,
            title: None,
        };
        import_source(&store, &source, &placer()).await?;
        assert_eq!(store.list_checkouts(None).await?.len(), 1);
        assert_eq!(
            one::<i64>(&store, "SELECT count(*) FROM projects").await?,
            projects
        );
        assert_eq!(
            one::<i64>(&store, "SELECT count(*) FROM project_repositories")
                .await
                .unwrap_or(0),
            0
        );
        Ok(())
    }
}
