//! Snapshots of a chat's repositories at each turn start (OT plan a2a61f62, decision 16): what
//! `chat.rewind` restores. Every target checkout, and every initialised submodule working tree
//! inside one as a repository of its own (decision 6), is captured as a commit under
//! `refs/openthrottle/snapshots/<chat>/<turn>` by [`ot_git::snapshot`], and a row in
//! `chat_turn_snapshots` says what was captured. The last [`SNAPSHOT_TURNS_KEPT`] turns' snapshots
//! of a chat are kept. Taking them never fails a turn: a repository that could not be captured is a
//! warning naming it, and that turn simply has no snapshot for it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::Instrument as _;

use ot_git::Git;
use ot_store::domain::{
    Chat, ChatId, ChatTurn, ChatTurnId, Checkout, CheckoutId, RepositoryId, UnixMillis,
};
use ot_store::{Store, TurnSnapshot};
use tokio_util::sync::CancellationToken;

/// How many turns' snapshots a chat keeps (decision 16).
pub const SNAPSHOT_TURNS_KEPT: usize = 50;

/// How long one repository's snapshot may take before it is given up on.
pub const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(30);

/// The ref prefix of all of a chat's snapshots, ending in `/`.
#[must_use]
pub fn snapshot_prefix(chat: ChatId) -> String {
    format!("refs/openthrottle/snapshots/{chat}/")
}

/// The ref of the snapshot taken at `label` (a turn id, or `rewind-<id>`) in a chat.
#[must_use]
pub fn snapshot_ref(chat: ChatId, label: &str) -> String {
    format!("{}{label}", snapshot_prefix(chat))
}

/// The ref of the end-of-turn snapshot of a turn (OT plan a2a61f62): beside the turn-start ref,
/// never under it, since a ref cannot be both a file and a folder.
#[must_use]
pub fn end_snapshot_ref(chat: ChatId, turn: ChatTurnId) -> String {
    snapshot_ref(chat, &format!("{turn}-end"))
}

/// One repository to capture.
#[derive(Clone, Debug)]
struct Repo {
    checkout_id: Option<CheckoutId>,
    repository_id: RepositoryId,
    path: PathBuf,
    name: String,
}

/// The working trees a turn captures: each target checkout, then its checked-out submodules.
async fn repos_of(
    store: &Store,
    git: &Git,
    turn: &ChatTurn,
    cancel: &CancellationToken,
    warnings: &mut Vec<String>,
) -> Result<Vec<Repo>, ot_store::StoreError> {
    let registered = store.list_checkouts(None).await?;
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut repos = Vec::new();
    for id in &turn.targets {
        let Some(checkout) = store.get_checkout(*id).await? else {
            continue;
        };
        let dir = PathBuf::from(&checkout.path);
        if !dir.is_dir() {
            warnings.push(format!(
                "{} is missing, so this turn has no snapshot of it",
                checkout.path
            ));
            continue;
        }
        // A folder that is not in a git repository has nothing to snapshot, and says nothing.
        if !matches!(ot_git::toplevel(git, &dir, cancel).await, Ok(Some(_))) {
            continue;
        }
        if seen.insert(dir.clone()) {
            repos.push(Repo {
                checkout_id: Some(checkout.id),
                repository_id: checkout.repository_id,
                name: checkout.display_name.clone(),
                path: dir.clone(),
            });
        }
        for relative in ot_git::submodule_paths(git, &dir, cancel)
            .await
            .unwrap_or_default()
        {
            let path = dir.join(&relative);
            if !seen.insert(path.clone()) {
                continue;
            }
            let found: Option<&Checkout> = registered
                .iter()
                .find(|other| Path::new(&other.path) == path);
            repos.push(Repo {
                checkout_id: found.map(|c| c.id),
                repository_id: found.map_or(checkout.repository_id, |c| c.repository_id),
                name: relative.to_string_lossy().into_owned(),
                path,
            });
        }
    }
    Ok(repos)
}

