//! Per-repository chat tools (OT plan a2a61f62): get_chat_changes, rewind_chat_preview and
//! rewind_chat. A rewind discards work, so `rewind_chat` runs only with the token of a preview
//! taken just before: the token is a digest of what the preview showed, checked against a fresh
//! preview, so an agent can only rewind to a point it has seen and that has not changed since.

use std::fmt::Write as _;
use std::sync::Arc;

use ot_client::domain::ChatTurnId;
use ot_client::{
    ChangesBase, ChatChanges, DiffLineKind, FileChangeKind, OtApiClient, RewindConfirm,
    RewindPreview,
};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use super::chats::chat_id;
use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, id, to_json, tool};

/// Hunk lines `get_chat_changes` returns unless told otherwise, and the most it may be told.
const LINES_DEFAULT: usize = 400;
const LINES_MAX: usize = 5000;

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<Changes, _, _>(
            "get_chat_changes",
            "What a chat changed, one group per repository checkout it works in (a checked-out \
             submodule is a group of its own): name, path, branch, upstream, ahead, behind, \
             pullRequest, error (git could not read that checkout) and files (path, kind, binary, \
             additions, deletions). base is \"mergeBase\" (default: the branch against the \
             repository's default branch) or \"head\" (only what is uncommitted). Hunks are left \
             out unless includeHunks is true; then they are returned as lines prefixed with ' ', \
             '+' or '-', at most maxLines in all (default 400, at most 5000), and truncated says \
             when some were cut. chat is the chat's id or its openthrottle://chat/<uuid> link.",
            get_chat_changes,
        ),
        tool::<Preview, _, _>(
            "rewind_chat_preview",
            "Read what rewinding a chat to a turn would do, changing nothing: for each repository \
             the turn captured, the files that would change, the commits that would be dropped, \
             whether its remote branch holds them (remoteHasDroppedCommits), whether it is a \
             primary checkout and what changed there outside the chat. blocked says why a rewind \
             cannot run now. Returns a rewindToken for rewind_chat. chat is the chat's id or \
             link; turnId is a turn id from get_chat or the chat in the app.",
            rewind_chat_preview,
        ),
        tool::<Rewind, _, _>(
            "rewind_chat",
            "Rewind a chat's repositories to the state before a turn, all or none; this discards \
             the work done since, so use it only when the user asked for it. Call \
             rewind_chat_preview first and pass its rewindToken: the rewind runs only when a \
             fresh preview still matches it, otherwise preview again. Set dropPushedCommits when \
             a remote branch holds commits the rewind drops locally (the remote is never \
             changed) and primaryCheckouts when a primary checkout is rewound with the changes \
             made there outside the chat; both are listed in the preview. The result carries \
             markerTurnId: rewinding to that turn undoes the rewind.",
            rewind_chat,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Changes {
    /// The chat's id or its openthrottle://chat/<uuid> link.
    chat_id: String,
    /// "mergeBase" (default) or "head".
    #[serde(default)]
    base: Option<String>,
    /// Include the hunks (default false: files and counts only).
    #[serde(default)]
    include_hunks: Option<bool>,
    /// With includeHunks: the most hunk lines in all, 1 to 5000 (default 400).
    #[serde(default)]
    max_lines: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Preview {
    /// The chat's id or its openthrottle://chat/<uuid> link.
    chat_id: String,
    /// The turn to go back to: the repositories return to the state before it ran.
    turn_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Rewind {
    /// The chat's id or its openthrottle://chat/<uuid> link.
    chat_id: String,
    /// The turn to go back to: the one `rewindToken` was issued for.
    turn_id: String,
    /// The `rewindToken` of `rewind_chat_preview` for this chat and turn.
    rewind_token: String,
    /// Agree to drop commits a remote branch holds (the remote is not changed).
    #[serde(default)]
    drop_pushed_commits: bool,
    /// Agree to rewind primary checkouts, with the changes made there outside the chat.
    #[serde(default)]
    primary_checkouts: bool,
}

/// A digest (FNV-1a, 64 bits, hex) of what a preview shows: the turn and, per repository, its
/// path, counts, outside changes and problem. The same state gives the same token.
fn rewind_token(chat: impl std::fmt::Display, preview: &RewindPreview) -> String {
    let shown = json!({
        "chat": chat.to_string(),
        "turn": preview.turn_id,
        "blocked": preview.blocked,
        "repos": preview.repos.iter().map(|repo| json!([
            repo.path, repo.files_changed, repo.commits_dropped, repo.outside_changes,
            repo.problem, repo.has_snapshot,
        ])).collect::<Vec<_>>(),
    });
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in shown.to_string().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn base(value: Option<&str>) -> Result<Option<ChangesBase>, ToolError> {
    match value.map(|base| base.trim().to_ascii_lowercase().replace(['-', '_'], "")) {
        None => Ok(None),
        Some(base) if base.is_empty() || base == "mergebase" => Ok(Some(ChangesBase::MergeBase)),
        Some(base) if base == "head" => Ok(Some(ChangesBase::Head)),
        Some(_) => Err(ToolError::new(
            "unknown base: use \"mergeBase\" or \"head\"".to_owned(),
        )),
    }
}

const fn kind_letter(kind: FileChangeKind) -> char {
    match kind {
        FileChangeKind::Added => 'A',
        FileChangeKind::Modified => 'M',
        FileChangeKind::Deleted => 'D',
        FileChangeKind::Renamed => 'R',
        FileChangeKind::Copied => 'C',
        FileChangeKind::TypeChanged => 'T',
    }
}

/// The groups as the tool returns them (hunks only with `max_lines`, cut at that many lines in
/// all), and the same as text.
fn shape(changes: &ChatChanges, hunks: Option<usize>) -> Result<(Value, String), ToolError> {
    let mut left = hunks.unwrap_or(0);
    let mut total = 0usize;
    let mut shown = 0usize;
    let mut text = String::new();
    let mut groups = Vec::new();
    for group in &changes.groups {
        let branch = group.branch.as_deref().unwrap_or("(detached)");
        let _ = writeln!(
            text,
            "{} [{branch}] ahead {} behind {}  {}",
            group.name, group.ahead, group.behind, group.path
        );
        if let Some(error) = &group.error {
            let _ = writeln!(text, "  error: {error}");
        } else if group.diff.files.is_empty() {
            text.push_str("  no changes\n");
        }
        let mut files = Vec::new();
        for file in &group.diff.files {
            let _ = writeln!(
                text,
                "  {} {}  +{} -{}{}",
                kind_letter(file.kind),
                file.path,
                file.additions,
                file.deletions,
                if file.binary { " (binary)" } else { "" }
            );
            let mut entry = json!({
                "path": file.path,
                "originalPath": file.original_path,
                "kind": to_json(&file.kind)?,
                "binary": file.binary,
                "submodule": file.submodule,
                "additions": file.additions,
                "deletions": file.deletions,
            });
            if hunks.is_some() {
                let mut out = Vec::new();
                for hunk in &file.hunks {
                    total += hunk.lines.len();
                    if left == 0 {
                        continue;
                    }
                    let take = hunk.lines.len().min(left);
                    left -= take;
                    shown += take;
                    let _ = writeln!(text, "    {}", hunk.header);
                    let lines: Vec<String> = hunk
                        .lines
                        .iter()
                        .take(take)
                        .map(|line| {
                            let marker = match line.kind {
                                DiffLineKind::Context => ' ',
                                DiffLineKind::Added => '+',
                                DiffLineKind::Removed => '-',
                            };
                            format!("{marker}{}", line.text)
                        })
                        .collect();
                    for line in &lines {
                        let _ = writeln!(text, "    {line}");
                    }
                    out.push(json!({ "header": hunk.header, "lines": lines }));
                }
                entry["hunks"] = Value::Array(out);
            }
            files.push(entry);
        }
        groups.push(json!({
            "repositoryId": group.repository_id,
            "checkoutId": group.checkout_id,
            "name": group.name,
            "path": group.path,
            "branch": group.branch,
            "upstream": group.upstream,
            "ahead": group.ahead,
            "behind": group.behind,
            "isSubmodule": group.is_submodule,
            "pullRequest": to_json(&group.pull_request)?,
            "error": group.error,
            "diffTruncated": group.diff.truncated,
            "note": group.diff.note,
            "files": files,
        }));
    }
    let truncated = hunks.is_some() && total > shown;
    if truncated {
        let _ = writeln!(
            text,
            "(truncated: {shown} of {total} hunk lines shown; raise maxLines or read the files)"
        );
    }
    if changes.groups.is_empty() {
        text.push_str("No repositories.\n");
    }
    Ok((
        json!({
            "groups": groups,
            "truncated": truncated,
            "hunkLines": { "shown": shown, "total": total },
        }),
        text,
    ))
}

async fn get_chat_changes(shared: Arc<Shared>, args: Changes) -> ToolResult {
    let chat = chat_id(&args.chat_id)?;
    let base = base(args.base.as_deref())?;
    let hunks = args.include_hunks.unwrap_or(false).then(|| {
        args.max_lines
            .map_or(LINES_DEFAULT, |lines| (lines as usize).clamp(1, LINES_MAX))
    });
    let changes = shared
        .client()
        .await?
        .chat_changes(chat, base, None)
        .await?;
    let (data, text) = shape(&changes, hunks)?;
    Ok(Outcome::new(text, data))
}

async fn rewind_chat_preview(shared: Arc<Shared>, args: Preview) -> ToolResult {
    let chat = chat_id(&args.chat_id)?;
    let turn: ChatTurnId = id("turnId", &args.turn_id)?;
    let preview = shared
        .client()
        .await?
        .chat_rewind_preview(chat, turn)
        .await?;
    let mut text = format!("Rewind to before turn {}:\n", preview.turn_id);
    for repo in &preview.repos {
        let _ = writeln!(
            text,
            "- {}{} {}: {} file(s) changed, {} commit(s) dropped{}{}",
            repo.name,
            if repo.is_primary_checkout {
                " [primary checkout]"
            } else {
                ""
            },
            repo.path,
            repo.files_changed,
            repo.commits_dropped,
            if repo.remote_has_dropped_commits {
                ", remote holds them"
            } else {
                ""
            },
            repo.problem
                .as_deref()
                .map(|p| format!(" (problem: {p})"))
                .unwrap_or_default(),
        );
    }
    if let Some(note) = &preview.note {
        let _ = writeln!(text, "Note: {note}");
    }
    if let Some(blocked) = &preview.blocked {
        let _ = writeln!(text, "BLOCKED: {blocked}");
    }
    let token = rewind_token(chat, &preview);
    let _ = writeln!(text, "rewindToken: {token}");
    let mut data = to_json(&preview)?;
    data["rewindToken"] = Value::String(token);
    Ok(Outcome::new(text, data))
}

async fn rewind_chat(shared: Arc<Shared>, args: Rewind) -> ToolResult {
    let chat = chat_id(&args.chat_id)?;
    let turn: ChatTurnId = id("turnId", &args.turn_id)?;
    let client = shared.client().await?;
    let preview = client.chat_rewind_preview(chat, turn).await?;
    if rewind_token(chat, &preview) != args.rewind_token.trim() {
        return Err(ToolError::new(
            "rewindToken does not match: call rewind_chat_preview for this chat and turn again \
             (what a rewind would change has moved since the preview) and pass its token"
                .to_owned(),
        ));
    }
    let confirm = RewindConfirm {
        drop_pushed_commits: args.drop_pushed_commits,
        primary_checkouts: args.primary_checkouts,
    };
    let result = client.chat_rewind(chat, turn, confirm).await?;
    let mut text = String::new();
    for repo in &result.repos {
        let _ = writeln!(
            text,
            "- {} {}{}",
            if repo.restored {
                "restored"
            } else {
                "NOT restored"
            },
            repo.path,
            repo.error
                .as_deref()
                .map(|e| format!(": {e}"))
                .unwrap_or_default(),
        );
    }
    if result.applied {
        text.push_str("Rewound.");
        if let Some(marker) = result.marker_turn_id {
            let _ = write!(text, " To undo, rewind to turn {marker}.");
        }
        text.push('\n');
    } else {
        text.push_str("NOT applied.");
        if let Some(message) = &result.message {
            let _ = write!(text, " {message}");
        }
        text.push('\n');
    }
    if result.undo_failed {
        text.push_str("UNDO FAILED: some repositories are rewound and some are not.\n");
    }
    Ok(Outcome::new(text, to_json(&result)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(lines: usize) -> anyhow::Result<ChatChanges> {
        let id = "01a2344c-9c46-7d8e-8b63-3a266532109f";
        let hunk_lines: Vec<Value> = (0..lines)
            .map(|n| json!({ "kind": "added", "text": format!("l{n}"), "noNewlineAtEof": false }))
            .collect();
        Ok(serde_json::from_value(json!({ "groups": [{
            "repositoryId": id, "path": ot_platform::abs!("/w"), "name": "api", "branch": "b", "ahead": 0,
            "behind": 0, "isSubmodule": false,
            "diff": { "baseRef": "x", "truncated": false, "files": [{
                "path": "a.rs", "kind": "modified", "binary": false, "additions": lines,
                "deletions": 0, "submodule": false,
                "hunks": [{ "oldStart": 1, "oldLines": 0, "newStart": 1, "newLines": lines,
                            "header": "@@ h @@", "lines": hunk_lines }],
            }]},
        }]}))?)
    }

    #[test]
    fn hunks_are_left_out_unless_asked_for() -> anyhow::Result<()> {
        let (data, text) = shape(&changes(3)?, None).map_err(|e| anyhow::anyhow!("{e}"))?;
        assert!(data["groups"][0]["files"][0].get("hunks").is_none());
        assert_eq!(data["truncated"], false);
        assert!(
            text.contains("M a.rs  +3 -0") && !text.contains("@@"),
            "{text}"
        );
        Ok(())
    }

    #[test]
    fn hunk_lines_are_capped_and_the_cut_is_reported() -> anyhow::Result<()> {
        let (data, text) = shape(&changes(10)?, Some(4)).map_err(|e| anyhow::anyhow!("{e}"))?;
        let lines = &data["groups"][0]["files"][0]["hunks"][0]["lines"];
        assert_eq!(lines.as_array().map(Vec::len), Some(4));
        assert_eq!(lines[0], "+l0");
        assert_eq!(data["truncated"], true);
        assert_eq!(data["hunkLines"], json!({ "shown": 4, "total": 10 }));
        assert!(text.contains("truncated: 4 of 10"), "{text}");
        let (whole, _) = shape(&changes(10)?, Some(400)).map_err(|e| anyhow::anyhow!("{e}"))?;
        assert_eq!(whole["truncated"], false);
        Ok(())
    }

    #[test]
    fn a_base_is_merge_base_or_head() {
        assert!(matches!(base(None), Ok(None)));
        assert!(matches!(
            base(Some("mergeBase")),
            Ok(Some(ChangesBase::MergeBase))
        ));
        assert!(matches!(
            base(Some("merge-base")),
            Ok(Some(ChangesBase::MergeBase))
        ));
        assert!(matches!(base(Some("HEAD")), Ok(Some(ChangesBase::Head))));
        assert!(base(Some("main")).is_err());
    }
}
