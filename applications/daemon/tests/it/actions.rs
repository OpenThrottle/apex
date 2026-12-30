//! Project actions and their terminals through a real `otd`: save an action, run it in a checkout,
//! read its output and exit, the one-run-at-a-time and cap rules,
//! and which paired devices may.

use std::time::Duration;

use crate::common::{Daemon, PATIENCE, Timing, is_code};
use ot_client::domain::{
    ActionSuggestion, ActionSuggestionSource, Checkout, CheckoutKind, DevicePreset,
    MAX_ACTIONS_PER_REPOSITORY, NewCheckout, NewProjectAction, NewRepository, ProjectAction,
    ProjectActionPatch, Repository,
};
use ot_client::{
    Base64Bytes, Change, Client, Conflict, EntityChanged, OtApiClient, Subscription, TerminalEvent,
    TerminalExit, TerminalOutput, TerminalStatus, codes,
};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

async fn setup(
    client: &Client,
    folder: &std::path::Path,
) -> anyhow::Result<(Repository, Checkout)> {
    let init = std::process::Command::new("git")
        .arg("init")
        .arg("--quiet")
        .arg(folder)
        .status()?;
    anyhow::ensure!(init.success(), "git init failed");
    let repo = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = client
        .checkout_register(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: folder.to_string_lossy().into_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok((repo, checkout))
}

async fn action(
    client: &Client,
    repo: &Repository,
    name: &str,
    command: &str,
) -> anyhow::Result<ProjectAction> {
    Ok(client
        .actions_create(NewProjectAction {
            repository_id: repo.id,
            name: name.to_owned(),
            command: command.to_owned(),
            shortcut: None,
            run_on_settle: false,
            stop_on_settle: false,
            preview_url: None,
            open_preview: false,
        })
        .await?)
}

/// Everything a terminal prints, and how it exited.
async fn read_to_end(
    client: &Client,
    id: &ot_client::TerminalId,
) -> anyhow::Result<(String, TerminalExit)> {
    let mut output = client.terminals_subscribe_output(id.clone(), None).await?;
    let mut text = Vec::new();
    tokio::time::timeout(PATIENCE, async {
        loop {
            match output
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("stream ended"))??
            {
                TerminalOutput::Snapshot { data, .. } => text = data.0,
                TerminalOutput::Data { data } => text.extend(data.0),
                TerminalOutput::Exited { exit } => {
                    return Ok((String::from_utf8_lossy(&text).into_owned(), exit));
                }
            }
        }
    })
    .await?
}

async fn next_change(sub: &mut Subscription<EntityChanged>) -> anyhow::Result<EntityChanged> {
    Ok(tokio::time::timeout(Duration::from_secs(10), sub.next())
        .await
        .map_err(|_| anyhow::anyhow!("no entity change in time"))?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??)
}

async fn next_event(sub: &mut Subscription<TerminalEvent>) -> anyhow::Result<TerminalEvent> {
    Ok(tokio::time::timeout(Duration::from_secs(10), sub.next())
        .await
        .map_err(|_| anyhow::anyhow!("no terminal event in time"))?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??)
}

#[tokio::test]
async fn an_action_runs_in_a_checkout_and_reports_its_output_and_exit() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (repo, checkout) = setup(&client, work.path()).await?;

    let mut changes: Subscription<EntityChanged> = client.entity_subscribe_changes(None).await?;
    let mut events = client.terminals_subscribe().await?;
    let echo = action(&client, &repo, "Echo", "echo hi").await?;
    // The save is on the change stream (the repository registration came first).
    loop {
        if next_change(&mut changes).await?.change == Change::ProjectActionsChanged(repo.id) {
            break;
        }
    }
    assert_eq!(
        client.actions_list(repo.id).await?,
        std::slice::from_ref(&echo)
    );

    let terminal = client.actions_run(echo.id, checkout.id, None).await?;
    assert_eq!(terminal.action_id, Some(echo.id));
    assert_eq!(terminal.checkout_id, Some(checkout.id));
    assert_eq!(terminal.kind, ot_client::TerminalKind::Action);
    assert_eq!(terminal.title, "Echo");
    assert!(matches!(
        next_event(&mut events).await?,
        TerminalEvent::Started { terminal: started } if started.id == terminal.id
    ));

    let (text, exit) = read_to_end(&client, &terminal.id).await?;
    assert!(text.contains("hi"), "output was {text:?}");
    assert_eq!(exit, TerminalExit::Code(0));
    assert_eq!(
        next_event(&mut events).await?,
        TerminalEvent::Exited {
            id: terminal.id.clone(),
            exit: TerminalExit::Code(0)
        }
    );

    // Finished terminals stay listed and still replay.
    let listed = client.terminals_list().await?;
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].status,
        TerminalStatus::Exited {
            exit: TerminalExit::Code(0)
        }
    );
    assert!(read_to_end(&client, &terminal.id).await?.0.contains("hi"));

    // Running again replaces the finished terminal.
    let again = client.actions_run(echo.id, checkout.id, None).await?;
    assert_ne!(again.id, terminal.id);
    assert_eq!(client.terminals_list().await?.len(), 1);
    client.terminals_dismiss(again.id.clone()).await?;
    assert!(client.terminals_list().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn running_an_action_that_runs_returns_the_same_terminal_until_it_stops() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (repo, checkout) = setup(&client, work.path()).await?;
    let sleeper = action(&client, &repo, "Sleep", "sleep 5").await?;

    let first = client.actions_run(sleeper.id, checkout.id, None).await?;
    let second = client.actions_run(sleeper.id, checkout.id, None).await?;
    assert_eq!(first.id, second.id);
    assert_eq!(second.status, TerminalStatus::Running);

    // Stop answers at once (plan a80e5bd0); the exit follows on the output stream.
    client.terminals_stop(first.id.clone()).await?;
    let (_, exit) = read_to_end(&client, &first.id).await?;
    assert!(matches!(exit, TerminalExit::Signal(_)), "{exit:?}");
    // Input to a finished terminal is refused.
    assert!(
        client
            .terminals_input(first.id.clone(), Base64Bytes(b"x".to_vec()))
            .await
            .is_err()
    );

    // Restarting a finished terminal runs it afresh.
    let restarted = client.terminals_restart(first.id.clone()).await?;
    assert_ne!(restarted.id, first.id);
    assert_eq!(restarted.status, TerminalStatus::Running);
    // Restarting a running one stops it and starts another.
    let restarted_again = client.terminals_restart(restarted.id.clone()).await?;
    assert_ne!(restarted_again.id, restarted.id);
    client.terminals_dismiss(restarted_again.id).await?;
    Ok(())
}

