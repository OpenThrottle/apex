//! `ot thread changes` and `ot thread rewind` (OT plan a2a61f62): what a chat changed in each of
//! its repositories, and putting every repository back to the state before a turn.
//!
//! Thin clients over `chat.changes`, `chat.rewindPreview` and `chat.rewind`. A rewind always
//! prints its preview first; the two confirmations the daemon requires for pushed commits and for
//! primary checkouts are flags, and `--yes` never implies them.

use std::fmt::Write as _;
use std::io::{BufRead as _, IsTerminal as _, Write as _};

use anyhow::{Context, bail};
use clap::{Args as ClapArgs, ValueEnum};
use ot_client::domain::ChatTurnId;
use ot_client::{
    ChangesBase, ChatChanges, DiffLineKind, FileChangeKind, FileDiff, OtApiClient, RepoChanges,
    RewindConfirm, RewindPreview, RewindResult,
};
use serde_json::json;

use crate::daemon::{Where, connect};
use crate::thread::{chat_id, print_json};

/// Above this many hunk lines in all, `ot thread changes` prints files only unless `--patch` is
/// given.
const AUTO_PATCH_MAX_LINES: usize = 400;

/// What a chat's changes are measured against.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum Base {
    /// The branch against the repository's default branch (the default).
    MergeBase,
    /// Only what is uncommitted.
    Head,
}

