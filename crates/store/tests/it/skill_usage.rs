//! What the skill usage methods count (plan 01a263af) against a real SQLite file: sessions, the
//! filters, the window before, repositories, and the note on a call its run ended on.

use ot_api::domain::{
    NewPlan, NewRepository, RepositoryId, RunStatus, SkillCall, SkillCallPath, SkillEvent,
    SkillOutcome, SkillOutcomeCounts, SkillOutcomeReport, SkillRepositoryUsage, SkillUsageFilter,
    SkillUsageRepository, SkillUsageWindow, UnixMillis,
};
use ot_store::Store;

const APP: &str = "https://example.com/org/app";
const DOCS: &str = "https://example.com/org/docs";

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn repository(store: &Store, name: &str, remote: &str) -> anyhow::Result<RepositoryId> {
    Ok(store
        .register_repository(NewRepository {
            name: name.to_owned(),
            remote_url: Some(remote.to_owned()),
            ..NewRepository::default()
        })
        .await?
        .id)
}

/// A call of `skill` by Claude's tool at `at`, outside a repository.
fn call(session: &str, skill: &str, at: i64) -> SkillCall {
    SkillCall {
        agent: "claude".to_owned(),
        call_key: format!("{session}-{skill}-{at}"),
        session_id: session.to_owned(),
        skill: skill.to_owned(),
        path: SkillCallPath::Tool,
        remote: None,
        branch: None,
        called_at: UnixMillis(at),
    }
}

fn outcome(session: &str, skill: &str, at: i64, outcome: SkillOutcome) -> SkillEvent {
    SkillEvent::Outcome(SkillOutcomeReport {
        agent: "claude".to_owned(),
        outcome_key: format!("{session}-{skill}-{at}"),
        session_id: session.to_owned(),
        skill: skill.to_owned(),
        outcome,
        at: UnixMillis(at),
    })
}

async fn record(store: &Store, calls: Vec<SkillCall>) -> anyhow::Result<()> {
    let events: Vec<SkillEvent> = calls.into_iter().map(SkillEvent::Call).collect();
    store.record_skill_events(&events).await?;
    Ok(())
}

fn window(start: i64, end: i64, agent: Option<&str>) -> SkillUsageWindow {
    SkillUsageWindow {
        start: UnixMillis(start),
        end: UnixMillis(end),
        agent: agent.map(str::to_owned),
    }
}

#[tokio::test]
async fn a_session_counts_once_however_many_calls_it_made() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    record(
        &store,
        vec![
            call("s1", "ot-plans", 10),
            call("s1", "ot-plans", 20),
            // Inside a subagent: stored with its parent's session.
            SkillCall {
                path: SkillCallPath::Subagent,
                ..call("s1", "ot-plans", 30)
            },
            call("s1", "grilling", 40),
            call("s2", "ot-plans", 50),
            // Another agent's session by the same id is another session.
            SkillCall {
                agent: "codex".to_owned(),
                ..call("s1", "ot-plans", 60)
            },
            call("outside", "ot-plans", 100),
        ],
    )
    .await?;
    let all = SkillUsageFilter::default();
    let (skills, sessions) = store.skill_usage(&window(0, 100, None), &all).await?;
    let counts: Vec<_> = skills
        .iter()
        .map(|s| (s.skill.as_str(), s.calls, s.sessions))
        .collect();
    assert_eq!(counts, [("ot-plans", 5, 3), ("grilling", 1, 1)]);
    // `s1` called both skills.
    assert_eq!(sessions, 3);

    let one = store
        .skill_usage_of("ot-plans", &window(0, 100, None), &[])
        .await?;
    assert_eq!(one.stats.map(|stats| stats.sessions), Some(3));
    let (none, sessions) = store.skill_usage(&window(200, 300, None), &all).await?;
    assert_eq!((none.len(), sessions), (0, 0));
    Ok(())
}