#[tokio::test]
async fn the_fifty_first_action_is_refused() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (repo, _checkout) = setup(&client, work.path()).await?;

    for n in 0..MAX_ACTIONS_PER_REPOSITORY {
        action(&client, &repo, &format!("Action {n}"), "true").await?;
    }
    let Err(refused) = client
        .actions_create(NewProjectAction {
            repository_id: repo.id,
            name: "One too many".to_owned(),
            command: "true".to_owned(),
            shortcut: None,
            run_on_settle: false,
            stop_on_settle: false,
            preview_url: None,
            open_preview: false,
        })
        .await
    else {
        anyhow::bail!("the 51st action was accepted");
    };
    let ot_client::ClientError::Call(object) = refused else {
        anyhow::bail!("unexpected error: {refused}");
    };
    assert_eq!(object.code(), codes::ACTION_REFUSED);
    assert_eq!(
        Conflict::from_error(&object),
        Some(Conflict::ActionCapReached {
            max: u32::try_from(MAX_ACTIONS_PER_REPOSITORY)?
        })
    );
    assert!(object.message().contains("at most 50 actions"));

    Ok(())
}

/// Every action method, over TCP, by a device paired with Full access (plan 01a2bf3d, D4).
#[tokio::test]
async fn a_full_device_manages_and_runs_project_actions() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let local = otd.unix().await?;
    let (repo, checkout) = setup(&local, work.path()).await?;
    let phone = otd.tcp().await?;

    let first = action(&phone, &repo, "First", "echo first").await?;
    let second = action(&phone, &repo, "Second", "echo second").await?;
    let changed = phone
        .actions_update(
            first.id,
            ProjectActionPatch {
                command: Some("echo from-the-phone".to_owned()),
                ..ProjectActionPatch::default()
            },
        )
        .await?;
    assert_eq!(changed.command, "echo from-the-phone");
    phone
        .actions_reorder(repo.id, vec![second.id, first.id])
        .await?;
    let order: Vec<_> = local
        .actions_list(repo.id)
        .await?
        .into_iter()
        .map(|a| a.id)
        .collect();
    assert_eq!(order, [second.id, first.id]);

    let terminal = phone.actions_run(first.id, checkout.id, None).await?;
    let (text, exit) = read_to_end(&phone, &terminal.id).await?;
    assert!(text.contains("from-the-phone"), "output was {text:?}");
    assert_eq!(exit, TerminalExit::Code(0));

    phone.actions_delete(second.id).await?;
    let left: Vec<_> = local
        .actions_list(repo.id)
        .await?
        .into_iter()
        .map(|a| a.id)
        .collect();
    assert_eq!(left, [first.id]);
    Ok(())
}

