//! The re-runnable v1 to v2 importer (ADR-18): v1's Postgres in, apex's SQLite file out. It backs
//! `ot import v1`, runs as often as needed before cutover, and is retired after one last run at
//! cutover.
//!
//! # Write rules
//!
//! 1. **v1 always wins for imported rows.** Every imported row is upserted by its v1 id (ADR-17
//!    keeps v1's UUIDs, so `Plan-Id:` and `Task-Id:` footers still resolve), and the upsert
//!    overwrites every imported column. An edit made in v2 to a row that came from v1 is lost on
//!    the next run.
//! 2. **Rows created in v2 are never touched** (but see the chat exception below). v2 gives its
//!    own rows new ids, so no upsert addresses them, and the importer issues `DELETE` for two
//!    things only (plus chats, below): a plan it imports gets exactly v1's tags (its existing
//!    `plan_tags` rows are cleared and v1's written), because tags have no id of their own to
//!    upsert by and a tag removed in v1 must go; and a project it imports gets exactly v1's
//!    repository links, for the same reason. The links of a project created in v2 are never
//!    addressed. A colour or abbreviation is v2's (v1 has none), so it is set when a project is
//!    first imported and left alone on a re-run. A v2-created plan's tags, and
//!    those of a plan v1 has deleted (rule 4), are not addressed. Where v1 and v2 can both hold the same
//!    thing under different ids (a repository by its remote, a checkout by its path, a commit or
//!    pull request in the ledger), the v2 row is kept as it is and the v1 row is skipped, with
//!    v1's references following the v2 row.
//!    Chats are the one other `DELETE`: a chat it imports gets exactly v1's turns and events, so its
//!    existing `chat_turns` and `chat_events` are cleared and rewritten.
//! 3. **v1 is only read.** Every Postgres session is opened with
//!    `default_transaction_read_only=on` and checked before anything is read.
//! 4. **Deletions in v1 do not propagate.** A row soft-deleted in v1 is skipped; a copy an earlier
//!    run made stays, because removing it could cascade into rows v2 created beneath it.
//! 5. **Embeddings are copied, not recomputed.** v1's stored vectors (nomic-embed-text-v1.5, which
//!    v2's embedder matches at a median cosine of 0.992) go into the search index, and the
//!    index's dirty mark for each entity is cleared so the daemon does not embed it again.
//!
//! A repository has one primary checkout (migration 0046). A v1 primary that is not a git work tree
//! with the repository's `origin` (v1 let a repository's parent folder be one) is skipped, and when a
//! repository has several valid ones the first stays primary and the rest are imported as
//! worktrees; both are reported in the `repository_checkouts` summary.
//!
//! Everything but the search index is written in one transaction, so a failed run changes nothing
//! there; the index is written afterwards, and a failure leaves the dirty marks in place, so
//! running again (or letting the daemon's `search_index` job run) finishes the work.
//!
//! # What is imported
//!
//! Repositories and checkouts (ledger artifacts and runs need them), projects (live ones, with their
//! repository links and each plan's project), plans, plan tags (`plan_tags`:
//! tag, dimension and source; v1's confidence is dropped), tasks, plan runs, work
//! sessions, plan output, shipped ledger artifacts (landed commits and merged pull requests),
//! plan messages, notes, agent accounts (and the account each chat turn was billed to, from v1's
//! `agent_token_usage`), chat groups, chat conversations (with their group, turns and events), the plan and task
//! embeddings, and scheduled agent jobs with their runs (always **disabled**, so v1 and `otd`
//! never both fire a job; webhook triggers are not carried). Per-user, project-ordering
//! (`project_sort_order`), task-tag, tag-vocabulary and tag-rule and hook data and chat
//! attachments are out of scope for v2. Each
//! table's mapping is documented on its
//! function in `write.rs`; the pure rules are in `rows.rs`.

mod chat;
pub mod claude_history;
mod primaries;
mod rows;
mod schedule;
mod summary;
pub mod v1;
pub mod vibe_kanban;
mod write;

use std::path::Path;

use anyhow::Context;
use ot_store::Store;
use sqlx::postgres::PgConnectOptions;

pub use primaries::Checkouts;
pub use summary::{Summary, TableSummary};
pub use write::{import, import_with};

/// Read v1 through `v1` (read-only) and import it into the SQLite file at `db`, creating and
/// migrating the file if needed.
pub async fn import_v1(db: &Path, v1: PgConnectOptions) -> anyhow::Result<Summary> {
    let pool = v1::connect_read_only(v1).await?;
    let snapshot = v1::read(&pool).await?;
    pool.close().await;
    let store = Store::open(db)
        .await
        .with_context(|| format!("cannot open {}", db.display()))?;
    import(&store, &snapshot).await
}