#[tokio::test]
async fn the_filters_narrow_the_calls_and_combine() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let app = repository(&store, "app", APP).await?;
    let docs = repository(&store, "docs", DOCS).await?;
    let at = |session: &str, agent: &str, remote: Option<&str>, path| SkillCall {
        agent: agent.to_owned(),
        remote: remote.map(str::to_owned),
        path,
        ..call(session, "x", 10)
    };
    let (tool, command, subagent) = (
        SkillCallPath::Tool,
        SkillCallPath::Command,
        SkillCallPath::Subagent,
    );
    record(
        &store,
        vec![
            at("a", "claude", Some(APP), tool),
            at("b", "claude", Some(APP), command),
            at("c", "codex", Some(APP), tool),
            at("d", "claude", Some(DOCS), tool),
            at("e", "codex", None, subagent),
        ],
    )
    .await?;
    for (agent, repository, path, expected) in [
        (None, None, None, 5),
        (Some("codex"), None, None, 2),
        (None, Some(app), None, 3),
        (None, Some(docs), None, 1),
        (None, None, Some(tool), 3),
        (None, None, Some(subagent), 1),
        (Some("claude"), Some(app), None, 2),
        (Some("claude"), Some(app), Some(tool), 1),
        (Some("codex"), Some(docs), None, 0),
    ] {
        let filter = SkillUsageFilter { repository, path };
        let (skills, sessions) = store.skill_usage(&window(0, 100, agent), &filter).await?;
        let calls: u64 = skills.iter().map(|s| s.calls).sum();
        let case = format!("{agent:?} {filter:?}");
        assert_eq!((calls, sessions), (expected, expected), "{case}");
    }
    Ok(())
}

#[tokio::test]
async fn the_window_before_is_known_only_when_stored_calls_reach_back_over_it() -> anyhow::Result<()>
{
    let (_dir, store) = store().await?;
    record(
        &store,
        vec![
            // Any skill's call shows how far back the stored calls go.
            call("s", "grilling", 100),
            call("s", "ot-plans", 150),
            call("s", "ot-plans", 199),
            call("s", "ot-plans", 200),
            SkillCall {
                agent: "codex".to_owned(),
                ..call("s", "ot-plans", 160)
            },
        ],
    )
    .await?;
    let before = |start: i64, end: i64, agent: Option<&'static str>| {
        let store = &store;
        async move {
            let window = window(start, end, agent);
            anyhow::Ok(
                store
                    .skill_usage_of("ot-plans", &window, &[])
                    .await?
                    .previous_calls,
            )
        }
    };
    // [100, 200) is covered from its first moment; [99, 200) is not.
    assert_eq!(before(200, 300, None).await?, Some(3));
    assert_eq!(before(200, 301, None).await?, None);
    // Covered, and nothing called it.
    assert_eq!(before(300, 350, None).await?, Some(0));
    // Codex's calls start at 160, whatever Claude's do.
    assert_eq!(before(200, 300, Some("claude")).await?, Some(2));
    assert_eq!(before(200, 300, Some("codex")).await?, None);
    assert_eq!(before(200, 240, Some("codex")).await?, Some(1));
    Ok(())
}

#[tokio::test]
async fn calls_are_split_by_repository_with_the_rest_last() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let app = repository(&store, "app", APP).await?;
    let docs = repository(&store, "docs", DOCS).await?;
    let within = |session: &str, remote: &str| SkillCall {
        remote: Some(remote.to_owned()),
        ..call(session, "x", 10)
    };
    record(
        &store,
        vec![
            within("app", APP),
            within("docs-1", DOCS),
            within("docs-2", DOCS),
            // A remote apex does not know, and no remote: both are outside.
            within("unknown", "https://example.com/org/unknown"),
            call("none-1", "x", 10),
            call("none-2", "x", 10),
            SkillCall {
                remote: Some(APP.to_owned()),
                ..call("late", "x", 100)
            },
        ],
    )
    .await?;
    store
        .record_skill_events(&[
            outcome("docs-1", "x", 11, SkillOutcome::Success),
            outcome("docs-2", "x", 11, SkillOutcome::Error),
            outcome("unknown", "x", 11, SkillOutcome::Abandoned),
        ])
        .await?;
    let usage = store
        .skill_usage_of("x", &window(0, 100, None), &[])
        .await?;
    let entry = |repository: Option<(RepositoryId, &str)>, outcomes: SkillOutcomeCounts| {
        SkillRepositoryUsage {
            repository: repository.map(|(id, name)| SkillUsageRepository {
                id,
                name: name.to_owned(),
            }),
            calls: outcomes.total(),
            outcomes,
        }
    };
    let none = SkillOutcomeCounts::default();
    assert_eq!(
        usage.repositories,
        [
            entry(
                Some((docs, "docs")),
                SkillOutcomeCounts {
                    success: 1,
                    error: 1,
                    ..none
                }
            ),
            entry(Some((app, "app")), SkillOutcomeCounts { none: 1, ..none }),
            entry(
                None,
                SkillOutcomeCounts {
                    abandoned: 1,
                    none: 2,
                    ..none
                }
            ),
        ]
    );
    let codex = store
        .skill_usage_of("x", &window(0, 100, Some("codex")), &[])
        .await?;
    assert_eq!(codex.repositories, []);
    Ok(())
}

