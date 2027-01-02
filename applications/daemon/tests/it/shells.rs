//! Shell terminals through a real `otd` (plan 74423800): open the login shell in a checkout or the
//! home folder, type into it, exit it, restart it, the cap, and which paired
//! devices may.

use std::time::Duration;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{
    ChatAccess, Checkout, CheckoutKind, DevicePreset, NewCheckout, NewRepository,
};
use ot_client::{
    Base64Bytes, Client, MAX_RUNNING_SHELLS, OtApiClient, Subscription, TerminalEvent,
    TerminalExit, TerminalForeground, TerminalId, TerminalKind, TerminalOutput, TerminalStatus,
    codes,
};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// A daemon whose `HOME` is an empty folder, so the shell reads none of the user's startup files.
async fn daemon(dir: &std::path::Path, home: &std::path::Path) -> anyhow::Result<Daemon> {
    Daemon::start_with_env(dir, FAST, &[], &[(ot_platform::HOME_VAR, home)]).await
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
                | TerminalEvent::Busy { id, .. }
                | TerminalEvent::Retitled { id, .. }
                | TerminalEvent::Urls { id, .. }
                | TerminalEvent::Preview { id, .. }
                | TerminalEvent::OpenedUrl { id, .. } => id,
            };
            // Busy, title and URL changes are asserted by their own tests; the rest follow the
            // lifecycle.
            if about == id
                && !matches!(
                    event,
                    TerminalEvent::Busy { .. }
                        | TerminalEvent::Retitled { .. }
                        | TerminalEvent::Urls { .. }
                        | TerminalEvent::Preview { .. }
                )
            {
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

    let shell = client.terminals_open(Some(checkout.id), None).await?;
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
    let second = client.terminals_open(Some(checkout.id), None).await?;
    assert_ne!(second.id, shell.id);
    client.terminals_dismiss(second.id).await?;

    let mut output = client
        .terminals_subscribe_output(shell.id.clone(), None)
        .await?;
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
    let shell = client.terminals_open(None, None).await?;
    assert_eq!(shell.checkout_id, None);
    assert!(shell.title.ends_with(" · ~"), "{}", shell.title);
    assert_eq!(
        ot_platform::files::canonicalize(&shell.cwd)?,
        ot_platform::files::canonicalize(home.path())?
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
async fn the_eleventh_shell_is_refused_to_every_client() -> anyhow::Result<()> {
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let client = otd.unix().await?;

    let mut open = Vec::new();
    for _ in 0..MAX_RUNNING_SHELLS {
        open.push(client.terminals_open(None, None).await?.id);
    }
    let refused = client.terminals_open(None, None).await;
    assert!(
        matches!(&refused, Err(ot_client::ClientError::Call(e))
            if e.code() == codes::INVALID && e.message().contains("close one")),
        "{refused:?}"
    );
    // Closing one makes room.
    client.terminals_dismiss(open.remove(0)).await?;
    open.push(client.terminals_open(None, None).await?.id);

    // A paired device shares the cap.
    let phone = otd.tcp().await?;
    let refused = phone.terminals_open(None, None).await;
    assert!(
        matches!(&refused, Err(ot_client::ClientError::Call(e))
            if e.code() == codes::INVALID && e.message().contains("close one")),
        "{refused:?}"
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

    let shell = client.terminals_open(None, None).await?;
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

#[tokio::test]
async fn a_shell_retitles_when_its_program_sets_a_title_or_takes_the_foreground()
-> anyhow::Result<()> {
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let client = otd.unix().await?;
    let mut events = client.terminals_subscribe().await?;

    let shell = client.terminals_open(None, None).await?;
    let opened = shell.title.clone();
    assert_eq!(shell.program, None);

    client
        .terminals_input(
            shell.id.clone(),
            Base64Bytes(b"printf '\\033]0;live title\\007'; sleep 2\n".to_vec()),
        )
        .await?;
    let (title, program) = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let event = events
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
            if let TerminalEvent::Retitled { id, title, program } = event
                && id == shell.id
                && title == "live title"
                && program.is_some()
            {
                return anyhow::Ok((title, program));
            }
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("no retitle event in time"))??;
    assert_eq!(title, "live title");
    assert_eq!(program.as_deref(), Some("sleep"));
    let listed = client.terminals_list().await?;
    assert_ne!(opened, "live title");
    assert!(
        listed
            .iter()
            .any(|t| t.id == shell.id && t.title == "live title")
    );
    Ok(())
}

#[tokio::test]
async fn a_shell_lists_the_local_urls_it_prints_until_it_exits() -> anyhow::Result<()> {
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let client = otd.unix().await?;
    let mut events = client.terminals_subscribe().await?;
    let shell = client.terminals_open(None, None).await?;
    assert!(shell.urls.is_empty());

    // Coloured as Vite prints it, beside an address that is not local.
    client
        .terminals_input(
            shell.id.clone(),
            Base64Bytes(
                b"printf 'Local: http://localhost:\\033[1m5173\\033[22m/ Network: http://10.0.0.2:5173/\\n'\n"
                    .to_vec(),
            ),
        )
        .await?;
    let urls = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let event = events
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
            // The echo of the typed line comes first, with the escapes as typed.
            if let TerminalEvent::Urls { id, urls } = event
                && id == shell.id
                && urls.iter().any(|u| u == "http://localhost:5173/")
            {
                return anyhow::Ok(urls);
            }
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("no urls event in time"))??;
    assert!(urls.iter().all(|u| !u.contains("10.0.0.2")), "{urls:?}");
    let listed = client.terminals_list().await?;
    assert!(listed.iter().any(|t| t.id == shell.id && t.urls == urls));

    // A failed shell stays listed, with no URLs: nothing serves them any more.
    client
        .terminals_input(shell.id.clone(), Base64Bytes(b"exit 3\n".to_vec()))
        .await?;
    let exited = event_for(&mut events, &shell.id).await?;
    assert!(matches!(exited, TerminalEvent::Exited { .. }), "{exited:?}");
    let listed = client.terminals_list().await?;
    assert!(listed.iter().any(|t| t.id == shell.id && t.urls.is_empty()));
    Ok(())
}

#[tokio::test]
async fn a_shells_scrollback_and_screen_are_searchable() -> anyhow::Result<()> {
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let client = otd.unix().await?;
    let shell = client.terminals_open(None, None).await?;
    client.terminals_resize(shell.id.clone(), 5, 60).await?;
    let mut output = client
        .terminals_subscribe_output(shell.id.clone(), None)
        .await?;
    // More lines than the five rows, so the first scroll into history.
    type_and_wait(
        &client,
        &shell.id,
        &mut output,
        "for i in 1 2 3 4 5 6 7 8; do echo Needle-$i; done; echo done-$((6*7))\n",
        "done-42",
    )
    .await?;

    let found = client
        .terminals_search(shell.id.clone(), "needle-[0-9]".to_owned(), false, None)
        .await?;
    // The command line echoes `Needle-$i` too, which does not match `[0-9]`.
    assert_eq!(found.matches.len(), 8, "{found:?}");
    assert!(!found.truncated);
    assert_eq!(found.matches[0].text, "Needle-1");
    assert_eq!(found.matches[0].start_col, 0);
    assert!(found.total_lines > 5);
    assert!(
        found
            .matches
            .windows(2)
            .all(|w| w[0].start_line < w[1].start_line)
    );
    assert!(found.matches[7].start_line < found.total_lines);

    let exact = client
        .terminals_search(shell.id.clone(), "needle".to_owned(), true, None)
        .await?;
    assert!(exact.matches.is_empty());

    let capped = client
        .terminals_search(shell.id.clone(), "Needle-[0-9]".to_owned(), true, Some(3))
        .await?;
    assert_eq!(capped.matches.len(), 3);
    assert!(capped.truncated);

    let bad = client
        .terminals_search(shell.id.clone(), "(".to_owned(), true, None)
        .await;
    assert!(
        matches!(&bad, Err(ot_client::ClientError::Call(e)) if e.code() == codes::INVALID),
        "{bad:?}"
    );
    let missing = client
        .terminals_search(TerminalId("nope".to_owned()), "x".to_owned(), true, None)
        .await;
    assert!(
        matches!(&missing, Err(ot_client::ClientError::Call(e)) if e.code() == codes::NOT_FOUND),
        "{missing:?}"
    );

    client.terminals_dismiss(shell.id).await?;
    Ok(())
}

#[tokio::test]
async fn a_shells_screen_and_scrollback_are_readable_as_text() -> anyhow::Result<()> {
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let client = otd.unix().await?;
    let shell = client.terminals_open(None, None).await?;
    client.terminals_resize(shell.id.clone(), 5, 40).await?;
    let mut output = client
        .terminals_subscribe_output(shell.id.clone(), None)
        .await?;
    type_and_wait(
        &client,
        &shell.id,
        &mut output,
        "for i in 1 2 3 4 5 6 7 8; do echo Row-$i; done; echo done-$((6*7))\n",
        "done-42",
    )
    .await?;

    let screen = client.terminals_read_screen(shell.id.clone(), None).await?;
    assert_eq!((screen.rows, screen.cols), (5, 40));
    assert_eq!(screen.lines.len(), 5, "{screen:?}");
    assert_eq!(screen.scrollback_lines, 0);
    assert!(!screen.alt_screen);
    assert!(screen.lines.iter().any(|l| l == "done-42"), "{screen:?}");
    assert!(!screen.lines.iter().any(|l| l == "Row-1"));
    assert!(screen.lines.iter().all(|l| l == l.trim_end()));
    assert!(screen.lines.iter().all(|l| !l.contains('\x1b')));
    assert_eq!(screen.wrapped.len(), screen.lines.len());

    let more = client
        .terminals_read_screen(shell.id.clone(), Some(100))
        .await?;
    assert!(more.scrollback_lines > 0);
    assert_eq!(more.lines.len(), 5 + more.scrollback_lines as usize);
    assert!(more.lines.iter().any(|l| l == "Row-1"), "{more:?}");
    let rows: Vec<&String> = more
        .lines
        .iter()
        .filter(|l| l.starts_with("Row-"))
        .collect();
    assert_eq!(rows.len(), 8, "{more:?}");

    let missing = client
        .terminals_read_screen(TerminalId("nope".to_owned()), None)
        .await;
    assert!(
        matches!(&missing, Err(ot_client::ClientError::Call(e)) if e.code() == codes::NOT_FOUND),
        "{missing:?}"
    );

    client.terminals_dismiss(shell.id).await?;
    Ok(())
}

#[tokio::test]
async fn clearing_a_shell_drops_its_history_for_every_reader() -> anyhow::Result<()> {
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let client = otd.unix().await?;
    let shell = client.terminals_open(None, None).await?;
    client.terminals_resize(shell.id.clone(), 5, 60).await?;
    let mut output = client
        .terminals_subscribe_output(shell.id.clone(), None)
        .await?;
    type_and_wait(
        &client,
        &shell.id,
        &mut output,
        "for i in 1 2 3 4 5 6 7 8; do echo Gone-$i; done; echo done-$((6*7))\n",
        "done-42",
    )
    .await?;

    client.terminals_clear(shell.id.clone()).await?;
    let found = client
        .terminals_search(shell.id.clone(), "Gone-[0-9]".to_owned(), true, None)
        .await?;
    assert!(found.matches.is_empty(), "{found:?}");
    let screen = client
        .terminals_read_screen(shell.id.clone(), Some(100))
        .await?;
    assert_eq!(screen.scrollback_lines, 0, "{screen:?}");
    assert!(
        !screen.lines.iter().any(|l| l.contains("Gone-")),
        "{screen:?}"
    );

    // The live subscriber gets the cleared screen as a replacing snapshot, between data chunks:
    // what follows it adds on with nothing missed or repeated.
    client
        .terminals_input(
            shell.id.clone(),
            Base64Bytes(b"echo after-$((6*7))\n".to_vec()),
        )
        .await?;
    let mut text: Option<Vec<u8>> = None;
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match output
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("stream ended"))??
            {
                TerminalOutput::Snapshot { data, replace, .. } => {
                    if replace {
                        text = Some(data.0);
                    } else {
                        anyhow::ensure!(text.is_none(), "a plain snapshot after the clear");
                    }
                }
                TerminalOutput::Data { data } => {
                    if let Some(text) = &mut text {
                        text.extend(data.0);
                    }
                }
                TerminalOutput::Exited { exit } => anyhow::bail!("exited {exit:?}"),
            }
            if let Some(text) = &text {
                let seen = String::from_utf8_lossy(text);
                if seen.contains("after-42\r\n") {
                    return Ok(());
                }
            }
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("never saw the cleared screen and after-42"))??;
    let seen = String::from_utf8_lossy(text.as_deref().unwrap_or_default()).into_owned();
    assert!(!seen.contains("Gone-"), "{seen:?}");
    assert_eq!(seen.matches("after-42").count(), 1, "{seen:?}");

    // A new subscriber sees only the cleared screen, even one that says it holds everything.
    let mut again = client
        .terminals_subscribe_output(shell.id.clone(), Some(0))
        .await?;
    match again
        .next()
        .await
        .ok_or_else(|| anyhow::anyhow!("no snapshot"))??
    {
        TerminalOutput::Snapshot { data, start, .. } => {
            assert_eq!(start, None, "rendered, not raw bytes");
            let fresh = String::from_utf8_lossy(&data.0).into_owned();
            assert!(
                !fresh.contains("Gone-") && fresh.contains("after-42"),
                "{fresh:?}"
            );
        }
        other => anyhow::bail!("{other:?}"),
    }

    // Only a running terminal may be cleared.
    let missing = client.terminals_clear(TerminalId("nope".to_owned())).await;
    assert!(
        matches!(&missing, Err(ot_client::ClientError::Call(e)) if e.code() == codes::NOT_FOUND),
        "{missing:?}"
    );
    client
        .terminals_input(shell.id.clone(), Base64Bytes(b"exit 3\n".to_vec()))
        .await?;
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(item) = output.next().await {
            if matches!(item?, TerminalOutput::Exited { .. }) {
                return Ok(());
            }
        }
        anyhow::bail!("the stream ended without exited")
    })
    .await
    .map_err(|_| anyhow::anyhow!("the shell never exited"))??;
    let finished = client.terminals_clear(shell.id.clone()).await;
    assert!(
        matches!(&finished, Err(ot_client::ClientError::Call(e))
            if e.code() == codes::INVALID && e.message().contains("exited")),
        "{finished:?}"
    );
    client.terminals_dismiss(shell.id).await?;
    Ok(())
}

