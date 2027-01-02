//! `ot import sessions`: import past Claude Code, Codex and Pi sessions as chats (plan 01a29eb2).
//!
//! A thin client of otd's `sessionImport.*` methods: it scans, picks rows the way the app's picker
//! does (or as the flags say), starts the job and follows its progress. It never opens the SQLite
//! file or the agents' folders itself.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, bail};
use clap::Args as ClapArgs;
use ot_client::{
    OtApiClient, SessionImportProgress, SessionImportRequest, SessionImportRow,
    SessionImportRowKind, SessionImportScan, SessionImportState,
};

use crate::daemon::{Where, call_timeout, connect};
use crate::repo::rpc_error;

/// Printed by `ot import sessions --help`.
pub(crate) const RULES: &str = "\
Reads the session files of Claude Code (~/.claude), Codex (~/.codex) and Pi (~/.pi), through otd; they
are never written. Only runs when you run it.
  * No flags: imports the repositories the app's picker pre-selects (3 or more sessions in the last
    30 days, all sources together).
  * --folder picks rows by path (repeatable); --all picks every row except folders no longer on this Mac.
  * --dry-run prints the rows (path, repository, sessions per source, new or already imported,
    resumable or history-only, pre-selected) and imports nothing.
  * An imported chat arrives Settled and searchable. When its folder is a Git checkout it resumes in
    its own agent, in the repository's default permission mode (Supervised when none is set);
    otherwise it is history only, Supervised, with the reason.
  * A plan run's own session is skipped: the run already holds that work.
  * Safe to re-run: new turns are appended to a session not continued in apex; the rest is skipped.";

#[derive(Debug, ClapArgs)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// Only this source: claude, codex or pi (repeatable). Default: all of them.
    #[arg(long = "source", value_name = "SOURCE", value_parser = ["claude", "codex", "pi"])]
    sources: Vec<String>,
    /// Import the row for this folder (repeatable), whether or not the picker pre-selects it.
    #[arg(long = "folder", value_name = "PATH")]
    folders: Vec<String>,
    /// Import every row except the folders no longer on this Mac.
    #[arg(long, conflicts_with = "folders")]
    all: bool,
    /// Print the rows and import nothing.
    #[arg(long)]
    dry_run: bool,
}

/// What the command needs of otd; `ot_client::Client` is the real one, tests bring a fake.
pub(crate) trait Api {
    async fn scan(&self) -> anyhow::Result<SessionImportScan>;
    async fn start(&self, request: SessionImportRequest) -> anyhow::Result<SessionImportProgress>;
    async fn progress(&self) -> anyhow::Result<SessionImportProgress>;
}

impl Api for ot_client::Client {
    async fn scan(&self) -> anyhow::Result<SessionImportScan> {
        self.session_import_scan().await.map_err(rpc_error)
    }
    async fn start(&self, request: SessionImportRequest) -> anyhow::Result<SessionImportProgress> {
        self.session_import_start(request).await.map_err(rpc_error)
    }
    async fn progress(&self) -> anyhow::Result<SessionImportProgress> {
        self.session_import_progress().await.map_err(rpc_error)
    }
}

pub(crate) fn run(args: &Args) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let client = connect(&args.at.socket()?).await?;
        let mut out = std::io::stdout();
        // The scan reads every session file, so it may outlast a plain call.
        let _ = call_timeout();
        run_with(&client, args, &mut out, Duration::from_millis(500)).await
    })
}

