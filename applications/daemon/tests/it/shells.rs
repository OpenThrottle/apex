//! Shell terminals through a real `otd` (plan 74423800): open the login shell in a checkout or the
//! home folder, type into it, exit it, restart it, and the cap and local-only rules.

use std::time::Duration;

use crate::common::{Daemon, Timing};
use ot_client::domain::{Checkout, CheckoutKind, NewCheckout, NewRepository};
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
                | TerminalEvent::Busy { id, .. }
                | TerminalEvent::Retitled { id, .. }
                | TerminalEvent::Urls { id, .. } => id,
            };
            // Busy, title and URL changes are asserted by their own tests; the rest follow the
            // lifecycle.
            if about == id
                && !matches!(
                    event,
                    TerminalEvent::Busy { .. }
                        | TerminalEvent::Retitled { .. }
                        | TerminalEvent::Urls { .. }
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

#[tokio::test]
async fn a_shell_retitles_when_its_program_sets_a_title_or_takes_the_foreground()
-> anyhow::Result<()> {
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let otd = daemon(dir.path(), home.path()).await?;
    let client = otd.unix().await?;
    let mut events = client.terminals_subscribe().await?;

    let shell = client.terminals_open(None).await?;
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
    let shell = client.terminals_open(None).await?;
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
    let shell = client.terminals_open(None).await?;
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
    let shell = client.terminals_open(None).await?;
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
    let shell = client.terminals_open(None).await?;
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

    // Only a local client may clear, and only a running terminal.
    let phone = otd.tcp().await?;
    let denied = phone.terminals_clear(shell.id.clone()).await;
    assert!(
        matches!(&denied, Err(ot_client::ClientError::Call(e)) if e.code() == codes::FORBIDDEN),
        "{denied:?}"
    );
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

    let shell = client.terminals_open(None).await?;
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

    let phone = otd.tcp().await?;
    let denied = phone.terminals_foreground(shell.id.clone()).await;
    assert!(
        matches!(&denied, Err(ot_client::ClientError::Call(e)) if e.code() == codes::FORBIDDEN),
        "{denied:?}"
    );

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
    let shell = client.terminals_open(None).await?;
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