/// Polls `terminals.foreground` until it reads `want`.
async fn foreground_becomes(
    client: &Client,
    id: &TerminalId,
    want: &TerminalForeground,
) -> anyhow::Result<()> {
    let mut last = None;
    let reached = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let now = client.terminals_foreground(id.clone()).await?;
            if &now == want {
                return anyhow::Ok(());
            }
            last = Some(now);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    match reached {
        Ok(done) => done,
        Err(_) => anyhow::bail!("foreground never read {want:?}; last {last:?}"),
    }
}

#[tokio::test]
async fn closing_a_shell_asks_only_while_a_job_holds_it() -> anyhow::Result<()> {
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let client = otd.unix().await?;
    let idle = TerminalForeground::default();

    let shell = client.terminals_open(None, None).await?;
    foreground_becomes(&client, &shell.id, &idle).await?;

    client
        .terminals_input(shell.id.clone(), Base64Bytes(b"sleep 30\n".to_vec()))
        .await?;
    let sleeping = TerminalForeground {
        busy: true,
        process: Some("sleep".to_owned()),
    };
    foreground_becomes(&client, &shell.id, &sleeping).await?;

    // Ctrl-C hands the prompt back.
    client
        .terminals_input(shell.id.clone(), Base64Bytes(b"\x03".to_vec()))
        .await?;
    foreground_becomes(&client, &shell.id, &idle).await?;

    // A shell that exited closes without asking.
    client
        .terminals_input(shell.id.clone(), Base64Bytes(b"sleep 30\n".to_vec()))
        .await?;
    foreground_becomes(&client, &shell.id, &sleeping).await?;
    client.terminals_stop(shell.id.clone()).await?;
    foreground_becomes(&client, &shell.id, &idle).await?;
    client.terminals_dismiss(shell.id).await?;
    Ok(())
}