impl From<Base> for ChangesBase {
    fn from(base: Base) -> Self {
        match base {
            Base::MergeBase => Self::MergeBase,
            Base::Head => Self::Head,
        }
    }
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ChangesArgs {
    #[command(flatten)]
    at: Where,
    /// The chat's id or its openthrottle://chat/<id> link.
    chat: String,
    /// What to measure against. Default: merge-base.
    #[arg(long, value_enum)]
    base: Option<Base>,
    /// Files only, with their added and removed line counts: no hunks.
    #[arg(long, conflicts_with = "patch")]
    stat: bool,
    /// Print every hunk, however long. By default hunks are printed when they total at most 400
    /// lines, else files only.
    #[arg(long)]
    patch: bool,
    /// The groups as one JSON object (hunks included).
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct RewindArgs {
    #[command(flatten)]
    at: Where,
    /// The chat's id or its openthrottle://chat/<id> link.
    chat: String,
    /// The turn to go back to: the repositories return to the state before it ran. A rewind
    /// marker's id undoes that rewind.
    turn: ChatTurnId,
    /// Print the preview and stop.
    #[arg(long)]
    dry_run: bool,
    /// Do not ask: rewind. Required when stdin is not a terminal. It does not imply
    /// --drop-pushed-commits or --primary-checkouts.
    #[arg(long)]
    yes: bool,
    /// Agree to drop commits a remote branch holds (the remote is never changed or pushed to).
    #[arg(long)]
    drop_pushed_commits: bool,
    /// Agree to rewind primary checkouts, with the changes made there outside the chat.
    #[arg(long)]
    primary_checkouts: bool,
    /// The preview and result as one JSON object.
    #[arg(long)]
    json: bool,
}

/// How much of a diff to print.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Detail {
    /// Files and counts.
    Stat,
    /// Files and every hunk.
    Patch,
}

/// Hunk lines in all, over every group.
fn hunk_lines(changes: &ChatChanges) -> usize {
    changes
        .groups
        .iter()
        .flat_map(|group| &group.diff.files)
        .flat_map(|file| &file.hunks)
        .map(|hunk| hunk.lines.len() + 1)
        .sum()
}

/// The detail to print: what was asked for, else patches while they stay short.
fn detail_for(args: &ChangesArgs, changes: &ChatChanges) -> (Detail, bool) {
    if args.stat {
        (Detail::Stat, false)
    } else if args.patch || hunk_lines(changes) <= AUTO_PATCH_MAX_LINES {
        (Detail::Patch, false)
    } else {
        (Detail::Stat, true)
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

fn file_line(file: &FileDiff) -> String {
    let name = match &file.original_path {
        Some(from) => format!("{from} -> {}", file.path),
        None => file.path.clone(),
    };
    let counts = if file.binary {
        "(binary)".to_owned()
    } else {
        format!("+{} -{}", file.additions, file.deletions)
    };
    format!(
        "  {} {name}  {counts}{}",
        kind_letter(file.kind),
        if file.submodule { " (submodule)" } else { "" }
    )
}

fn group_header(group: &RepoChanges) -> String {
    let branch = group.branch.as_deref().unwrap_or("(detached)");
    let mut head = format!(
        "{}{} [{branch}] ahead {} behind {}",
        if group.is_submodule {
            "  submodule "
        } else {
            ""
        },
        group.name,
        group.ahead,
        group.behind
    );
    if let Some(upstream) = &group.upstream {
        let _ = write!(head, " of {upstream}");
    }
    if let Some(number) = group.pull_request.as_ref().and_then(|pr| pr.number) {
        let _ = write!(head, "  PR #{number}");
    }
    head
}

/// A chat's changes as text. A group that failed shows its error; its (empty) diff is not listed.
pub(crate) fn render_changes(changes: &ChatChanges, detail: Detail) -> String {
    if changes.groups.is_empty() {
        return "No repositories.\n".to_owned();
    }
    let mut out = String::new();
    for group in &changes.groups {
        let _ = writeln!(out, "{}", group_header(group));
        let _ = writeln!(out, "  {}", group.path);
        if let Some(error) = &group.error {
            let _ = writeln!(out, "  error: {error}");
            out.push('\n');
            continue;
        }
        if group.diff.files.is_empty() {
            out.push_str("  no changes\n");
        }
        for file in &group.diff.files {
            let _ = writeln!(out, "{}", file_line(file));
            if detail == Detail::Patch {
                for hunk in &file.hunks {
                    let _ = writeln!(out, "    {}", hunk.header);
                    for line in &hunk.lines {
                        let marker = match line.kind {
                            DiffLineKind::Context => ' ',
                            DiffLineKind::Added => '+',
                            DiffLineKind::Removed => '-',
                        };
                        let _ = writeln!(out, "    {marker}{}", line.text);
                        if line.no_newline_at_eof {
                            out.push_str("    \\ No newline at end of file\n");
                        }
                    }
                }
            }
        }
        if group.diff.truncated {
            out.push_str("  (the daemon left out hunks or content for size)\n");
        }
        if let Some(note) = &group.diff.note {
            let _ = writeln!(out, "  note: {note}");
        }
        out.push('\n');
    }
    out
}

pub(crate) async fn changes(args: &ChangesArgs) -> anyhow::Result<u8> {
    let chat = chat_id(&args.chat)?;
    let client = connect(&args.at.socket()?).await?;
    let changes = client
        .chat_changes(chat, args.base.map(ChangesBase::from), None)
        .await?;
    if args.json {
        print_json(&serde_json::to_value(&changes)?)?;
        return Ok(0);
    }
    let (detail, shortened) = detail_for(args, &changes);
    print!("{}", render_changes(&changes, detail));
    if shortened {
        println!(
            "(hunks left out: {} lines; pass --patch to print them)",
            hunk_lines(&changes)
        );
    }
    Ok(0)
}

/// The confirmations a rewind needs: (pushed commits, primary checkouts).
pub(crate) fn needed_confirmations(preview: &RewindPreview) -> (bool, bool) {
    (
        preview
            .repos
            .iter()
            .any(|repo| repo.remote_has_dropped_commits),
        preview.repos.iter().any(|repo| repo.is_primary_checkout),
    )
}

/// A rewind preview as text.
pub(crate) fn render_preview(preview: &RewindPreview) -> String {
    let mut out = format!("Rewind to before turn {}\n", preview.turn_id);
    if preview.repos.is_empty() {
        out.push_str("  no repositories were captured for this turn\n");
    }
    for repo in &preview.repos {
        let _ = writeln!(
            out,
            "  {}{}  {}",
            repo.name,
            if repo.is_primary_checkout {
                " [primary checkout]"
            } else {
                ""
            },
            repo.path
        );
        let _ = writeln!(
            out,
            "    {} file(s) changed, {} commit(s) dropped{}",
            repo.files_changed,
            repo.commits_dropped,
            if repo.commits_dropped > 0 && repo.unpushed_only {
                " (all unpushed)"
            } else {
                ""
            }
        );
        if repo.remote_has_dropped_commits {
            out.push_str(
                "    WARNING: its remote branch holds commits this drops; needs --drop-pushed-commits\n",
            );
        }
        if !repo.has_snapshot {
            out.push_str("    WARNING: no snapshot: it cannot be restored\n");
        }
        if let Some(problem) = &repo.problem {
            let _ = writeln!(out, "    problem: {problem}");
        }
        if !repo.outside_changes.is_empty() {
            let _ = writeln!(
                out,
                "    changed outside this chat ({}), lost by a rewind:",
                repo.outside_changes.len()
            );
            for path in &repo.outside_changes {
                let _ = writeln!(out, "      {path}");
            }
        }
    }
    let (pushed, primary) = needed_confirmations(preview);
    if primary {
        out.push_str("Needs --primary-checkouts: a primary checkout is involved.\n");
    }
    if pushed {
        out.push_str("Needs --drop-pushed-commits.\n");
    }
    if let Some(note) = &preview.note {
        let _ = writeln!(out, "Note: {note}");
    }
    if let Some(blocked) = &preview.blocked {
        let _ = writeln!(out, "BLOCKED: {blocked}");
    }
    out
}

/// A rewind's outcome as text.
pub(crate) fn render_result(result: &RewindResult) -> String {
    let mut out = String::new();
    for repo in &result.repos {
        let _ = writeln!(
            out,
            "  {} {}{}",
            if repo.restored {
                "restored"
            } else {
                "NOT restored"
            },
            repo.path,
            repo.error
                .as_deref()
                .map(|e| format!(": {e}"))
                .unwrap_or_default()
        );
    }
    if result.applied {
        out.push_str("Rewound.");
        if let Some(marker) = result.marker_turn_id {
            let _ = write!(out, " To undo, rewind to turn {marker}.");
        }
        out.push('\n');
    } else {
        out.push_str("NOT applied.");
        if let Some(message) = &result.message {
            let _ = write!(out, " {message}");
        }
        out.push('\n');
    }
    if result.undo_failed {
        out.push_str(
            "UNDO FAILED: some repositories are rewound and some are not; the safety snapshots \
             were kept (see above).\n",
        );
    }
    out
}

/// Decide whether to go on. `--yes` goes on; without it a terminal is asked (`ask` reads the
/// answer) and anything else is refused.
fn confirm_rewind(
    yes: bool,
    interactive: bool,
    ask: impl FnOnce() -> anyhow::Result<String>,
) -> anyhow::Result<()> {
    if yes {
        return Ok(());
    }
    if !interactive {
        bail!("not rewinding: stdin is not a terminal; pass --yes to rewind without asking");
    }
    if matches!(ask()?.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        bail!("not rewinding: nothing was changed")
    }
}

fn ask_on_terminal() -> anyhow::Result<String> {
    eprint!(
        "This discards the changes made in every repository above after that turn (it never \
         pushes). Rewind? [y/N] "
    );
    std::io::stderr().flush().ok();
    let mut answer = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut answer)
        .context("reading the answer")?;
    Ok(answer)
}

pub(crate) async fn rewind(args: &RewindArgs) -> anyhow::Result<u8> {
    let chat = chat_id(&args.chat)?;
    let client = connect(&args.at.socket()?).await?;
    let preview = client.chat_rewind_preview(chat, args.turn).await?;
    let (needs_pushed, needs_primary) = needed_confirmations(&preview);
    let missing = [
        (
            needs_pushed && !args.drop_pushed_commits,
            "--drop-pushed-commits",
        ),
        (
            needs_primary && !args.primary_checkouts,
            "--primary-checkouts",
        ),
    ]
    .into_iter()
    .filter_map(|(missing, flag)| missing.then_some(flag))
    .collect::<Vec<_>>();

    if !args.json {
        print!("{}", render_preview(&preview));
    }
    if args.dry_run || preview.blocked.is_some() || !missing.is_empty() {
        if args.json {
            print_json(&json!({ "preview": preview, "result": null }))?;
        }
        if args.dry_run && preview.blocked.is_none() {
            return Ok(0);
        }
        if preview.blocked.is_none() {
            eprintln!("not rewinding: pass {}", missing.join(" and "));
        } else if args.json {
            eprintln!("not rewinding: blocked");
        }
        return Ok(1);
    }

    confirm_rewind(args.yes, std::io::stdin().is_terminal(), ask_on_terminal)?;
    let result = client
        .chat_rewind(
            chat,
            args.turn,
            RewindConfirm {
                drop_pushed_commits: args.drop_pushed_commits,
                primary_checkouts: args.primary_checkouts,
            },
        )
        .await?;
    if args.json {
        print_json(&json!({ "preview": preview, "result": result }))?;
    } else {
        print!("{}", render_result(&result));
    }
    if result.undo_failed {
        eprintln!("UNDO FAILED: some repositories are rewound and some are not.");
    }
    Ok(u8::from(!result.applied))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::Value;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(subcommand)]
        action: crate::thread::Action,
    }

