//! Skill calls and outcomes read by the scanner from the fixtures in `fixtures/skill-usage/`,
//! copied to a temp folder: every way of calling a skill, both outcome command forms, a call with
//! no outcome, and rescans that add nothing.

use std::path::Path;
use std::sync::Arc;

use ot_store::Store;
use ot_store::domain::{
    SkillOutcomeCounts, SkillPathCounts, SkillUsageFilter, SkillUsageStats, SkillUsageWindow,
    UnixMillis, UsageConsentKind,
};
use ot_usage::{ClaudeReader, CodexReader, ScanReport, UsageScanner};
use tokio_util::sync::CancellationToken;

/// A stored call: agent, session, skill, path, remote and branch.
type Row = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
);

struct Rig {
    _dir: tempfile::TempDir,
    store: Store,
    scanner: UsageScanner,
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

impl Rig {
    async fn new() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/skill-usage");
        copy_tree(&fixtures, &dir.path().join("t"))?;
        let store = Store::open(&dir.path().join("otd.db")).await?;
        for agent in ["claude", "codex"] {
            store
                .set_usage_consent(agent, UsageConsentKind::History, true, UnixMillis(1))
                .await?;
        }
        let scanner = UsageScanner::new(
            store.clone(),
            vec![
                Arc::new(ClaudeReader::new(vec![dir.path().join("t/claude")])),
                Arc::new(CodexReader::new(vec![dir.path().join("t/codex")])),
            ],
        );
        Ok(Self {
            _dir: dir,
            store,
            scanner,
        })
    }

    async fn scan(&self) -> anyhow::Result<ScanReport> {
        Ok(self.scanner.scan(&CancellationToken::new()).await?)
    }

    async fn usage(&self, agent: Option<&str>) -> anyhow::Result<Vec<SkillUsageStats>> {
        Ok(self
            .store
            .skill_usage(
                &SkillUsageWindow {
                    start: UnixMillis(0),
                    end: UnixMillis(i64::MAX),
                    agent: agent.map(str::to_owned),
                },
                &SkillUsageFilter::default(),
            )
            .await?
            .0)
    }
}

fn skill<'a>(stats: &'a [SkillUsageStats], name: &str) -> anyhow::Result<&'a SkillUsageStats> {
    stats
        .iter()
        .find(|stats| stats.skill == name)
        .ok_or_else(|| anyhow::anyhow!("no {name} in {stats:?}"))
}

const fn outcomes(success: u64, error: u64, abandoned: u64, none: u64) -> SkillOutcomeCounts {
    SkillOutcomeCounts {
        success,
        error,
        abandoned,
        none,
    }
}

const fn paths(tool: u64, command: u64, subagent: u64) -> SkillPathCounts {
    SkillPathCounts {
        tool,
        command,
        subagent,
    }
}

#[tokio::test]
async fn every_path_and_both_outcome_forms_are_read() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let report = rig.scan().await?;
    assert_eq!(report.files_read, 4);
    // Claude: /github-commit, ot-plans twice, grilling, ot-worktree in the subagent.
    // Codex: $ot-plans (its SKILL.md read in the same turn is the same call), github-squash, and
    // ot-worktree in the subagent.
    assert_eq!(report.skill_calls_added, 8);
    assert_eq!(report.skill_outcomes_added, 4);
    assert_eq!(report.entries_added, 0, "the fixtures carry no token usage");

    let all = rig.usage(None).await?;
    let names: Vec<&str> = all.iter().map(|stats| stats.skill.as_str()).collect();
    assert_eq!(
        names,
        [
            "ot-plans",
            "ot-worktree",
            "github-commit",
            "github-squash",
            "grilling"
        ],
        "most called first, then by name"
    );

    // The Skill tool, with v1's script reporting `error` for the first call; the second call
    // reported nothing. The typed `$ot-plans` in Codex reported nothing either.
    let plans = skill(&all, "ot-plans")?;
    assert_eq!(plans.calls, 3);
    assert_eq!(plans.outcomes, outcomes(0, 1, 0, 2));
    assert_eq!(plans.paths, paths(2, 1, 0));
    assert_eq!(plans.sessions, 2);

    // A typed /command, reported through `ot skill-usage outcome`.
    let commit = skill(&all, "github-commit")?;
    assert_eq!(
        (commit.calls, commit.outcomes, commit.paths),
        (1, outcomes(1, 0, 0, 0), paths(0, 1, 0))
    );

    // A skill that never reports an outcome is still recorded.
    let grilling = skill(&all, "grilling")?;
    assert_eq!(
        (grilling.calls, grilling.outcomes, grilling.paths),
        (1, outcomes(0, 0, 0, 1), paths(1, 0, 0))
    );

    // Inside subagents of both agents, counted for the parent sessions.
    let worktree = skill(&all, "ot-worktree")?;
    assert_eq!(
        (worktree.calls, worktree.outcomes, worktree.paths),
        (2, outcomes(0, 0, 1, 1), paths(0, 0, 2))
    );
    assert_eq!(worktree.sessions, 2);

    // Codex reading a SKILL.md, reported through a function call.
    let squash = skill(&all, "github-squash")?;
    assert_eq!(
        (squash.calls, squash.outcomes, squash.paths),
        (1, outcomes(1, 0, 0, 0), paths(1, 0, 0))
    );

    let codex = rig.usage(Some("codex")).await?;
    let codex: Vec<(&str, u64)> = codex
        .iter()
        .map(|stats| (stats.skill.as_str(), stats.calls))
        .collect();
    assert_eq!(
        codex,
        [("github-squash", 1), ("ot-plans", 1), ("ot-worktree", 1)]
    );
    Ok(())
}

