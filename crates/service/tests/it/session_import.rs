//! `sessionImport.*` (plan 01a29eb2): the scan, the import job with its progress, cancelling it
//! part-way, and the saved dismissal of the one-time card.

use std::path::Path;
use std::time::Duration;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{NewProject, RepositoryId, SettingKey, SettingsScope};
use ot_api::{SessionImportProgress, SessionImportRowKind, SessionImportScan, SessionImportState};
use ot_service::{Config, Service};
use serde_json::json;

fn params(value: serde_json::Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let serde_json::Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

/// A Claude Code session of one prompt in `folder`, under `home/.claude/projects/p`.
fn claude_session(home: &Path, folder: &Path, n: usize) -> anyhow::Result<()> {
    claude_session_on(home, folder, n, "claude-opus-5")
}

/// [`claude_session`], recorded on `model`.
fn claude_session_on(home: &Path, folder: &Path, n: usize, model: &str) -> anyhow::Result<()> {
    let dir = home.join(".claude/projects/p");
    std::fs::create_dir_all(&dir)?;
    let id = format!("00000000-0000-4000-8000-{n:012}");
    let lines = [
        json!({"type":"user","sessionId":id,"cwd":folder,"timestamp":"2026-08-24T05:53:40.000Z",
            "message":{"role":"user","content":format!("Question {n}")}}),
        json!({"type":"assistant","sessionId":id,"cwd":folder,"timestamp":"2026-08-24T05:53:41.000Z",
            "message":{"model":model,"content":[{"type":"text","text":"An answer."}]}}),
    ];
    let text = lines.map(|l| l.to_string()).join("\n");
    std::fs::write(dir.join(format!("{id}.jsonl")), text)?;
    Ok(())
}

fn git_init(path: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(path)?;
    let status = std::process::Command::new("git")
        .arg("init")
        .arg("-q")
        .arg(path)
        .status()?;
    anyhow::ensure!(status.success(), "git init failed");
    Ok(())
}

struct Fixture {
    _dir: tempfile::TempDir,
    db: std::path::PathBuf,
    home: std::path::PathBuf,
    repo: std::path::PathBuf,
}

/// Three sessions in a Git folder, one in a folder that is gone.
fn fixture(repo_sessions: usize) -> anyhow::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    let repo = dir.path().join("repo");
    git_init(&repo)?;
    let repo = repo.canonicalize()?;
    for n in 0..repo_sessions {
        claude_session(&home, &repo, n)?;
    }
    claude_session(&home, &dir.path().join("gone"), 900)?;
    Ok(Fixture {
        db: dir.path().join("otd.db"),
        home,
        repo,
        _dir: dir,
    })
}

async fn open(fixture: &Fixture, pause: Duration) -> anyhow::Result<(Service, RpcModule<Service>)> {
    let config = Config {
        model_dir: fixture.db.with_file_name("no-model"),
        session_import_home: Some(fixture.home.clone()),
        session_import_pause: pause,
        ..Config::default()
    };
    let service = Service::open(&fixture.db, config).await?;
    let module: RpcModule<Service> = service.clone().into_rpc();
    Ok((service, module))
}

async fn chats(service: &Service) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar("SELECT COUNT(*) FROM chats")
        .fetch_one(service.store().pool())
        .await?)
}

async fn progress(module: &RpcModule<Service>) -> anyhow::Result<SessionImportProgress> {
    Ok(module
        .call("sessionImport.progress", ObjectParams::new())
        .await?)
}