    const CHAT: &str = "01a2344c-9c46-7d8e-8b63-3a266532109f";
    const TURN: &str = "01a2344c-9c46-7d8e-8b63-3a2665321000";

    fn parse(args: &[&str]) -> Result<crate::thread::Action, clap::Error> {
        let mut argv = vec!["ot"];
        argv.extend_from_slice(args);
        Cli::try_parse_from(argv).map(|cli| cli.action)
    }

    fn changes_json(files: Value, error: Value) -> Value {
        json!({ "groups": [{
            "repositoryId": CHAT,
            "checkoutId": CHAT,
            "path": "/work/api",
            "name": "api",
            "branch": "feat/x",
            "upstream": "origin/feat/x",
            "ahead": 2,
            "behind": 1,
            "isSubmodule": false,
            "diff": { "baseRef": "abc", "files": files, "truncated": false },
            "error": error,
        }]})
    }

    fn one_file(lines: usize) -> Value {
        let hunk_lines: Vec<Value> = (0..lines)
            .map(|n| json!({ "kind": "added", "text": format!("line {n}"), "noNewlineAtEof": false }))
            .collect();
        json!([{
            "path": "src/lib.rs", "kind": "modified", "binary": false,
            "additions": lines, "deletions": 0, "submodule": false,
            "hunks": [{ "oldStart": 1, "oldLines": 0, "newStart": 1, "newLines": lines,
                        "header": "@@ -1,0 +1,2 @@", "lines": hunk_lines }],
        }])
    }

