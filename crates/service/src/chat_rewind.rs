//! `chat.rewindPreview` and `chat.rewind` (OT plan a2a61f62, decisions 16 to 19): put every
//! repository of a chat back to the state a turn started from.
//!
//! The snapshots come from `ot_chat::snapshots` (one commit per repository per turn start, rows in
//! `chat_turn_snapshots`). A rewind is all or none: it first takes a safety snapshot of every
//! repository's current state under `refs/openthrottle/snapshots/<chat>/rewind-<marker turn id>`,
//! then restores repository by repository; when one fails, those already restored are put back
//! from their safety snapshots. On success the safety snapshots are recorded against the rewind's
//! marker turn, so rewinding to that turn undoes the rewind. Nothing is ever pushed, and the
//! transcript keeps every turn: the rewind appends a marker turn and leaves the agent a one-time
//! note for its next prompt.

use std::path::Path;
use std::time::Duration;

use ot_api::domain::{ChatId, ChatTurn, ChatTurnId, CheckoutKind, UnixMillis};
use ot_api::{
    ApiError, Conflict, RewindConfirm, RewindPreview, RewindRepo, RewindResult, RewoundRepo,
    RpcResult,
};
use ot_chat::snapshots::{
    SNAPSHOT_TIMEOUT, SNAPSHOT_TURNS_KEPT, delete_snapshot_refs_of, end_snapshot_ref,
    prune_chat_snapshots, snapshot_ref,
};
use ot_git::{Git, GitError, Snapshot};
use ot_store::TurnSnapshot;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::rpc::store_error;

/// How long restoring one repository may take.
const RESTORE_TIMEOUT: Duration = Duration::from_secs(120);

/// The sentence added to a preview when the remote holds commits the rewind drops.
const PUSH_NOTE: &str = "The remote is not changed: a rewind never pushes or force-pushes. A later \
    chat.push of a repository whose remote branch has the dropped commits will be rejected as a \
    non-fast-forward.";

/// One repository of a rewind, as inspected.
struct Inspected {
    row: TurnSnapshot,
    repo: RewindRepo,
    snapshot: Option<Snapshot>,
}

fn invalid<T>(why: impl Into<String>) -> RpcResult<T> {
    Err(ApiError::Invalid(why.into()).into())
}