#[tokio::test]
async fn a_call_its_run_ended_on_says_why() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "someone".to_owned(),
            category: "spike".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    for (session, status, reason) in [
        ("stopped", RunStatus::Cancelled, Some("cancelled")),
        (
            "failed",
            RunStatus::Failed,
            Some("\nvalidation failed\nlog"),
        ),
        ("unsaid", RunStatus::Failed, None),
        ("done", RunStatus::Completed, None),
        ("succeeded", RunStatus::Cancelled, None),
    ] {
        let run = store
            .register_run(plan.id, "claude".to_owned(), None, None)
            .await?;
        store.record_run_agent_session(run.id, session).await?;
        store
            .settle_run(run.id, status, None, None, None, reason)
            .await?;
        record(&store, vec![call(session, "x", 10), call(session, "x", 20)]).await?;
    }
    record(&store, vec![call("no-run", "x", 20)]).await?;
    store
        .record_skill_events(&[
            outcome("stopped", "x", 21, SkillOutcome::Abandoned),
            outcome("succeeded", "x", 21, SkillOutcome::Success),
        ])
        .await?;
    let page = store
        .page_skill_calls("x", &window(0, 100, None), None, 50)
        .await?;
    assert_eq!(page.items.len(), 11);
    let mut notes: Vec<_> = page
        .items
        .iter()
        .filter_map(|entry| {
            let note = entry.note.as_deref()?;
            Some((entry.session_id.as_str(), entry.called_at.0, note))
        })
        .collect();
    notes.sort_unstable();
    // Every call of a run that did not finish, whatever its own outcome, and only with something
    // to say.
    let failed = "In a run that failed: validation failed";
    let stopped = "In a run that was stopped";
    assert_eq!(
        notes,
        [
            ("failed", 10, failed),
            ("failed", 20, failed),
            ("stopped", 10, stopped),
            ("stopped", 20, stopped),
            ("succeeded", 10, stopped),
            ("succeeded", 20, stopped),
        ]
    );
    Ok(())
}

/// Plan 01a26736: a failed run's note describes the run, so no one call is singled out by its
/// position as the cause: the early call and the last one carry the same note.
#[tokio::test]
async fn a_runs_failure_is_told_of_the_run_on_each_of_its_calls() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "someone".to_owned(),
            category: "spike".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let run = store
        .register_run(plan.id, "claude".to_owned(), None, None)
        .await?;
    store.record_run_agent_session(run.id, "s").await?;
    // Skills called early and late: the run's gate failed after both.
    record(
        &store,
        vec![call("s", "ot-plans", 10), call("s", "ot-plans", 20)],
    )
    .await?;
    store
        .settle_run(
            run.id,
            RunStatus::Failed,
            None,
            None,
            None,
            Some("cargo fmt failed"),
        )
        .await?;
    let page = store
        .page_skill_calls("ot-plans", &window(0, 100, None), None, 50)
        .await?;
    let notes: Vec<_> = page
        .items
        .iter()
        .map(|entry| (entry.called_at.0, entry.note.as_deref()))
        .collect();
    let note = Some("In a run that failed: cargo fmt failed");
    assert_eq!(notes, [(20, note), (10, note)]);
    Ok(())
}