pub(crate) async fn run_with(
    api: &impl Api,
    args: &Args,
    out: &mut impl Write,
    poll: Duration,
) -> anyhow::Result<()> {
    let scan = api.scan().await?;
    let wanted = |row: &SessionImportRow| {
        args.sources.is_empty()
            || row
                .sources
                .iter()
                .any(|count| args.sources.contains(&count.source))
    };
    if args.dry_run {
        write_table(
            out,
            &scan,
            &args.sources,
            selected_paths(&scan, args).as_deref(),
        )?;
        writeln!(out, "dry run: nothing was imported")?;
        return Ok(());
    }
    let request = if args.all {
        let folders: Vec<String> = scan
            .rows
            .iter()
            .filter(|row| wanted(row))
            .map(|row| row.path.clone())
            .collect();
        if folders.is_empty() {
            writeln!(out, "nothing to import")?;
            return Ok(());
        }
        SessionImportRequest {
            folders,
            all: false,
            sources: args.sources.clone(),
        }
    } else if !args.folders.is_empty() {
        let folders = match_folders(&scan, &args.folders)?;
        SessionImportRequest {
            folders,
            all: false,
            sources: args.sources.clone(),
        }
    } else {
        if !scan.rows.iter().any(|row| row.preselected && wanted(row)) {
            writeln!(
                out,
                "nothing is pre-selected; pick folders with --folder or use --all"
            )?;
            return Ok(());
        }
        SessionImportRequest {
            folders: Vec::new(),
            all: false,
            sources: args.sources.clone(),
        }
    };
    let mut progress = api.start(request).await?;
    let mut last_read = u32::MAX;
    loop {
        if progress.read != last_read && progress.state != SessionImportState::Idle {
            last_read = progress.read;
            writeln!(out, "read {} of {} sessions", progress.read, progress.total)?;
        }
        if !matches!(
            progress.state,
            SessionImportState::Running | SessionImportState::Cancelling
        ) {
            break;
        }
        tokio::time::sleep(poll).await;
        progress = api.progress().await?;
    }
    write_report(out, &progress)?;
    if progress.state == SessionImportState::Failed {
        bail!(
            "import failed: {}",
            progress.error.as_deref().unwrap_or("unknown error")
        );
    }
    Ok(())
}

/// The paths a run with these flags would import, or `None` when otd decides (the pre-selection
/// is on each row already, so the table marks it itself).
fn selected_paths(scan: &SessionImportScan, args: &Args) -> Option<Vec<String>> {
    if args.all {
        Some(scan.rows.iter().map(|row| row.path.clone()).collect())
    } else if !args.folders.is_empty() {
        match_folders(scan, &args.folders).ok()
    } else {
        None
    }
}

/// Each `--folder` as the path of a row; one that matches no row is an error naming it.
fn match_folders(scan: &SessionImportScan, folders: &[String]) -> anyhow::Result<Vec<String>> {
    let mut picked = Vec::new();
    for folder in folders {
        let given = std::path::absolute(folder).unwrap_or_else(|_| folder.into());
        let given = given.canonicalize().unwrap_or(given);
        let row = scan
            .rows
            .iter()
            .chain(&scan.missing)
            .find(|row| {
                let path = Path::new(&row.path);
                path == given || path.canonicalize().is_ok_and(|real| real == given)
            })
            .with_context(|| format!("no sessions found for the folder {folder}"))?;
        if !picked.contains(&row.path) {
            picked.push(row.path.clone());
        }
    }
    Ok(picked)
}