    fn changes(files: Value, error: Value) -> anyhow::Result<ChatChanges> {
        Ok(serde_json::from_value(changes_json(files, error))?)
    }

    #[test]
    fn the_commands_parse_with_their_flags() -> anyhow::Result<()> {
        use crate::thread::Action;
        let Action::Changes(args) = parse(&["changes", CHAT, "--base", "head", "--stat"])? else {
            bail!("not changes");
        };
        assert!(args.stat && matches!(args.base, Some(Base::Head)));
        assert!(parse(&["changes", CHAT, "--stat", "--patch"]).is_err());
        let Action::Rewind(args) = parse(&[
            "rewind",
            CHAT,
            TURN,
            "--dry-run",
            "--yes",
            "--drop-pushed-commits",
        ])?
        else {
            bail!("not rewind");
        };
        assert!(args.dry_run && args.yes && args.drop_pushed_commits && !args.primary_checkouts);
        let Action::Rewind(plain) = parse(&["rewind", CHAT, TURN, "--yes"])? else {
            bail!("not rewind");
        };
        assert!(
            !plain.drop_pushed_commits && !plain.primary_checkouts,
            "--yes implies neither"
        );
        assert!(parse(&["rewind", CHAT, "nope"]).is_err());
        Ok(())
    }

    #[test]
    fn stat_lists_files_without_hunks_and_the_default_adds_them() -> anyhow::Result<()> {
        let c = changes(one_file(2), Value::Null)?;
        let stat = render_changes(&c, Detail::Stat);
        assert!(
            stat.contains("api [feat/x] ahead 2 behind 1 of origin/feat/x"),
            "{stat}"
        );
        assert!(stat.contains("M src/lib.rs  +2 -0"), "{stat}");
        assert!(!stat.contains("@@"), "{stat}");
        let patch = render_changes(&c, Detail::Patch);
        assert!(
            patch.contains("@@ -1,0 +1,2 @@") && patch.contains("+line 1"),
            "{patch}"
        );
        Ok(())
    }

