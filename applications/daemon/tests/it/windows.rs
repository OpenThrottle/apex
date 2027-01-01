//! `otd` on Windows, over its named pipe: local clients, a second daemon, and every way to stop it
//! (plan 01a291c5). That another user is refused is tested where the pipe is made, in
//! `ot-platform`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::ptr::{null, null_mut};
use std::time::Duration;

use anyhow::{Context as _, ensure};
use ot_client::domain::McpField;
use ot_client::{McpInstanceRef, NewMcpInstance, OtApiClient as _};
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::process::{Child, Command};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, PostMessageW, WM_ENDSESSION,
};

use crate::common::bins;

/// The longest a test waits for the daemon.
const PATIENCE: Duration = Duration::from_secs(60);

fn otd(dir: &Path, socket: &Path, secrets: &str) -> Command {
    let mut otd = Command::new(env!("CARGO_BIN_EXE_otd"));
    otd.arg("--db")
        .arg(dir.join("otd.db"))
        .arg("--socket")
        .arg(socket)
        .arg("--model-dir")
        .arg(dir.join("no-model"))
        .args(["--secrets", secrets, "--textgen", "off"])
        .env("OTD_SIGN_IN", "off")
        .env_remove("OTD_TCP")
        .env("RUST_LOG", "warn")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    otd
}

/// Start `otd` on a data folder of its own and wait until it says it is ready.
async fn start(dir: &Path) -> anyhow::Result<(Child, PathBuf)> {
    start_with(dir, "memory").await
}

async fn start_with(dir: &Path, secrets: &str) -> anyhow::Result<(Child, PathBuf)> {
    let socket = dir.join("otd.sock");
    let mut child = otd(dir, &socket, secrets)
        .stderr(Stdio::inherit())
        .spawn()?;
    let stdout = child.stdout.take().context("no stdout")?;
    let mut lines = BufReader::new(stdout).lines();
    let ready = tokio::time::timeout(PATIENCE, lines.next_line()).await??;
    let ready = ready.context("otd exited before it was ready")?;
    ensure!(ready.starts_with("otd ready"), "{ready}");
    Ok((child, socket))
}

async fn stops_cleanly(child: &mut Child) -> anyhow::Result<()> {
    let status = tokio::time::timeout(PATIENCE, child.wait()).await??;
    ensure!(status.success(), "otd ended with {status}");
    Ok(())
}

#[tokio::test]
async fn local_programs_and_agents_connect() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut child, socket) = start(dir.path()).await?;

    let local = ot_client::connect_unix(&socket).await?;
    assert_eq!(Some(local.system_info().await?.pid), child.id());
    assert!(!socket.exists(), "no file stands for the pipe");

    // An agent without a token, and one whose token is wrong.
    let agent = ot_client::connect_unix_as_agent(&socket, None).await?;
    assert!(agent.system_shutdown().await.is_err(), "only a person may");
    let wrong = ot_client::connect_unix_as_agent(&socket, Some("not-a-token")).await;
    assert!(wrong.is_err_and(|err| err.is_unauthorized()));

    // What `ot daemon stop` calls.
    local.system_shutdown().await?;
    stops_cleanly(&mut child).await?;
    assert!(ot_client::connect_unix(&socket).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_second_daemon_does_not_take_over_a_live_one() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut child, socket) = start(dir.path()).await?;

    let other = tempfile::tempdir()?;
    let second =
        tokio::time::timeout(PATIENCE, otd(other.path(), &socket, "memory").output()).await??;
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(!second.status.success(), "{stderr}");
    assert!(stderr.contains("another otd is serving"), "{stderr}");
    assert!(!other.path().join("otd.db").exists(), "{stderr}");
    assert!(ot_client::connect_unix(&socket).await.is_ok());

    // One that was killed leaves nothing in the way of the next.
    child.kill().await?;
    let (mut again, _) = start(dir.path()).await?;
    assert!(ot_client::connect_unix(&socket).await.is_ok());
    again.kill().await?;
    Ok(())
}

