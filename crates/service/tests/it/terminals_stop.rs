//! `terminals.stop` and `terminals.dismiss` answer at once (plan a80e5bd0): against a command that
//! traps SIGTERM, both return long before the 3 second grace period runs out, and the exit (or the
//! SIGKILL) follows in the background.

use std::time::{Duration, Instant};

use ot_api::OtApiServer as _;
use ot_api::domain::{CheckoutKind, NewCheckout, NewProjectAction, NewRepository};
use ot_api::{TerminalExit, TerminalStatus, TerminalSummary};
use ot_service::{Config, Service};

/// The default grace before SIGKILL is 3 seconds; an answer inside this is not waiting for it.
const INSTANT: Duration = Duration::from_millis(1_000);

/// Runs `command` as an action in a fresh checkout and waits until it has printed `ready`, so its
/// trap is installed.
async fn run(
    service: &Service,
    work: &std::path::Path,
    command: &str,
) -> anyhow::Result<TerminalSummary> {
    let repository = service
        .store()
        .register_repository(NewRepository {
            id: None,
            name: "app".to_owned(),
            remote_url: None,
            default_branch: None,
        })
        .await?;
    let checkout = service
        .store()
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: work.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let action = service
        .actions_create(NewProjectAction {
            repository_id: repository.id,
            name: "Stubborn".to_owned(),
            command: command.to_owned(),
            shortcut: None,
            run_on_settle: false,
            stop_on_settle: false,
            preview_url: None,
            open_preview: false,
        })
        .await?;
    let terminal = service.actions_run(action.id, checkout.id, None).await?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !work.join("ready").exists() {
        anyhow::ensure!(Instant::now() < deadline, "the command never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(terminal)
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .output()
        .is_ok_and(|out| out.status.success())
}

const STUBBORN: &str = "trap '' TERM HUP; echo $$ > pid; touch ready; while :; do sleep 0.1; done";

async fn open(dir: &std::path::Path) -> anyhow::Result<Service> {
    let config = Config {
        model_dir: dir.join("no-model"),
        ..Config::default()
    };
    Ok(Service::open(&dir.join("otd.db"), config).await?)
}

#[tokio::test]
async fn stop_answers_before_the_grace_runs_out_and_the_exit_follows() -> anyhow::Result<()> {
    let (data, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let service = open(data.path()).await?;
    let terminal = run(&service, work.path(), STUBBORN).await?;

    let started = Instant::now();
    let answer = service.terminals_stop(terminal.id.clone()).await?;
    assert!(started.elapsed() < INSTANT, "{:?}", started.elapsed());
    assert_eq!(answer.status, TerminalStatus::Running, "it ignores SIGTERM");

    // The SIGKILL after the grace period ends it, and the list says so.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let listed = service.terminals_list().await?;
        if let Some(TerminalStatus::Exited { exit }) = listed.first().map(|t| t.status.clone()) {
            assert!(matches!(exit, TerminalExit::Signal(_)), "{exit:?}");
            break;
        }
        anyhow::ensure!(Instant::now() < deadline, "it never exited");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

#[tokio::test]
async fn dismiss_removes_the_terminal_at_once_and_kills_it_afterwards() -> anyhow::Result<()> {
    let (data, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let service = open(data.path()).await?;
    let terminal = run(&service, work.path(), STUBBORN).await?;
    let pid = std::fs::read_to_string(work.path().join("pid"))?
        .trim()
        .to_owned();

    let started = Instant::now();
    service.terminals_dismiss(terminal.id.clone()).await?;
    assert!(started.elapsed() < INSTANT, "{:?}", started.elapsed());
    assert!(service.terminals_list().await?.is_empty());
    assert!(alive(&pid), "the process is still inside its grace period");

    let deadline = Instant::now() + Duration::from_secs(15);
    while alive(&pid) {
        anyhow::ensure!(Instant::now() < deadline, "the process was never killed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}