fn write_table(
    out: &mut impl Write,
    scan: &SessionImportScan,
    sources: &[String],
    selected: Option<&[String]>,
) -> anyhow::Result<()> {
    let keep = |row: &&SessionImportRow| {
        sources.is_empty()
            || row
                .sources
                .iter()
                .any(|count| sources.contains(&count.source))
    };
    let rows: Vec<&SessionImportRow> = scan.rows.iter().filter(keep).collect();
    let missing: Vec<&SessionImportRow> = scan.missing.iter().filter(keep).collect();
    if rows.is_empty() && missing.is_empty() {
        writeln!(out, "no sessions found")?;
        return Ok(());
    }
    if !sources.is_empty() {
        writeln!(
            out,
            "(the counts cover every source; the sources column is filtered)"
        )?;
    }
    for row in rows.iter().chain(&missing) {
        let kind = match row.kind {
            SessionImportRowKind::Repository => "repository",
            SessionImportRowKind::NotGit => "not a Git repository",
            SessionImportRowKind::Missing => "no longer on this Mac",
        };
        let name = row
            .repository_name
            .as_deref()
            .map_or(String::new(), |name| format!(" [{name}]"));
        let counts: Vec<String> = row
            .sources
            .iter()
            .filter(|count| sources.is_empty() || sources.contains(&count.source))
            .map(|count| format!("{} {}", count.source, count.sessions))
            .collect();
        let picked = match selected {
            Some(paths) => paths.contains(&row.path),
            None => row.preselected && row.kind != SessionImportRowKind::Missing,
        };
        writeln!(
            out,
            "{}{name}  ({kind}{})",
            row.path,
            if row.registered { ", registered" } else { "" }
        )?;
        writeln!(
            out,
            "    {}: {} new, {} already imported; {} resumable, {} history-only; {}",
            counts.join(", "),
            row.new_sessions,
            row.sessions.saturating_sub(row.new_sessions),
            row.resumable,
            row.history_only,
            if picked {
                "pre-selected"
            } else {
                "not pre-selected"
            },
        )?;
    }
    writeln!(
        out,
        "{} rows, {} folders no longer on this Mac, {} sessions not imported yet",
        rows.len(),
        missing.len(),
        scan.unimported
    )?;
    Ok(())
}