    #[test]
    fn a_long_diff_falls_back_to_files_unless_asked_for() -> anyhow::Result<()> {
        let long = changes(one_file(AUTO_PATCH_MAX_LINES + 1), Value::Null)?;
        let short = changes(one_file(3), Value::Null)?;
        let args = |extra: &[&str]| -> anyhow::Result<ChangesArgs> {
            let mut argv = vec!["changes", CHAT];
            argv.extend_from_slice(extra);
            match parse(&argv)? {
                crate::thread::Action::Changes(args) => Ok(args),
                _ => bail!("not changes"),
            }
        };
        assert_eq!(detail_for(&args(&[])?, &short), (Detail::Patch, false));
        assert_eq!(detail_for(&args(&[])?, &long), (Detail::Stat, true));
        assert_eq!(
            detail_for(&args(&["--patch"])?, &long),
            (Detail::Patch, false)
        );
        assert_eq!(
            detail_for(&args(&["--stat"])?, &short),
            (Detail::Stat, false)
        );
        Ok(())
    }

    #[test]
    fn a_group_that_failed_shows_its_error() -> anyhow::Result<()> {
        let c = changes(json!([]), json!("not a git repository"))?;
        let text = render_changes(&c, Detail::Patch);
        assert!(text.contains("error: not a git repository"), "{text}");
        assert!(!text.contains("no changes"), "{text}");
        Ok(())
    }

    fn preview(repo: Value, blocked: Value) -> anyhow::Result<RewindPreview> {
        Ok(serde_json::from_value(json!({
            "turnId": TURN,
            "repos": [{
                "repositoryId": CHAT, "path": "/work/api", "name": "api",
                "hasSnapshot": true, "filesChanged": 3, "commitsDropped": 1,
                "unpushedOnly": false, "isPrimaryCheckout": repo["primary"],
                "remoteHasDroppedCommits": repo["pushed"],
                "outsideChanges": ["notes.txt"],
            }],
            "blocked": blocked,
        }))?)
    }

    #[test]
    fn a_preview_says_what_it_needs() -> anyhow::Result<()> {
        let p = preview(json!({ "primary": true, "pushed": true }), Value::Null)?;
        assert_eq!(needed_confirmations(&p), (true, true));
        let text = render_preview(&p);
        assert!(
            text.contains("[primary checkout]") && text.contains("3 file(s) changed"),
            "{text}"
        );
        assert!(
            text.contains("--drop-pushed-commits") && text.contains("--primary-checkouts"),
            "{text}"
        );
        assert!(text.contains("notes.txt"), "{text}");
        let plain = preview(
            json!({ "primary": false, "pushed": false }),
            json!("a turn is running"),
        )?;
        assert_eq!(needed_confirmations(&plain), (false, false));
        assert!(render_preview(&plain).contains("BLOCKED: a turn is running"));
        Ok(())
    }

    #[test]
    fn without_yes_a_rewind_asks_a_terminal_and_refuses_anything_else() {
        assert!(confirm_rewind(true, false, || bail!("never asked")).is_ok());
        let refused = confirm_rewind(false, false, || bail!("never asked"));
        assert!(refused.is_err_and(|e| e.to_string().contains("--yes")));
        assert!(confirm_rewind(false, true, || Ok("y\n".to_owned())).is_ok());
        assert!(confirm_rewind(false, true, || Ok("\n".to_owned())).is_err());
    }

    #[test]
    fn a_failed_undo_is_prominent() -> anyhow::Result<()> {
        let result: RewindResult = serde_json::from_value(json!({
            "repos": [{ "path": "/work/api", "restored": false, "error": "git failed" }],
            "applied": false, "undoFailed": true, "message": "restore failed",
        }))?;
        let text = render_result(&result);
        assert!(
            text.contains("NOT restored /work/api: git failed"),
            "{text}"
        );
        assert!(text.contains("NOT applied. restore failed"), "{text}");
        assert!(text.contains("UNDO FAILED"), "{text}");
        Ok(())
    }
}