/// Snapshot every repository of `turn` (a turn that is starting, its targets final), record the
/// rows, and prune the chat to its last `keep` turns. Returns the warnings to show: one per
/// repository that could not be captured, naming it. `Err` is only for the store failing.
pub async fn snapshot_turn(
    store: &Store,
    git: &Git,
    chat: &Chat,
    turn: &ChatTurn,
    keep: usize,
    cancel: &CancellationToken,
) -> Result<Vec<String>, ot_store::StoreError> {
    let mut warnings = Vec::new();
    let repos = repos_of(store, git, turn, cancel, &mut warnings).await?;
    let ref_name = snapshot_ref(chat.id, &turn.id.to_string());
    let mut tasks = Vec::with_capacity(repos.len());
    for repo in &repos {
        let (git, path, ref_name, cancel) = (
            git.clone(),
            repo.path.clone(),
            ref_name.clone(),
            cancel.clone(),
        );
        // In the caller's span, so the turn's trace holds these git calls.
        tasks.push(tokio::spawn(
            async move {
                tokio::time::timeout(
                    SNAPSHOT_TIMEOUT,
                    ot_git::snapshot(&git, &path, &ref_name, &cancel),
                )
                .await
            }
            .in_current_span(),
        ));
    }
    let mut rows = Vec::new();
    for (repo, task) in repos.iter().zip(tasks) {
        let outcome = match task.await {
            Ok(Ok(Ok(snap))) => Ok(snap),
            Ok(Ok(Err(ot_git::GitError::Cancelled))) => continue,
            Ok(Ok(Err(err))) => Err(err.to_string()),
            Ok(Err(_)) => Err(format!(
                "it took longer than {} seconds",
                SNAPSHOT_TIMEOUT.as_secs()
            )),
            Err(err) => Err(err.to_string()),
        };
        match outcome {
            Ok(snap) => rows.push(TurnSnapshot {
                turn_id: turn.id,
                chat_id: chat.id,
                checkout_id: repo.checkout_id,
                repository_id: repo.repository_id,
                path: repo.path.to_string_lossy().into_owned(),
                ref_name: ref_name.clone(),
                commit_sha: snap.commit,
                head_sha: snap.head,
                branch: snap.branch,
                created_at: UnixMillis::now(),
                end_ref_name: None,
                end_commit_sha: None,
            }),
            Err(why) => warnings.push(format!(
                "could not snapshot {} ({}); this turn has no snapshot of it: {why}",
                repo.name,
                repo.path.display()
            )),
        }
    }
    if !rows.is_empty() {
        store.record_turn_snapshots(&rows).await?;
        prune_chat_snapshots(store, git, chat.id, keep, cancel).await?;
    }
    Ok(warnings)
}