fn write_report(out: &mut impl Write, progress: &SessionImportProgress) -> anyhow::Result<()> {
    let title = match progress.state {
        SessionImportState::Cancelled => "cancelled; what was written is kept",
        SessionImportState::Failed => "failed",
        _ => "done",
    };
    writeln!(out, "import {title}")?;
    writeln!(out, "  imported: {} new chats", progress.imported)?;
    writeln!(out, "  appended: {} chats got new turns", progress.appended)?;
    if progress.upgraded > 0 {
        writeln!(
            out,
            "  upgraded: {} earlier imports made resumable",
            progress.upgraded
        )?;
    }
    writeln!(
        out,
        "  history-only: {} chats (not resumable)",
        progress.history_only
    )?;
    for skip in &progress.skipped {
        writeln!(out, "  skipped: {} ({})", skip.sessions, skip.reason)?;
    }
    for warning in &progress.warnings {
        writeln!(out, "  warning: {warning}")?;
    }
    if progress.indexing > 0 {
        writeln!(
            out,
            "  Indexing {} chats for search in the background",
            progress.indexing
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use ot_client::{SessionImportSkip, SessionImportSourceCount};

    use super::*;

    fn row(path: &str, claude: u32, codex: u32, pre: bool) -> SessionImportRow {
        let mut sources = vec![SessionImportSourceCount {
            source: "claude".into(),
            sessions: claude,
        }];
        if codex > 0 {
            sources.push(SessionImportSourceCount {
                source: "codex".into(),
                sessions: codex,
            });
        }
        SessionImportRow {
            kind: SessionImportRowKind::Repository,
            path: path.into(),
            repository_name: Some("apex".into()),
            registered: true,
            sources,
            sessions: claude + codex,
            new_sessions: claude + codex,
            resumable: claude + codex,
            history_only: 0,
            subfolder: 0,
            recent: 0,
            last_active: None,
            preselected: pre,
        }
    }

    struct Fake {
        scan: SessionImportScan,
        started: RefCell<Vec<SessionImportRequest>>,
        polls: RefCell<u32>,
    }

    impl Fake {
        fn new() -> Self {
            let mut gone = row("/gone", 4, 0, false);
            gone.kind = SessionImportRowKind::Missing;
            Self {
                scan: SessionImportScan {
                    rows: vec![row("/work/a", 5, 1, true), row("/work/b", 1, 0, false)],
                    missing: vec![gone],
                    unimported: 11,
                    has_unimported: true,
                    ..SessionImportScan::default()
                },
                started: RefCell::new(Vec::new()),
                polls: RefCell::new(0),
            }
        }
    }

    impl Api for Fake {
        async fn scan(&self) -> anyhow::Result<SessionImportScan> {
            Ok(self.scan.clone())
        }
        async fn start(
            &self,
            request: SessionImportRequest,
        ) -> anyhow::Result<SessionImportProgress> {
            self.started.borrow_mut().push(request);
            Ok(SessionImportProgress {
                state: SessionImportState::Running,
                total: 6,
                ..SessionImportProgress::default()
            })
        }
        async fn progress(&self) -> anyhow::Result<SessionImportProgress> {
            *self.polls.borrow_mut() += 1;
            Ok(SessionImportProgress {
                state: SessionImportState::Done,
                total: 6,
                read: 6,
                imported: 5,
                history_only: 1,
                skipped: vec![SessionImportSkip {
                    reason: "continued in apex".into(),
                    sessions: 2,
                }],
                ..SessionImportProgress::default()
            })
        }
    }

    fn args(flags: &[&str]) -> Args {
        use clap::Parser;
        #[derive(Parser)]
        struct Wrap {
            #[command(flatten)]
            args: Args,
        }
        let mut argv = vec!["x"];
        argv.extend_from_slice(flags);
        Wrap::parse_from(argv).args
    }

    fn run_fake(fake: &Fake, flags: &[&str]) -> anyhow::Result<String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let mut out = Vec::new();
        runtime.block_on(run_with(fake, &args(flags), &mut out, Duration::ZERO))?;
        Ok(String::from_utf8(out)?)
    }

    #[test]
    fn dry_run_prints_rows_and_imports_nothing() {
        let fake = Fake::new();
        let text = run_fake(&fake, &["--dry-run"]).unwrap();
        assert!(fake.started.borrow().is_empty());
        assert!(text.contains("/work/a [apex]"), "{text}");
        assert!(text.contains("claude 5, codex 1"), "{text}");
        assert!(
            text.contains("6 new, 0 already imported; 6 resumable, 0 history-only; pre-selected")
        );
        assert!(text.contains("/work/b [apex]"));
        assert!(text.contains("not pre-selected"));
        assert!(text.contains("no longer on this Mac"));
        assert!(text.contains("nothing was imported"));
    }

    #[test]
    fn no_flags_imports_what_the_picker_preselects() {
        let fake = Fake::new();
        let text = run_fake(&fake, &[]).unwrap();
        let started = fake.started.borrow();
        assert_eq!(started.len(), 1);
        assert!(started[0].folders.is_empty() && !started[0].all && started[0].sources.is_empty());
        assert!(text.contains("read 6 of 6 sessions"), "{text}");
        assert!(text.contains("imported: 5 new chats"));
        assert!(text.contains("skipped: 2 (continued in apex)"));
        assert!(text.contains("history-only: 1"));
    }

    #[test]
    fn source_limits_the_request() {
        let fake = Fake::new();
        run_fake(&fake, &["--source", "codex", "--source", "pi"]).unwrap();
        assert_eq!(fake.started.borrow()[0].sources, ["codex", "pi"]);
    }

    #[test]
    fn folder_picks_rows_by_path() {
        let fake = Fake::new();
        run_fake(&fake, &["--folder", "/work/b"]).unwrap();
        assert_eq!(fake.started.borrow()[0].folders, ["/work/b"]);
        let error = run_fake(&Fake::new(), &["--folder", "/nowhere"]).unwrap_err();
        assert!(error.to_string().contains("/nowhere"));
    }

    #[test]
    fn all_picks_every_row_but_missing_folders() {
        let fake = Fake::new();
        run_fake(&fake, &["--all"]).unwrap();
        let started = fake.started.borrow();
        assert_eq!(started[0].folders, ["/work/a", "/work/b"]);
        assert!(!started[0].all);
    }
}
