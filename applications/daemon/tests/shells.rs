//! Shell terminals through a real `otd` (plan 74423800): open the login shell in a checkout or the
//! home folder, type into it, exit it, restart it, and the cap and local-only rules.

mod common;

use std::time::Duration;

use common::{Daemon, Timing};
use ot_client::domain::{Checkout, CheckoutKind, NewCheckout, NewRepository};
use ot_client::{
    Base64Bytes, Client, MAX_RUNNING_SHELLS, OtApiClient, Subscription, TerminalEvent,
    TerminalExit, TerminalId, TerminalKind, TerminalOutput, TerminalStatus, codes,
};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// A daemon whose `HOME` is an empty folder, so the shell reads none of the user's startup files.
async fn daemon(dir: &std::path::Path, home: &std::path::Path) -> anyhow::Result<Daemon> {
    Daemon::start_with_env(dir, FAST, &[], &[("HOME", home)]).await
}

async fn checkout(client: &Client, folder: &std::path::Path) -> anyhow::Result<Checkout> {
    let repo = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    Ok(client
        .checkout_register(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: folder.to_string_lossy().into_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?)
}

/// Types `line` and waits until the output holds `needle`.
async fn type_and_wait(
    client: &Client,
    id: &TerminalId,
    output: &mut Subscription<TerminalOutput>,
    line: &str,
    needle: &str,
) -> anyhow::Result<String> {
    client
        .terminals_input(id.clone(), Base64Bytes(line.as_bytes().to_vec()))
        .await?;
    let mut text = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match output
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("stream ended"))??
            {
                TerminalOutput::Snapshot { data, .. } => text = data.0,
                TerminalOutput::Data { data } => text.extend(data.0),
                TerminalOutput::Exited { exit } => anyhow::bail!("exited {exit:?}"),
            }
            let seen = String::from_utf8_lossy(&text).into_owned();
            if seen.contains(needle) {
                return Ok(seen);
            }
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("never saw {needle:?}"))?
}

/// The next event about `id`, skipping others.
async fn event_for(
    events: &mut Subscription<TerminalEvent>,
    id: &TerminalId,
) -> anyhow::Result<TerminalEvent> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let event = events
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
            let about = match &event {
                TerminalEvent::Started { terminal } => &terminal.id,
                TerminalEvent::Exited { id, .. }
                | TerminalEvent::Dismissed { id }
                | TerminalEvent::Busy { id, .. } => id,
            };
            // Busy flips are asserted by their own test; the rest follow the lifecycle.
            if about == id && !matches!(event, TerminalEvent::Busy { .. }) {
                return Ok(event);
            }
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("no event in time"))?
}

