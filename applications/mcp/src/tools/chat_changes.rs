//! Per-repository chat tools (OT plan a2a61f62): get_chat_changes and rewind_chat_preview. Rewinding
//! itself is not offered: it discards work, and `otd` keeps `chat.rewind` for the user.

use std::fmt::Write as _;
use std::sync::Arc;

use ot_client::domain::ChatTurnId;
use ot_client::{ChangesBase, ChatChanges, DiffLineKind, FileChangeKind, OtApiClient};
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
             cannot run now. The rewind itself is done by the user, from the app or `ot thread \
             rewind`. chat is the chat's id or link; turnId is a turn id from get_chat or the chat \
             in the app.",
            rewind_chat_preview,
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
    let changes = shared.client().await?.chat_changes(chat, base).await?;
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
    Ok(Outcome::new(text, to_json(&preview)?))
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
            "repositoryId": id, "path": "/w", "name": "api", "branch": "b", "ahead": 0,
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