fn leaf(path: &str) -> String {
    Path::new(path).file_name().map_or_else(
        || path.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

async fn timed<T>(
    limit: Duration,
    what: &str,
    work: impl Future<Output = Result<T, GitError>>,
) -> Result<T, String> {
    match tokio::time::timeout(limit, work).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err(format!(
            "{what} took longer than {} seconds",
            limit.as_secs()
        )),
    }
}

impl Service {
    async fn rewind_turn(&self, chat_id: ChatId, turn_id: ChatTurnId) -> RpcResult<ChatTurn> {
        let chat = self
            .store
            .get_chat(chat_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("chat {chat_id}")))?;
        crate::rpc::refuse_native(&chat)?;
        let turn = self
            .store
            .get_chat_turn(turn_id)
            .await
            .map_err(store_error)?
            .filter(|turn| turn.chat_id == chat_id)
            .ok_or_else(|| ApiError::NotFound(format!("turn {turn_id}")))?;
        Ok(turn)
    }

    /// Read every repository the turn captured: where it stands against its snapshot.
    async fn inspect_rewind(
        &self,
        git: &Git,
        chat_id: ChatId,
        rows: Vec<TurnSnapshot>,
    ) -> RpcResult<Vec<Inspected>> {
        let cancel = CancellationToken::new();
        let newest = self
            .store
            .chat_snapshots(chat_id)
            .await
            .map_err(store_error)?;
        let mut done: Vec<Inspected> = Vec::with_capacity(rows.len());
        for row in rows {
            let checkout = match row.checkout_id {
                Some(id) => self.store.get_checkout(id).await.map_err(store_error)?,
                None => None,
            };
            let name = match self
                .store
                .get_repository(row.repository_id)
                .await
                .map_err(store_error)?
            {
                Some(repository) if checkout.is_some() => repository.name,
                _ => leaf(&row.path),
            };
            // A repository inside another row's working tree (a submodule) is as much a primary
            // checkout as the one that holds it.
            let parent = done
                .iter()
                .filter(|other| {
                    Path::new(&row.path).starts_with(&other.row.path) && other.row.path != row.path
                })
                .max_by_key(|other| other.row.path.len());
            let is_primary_checkout = match parent {
                Some(parent) => parent.repo.is_primary_checkout,
                None => checkout
                    .as_ref()
                    .is_some_and(|c| c.kind == CheckoutKind::Primary),
            };
            let mut repo = RewindRepo {
                checkout_id: row.checkout_id,
                repository_id: row.repository_id,
                path: row.path.clone(),
                name,
                is_primary_checkout,
                has_snapshot: false,
                files_changed: 0,
                commits_dropped: 0,
                unpushed_only: false,
                remote_has_dropped_commits: false,
                outside_changes: Vec::new(),
                problem: None,
            };
            let dir = Path::new(&row.path);
            let mut snapshot = None;
            if !dir.is_dir() {
                repo.problem = Some("its folder is gone".to_owned());
            } else {
                match ot_git::read_snapshot(git, dir, &row.ref_name, &cancel).await {
                    Ok(Some(snap)) if snap.commit == row.commit_sha => {
                        repo.has_snapshot = true;
                        snapshot = Some(snap);
                    }
                    Ok(_) => {
                        repo.problem =
                            Some("its snapshot is no longer in the repository".to_owned());
                    }
                    Err(err) => repo.problem = Some(err.to_string()),
                }
            }
            if let Some(snap) = &snapshot {
                match self
                    .measure(
                        git,
                        dir,
                        snap,
                        is_primary_checkout,
                        &row,
                        &newest,
                        &mut repo,
                    )
                    .await
                {
                    Ok(()) => {}
                    Err(why) => repo.problem = Some(why),
                }
            }
            done.push(Inspected {
                row,
                repo,
                snapshot,
            });
        }
        Ok(done)
    }

    /// Fill in the counts of one repository against its snapshot; an `Err` is its `problem`.
    #[allow(clippy::too_many_arguments)]
    async fn measure(
        &self,
        git: &Git,
        dir: &Path,
        snap: &Snapshot,
        is_primary: bool,
        row: &TurnSnapshot,
        newest: &[TurnSnapshot],
        repo: &mut RewindRepo,
    ) -> Result<(), String> {
        let cancel = CancellationToken::new();
        let current = ot_git::current_branch(git, dir, &cancel)
            .await
            .map_err(|err| err.to_string())?;
        if current != snap.branch {
            let name = |branch: &Option<String>| {
                branch
                    .as_deref()
                    .map_or_else(|| "a detached HEAD".to_owned(), |b| format!("branch {b}"))
            };
            return Err(format!(
                "it is on {} now, but the snapshot was taken on {}",
                name(&current),
                name(&snap.branch)
            ));
        }
        let changed = timed(
            SNAPSHOT_TIMEOUT,
            "reading the working tree",
            ot_git::files_changed(git, dir, snap, &cancel),
        )
        .await?;
        repo.files_changed = u32::try_from(changed.len()).unwrap_or(u32::MAX);
        let dropped = ot_git::dropped_commits(git, dir, snap, &cancel)
            .await
            .map_err(|err| err.to_string())?;
        repo.commits_dropped = dropped.dropped;
        repo.unpushed_only = dropped.dropped > 0 && dropped.unpushed == dropped.dropped;
        repo.remote_has_dropped_commits = dropped.on_upstream > 0;
        if is_primary && let Some(latest) = newest.iter().find(|other| other.path == row.path) {
            // Changes the chat's own snapshots do not account for: against the end-of-turn
            // snapshot of the chat's newest turn in this repository, so the agent's own edits
            // are not counted (OT plan a2a61f62). A turn without one (an older chat, a crash)
            // is measured against its turn-start snapshot.
            let baseline = match (&latest.end_ref_name, &latest.end_commit_sha) {
                (Some(ref_name), Some(commit)) => {
                    match ot_git::read_snapshot(git, dir, ref_name, &cancel).await {
                        Ok(Some(snap)) if &snap.commit == commit => Ok(Some(snap)),
                        _ => ot_git::read_snapshot(git, dir, &latest.ref_name, &cancel).await,
                    }
                }
                _ => ot_git::read_snapshot(git, dir, &latest.ref_name, &cancel).await,
            };
            if let Ok(Some(latest_snap)) = baseline
                && let Ok(paths) = timed(
                    SNAPSHOT_TIMEOUT,
                    "reading the working tree",
                    ot_git::files_changed(git, dir, &latest_snap, &cancel),
                )
                .await
            {
                repo.outside_changes = paths;
            }
        }
        Ok(())
    }

    /// Why a rewind cannot run, from what was inspected.
    async fn rewind_blocked(
        &self,
        chat_id: ChatId,
        seq: i64,
        inspected: &[Inspected],
    ) -> RpcResult<Option<String>> {
        if self
            .store
            .chat_has_open_turn(chat_id)
            .await
            .map_err(store_error)?
        {
            return Ok(Some(
                "a turn of this chat is queued or running: wait for it or cancel it first"
                    .to_owned(),
            ));
        }
        if inspected.is_empty() {
            return Ok(Some(format!("turn {seq} has no snapshots to rewind to")));
        }
        let problems: Vec<String> = inspected
            .iter()
            .filter_map(|one| {
                one.repo
                    .problem
                    .as_ref()
                    .map(|why| format!("{}: {why}", one.repo.name))
            })
            .collect();
        Ok((!problems.is_empty()).then(|| problems.join("; ")))
    }

    /// `chat.rewindPreview`.
    pub(crate) async fn chat_rewind_preview(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
    ) -> RpcResult<RewindPreview> {
        let turn = self.rewind_turn(chat_id, turn_id).await?;
        let rows = self
            .store
            .turn_snapshots(turn_id)
            .await
            .map_err(store_error)?;
        let inspected = self.inspect_rewind(&Git::new("git"), chat_id, rows).await?;
        let blocked = self.rewind_blocked(chat_id, turn.seq, &inspected).await?;
        let note = inspected
            .iter()
            .any(|one| one.repo.remote_has_dropped_commits)
            .then(|| PUSH_NOTE.to_owned());
        Ok(RewindPreview {
            turn_id,
            repos: inspected.into_iter().map(|one| one.repo).collect(),
            blocked,
            note,
        })
    }

    /// `chat.rewind`.
    pub(crate) async fn chat_rewind(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        confirm: RewindConfirm,
    ) -> RpcResult<RewindResult> {
        let turn = self.rewind_turn(chat_id, turn_id).await?;
        let busy = || -> RpcResult<RewindResult> {
            Err(ApiError::Conflict(Conflict::ChatBusy { chat_id }).into())
        };
        if self
            .store
            .chat_has_open_turn(chat_id)
            .await
            .map_err(store_error)?
        {
            return busy();
        }
        let git = Git::new("git");
        let rows = self
            .store
            .turn_snapshots(turn_id)
            .await
            .map_err(store_error)?;
        let inspected = self.inspect_rewind(&git, chat_id, rows).await?;
        if let Some(why) = self.rewind_blocked(chat_id, turn.seq, &inspected).await? {
            return invalid(format!("cannot rewind to turn {}: {why}", turn.seq));
        }
        let names = |pick: &dyn Fn(&RewindRepo) -> bool| -> String {
            inspected
                .iter()
                .filter(|one| pick(&one.repo))
                .map(|one| one.repo.name.clone())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let pushed = names(&|repo| repo.remote_has_dropped_commits);
        if !pushed.is_empty() && !confirm.drop_pushed_commits {
            return invalid(format!(
                "the remote branch of {pushed} holds commits this rewind drops locally; the \
                 remote is not changed and a later push will be rejected as a non-fast-forward. \
                 Confirm with dropPushedCommits to go on"
            ));
        }
        let primary = names(&|repo| repo.is_primary_checkout);
        if !primary.is_empty() && !confirm.primary_checkouts {
            return invalid(format!(
                "{primary} is a primary checkout: rewinding it also discards changes made there \
                 outside this chat. Confirm with primaryCheckouts to go on"
            ));
        }

        // Safety snapshots of every repository as it is now; the rewind's own undo.
        let cancel = CancellationToken::new();
        let marker_id = ChatTurnId::new_v7();
        let safety_ref = snapshot_ref(chat_id, &format!("rewind-{marker_id}"));
        let mut safety: Vec<(TurnSnapshot, Snapshot)> = Vec::with_capacity(inspected.len());
        for one in &inspected {
            let dir = Path::new(&one.row.path);
            match timed(
                SNAPSHOT_TIMEOUT,
                "the safety snapshot",
                ot_git::snapshot(&git, dir, &safety_ref, &cancel),
            )
            .await
            {
                Ok(snap) => safety.push((
                    TurnSnapshot {
                        turn_id: marker_id,
                        chat_id,
                        checkout_id: one.row.checkout_id,
                        repository_id: one.row.repository_id,
                        path: one.row.path.clone(),
                        ref_name: safety_ref.clone(),
                        commit_sha: snap.commit.clone(),
                        head_sha: snap.head.clone(),
                        branch: snap.branch.clone(),
                        created_at: UnixMillis::now(),
                        end_ref_name: None,
                        end_commit_sha: None,
                    },
                    snap,
                )),
                Err(why) => {
                    let rows: Vec<TurnSnapshot> = safety.into_iter().map(|(row, _)| row).collect();
                    delete_snapshot_refs_of(&git, &rows, &cancel).await;
                    return invalid(format!(
                        "could not take a safety snapshot of {}, so nothing was rewound: {why}",
                        one.repo.name
                    ));
                }
            }
        }
        // A turn may have been queued while the snapshots were taken.
        if self
            .store
            .chat_has_open_turn(chat_id)
            .await
            .map_err(store_error)?
        {
            let rows: Vec<TurnSnapshot> = safety.into_iter().map(|(row, _)| row).collect();
            delete_snapshot_refs_of(&git, &rows, &cancel).await;
            return busy();
        }

        // Restore in order (a repository before the submodules in it); stop at the first failure.
        let mut results: Vec<RewoundRepo> = inspected
            .iter()
            .map(|one| RewoundRepo {
                path: one.row.path.clone(),
                restored: false,
                error: None,
            })
            .collect();
        let mut failure: Option<(usize, String)> = None;
        for (index, one) in inspected.iter().enumerate() {
            let Some(snap) = &one.snapshot else {
                continue;
            };
            let dir = Path::new(&one.row.path);
            match timed(
                RESTORE_TIMEOUT,
                "restoring",
                ot_git::restore(&git, dir, snap, &cancel),
            )
            .await
            {
                Ok(()) => {
                    results[index].restored = true;
                }
                Err(why) => {
                    failure = Some((index, why));
                    break;
                }
            }
        }

        let rows_of_safety = |safety: &[(TurnSnapshot, Snapshot)]| -> Vec<TurnSnapshot> {
            safety.iter().map(|(row, _)| row.clone()).collect()
        };

        if let Some((failed, why)) = failure {
            let name = inspected[failed].repo.name.clone();
            results[failed].error = Some(why.clone());
            // Put every repository the restore reached back, the failed one included (it may be
            // part way), newest first.
            let mut undo_errors: Vec<String> = Vec::new();
            for index in (0..=failed).rev() {
                let (row, snap) = &safety[index];
                let dir = Path::new(&row.path);
                match timed(
                    RESTORE_TIMEOUT,
                    "putting it back",
                    ot_git::restore(&git, dir, snap, &cancel),
                )
                .await
                {
                    Ok(()) => {
                        results[index].restored = false;
                        if index != failed {
                            results[index].error = Some(format!(
                                "restored, then put back because {name} could not be restored"
                            ));
                        }
                    }
                    Err(why) => {
                        undo_errors.push(format!("{}: {why}", inspected[index].repo.name));
                        results[index].error = Some(format!("could not be put back: {why}"));
                    }
                }
            }
            if undo_errors.is_empty() {
                delete_snapshot_refs_of(&git, &rows_of_safety(&safety), &cancel).await;
                return Ok(RewindResult {
                    repos: results,
                    marker_turn_id: None,
                    applied: false,
                    undo_failed: false,
                    message: Some(format!(
                        "could not restore {name}: {why}; every repository is as it was"
                    )),
                });
            }
            return Ok(RewindResult {
                repos: results,
                marker_turn_id: None,
                applied: false,
                undo_failed: true,
                message: Some(format!(
                    "could not restore {name}: {why}; and putting these back failed: {}. Some \
                     repositories are in the rewound state. Their state before the rewind is kept \
                     under {safety_ref}",
                    undo_errors.join("; ")
                )),
            });
        }

        // Success: the marker turn, the agent's note, the safety snapshots under the marker.
        let count = inspected.len();
        let text = format!(
            "Rewound {count} {} to before turn {}.",
            if count == 1 {
                "repository"
            } else {
                "repositories"
            },
            turn.seq
        );
        let note = format!(
            "The working trees were rewound to their state before turn {}; re-read files before \
             editing.",
            turn.seq
        );
        if let Err(err) = self
            .store
            .append_rewind_marker(chat_id, marker_id, &text, &note)
            .await
        {
            return Err(ApiError::Internal(format!(
                "the repositories were rewound but the marker turn could not be added ({err}); \
                 their state before the rewind is kept under {safety_ref}"
            ))
            .into());
        }
        let mut rows = rows_of_safety(&safety);
        // The restored tree is the new baseline for outside changes: the marker's end snapshot,
        // which the preview measures against as the chat's newest turn. Best effort: without
        // it the preview falls back to the safety snapshot.
        let end_ref = end_snapshot_ref(chat_id, marker_id);
        for row in &mut rows {
            match timed(
                SNAPSHOT_TIMEOUT,
                "the post-rewind snapshot",
                ot_git::snapshot(&git, Path::new(&row.path), &end_ref, &cancel),
            )
            .await
            {
                Ok(snap) => {
                    row.end_ref_name = Some(end_ref.clone());
                    row.end_commit_sha = Some(snap.commit);
                }
                Err(why) => {
                    tracing::warn!(%why, path = %row.path, "could not snapshot a rewound tree");
                }
            }
        }
        if let Err(err) = self.store.record_turn_snapshots(&rows).await {
            tracing::warn!(%err, chat = %chat_id, "could not record a rewind's safety snapshots");
        }
        if let Err(err) =
            prune_chat_snapshots(&self.store, &git, chat_id, SNAPSHOT_TURNS_KEPT, &cancel).await
        {
            tracing::warn!(%err, chat = %chat_id, "could not prune a chat's snapshots");
        }
        Ok(RewindResult {
            repos: results,
            marker_turn_id: Some(marker_id),
            applied: true,
            undo_failed: false,
            message: None,
        })
    }
}

impl Service {
    /// A chat was deleted: take its snapshot rows out of the store and delete their refs in every
    /// member repository. Best effort, logged: it never fails the delete.
    pub(crate) async fn discard_chat_snapshots(&self, chat_id: ChatId) {
        let rows = match self.store.take_chat_snapshots(chat_id).await {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, chat = %chat_id, "could not remove a deleted chat's snapshot rows");
                return;
            }
        };
        if rows.is_empty() {
            return;
        }
        let git = Git::new("git");
        ot_chat::snapshots::delete_snapshot_refs_of(&git, &rows, &CancellationToken::new()).await;
    }

    /// Discard the snapshots of chats deleted before deletion did so itself. Returns how many
    /// chats it cleaned.
    pub async fn sweep_deleted_chat_snapshots(&self) -> usize {
        let chats = match self.store.deleted_chats_with_snapshots().await {
            Ok(chats) => chats,
            Err(err) => {
                tracing::warn!(%err, "could not list deleted chats with snapshots");
                return 0;
            }
        };
        for chat in &chats {
            self.discard_chat_snapshots(*chat).await;
        }
        chats.len()
    }
}