#[tokio::test]
async fn records_hold_names_the_session_and_the_repository_only() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT agent, session_id, skill, call_path, remote, branch FROM skill_calls
             ORDER BY called_at",
    )
    .fetch_all(rig.store.pool())
    .await?;
    assert_eq!(rows.len(), 8);
    for row in &rows {
        let text = format!("{row:?}");
        assert!(!text.contains("redacted"), "{text}");
    }
    let claude_session = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let codex_parent = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
    for (agent, session, _, _, remote, branch) in &rows {
        if agent == "claude" {
            assert_eq!(session, claude_session);
            // Its working folder is not a repository on this machine.
            assert_eq!(remote, &None);
            assert_eq!(branch.as_deref(), Some("feat/x"));
        } else {
            // The subagent's call is the parent's.
            assert_eq!(session, codex_parent);
            assert_eq!(remote.as_deref(), Some("https://github.com/Example/Repo"));
            assert_eq!(branch.as_deref(), Some("main"));
        }
    }
    let outcomes: Vec<String> = sqlx::query_scalar(
        "SELECT agent || ' ' || session_id || ' ' || skill || ' ' || outcome FROM skill_outcomes",
    )
    .fetch_all(rig.store.pool())
    .await?;
    for outcome in &outcomes {
        assert!(!outcome.contains("redacted"), "{outcome}");
    }
    Ok(())
}

#[tokio::test]
async fn rescans_add_no_duplicates() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;
    let before = rig.usage(None).await?;

    // Unchanged files are not read again.
    assert_eq!(rig.scan().await?, ScanReport::default());

    // Read every file again from the start (as the migration that added skill usage does).
    sqlx::query("DELETE FROM usage_scan_cursors")
        .execute(rig.store.pool())
        .await?;
    let again = rig.scan().await?;
    assert_eq!(again.files_read, 4);
    assert_eq!(
        (again.skill_calls_added, again.skill_outcomes_added),
        (0, 0)
    );
    assert_eq!(rig.usage(None).await?, before);
    Ok(())
}

#[tokio::test]
async fn an_outcome_read_before_its_call_still_finds_it() -> anyhow::Result<()> {
    use ot_store::domain::{
        SkillCall, SkillCallPath, SkillEvent, SkillOutcome, SkillOutcomeReport,
    };

    let rig = Rig::new().await?;
    let call = |key: &str, at: i64| {
        SkillEvent::Call(SkillCall {
            agent: "claude".to_owned(),
            call_key: key.to_owned(),
            session_id: "s".to_owned(),
            skill: "x".to_owned(),
            path: SkillCallPath::Tool,
            remote: None,
            branch: None,
            called_at: UnixMillis(at),
        })
    };
    let outcome = |key: &str, at: i64, outcome: SkillOutcome| {
        SkillEvent::Outcome(SkillOutcomeReport {
            agent: "claude".to_owned(),
            outcome_key: key.to_owned(),
            session_id: "s".to_owned(),
            skill: "x".to_owned(),
            outcome,
            at: UnixMillis(at),
        })
    };
    // The second call's outcome arrives first, then both calls, then the first call's outcome.
    rig.store
        .record_skill_events(&[outcome("o2", 30, SkillOutcome::Error)])
        .await?;
    rig.store
        .record_skill_events(&[call("c1", 10), call("c2", 20)])
        .await?;
    rig.store
        .record_skill_events(&[outcome("o1", 15, SkillOutcome::Success)])
        .await?;
    let stats = rig.usage(None).await?;
    assert_eq!(stats.len(), 1);
    assert_eq!(stats[0].outcomes, outcomes(1, 1, 0, 0));
    Ok(())
}