#[tokio::test]
async fn a_shell_opens_in_the_checkout_takes_input_and_closes_on_a_clean_exit() -> anyhow::Result<()>
{
    let (dir, home, work) = (
        tempfile::tempdir()?,
        tempfile::tempdir()?,
        tempfile::tempdir()?,
    );
    let otd = daemon(dir.path(), home.path()).await?;
    let client = otd.unix().await?;
    let checkout = checkout(&client, work.path()).await?;
    let mut events = client.terminals_subscribe().await?;

    let shell = client.terminals_open(Some(checkout.id)).await?;
    assert_eq!(shell.kind, TerminalKind::Shell);
    assert_eq!(shell.checkout_id, Some(checkout.id));
    assert_eq!(shell.action_id, None);
    assert_eq!(shell.status, TerminalStatus::Running);
    let folder = work
        .path()
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    assert!(
        shell.title.ends_with(&format!(" · {folder}")),
        "{}",
        shell.title
    );
    assert!(matches!(
        event_for(&mut events, &shell.id).await?,
        TerminalEvent::Started { .. }
    ));

    // Always a new shell, even in the same checkout.
    let second = client.terminals_open(Some(checkout.id)).await?;
    assert_ne!(second.id, shell.id);
    client.terminals_dismiss(second.id).await?;

    let mut output = client.terminals_subscribe_output(shell.id.clone()).await?;
    let seen = type_and_wait(
        &client,
        &shell.id,
        &mut output,
        "echo m-$((40+2)) $TERM_PROGRAM\n",
        "m-42",
    )
    .await?;
    assert!(seen.contains("m-42 OpenThrottle"), "{seen}");
    type_and_wait(&client, &shell.id, &mut output, "pwd -P\n", &folder).await?;

    client
        .terminals_input(shell.id.clone(), Base64Bytes(b"exit\n".to_vec()))
        .await?;
    assert_eq!(
        event_for(&mut events, &shell.id).await?,
        TerminalEvent::Exited {
            id: shell.id.clone(),
            exit: TerminalExit::Code(0)
        }
    );
    assert_eq!(
        event_for(&mut events, &shell.id).await?,
        TerminalEvent::Dismissed {
            id: shell.id.clone()
        }
    );
    assert!(client.terminals_list().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_failed_shell_stays_listed_and_restarts_in_the_same_folder() -> anyhow::Result<()> {
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let client = otd.unix().await?;
    let mut events = client.terminals_subscribe().await?;

    // No checkout: the home folder.
    let shell = client.terminals_open(None).await?;
    assert_eq!(shell.checkout_id, None);
    assert!(shell.title.ends_with(" · ~"), "{}", shell.title);
    assert_eq!(
        std::fs::canonicalize(&shell.cwd)?,
        std::fs::canonicalize(home.path())?
    );

    client
        .terminals_input(shell.id.clone(), Base64Bytes(b"exit 3\n".to_vec()))
        .await?;
    event_for(&mut events, &shell.id).await?; // started
    assert_eq!(
        event_for(&mut events, &shell.id).await?,
        TerminalEvent::Exited {
            id: shell.id.clone(),
            exit: TerminalExit::Code(3)
        }
    );
    let listed = client.terminals_list().await?;
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].status,
        TerminalStatus::Exited {
            exit: TerminalExit::Code(3)
        }
    );

    let fresh = client.terminals_restart(shell.id.clone()).await?;
    assert_ne!(fresh.id, shell.id);
    assert_eq!(fresh.kind, TerminalKind::Shell);
    assert_eq!(fresh.cwd, shell.cwd);
    assert_eq!(fresh.status, TerminalStatus::Running);
    let listed = client.terminals_list().await?;
    assert_eq!(
        listed.iter().map(|t| &t.id).collect::<Vec<_>>(),
        vec![&fresh.id]
    );
    client.terminals_dismiss(fresh.id).await?;
    Ok(())
}

#[tokio::test]
async fn the_eleventh_shell_is_refused_and_a_phone_may_not_open_one() -> anyhow::Result<()> {
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let client = otd.unix().await?;

    let mut open = Vec::new();
    for _ in 0..MAX_RUNNING_SHELLS {
        open.push(client.terminals_open(None).await?.id);
    }
    let refused = client.terminals_open(None).await;
    assert!(
        matches!(&refused, Err(ot_client::ClientError::Call(e))
            if e.code() == codes::INVALID && e.message().contains("close one")),
        "{refused:?}"
    );
    // Closing one makes room.
    client.terminals_dismiss(open.remove(0)).await?;
    open.push(client.terminals_open(None).await?.id);

    let phone = otd.tcp().await?;
    let denied = phone.terminals_open(None).await;
    assert!(
        matches!(&denied, Err(ot_client::ClientError::Call(e)) if e.code() == codes::FORBIDDEN),
        "{denied:?}"
    );
    for id in open {
        client.terminals_dismiss(id).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_shell_reports_busy_only_while_a_foreground_job_runs() -> anyhow::Result<()> {
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let client = otd.unix().await?;
    let mut events = client.terminals_subscribe().await?;

    let shell = client.terminals_open(None).await?;
    assert!(!shell.busy, "a shell at its prompt is idle");
    assert!(!client.terminals_list().await?[0].busy, "the list agrees");

    client
        .terminals_input(shell.id.clone(), Base64Bytes(b"sleep 2\n".to_vec()))
        .await?;
    for want in [true, false] {
        let flip = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let event = events
                    .next()
                    .await
                    .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
                if let TerminalEvent::Busy { id, busy } = event
                    && id == shell.id
                {
                    return anyhow::Ok(busy);
                }
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("no busy event in time"))??;
        assert_eq!(flip, want);
    }
    Ok(())
}