#[tokio::test]
async fn closing_a_shell_over_tmux_does_not_ask() -> anyhow::Result<()> {
    let installed = std::process::Command::new("tmux")
        .arg("-V")
        .output()
        .is_ok_and(|out| out.status.success());
    if !installed {
        eprintln!("skipping: tmux is not installed");
        return Ok(());
    }
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let client = otd.unix().await?;
    let shell = client.terminals_open(None, None).await?;
    foreground_becomes(&client, &shell.id, &TerminalForeground::default()).await?;

    // A private socket and no config, so the test touches no tmux server of the user's.
    let socket = home.path().join("tmux.sock");
    let line = format!("tmux -S '{}' -f /dev/null new-session\n", socket.display());
    client
        .terminals_input(shell.id.clone(), Base64Bytes(line.into_bytes()))
        .await?;
    // tmux is up once its socket exists; it must still read as idle.
    tokio::time::timeout(Duration::from_secs(20), async {
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("tmux never started"))?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let read = client.terminals_foreground(shell.id.clone()).await;
    let _ = std::process::Command::new("tmux")
        .arg("-S")
        .arg(&socket)
        .arg("kill-server")
        .status();
    assert_eq!(read?, TerminalForeground::default());
    client.terminals_dismiss(shell.id).await?;
    Ok(())
}

/// Every terminal method, over TCP, by a device paired with Full access (plan 01a2bf3d, D4).
#[tokio::test]
async fn a_full_device_uses_a_shell_from_open_to_dismiss() -> anyhow::Result<()> {
    let (dir, home, work) = (
        tempfile::tempdir()?,
        tempfile::tempdir()?,
        tempfile::tempdir()?,
    );
    let otd = daemon(dir.path(), home.path()).await?;
    let local = otd.unix().await?;
    let checkout = checkout(&local, work.path()).await?;
    let phone = otd.tcp().await?;

    // D5: this is no new reach. The same device can start a chat that runs any command as the user.
    let chat = phone
        .chat_create(
            None,
            None,
            None,
            None,
            Some(ChatAccess::FullAccess),
            Some(vec![checkout.id]),
            None,
        )
        .await?;
    assert_eq!(chat.access, ChatAccess::FullAccess);

    let shell = phone.terminals_open(Some(checkout.id), None).await?;
    phone.terminals_resize(shell.id.clone(), 7, 60).await?;
    let mut output = phone
        .terminals_subscribe_output(shell.id.clone(), None)
        .await?;
    type_and_wait(
        &phone,
        &shell.id,
        &mut output,
        "echo size-$(stty size | tr ' ' x)\n",
        "size-7x60",
    )
    .await?;

    foreground_becomes(&phone, &shell.id, &TerminalForeground::default()).await?;
    phone
        .terminals_input(shell.id.clone(), Base64Bytes(b"sleep 30\n".to_vec()))
        .await?;
    let sleeping = TerminalForeground {
        busy: true,
        process: Some("sleep".to_owned()),
    };
    foreground_becomes(&phone, &shell.id, &sleeping).await?;

    phone.terminals_clear(shell.id.clone()).await?;
    let screen = phone
        .terminals_read_screen(shell.id.clone(), Some(100))
        .await?;
    assert!(
        !screen.lines.iter().any(|l| l.contains("size-7x60")),
        "{screen:?}"
    );

    let fresh = phone.terminals_restart(shell.id.clone()).await?;
    assert_ne!(fresh.id, shell.id);
    assert_eq!(fresh.checkout_id, Some(checkout.id));
    // The user's own list shows it, as it shows one opened on the Mac.
    let listed = local.terminals_list().await?;
    assert_eq!(
        listed.iter().map(|t| &t.id).collect::<Vec<_>>(),
        vec![&fresh.id]
    );

    phone.terminals_stop(fresh.id.clone()).await?;
    tokio::time::timeout(Duration::from_secs(20), async {
        while phone
            .terminals_list()
            .await?
            .iter()
            .any(|t| t.status == TerminalStatus::Running)
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        anyhow::Ok(())
    })
    .await
    .map_err(|_| anyhow::anyhow!("the stopped shell kept running"))??;
    // A shell that ended cleanly has already left the list.
    if !local.terminals_list().await?.is_empty() {
        phone.terminals_dismiss(fresh.id).await?;
    }
    let last = phone.terminals_open(None, None).await?;
    phone.terminals_dismiss(last.id).await?;
    assert!(local.terminals_list().await?.is_empty());
    Ok(())
}

/// Every terminal method that acts on `id`, by its name, as `client` is answered.
async fn act_on(client: &Client, id: &TerminalId) -> Vec<(&'static str, Result<(), String>)> {
    fn code<T>(result: Result<T, ot_client::ClientError>) -> Result<(), String> {
        match result {
            Ok(_) => Ok(()),
            Err(ot_client::ClientError::Call(e)) => Err(e.code().to_string()),
            Err(other) => Err(other.to_string()),
        }
    }
    let keys = Base64Bytes(b"echo no\n".to_vec());
    vec![
        ("open", code(client.terminals_open(None, None).await)),
        ("restart", code(client.terminals_restart(id.clone()).await)),
        (
            "input",
            code(client.terminals_input(id.clone(), keys).await),
        ),
        ("clear", code(client.terminals_clear(id.clone()).await)),
        (
            "resize",
            code(client.terminals_resize(id.clone(), 5, 40).await),
        ),
        ("stop", code(client.terminals_stop(id.clone()).await)),
        (
            "foreground",
            code(client.terminals_foreground(id.clone()).await),
        ),
        ("dismiss", code(client.terminals_dismiss(id.clone()).await)),
    ]
}

#[tokio::test]
async fn read_only_and_standard_devices_are_refused_every_terminal_method() -> anyhow::Result<()> {
    const METHOD_NOT_FOUND: &str = "-32601";
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let local = otd.unix().await?;
    let shell = local.terminals_open(None, None).await?;
    for preset in [DevicePreset::ReadOnly, DevicePreset::Standard] {
        let invite = local.pairing_begin(Some(preset.scopes())).await?;
        let paired = otd.complete(&invite.payload, "tablet").await?;
        let device = otd.tcp_as(&paired.token).await?;
        for (method, answer) in act_on(&device, &shell.id).await {
            assert_eq!(
                answer,
                Err(METHOD_NOT_FOUND.to_owned()),
                "{method} by {preset:?}"
            );
        }
    }
    let listed = local.terminals_list().await?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].status, TerminalStatus::Running);
    Ok(())
}