#[tokio::test]
async fn read_only_and_standard_devices_may_not_touch_or_run_an_action() -> anyhow::Result<()> {
    const METHOD_NOT_FOUND: i32 = -32601;
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let local = otd.unix().await?;
    let (repo, checkout) = setup(&local, work.path()).await?;
    let saved = action(&local, &repo, "Echo", "echo hi").await?;
    for preset in [DevicePreset::ReadOnly, DevicePreset::Standard] {
        let invite = local.pairing_begin(Some(preset.scopes())).await?;
        let paired = otd.complete(&invite.payload, "tablet").await?;
        let device = otd.tcp_as(&paired.token).await?;
        // Reading them is `read`.
        assert_eq!(
            device.actions_list(repo.id).await?,
            std::slice::from_ref(&saved)
        );
        let new = NewProjectAction {
            repository_id: repo.id,
            name: "Mine".to_owned(),
            command: "true".to_owned(),
            shortcut: None,
            run_on_settle: false,
            stop_on_settle: false,
            preview_url: None,
            open_preview: false,
        };
        let patch = ProjectActionPatch::default();
        for (method, refused) in [
            ("create", device.actions_create(new).await.map(drop)),
            (
                "update",
                device.actions_update(saved.id, patch).await.map(drop),
            ),
            (
                "reorder",
                device
                    .actions_reorder(repo.id, vec![saved.id])
                    .await
                    .map(drop),
            ),
            (
                "run",
                device
                    .actions_run(saved.id, checkout.id, None)
                    .await
                    .map(drop),
            ),
            ("delete", device.actions_delete(saved.id).await),
        ] {
            assert!(
                is_code(&refused, METHOD_NOT_FOUND),
                "{method} by {preset:?}: {refused:?}"
            );
        }
    }
    assert_eq!(local.actions_list(repo.id).await?, [saved]);
    assert!(local.terminals_list().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn suggestions_come_from_the_primary_checkouts_package_json() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (repo, _checkout) = setup(&client, work.path()).await?;

    // No package.json: nothing to suggest.
    assert!(client.actions_suggest(repo.id).await?.is_empty());

    std::fs::write(
        work.path().join("package.json"),
        r#"{"scripts":{"test":"vitest","dev":"vite","pretest":"tsc","build":"vite build"}}"#,
    )?;
    std::fs::write(
        work.path().join("pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\n",
    )?;
    // A saved action does not hide its script: that is the app's job.
    action(&client, &repo, "Dev", "pnpm run dev").await?;
    let suggestion = |name: &str| ActionSuggestion {
        name: name.to_owned(),
        command: format!("pnpm run {name}"),
        source: ActionSuggestionSource::PackageJson,
    };
    assert_eq!(
        client.actions_suggest(repo.id).await?,
        [suggestion("test"), suggestion("dev"), suggestion("build")]
    );

    // Read on demand: a removed file is noticed on the next call.
    std::fs::remove_file(work.path().join("package.json"))?;
    assert!(client.actions_suggest(repo.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn suggestions_for_an_unknown_repository_are_not_found() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let unknown = client
        .actions_suggest(ot_client::domain::RepositoryId::new_v7())
        .await;
    assert!(
        matches!(&unknown, Err(ot_client::ClientError::Call(e)) if e.code() == codes::NOT_FOUND),
        "{unknown:?}"
    );
    Ok(())
}

/// The next word on a preview, past the other events.
async fn next_preview(
    events: &mut Subscription<TerminalEvent>,
) -> anyhow::Result<(ot_client::TerminalId, bool)> {
    loop {
        if let TerminalEvent::Preview { id, ready } = next_event(events).await? {
            return Ok((id, ready));
        }
    }
}

/// Plan 01a2bf50, decision 15: a run says once its preview URL answers, and gives up when the
/// action fails first.
#[tokio::test]
async fn a_run_says_when_its_preview_answers() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (repo, checkout) = setup(&client, work.path()).await?;
    let mut events = client.terminals_subscribe().await?;
    // A port that was free a moment ago.
    let held = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = held.local_addr()?;
    drop(held);
    let local = format!("http://localhost:{}/app", address.port());
    let new = |name: &str, command: &str, url: &str, open_preview| NewProjectAction {
        repository_id: repo.id,
        name: name.to_owned(),
        command: command.to_owned(),
        shortcut: None,
        run_on_settle: false,
        stop_on_settle: false,
        preview_url: Some(url.to_owned()),
        open_preview,
    };

    let fails = client
        .actions_create(new("Fails", "exit 3", &local, true))
        .await?;
    let failed = client.actions_run(fails.id, checkout.id, None).await?;
    assert_eq!(next_preview(&mut events).await?, (failed.id, false));

    // One that opens nothing carries its URL and is never waited for.
    let quiet = client
        .actions_create(new("Quiet", "sleep 60", &local, false))
        .await?;
    let quiet = client.actions_run(quiet.id, checkout.id, None).await?;
    assert_eq!(quiet.preview_url.as_deref(), Some(local.as_str()));

    let dev = client
        .actions_create(new("Dev", "sleep 60", &local, true))
        .await?;
    let run = client.actions_run(dev.id, checkout.id, None).await?;
    assert_eq!(run.preview_url.as_deref(), Some(local.as_str()));
    assert!(!run.preview_ready);
    let _server = std::net::TcpListener::bind(address)?;
    assert_eq!(next_preview(&mut events).await?, (run.id.clone(), true));
    // Run again: the same terminal, already answering.
    let again = client.actions_run(dev.id, checkout.id, None).await?;
    assert_eq!((&again.id, again.preview_ready), (&run.id, true));

    // Not on this machine: nothing to wait for.
    let away = client
        .actions_create(new("Away", "sleep 60", "https://example.com", true))
        .await?;
    let away = client.actions_run(away.id, checkout.id, None).await?;
    assert!(away.preview_ready);
    let listed = client.terminals_list().await?;
    assert!(listed.iter().any(|t| t.id == quiet.id && !t.preview_ready));
    Ok(())
}