async fn wait_for(
    module: &RpcModule<Service>,
    done: impl Fn(&SessionImportProgress) -> bool,
) -> anyhow::Result<SessionImportProgress> {
    for _ in 0..400 {
        let now = progress(module).await?;
        if done(&now) {
            return Ok(now);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    anyhow::bail!("the import did not get there")
}

#[tokio::test]
async fn nothing_is_scanned_or_imported_until_a_client_asks() -> anyhow::Result<()> {
    let fixture = fixture(3)?;
    let (service, module) = open(&fixture, Duration::ZERO).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(chats(&service).await?, 0);
    assert_eq!(progress(&module).await?.state, SessionImportState::Idle);

    let scan: SessionImportScan = module
        .call("sessionImport.scan", ObjectParams::new())
        .await?;
    // Scanning reads only.
    assert_eq!(chats(&service).await?, 0);
    assert!(scan.has_unimported);
    assert_eq!(scan.unimported, 4);
    assert!(!scan.card_dismissed);
    assert_eq!(scan.rows.len(), 1);
    let row = &scan.rows[0];
    assert_eq!(row.kind, SessionImportRowKind::Repository);
    assert_eq!(row.path, fixture.repo.to_string_lossy());
    assert_eq!(row.sessions, 3);
    assert!(row.preselected, "3 sessions in the last 30 days");
    assert_eq!(row.sources[0].source, "claude");
    assert_eq!(scan.missing.len(), 1);
    assert_eq!(scan.missing[0].kind, SessionImportRowKind::Missing);
    assert!(!scan.missing[0].preselected);
    Ok(())
}

#[tokio::test]
async fn start_imports_the_preselected_rows_and_reports_progress() -> anyhow::Result<()> {
    let fixture = fixture(3)?;
    let (service, module) = open(&fixture, Duration::ZERO).await?;
    let started: SessionImportProgress = module
        .call("sessionImport.start", params(json!({"request": {}}))?)
        .await?;
    assert_eq!(started.state, SessionImportState::Running);
    let done = wait_for(&module, |p| p.state != SessionImportState::Running).await?;
    assert_eq!(done.state, SessionImportState::Done, "{done:?}");
    assert_eq!((done.total, done.read, done.imported), (3, 3, 3));
    assert!(done.started_at.is_some() && done.finished_at.is_some());
    // The chats wait for the search index, which the progress reports.
    assert_eq!(chats(&service).await?, 3);
    assert_eq!(
        i64::try_from(done.indexing)?,
        service.store().search_dirty_count().await?
    );
    assert!(done.indexing >= 3);

    // The folder that is gone is still to import, by choosing it or `all`.
    let scan: SessionImportScan = module
        .call("sessionImport.scan", ObjectParams::new())
        .await?;
    assert_eq!(scan.unimported, 1);
    let again: SessionImportProgress = module
        .call(
            "sessionImport.start",
            params(json!({"request": {"all": true}}))?,
        )
        .await?;
    assert_eq!(again.state, SessionImportState::Running);
    let all = wait_for(&module, |p| p.state != SessionImportState::Running).await?;
    assert_eq!((all.total, all.imported), (4, 1), "{all:?}");
    assert_eq!(all.history_only, 1);
    assert!(
        all.skipped
            .iter()
            .any(|s| s.reason == "already imported" && s.sessions == 3)
    );
    assert_eq!(chats(&service).await?, 4);
    Ok(())
}

#[tokio::test]
async fn a_claude_model_is_stored_as_its_listed_family_or_as_recorded() -> anyhow::Result<()> {
    let fixture = fixture(0)?;
    claude_session_on(&fixture.home, &fixture.repo, 1, "claude-sonnet-5-5")?;
    claude_session_on(&fixture.home, &fixture.repo, 2, "claude-haiku-5-5")?;
    let (service, module) = open(&fixture, Duration::ZERO).await?;
    module
        .call::<_, SessionImportProgress>(
            "sessionImport.start",
            params(json!({"request": {"folders": [fixture.repo]}}))?,
        )
        .await?;
    let done = wait_for(&module, |p| p.state != SessionImportState::Running).await?;
    assert_eq!(done.imported, 2, "{done:?}");
    let models: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT t.prompt, c.model, t.model FROM chats c JOIN chat_turns t ON t.chat_id = c.id
         ORDER BY t.prompt",
    )
    .fetch_all(service.store().pool())
    .await?;
    let expected = [("Question 1", "sonnet"), ("Question 2", "claude-haiku-5-5")]
        .map(|(prompt, model)| (prompt.to_owned(), model.to_owned(), model.to_owned()));
    assert_eq!(models, expected);
    Ok(())
}

#[tokio::test]
async fn cancelling_keeps_the_chats_written_and_stops_before_the_next_session() -> anyhow::Result<()>
{
    let fixture = fixture(6)?;
    let (service, module) = open(&fixture, Duration::from_millis(400)).await?;
    module
        .call::<_, SessionImportProgress>("sessionImport.start", params(json!({"request": {}}))?)
        .await?;
    let part = wait_for(&module, |p| p.read >= 1).await?;
    assert_eq!(part.total, 6);
    let cancelling: SessionImportProgress = module
        .call("sessionImport.cancel", ObjectParams::new())
        .await?;
    assert_eq!(cancelling.state, SessionImportState::Cancelling);
    let end = wait_for(&module, |p| p.state != SessionImportState::Cancelling).await?;
    assert_eq!(end.state, SessionImportState::Cancelled, "{end:?}");
    assert!(end.read >= 1 && end.read < 6, "stopped part-way: {end:?}");
    // What was written stays, and nothing after the cancel was started.
    assert_eq!(chats(&service).await?, i64::from(end.read));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(chats(&service).await?, i64::from(end.read));
    assert_eq!(
        progress(&module).await?.state,
        SessionImportState::Cancelled
    );

    // A new import picks up the rest and skips what is there.
    module
        .call::<_, SessionImportProgress>("sessionImport.start", params(json!({"request": {}}))?)
        .await?;
    module
        .call::<_, SessionImportProgress>("sessionImport.cancel", ObjectParams::new())
        .await?;
    wait_for(&module, |p| {
        !matches!(
            p.state,
            SessionImportState::Running | SessionImportState::Cancelling
        )
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_second_start_while_one_runs_is_refused() -> anyhow::Result<()> {
    let fixture = fixture(4)?;
    let (_service, module) = open(&fixture, Duration::from_millis(300)).await?;
    module
        .call::<_, SessionImportProgress>("sessionImport.start", params(json!({"request": {}}))?)
        .await?;
    let second = module
        .call::<_, SessionImportProgress>("sessionImport.start", params(json!({"request": {}}))?)
        .await;
    assert!(second.is_err());
    module
        .call::<_, SessionImportProgress>("sessionImport.cancel", ObjectParams::new())
        .await?;
    wait_for(&module, |p| p.state == SessionImportState::Cancelled).await?;
    Ok(())
}

#[tokio::test]
async fn dismissing_the_card_is_remembered_across_restarts() -> anyhow::Result<()> {
    let fixture = fixture(3)?;
    {
        let (_service, module) = open(&fixture, Duration::ZERO).await?;
        module
            .call::<_, ()>("sessionImport.dismissCard", ObjectParams::new())
            .await?;
        let scan: SessionImportScan = module
            .call("sessionImport.scan", ObjectParams::new())
            .await?;
        assert!(scan.card_dismissed);
    }
    let (_service, module) = open(&fixture, Duration::ZERO).await?;
    let scan: SessionImportScan = module
        .call("sessionImport.scan", ObjectParams::new())
        .await?;
    assert!(scan.card_dismissed);
    assert!(scan.has_unimported);
    Ok(())
}

/// Import the fixture's repository sessions and the one whose folder is gone, and wait.
async fn import_all(module: &RpcModule<Service>) -> anyhow::Result<()> {
    module
        .call::<_, SessionImportProgress>(
            "sessionImport.start",
            params(json!({"request": {"all": true}}))?,
        )
        .await?;
    let done = wait_for(module, |p| p.state != SessionImportState::Running).await?;
    assert_eq!(done.state, SessionImportState::Done, "{done:?}");
    Ok(())
}

/// The modes of the chats that can resume, and of the history-only ones.
async fn modes(service: &Service) -> anyhow::Result<(Vec<String>, Vec<String>)> {
    let pool = service.store().pool();
    let resumable = sqlx::query_scalar(
        "SELECT access FROM chats WHERE import_history_reason IS NULL ORDER BY title",
    )
    .fetch_all(pool)
    .await?;
    let history = sqlx::query_scalar(
        "SELECT access FROM chats WHERE import_history_reason IS NOT NULL ORDER BY title",
    )
    .fetch_all(pool)
    .await?;
    Ok((resumable, history))
}

async fn default_access(
    service: &Service,
    scope: SettingsScope,
    access: &str,
) -> anyhow::Result<()> {
    service
        .store()
        .set_setting(scope, SettingKey::ChatDefaultAccess, &json!(access))
        .await?;
    Ok(())
}

async fn register(service: &Service, fixture: &Fixture) -> anyhow::Result<RepositoryId> {
    // A first import registers the checkout; its chats are then dropped.
    let module: RpcModule<Service> = service.clone().into_rpc();
    import_all(&module).await?;
    let repository = service
        .store()
        .resolve_checkout(&fixture.repo.to_string_lossy())
        .await?
        .ok_or_else(|| anyhow::anyhow!("the import registered no checkout"))?
        .checkout
        .repository_id;
    sqlx::query("DELETE FROM chats")
        .execute(service.store().pool())
        .await?;
    Ok(repository)
}

#[tokio::test]
async fn an_imported_thread_takes_the_global_default_and_its_turns_stay_supervised()
-> anyhow::Result<()> {
    let fixture = fixture(1)?;
    let (service, module) = open(&fixture, Duration::ZERO).await?;
    default_access(&service, SettingsScope::Global, "fullAccess").await?;
    import_all(&module).await?;
    let (resumable, history) = modes(&service).await?;
    assert_eq!(resumable, ["fullAccess"]);
    assert_eq!(history, ["supervised"]);
    let turns: Vec<String> = sqlx::query_scalar("SELECT DISTINCT access FROM chat_turns")
        .fetch_all(service.store().pool())
        .await?;
    assert_eq!(turns, ["supervised"]);
    Ok(())
}

#[tokio::test]
async fn an_imported_thread_is_supervised_with_no_default() -> anyhow::Result<()> {
    let fixture = fixture(1)?;
    let (service, module) = open(&fixture, Duration::ZERO).await?;
    import_all(&module).await?;
    let (resumable, history) = modes(&service).await?;
    assert_eq!(
        (resumable, history),
        (vec!["supervised".to_owned()], vec!["supervised".to_owned()])
    );
    Ok(())
}

#[tokio::test]
async fn a_repositorys_or_its_projects_default_wins_over_the_global_one() -> anyhow::Result<()> {
    for own in [true, false] {
        let fixture = fixture(1)?;
        let (service, module) = open(&fixture, Duration::ZERO).await?;
        let repository = register(&service, &fixture).await?;
        let scope = if own {
            SettingsScope::Repository(repository)
        } else {
            let project = service
                .store()
                .create_project(NewProject {
                    name: "Team".to_owned(),
                    ..NewProject::default()
                })
                .await?
                .project
                .id;
            service.store().link_repository(project, repository).await?;
            SettingsScope::Project(project)
        };
        default_access(&service, SettingsScope::Global, "fullAccess").await?;
        default_access(&service, scope, "autoAcceptEdits").await?;
        import_all(&module).await?;
        assert_eq!(modes(&service).await?.0, ["autoAcceptEdits"], "own: {own}");
    }
    Ok(())
}

#[tokio::test]
async fn imported_threads_are_raised_once_and_only_those_apex_has_not_run() -> anyhow::Result<()> {
    let fixture = fixture(4)?;
    {
        let (service, module) = open(&fixture, Duration::ZERO).await?;
        import_all(&module).await?;
        let pool = service.store().pool();
        // Question 1 has a turn of apex's own, the user moved Question 2, and Question 3 is an
        // ordinary thread.
        sqlx::query(
            "INSERT INTO chat_turns (id, chat_id, seq, prompt, access, targets, status, created_at)
             SELECT '00000000-0000-7000-8000-000000000001', id, 2, 'mine', 'supervised', '[]', 'COMPLETED', 9 FROM chats
             WHERE title = 'Question 1'",
        )
        .execute(pool)
        .await?;
        sqlx::query("UPDATE chats SET access = 'autoAcceptEdits' WHERE title = 'Question 2'")
            .execute(pool)
            .await?;
        sqlx::query(
            "UPDATE chats SET imported_driver = NULL, imported_session_id = NULL
             WHERE title = 'Question 3'",
        )
        .execute(pool)
        .await?;
        default_access(&service, SettingsScope::Global, "fullAccess").await?;
        assert_eq!(service.raise_imported_access().await?, Some(1));
        assert_eq!(
            modes(&service).await?,
            (
                ["fullAccess", "supervised", "autoAcceptEdits", "supervised"]
                    .map(str::to_owned)
                    .to_vec(),
                vec!["supervised".to_owned()]
            )
        );
        sqlx::query("UPDATE chats SET access = 'supervised' WHERE title = 'Question 0'")
            .execute(pool)
            .await?;
    }
    let (service, _module) = open(&fixture, Duration::ZERO).await?;
    assert_eq!(service.raise_imported_access().await?, None);
    assert_eq!(modes(&service).await?.0[0], "supervised");
    Ok(())
}