/// Each `ot` has its output read to the end, as a script does: that would wait for otd too if the
/// daemon kept hold of it.
#[tokio::test]
async fn ot_starts_finds_and_stops_the_daemon() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let ot = bins::ot()?;
    let db = dir.path().join("otd.db");
    let run = async |action: &str| -> anyhow::Result<(Option<i32>, String)> {
        let mut command = Command::new(&ot);
        command.args(["daemon", action, "--db"]).arg(&db);
        if action == "start" {
            command.arg("--otd").arg(env!("CARGO_BIN_EXE_otd"));
        }
        command
            .env_remove("OTD_SOCKET")
            .env("OTD_SIGN_IN", "off")
            .env("OTD_SECRETS", "memory")
            .env("OTD_TEXTGEN", "off")
            .env("OTD_MODEL_DIR", dir.path().join("no-model"));
        let output = tokio::time::timeout(PATIENCE, command.output())
            .await
            .with_context(|| format!("ot daemon {action} did not end"))??;
        let text = [output.stdout, output.stderr].concat();
        Ok((
            output.status.code(),
            String::from_utf8_lossy(&text).into_owned(),
        ))
    };
    for (action, code, says) in [
        ("status", 3, "not running"),
        ("start", 0, "started:"),
        ("start", 0, "already running:"),
        ("status", 0, "running:"),
        ("stop", 0, "stopped:"),
        // At once: the stop waited for the daemon to end, so its data folder is free.
        ("start", 0, "started:"),
        ("stop", 0, "stopped:"),
        ("stop", 0, "not running"),
    ] {
        let (ended, text) = run(action).await?;
        assert_eq!(ended, Some(code), "ot daemon {action}: {text}");
        assert!(text.starts_with(says), "ot daemon {action}: {text}");
    }
    Ok(())
}

/// Every file under `dir`.
fn files(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(files(&path)?);
        } else {
            found.push(path);
        }
    }
    Ok(found)
}

/// In the real Credential Manager, under the id of a server made here, which is removed at the end.
#[tokio::test]
async fn a_long_token_outlives_a_restart_and_is_in_no_file() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut child, socket) = start_with(dir.path(), "platform").await?;
    let client = ot_client::connect_unix(&socket).await?;
    let store = client.system_info().await?.secret_store;
    let store = store.context("otd does not say where it keeps secrets")?;
    assert_eq!(store.name, "Windows Credential Manager");
    assert_eq!(store.error, None);

    // As long as the access token of a server that puts a user's rights in it.
    let token: String = (0..800).map(|n| format!("eyJ{n:04}.")).collect();
    let field = McpField::Header("Authorization".to_owned());
    let server = client
        .mcp_add(NewMcpInstance {
            preset_key: Some("github".to_owned()),
            ..NewMcpInstance::default()
        })
        .await?
        .instance
        .id;
    client
        .mcp_set_secret(McpInstanceRef::Id(server), field.clone(), token.clone())
        .await?;
    client.system_shutdown().await?;
    stops_cleanly(&mut child).await?;

    let start = &token.as_bytes()[..32];
    let wide: Vec<u8> = start.iter().flat_map(|byte| [*byte, 0]).collect();
    let written = files(dir.path())?;
    assert!(written.iter().any(|file| file.ends_with("otd.db")));
    for file in written {
        let bytes = std::fs::read(&file)?;
        let has = |text: &[u8]| bytes.windows(text.len()).any(|part| part == text);
        assert!(!has(start) && !has(&wide), "{}", file.display());
    }

    let (mut child, _) = start_with(dir.path(), "platform").await?;
    let client = ot_client::connect_unix(&socket).await?;
    let saved = ot_agents::secrets::platform_store();
    let name = ot_client::domain::secret_ref(server, &field);
    assert!(
        saved
            .get(&name)?
            .is_some_and(|value| value.expose() == token)
    );
    client.mcp_remove(McpInstanceRef::Id(server)).await?;
    assert!(saved.get(&name)?.is_none());
    client.system_shutdown().await?;
    stops_cleanly(&mut child).await
}

/// The message Windows sends when the user logs off, sent by hand.
#[tokio::test]
async fn logging_off_stops_it_cleanly() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut child, _) = start(dir.path()).await?;
    let pid = child.id().context("otd has ended")?;
    end_session(pid)?;
    stops_cleanly(&mut child).await
}

#[allow(unsafe_code)]
fn end_session(pid: u32) -> anyhow::Result<()> {
    let class: Vec<u16> = ot_platform::windows::session::WINDOW_CLASS
        .encode_utf16()
        .chain([0])
        .collect();
    let mut window = null_mut();
    loop {
        let mut owner = 0;
        // SAFETY: the class name is zero-terminated, and `owner` is a live local.
        unsafe {
            window = FindWindowExW(null_mut(), window, class.as_ptr(), null());
            ensure!(!window.is_null(), "otd {pid} has no session window");
            GetWindowThreadProcessId(window, &raw mut owner);
        }
        if owner == pid {
            break;
        }
    }
    // SAFETY: a message with no pointers in it.
    let sent = unsafe { PostMessageW(window, WM_ENDSESSION, 1, 0) };
    ensure!(sent != 0, "the message was not sent");
    Ok(())
}
