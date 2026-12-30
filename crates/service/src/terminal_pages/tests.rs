use std::sync::Arc;

use ot_api::domain::{ChatAccess, NewChat};
use ot_browser::{Browser, BrowserHost, Child, Finder, LaunchArgs, Launcher};

use super::*;
use crate::{Config, HookConfig};

/// Finds a browser, or none, and refuses to launch it: opening a tab must not start one.
struct Fake(bool);

impl Finder for Fake {
    fn find(&self) -> Option<Browser> {
        self.0.then(|| Browser {
            name: "Fake".to_owned(),
            path: PathBuf::from("/nowhere/browser"),
        })
    }
}

impl Launcher for Fake {
    fn launch(&self, _: &LaunchArgs) -> io::Result<Box<dyn Child>> {
        Err(io::Error::other("no browser in tests"))
    }
}

async fn open(dir: &Path, browser: bool) -> anyhow::Result<(Service, ChatId)> {
    let config = Config {
        model_dir: dir.join("no-model"),
        browser: BrowserHost::new(Arc::new(Fake(browser)), Arc::new(Fake(browser))),
        ..Config::default()
    };
    let service = Service::open(&dir.join("otd.db"), config).await?;
    let chat = service
        .store
        .create_chat(NewChat {
            id: None,
            title: "c".to_owned(),
            title_set_by_user: true,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?
        .id;
    // The browser profile under a folder of the test's own.
    service
        .store
        .set_setting(
            SettingsScope::Global,
            SettingKey::BrowserLocation,
            &serde_json::json!(dir.join("profile")),
        )
        .await?;
    Ok((service, chat))
}

async fn tabs(service: &Service, chat: ChatId) -> anyhow::Result<Vec<String>> {
    let kept = service.browser_tabs_list_now(chat).await?;
    Ok(kept.tabs.into_iter().map(|tab| tab.url).collect())
}

#[tokio::test]
async fn a_page_opens_in_the_thread_only_when_it_can_and_should() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (service, chat) = open(dir.path(), true).await?;
    let mut events = service.terminals.follow();
    let shell = service.terminals_open_impl(None, Some(chat)).await?.id;
    let plain = service.terminals_open_impl(None, None).await?.id;
    let page = "https://a.example/";

    let opened = service.terminals_open_url_impl(shell.clone(), page).await?;
    let TerminalUrlTarget::Thread { chat_id, tab_id } = opened else {
        anyhow::bail!("{opened:?}");
    };
    assert_eq!(chat_id, chat);
    let event = loop {
        let event = events.recv().await?;
        if matches!(event, TerminalEvent::OpenedUrl { .. }) {
            break event;
        }
    };
    assert_eq!(
        event,
        TerminalEvent::OpenedUrl {
            id: shell.clone(),
            chat_id: chat,
            tab_id,
            url: page.to_owned()
        }
    );
    // A page on this machine is kept as a tab too, with no client connected.
    let local = "http://localhost:5173/";
    service
        .terminals_open_url_impl(shell.clone(), local)
        .await?;
    assert_eq!(tabs(&service, chat).await?, [page, local]);

    for (terminal, url) in [
        (&plain, page),
        (&shell, "file:///etc/passwd"),
        (&shell, "vscode://file/x"),
        (&shell, "javascript:alert(1)"),
        (&shell, "https://"),
    ] {
        let target = service
            .terminals_open_url_impl(terminal.clone(), url)
            .await?;
        assert_eq!(target, TerminalUrlTarget::Computer, "{url}");
    }
    let unknown = TerminalId("nope".to_owned());
    let refused = service.terminals_open_url_impl(unknown, page).await;
    assert!(refused.is_err_and(|err| err.code() == ot_api::codes::NOT_FOUND));

    service
        .store
        .set_setting(
            SettingsScope::Global,
            SettingKey::TerminalOpenPagesIn,
            &serde_json::json!("computer"),
        )
        .await?;
    let target = service.terminals_open_url_impl(shell.clone(), page).await?;
    assert_eq!(target, TerminalUrlTarget::Computer);
    service
        .store
        .clear_setting(SettingsScope::Global, SettingKey::TerminalOpenPagesIn)
        .await?;
    // A thread that takes no tabs any more.
    service.store.archive_chat(chat).await?;
    let target = service.terminals_open_url_impl(shell, page).await?;
    assert_eq!(target, TerminalUrlTarget::Computer);
    service.stop_terminals().await;
    Ok(())
}

#[tokio::test]
async fn with_no_browser_the_computer_opens_the_page() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (service, chat) = open(dir.path(), false).await?;
    let shell = service.terminals_open_impl(None, Some(chat)).await?.id;
    let target = service
        .terminals_open_url_impl(shell, "https://a.example/")
        .await?;
    assert_eq!(target, TerminalUrlTarget::Computer);
    assert!(tabs(&service, chat).await?.is_empty());
    service.stop_terminals().await;
    Ok(())
}

#[tokio::test]
async fn a_browser_that_is_set_is_kept_even_empty() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let ot = dir.path().join("ot");
    std::fs::write(&ot, "")?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        hooks: Some(HookConfig {
            ot_bin: ot,
            socket: dir.path().join("otd.sock"),
        }),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let given = |set: Option<&str>| {
        let mut spec = TerminalSpec::new("true", "/");
        if let Some(set) = set {
            spec.env.insert("BROWSER".to_owned(), set.to_owned());
        }
        service.give_launcher(&mut spec);
        assert_eq!(spec.id_env.as_deref(), Some("OT_TERMINAL_ID"));
        spec.env.get("BROWSER").cloned()
    };
    assert_eq!(given(Some("firefox")).as_deref(), Some("firefox"));
    assert_eq!(given(Some("")).as_deref(), Some(""));
    let launcher = given(None).unwrap_or_default();
    assert!(launcher.ends_with("/bin/ot-open-url"), "{launcher}");
    assert_eq!(
        std::fs::metadata(&launcher)?.permissions().mode() & 0o777,
        0o700
    );
    Ok(())
}

#[test]
fn the_launcher_is_one_plain_path_or_nothing() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = std::fs::canonicalize(dir.path())?;
    let ot = root.join("an app's folder").join("ot");
    let socket = root.join("otd.sock");
    assert_eq!(launcher(&root, &ot, &socket), None, "no such ot");
    assert_eq!(launcher(&root, Path::new("ot"), &socket), None, "on PATH");
    std::fs::create_dir_all(root.join("an app's folder"))?;
    // It prints what it is run with, so the quoting is the shell's to judge.
    std::fs::write(&ot, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n")?;
    std::fs::set_permissions(&ot, std::fs::Permissions::from_mode(0o755))?;

    let path = launcher(&root, &ot, &socket).unwrap_or_default();
    let out = std::process::Command::new(&path)
        .arg("https://a.example/?a=1&b='2'")
        .output()?;
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!(
            "terminal\nopen-url\n--socket\n{}\n--\nhttps://a.example/?a=1&b='2'\n",
            socket.display()
        )
    );
    // Damaged, it is written again.
    std::fs::write(&path, "")?;
    assert_eq!(launcher(&root, &ot, &socket), Some(path.clone()));
    assert!(std::fs::read_to_string(&path)?.contains("open-url"));

    for folder in ["a b", "a'b", "a\"b", "a:b", "a%sb", "a$b"] {
        assert_eq!(launcher(&root.join(folder), &ot, &socket), None, "{folder}");
        assert!(!root.join(folder).exists());
    }
    Ok(())
}