/// Snapshot, as `turn` settles, every repository the turn has a start snapshot of, and record
/// each as the row's end-of-turn snapshot (OT plan a2a61f62). A rewind preview measures the
/// changes made outside the chat against the newest of these, so the agent's own edits of the turn
/// are not reported. Never fails the turn: what cannot be captured is logged, and that repository
/// keeps no end snapshot (the preview then measures against the turn-start one).
pub async fn snapshot_turn_end(
    store: &Store,
    git: &Git,
    turn: &ChatTurn,
    cancel: &CancellationToken,
) {
    let starts = match store.turn_snapshots(turn.id).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(%err, turn = %turn.id, "could not read the turn's snapshots");
            return;
        }
    };
    if starts.is_empty() {
        return;
    }
    let ref_name = end_snapshot_ref(turn.chat_id, turn.id);
    let mut tasks = Vec::with_capacity(starts.len());
    for row in &starts {
        let (git, path, ref_name, cancel) = (
            git.clone(),
            PathBuf::from(&row.path),
            ref_name.clone(),
            cancel.clone(),
        );
        // In the caller's span, so the turn's trace holds these git calls.
        tasks.push(tokio::spawn(
            async move {
                tokio::time::timeout(
                    SNAPSHOT_TIMEOUT,
                    ot_git::snapshot(&git, &path, &ref_name, &cancel),
                )
                .await
            }
            .in_current_span(),
        ));
    }
    let mut ends = Vec::new();
    for (row, task) in starts.iter().zip(tasks) {
        match task.await {
            Ok(Ok(Ok(snap))) => ends.push((row.path.clone(), ref_name.clone(), snap.commit)),
            Ok(Ok(Err(err))) => {
                tracing::warn!(%err, path = %row.path, turn = %turn.id, "could not take an end-of-turn snapshot");
            }
            Ok(Err(_)) => {
                tracing::warn!(path = %row.path, turn = %turn.id, "an end-of-turn snapshot timed out");
            }
            Err(err) => {
                tracing::warn!(%err, path = %row.path, turn = %turn.id, "an end-of-turn snapshot failed");
            }
        }
    }
    if ends.is_empty() {
        return;
    }
    if let Err(err) = store.record_turn_end_snapshots(turn.id, &ends).await {
        tracing::warn!(%err, turn = %turn.id, "could not record the turn's end snapshots");
        // No row knows these refs, so nothing would ever delete them.
        for (path, ref_name, _) in &ends {
            let _ =
                ot_git::delete_refs(git, Path::new(path), std::slice::from_ref(ref_name), cancel)
                    .await;
        }
    }
}

/// Keep only the newest `keep` turns' snapshots of a chat: rows and refs of older ones go. A ref
/// that cannot be deleted is logged; its row is gone either way.
pub async fn prune_chat_snapshots(
    store: &Store,
    git: &Git,
    chat: ChatId,
    keep: usize,
    cancel: &CancellationToken,
) -> Result<(), ot_store::StoreError> {
    let stale = store.prune_turn_snapshots(chat, keep).await?;
    delete_snapshot_refs_of(git, &stale, cancel).await;
    Ok(())
}

/// Delete the refs of snapshot rows that were taken out of the store, each in its own repository.
/// Best effort: a repository that is gone has no refs to delete.
pub async fn delete_snapshot_refs_of(git: &Git, rows: &[TurnSnapshot], cancel: &CancellationToken) {
    let mut by_path: Vec<(&str, Vec<String>)> = Vec::new();
    for row in rows {
        match by_path.iter_mut().find(|(path, _)| *path == row.path) {
            Some((_, refs)) => refs.extend(row.refs()),
            None => by_path.push((&row.path, row.refs())),
        }
    }
    for (path, refs) in by_path {
        let dir = Path::new(path);
        if !dir.is_dir() {
            continue;
        }
        if let Err(err) = ot_git::delete_refs(git, dir, &refs, cancel).await {
            tracing::warn!(%err, path, "could not delete snapshot refs");
        }
    }
}

/// A worktree is going away: take its snapshot rows (and its submodules') out of the store and
/// delete their refs from `primary`, the repository the worktree's refs live in (OT plan a2a61f62,
/// decision 16). Best effort, logged.
pub async fn discard_worktree_snapshots(
    store: &Store,
    git: &Git,
    worktree: &str,
    primary: &Path,
    cancel: &CancellationToken,
) {
    let rows = match store.take_snapshots_under(worktree).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(%err, worktree, "could not remove a worktree's snapshot rows");
            return;
        }
    };
    let refs: Vec<String> = rows
        .iter()
        .filter(|row| row.path == worktree)
        .flat_map(TurnSnapshot::refs)
        .collect();
    if refs.is_empty() || !primary.is_dir() {
        return;
    }
    if let Err(err) = ot_git::delete_refs(git, primary, &refs, cancel).await {
        tracing::warn!(%err, worktree, "could not delete a worktree's snapshot refs");
    }
}