/// How a device loses its shell.
#[derive(Clone, Copy, Debug)]
enum Loses {
    Connection,
    Pairing,
    Scope,
}

/// Its connection closes, with the shell's output on it, and nothing more it types arrives. The
/// shell stays the user's, running and listed.
#[tokio::test]
async fn a_device_that_leaves_is_revoked_or_lowered_leaves_its_shell_running() -> anyhow::Result<()>
{
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let local = otd.unix().await?;
    for how in [Loses::Connection, Loses::Pairing, Loses::Scope] {
        let paired = otd.pair("laptop").await?;
        let device = otd.tcp_as(&paired.token).await?;
        let shell = device.terminals_open(None, None).await?;
        let mut output = device
            .terminals_subscribe_output(shell.id.clone(), None)
            .await?;
        type_and_wait(
            &device,
            &shell.id,
            &mut output,
            "echo first-$((40+2))\n",
            "first-42",
        )
        .await?;

        match how {
            Loses::Connection => drop((output, device)),
            Loses::Pairing | Loses::Scope => {
                if matches!(how, Loses::Pairing) {
                    local.device_revoke(paired.device.id).await?;
                } else {
                    local
                        .device_set_scopes(paired.device.id, DevicePreset::Standard.scopes())
                        .await?;
                }
                // At once, whether or not the connection has closed yet.
                let typed = device
                    .terminals_input(
                        shell.id.clone(),
                        Base64Bytes(b"echo late-$((1+1))\n".to_vec()),
                    )
                    .await;
                assert!(typed.is_err(), "{how:?}: typed after losing access");
                tokio::time::timeout(Duration::from_secs(5), async {
                    while let Some(Ok(_)) = output.next().await {}
                    while device.ping().await.is_ok() {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .map_err(|_| anyhow::anyhow!("{how:?}: the open connection stayed open"))?;
            }
        }
        if matches!(how, Loses::Scope) {
            // It may come back, without terminals.
            let again = otd.tcp_as(&paired.token).await?;
            let refused = again
                .terminals_input(shell.id.clone(), Base64Bytes(b"echo late-2\n".to_vec()))
                .await;
            assert!(is_code(&refused, -32601), "{refused:?}");
        }

        let listed = local.terminals_list().await?;
        assert!(
            listed
                .iter()
                .any(|t| t.id == shell.id && t.status == TerminalStatus::Running),
            "{how:?}: {listed:?}"
        );
        // The user goes on in it, and what the device typed late never arrived.
        let mut output = local
            .terminals_subscribe_output(shell.id.clone(), None)
            .await?;
        let seen = type_and_wait(
            &local,
            &shell.id,
            &mut output,
            "echo mine-$((40+2))\n",
            "mine-42",
        )
        .await?;
        assert!(!seen.contains("late-"), "{how:?}: {seen}");
        local.terminals_dismiss(shell.id).await?;
    }
    Ok(())
}

/// A device cannot hold its connection open past a revocation with a call that never ends: input
/// the shell's program does not read.
#[tokio::test]
async fn a_revoked_device_with_stuck_input_loses_its_connection() -> anyhow::Result<()> {
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let local = otd.unix().await?;
    let paired = otd.pair("laptop").await?;
    let device = std::sync::Arc::new(otd.tcp_as(&paired.token).await?);
    let shell = device.terminals_open(None, None).await?;
    let mut output = device
        .terminals_subscribe_output(shell.id.clone(), None)
        .await?;
    type_and_wait(
        &device,
        &shell.id,
        &mut output,
        "stty raw -echo; echo raw-$((40+2)); sleep 60\n",
        "raw-42",
    )
    .await?;
    let stuck = tokio::spawn({
        let (device, id) = (std::sync::Arc::clone(&device), shell.id.clone());
        async move {
            device
                .terminals_input(id, Base64Bytes(vec![b'x'; 1024 * 1024]))
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!stuck.is_finished(), "the input was not stuck");

    local.device_revoke(paired.device.id).await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(_)) = output.next().await {}
    })
    .await
    .map_err(|_| anyhow::anyhow!("the revoked device still follows the shell"))?;
    assert!(stuck.await?.is_err());
    local.terminals_dismiss(shell.id).await?;
    Ok(())
}
