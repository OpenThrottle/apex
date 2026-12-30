//! Pages a terminal's commands open (plan 01a2bf4e), through a real `otd`, its launcher, `ot` and a
//! PTY: a stand-in program runs `$BROWSER <url>`, and a stand-in for the computer's opener records
//! what it is given, running `$BROWSER` itself when it is set, as `xdg-open` does.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use ot_client::domain::{
    ChatId, CheckoutId, CheckoutKind, NewCheckout, NewProjectAction, NewRepository, RepositoryId,
    SettingKey, SettingsScope,
};
use ot_client::{
    Base64Bytes, Client, OtApiClient, Subscription, TerminalEvent, TerminalId, TerminalStatus,
};

use crate::common::{Daemon, PATIENCE, Timing, bins};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

struct World {
    dir: tempfile::TempDir,
    otd: Daemon,
    client: Client,
    repository: RepositoryId,
    checkout: CheckoutId,
}

fn executable(path: &Path, text: &str) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(path, text)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

impl World {
    /// `browser` is otd's own `BROWSER`.
    async fn start(browser: Option<&str>) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let home = dir.path().join("home");
        // A browser to find, on a Mac and on Linux. Nothing here starts it.
        executable(
            &home.join("Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            "#!/bin/sh\nexit 1\n",
        )?;
        let tools = dir.path().join("tools");
        executable(&tools.join("google-chrome"), "#!/bin/sh\nexit 1\n")?;
        let opener = dir.path().join("opener");
        executable(
            &opener,
            &format!(
                "#!/bin/sh\nif [ -n \"$BROWSER\" ]; then exec \"$BROWSER\" \"$1\"; fi\n\
                 echo \"$1\" >> '{}'\n",
                dir.path().join("opened").display()
            ),
        )?;
        let path = PathBuf::from(format!(
            "{}:{}",
            tools.display(),
            std::env::var("PATH").unwrap_or_default()
        ));
        let mut env = vec![
            ("HOME", home.as_path()),
            ("PATH", path.as_path()),
            ("OT_HOST_OPENER", opener.as_path()),
            // A loaded test machine must not turn a slow answer into the computer's browser.
            ("OT_CALL_TIMEOUT_MS", Path::new("30000")),
        ];
        if let Some(browser) = browser {
            env.push(("BROWSER", Path::new(browser)));
        }
        let ot = bins::ot()?.display().to_string();
        let otd = Daemon::start_with_env(dir.path(), FAST, &["--ot-bin", &ot], &env).await?;
        let client = otd.unix().await?;
        client
            .settings_set(
                SettingsScope::Global,
                SettingKey::TerminalShell,
                serde_json::json!("/bin/sh"),
            )
            .await?;
        let repository = client
            .repository_register(NewRepository {
                name: "app".to_owned(),
                ..NewRepository::default()
            })
            .await?;
        let checkout = client
            .checkout_register(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: dir.path().display().to_string(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok(Self {
            dir,
            otd,
            client,
            repository: repository.id,
            checkout: checkout.id,
        })
    }

    async fn chat(&self) -> anyhow::Result<ChatId> {
        let chat = self
            .client
            .chat_create(
                None,
                None,
                None,
                None,
                None,
                Some(vec![self.checkout]),
                None,
            )
            .await?;
        Ok(chat.id)
    }

    async fn tabs(&self, chat: ChatId) -> anyhow::Result<Vec<String>> {
        let kept = self.client.browser_tabs_list(chat).await?;
        Ok(kept.tabs.into_iter().map(|tab| tab.url).collect())
    }

    async fn type_line(&self, id: &TerminalId, line: &str) -> anyhow::Result<()> {
        let bytes = Base64Bytes(format!("{line}\n").into_bytes());
        Ok(self.client.terminals_input(id.clone(), bytes).await?)
    }

    /// What the terminal shows once it shows `needle`, wrapped rows joined.
    async fn shows(&self, id: &TerminalId, needle: &str) -> anyhow::Result<String> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let screen = self
                .client
                .terminals_read_screen(id.clone(), Some(100))
                .await?;
            let mut text = String::new();
            for (line, wrapped) in screen.lines.iter().zip(&screen.wrapped) {
                text.push_str(line);
                if !wrapped {
                    text.push('\n');
                }
            }
            if text.contains(needle) {
                return Ok(text);
            }
            ensure!(Instant::now() < deadline, "never saw {needle:?}: {text}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The addresses the computer's opener was given, once there are `count`.
    async fn opened(&self, count: usize) -> anyhow::Result<Vec<String>> {
        let file = self.dir.path().join("opened");
        let deadline = Instant::now() + PATIENCE;
        loop {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            if text.lines().count() >= count {
                return Ok(text.lines().map(str::to_owned).collect());
            }
            ensure!(Instant::now() < deadline, "the computer got only {text:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// The next page a terminal opened: its terminal, thread and address.
async fn next_page(
    events: &mut Subscription<TerminalEvent>,
) -> anyhow::Result<(TerminalId, ChatId, String)> {
    tokio::time::timeout(PATIENCE, async {
        loop {
            let event = events.next().await.context("subscription ended")??;
            if let TerminalEvent::OpenedUrl {
                id, chat_id, url, ..
            } = event
            {
                return Ok((id, chat_id, url));
            }
        }
    })
    .await
    .context("no page in time")?
}

#[tokio::test]
async fn a_commands_page_opens_in_its_terminals_thread() -> anyhow::Result<()> {
    let world = World::start(None).await?;
    let client = &world.client;
    let (chat, other) = (world.chat().await?, world.chat().await?);
    let mut events = client.terminals_subscribe().await?;
    let shell = client.terminals_open(None, Some(chat)).await?;
    assert_eq!(shell.chat_id, Some(chat));

    let page = "https://a.example/login?code=1&x=2";
    world
        .type_line(&shell.id, &format!("\"$BROWSER\" '{page}'; echo status=$?"))
        .await?;
    assert_eq!(
        next_page(&mut events).await?,
        (shell.id.clone(), chat, page.to_owned())
    );
    let screen = world.shows(&shell.id, "status=0").await?;
    assert!(screen.contains(&format!("Opening {page}")), "{screen}");
    assert_eq!(world.tabs(chat).await?, [page]);

    // A project action's too, started from the other thread, and again after a restart.
    let action = client
        .actions_create(NewProjectAction {
            repository_id: world.repository,
            name: "Docs".to_owned(),
            command: "$BROWSER http://localhost:5173/docs; sleep 60".to_owned(),
            shortcut: None,
            run_on_settle: false,
            stop_on_settle: false,
            preview_url: None,
            open_preview: false,
        })
        .await?;
    let local = "http://localhost:5173/docs".to_owned();
    let run = client
        .actions_run(action.id, world.checkout, Some(other))
        .await?;
    assert_eq!(run.chat_id, Some(other));
    assert_eq!(
        next_page(&mut events).await?,
        (run.id.clone(), other, local.clone())
    );
    let again = client.terminals_restart(run.id).await?;
    assert_eq!(again.chat_id, Some(other));
    assert_eq!(
        next_page(&mut events).await?,
        (again.id, other, local.clone())
    );
    assert_eq!(world.tabs(other).await?, [local.clone(), local]);

    // What is not a web page is the computer's to open, and so is every page once it is asked for.
    world
        .type_line(&shell.id, "\"$BROWSER\" file:///tmp/x.html")
        .await?;
    assert_eq!(world.opened(1).await?, ["file:///tmp/x.html"]);
    client
        .settings_set(
            SettingsScope::Global,
            SettingKey::TerminalOpenPagesIn,
            serde_json::json!("computer"),
        )
        .await?;
    world
        .type_line(&shell.id, "\"$BROWSER\" https://b.example/")
        .await?;
    assert_eq!(
        world.opened(2).await?,
        ["file:///tmp/x.html", "https://b.example/"]
    );
    world.shows(&shell.id, "Opening https://b.example/").await?;
    assert_eq!(world.tabs(chat).await?, [page]);
    Ok(())
}

#[tokio::test]
async fn a_terminal_outside_a_thread_opens_pages_on_the_computer() -> anyhow::Result<()> {
    let world = World::start(None).await?;
    let shell = world.client.terminals_open(None, None).await?;
    assert_eq!(shell.chat_id, None);
    world
        .type_line(&shell.id, "\"$BROWSER\" https://a.example/")
        .await?;
    assert_eq!(world.opened(1).await?, ["https://a.example/"]);
    world.shows(&shell.id, "Opening https://a.example/").await?;
    assert_eq!(shell.status, TerminalStatus::Running);
    Ok(())
}

#[tokio::test]
async fn otds_own_browser_variable_reaches_its_terminals() -> anyhow::Result<()> {
    // Set by the user, or set to nothing: kept. Another otd's launcher, in whose terminal this otd
    // was started: replaced by its own.
    for (set, seen) in [
        ("firefox", "[firefox]"),
        ("", "[]"),
        ("/other/bin/ot-open-url", "/bin/ot-open-url]"),
    ] {
        let world = World::start(Some(set)).await?;
        let shell = world.client.terminals_open(None, None).await?;
        world.type_line(&shell.id, "echo \"[$BROWSER]\"").await?;
        let screen = world.shows(&shell.id, seen).await?;
        assert!(!screen.contains("/other/"), "{screen}");
        drop(world.otd);
    }
    Ok(())
}
