//! Windows: links other programs send the app, and OpenThrottle as the default browser.
//!
//! A packaged app registers itself at launch, for this user (`ot_platform::windows::app`). Windows then
//! starts the app again for each link, with the link as its argument: [`hand_over`] passes it to the
//! app that runs already, over a pipe only this user can open, and that launch ends. Without one the
//! launch goes on and opens the link itself.
//!
//! Windows lets only the user choose the default browser, so **Make OpenThrottle the default browser**
//! opens the page of Settings where they do. The browser before is remembered in
//! `~/.openthrottle/apex/previous-browser`, as on macOS, for the links handed back to it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use ot_platform::windows::{app, pipe};
use ot_ui::{DefaultBrowserHost, DefaultBrowserStatus, PreviousBrowser};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// The host Settings › Browser asks.
pub(crate) const HOST: DefaultBrowserHost = DefaultBrowserHost {
    status,
    make_default,
    open_in_other,
};

/// No launch sends more than this.
const LONGEST: u64 = 64 * 1024;
/// How long the running app has to take the links.
const HAND_OVER: Duration = Duration::from_secs(3);
/// How long to wait for an app that is closing to let go of the pipe.
const AGAIN: Duration = Duration::from_secs(5);

fn data_dir() -> PathBuf {
    ot_platform::home_dir()
        .unwrap_or_default()
        .join(r".openthrottle\apex")
}

/// What the pipe's name is made from; no file is there.
fn pipe_path() -> PathBuf {
    data_dir().join("app-links")
}

fn previous_path() -> PathBuf {
    data_dir().join("previous-browser")
}

/// The links among a launch's arguments: what Windows starts the app with, and nothing else.
fn links(args: impl IntoIterator<Item = String>) -> Vec<String> {
    args.into_iter()
        .filter(|arg| {
            let lower = arg.to_ascii_lowercase();
            ["openthrottle:", "http://", "https://"]
                .iter()
                .any(|scheme| lower.starts_with(scheme))
                && !arg.chars().any(char::is_control)
        })
        .collect()
}

fn runtime() -> Option<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| eprintln!("ot-app: no runtime for links: {err}"))
        .ok()
}

/// Give this launch's links to the app that runs already. `true` when it took them, and this launch
/// is done; else they wait for this app's first window.
pub(crate) fn hand_over() -> bool {
    let links = links(std::env::args().skip(1));
    if links.is_empty() {
        return false;
    }
    let taken = runtime().is_some_and(|runtime| {
        runtime.block_on(async {
            let send = async {
                let mut pipe = pipe::connect(&pipe_path()).await?;
                app::let_others_come_forward();
                pipe.write_all(links.join("\n").as_bytes()).await?;
                pipe.write_all(b"\n\n").await?;
                // Its answer: a pipe closed too early loses what was not read yet.
                pipe.read_u8().await
            };
            matches!(tokio::time::timeout(HAND_OVER, send).await, Ok(Ok(_)))
        })
    });
    if !taken {
        ot_ui::open_opened_links(links);
    }
    taken
}

/// Take the links later launches hand over, for as long as the app runs.
pub(crate) fn listen() {
    let spawned = std::thread::Builder::new()
        .name("links".to_owned())
        .spawn(|| {
            if let Some(runtime) = runtime() {
                runtime.block_on(serve(&pipe_path()));
            }
        });
    if let Err(err) = spawned {
        eprintln!("ot-app: links from other programs will not open: {err}");
    }
}

async fn serve(at: &Path) {
    let mut listener = loop {
        match pipe::Listener::bind(at) {
            Ok(listener) => break listener,
            Err(_) => tokio::time::sleep(AGAIN).await,
        }
    };
    loop {
        let Ok(pipe) = listener.accept().await else {
            continue;
        };
        let Ok(Some(text)) = tokio::time::timeout(HAND_OVER, read(pipe)).await else {
            continue;
        };
        ot_ui::come_forward();
        ot_ui::open_opened_links(links(text.lines().map(str::to_owned)));
    }
}

/// What a launch sent, up to an empty line.
async fn read(mut pipe: tokio::net::windows::named_pipe::NamedPipeServer) -> Option<String> {
    let mut text = Vec::new();
    while !text.ends_with(b"\n\n") {
        if (&mut pipe).take(LONGEST).read_buf(&mut text).await.ok()? == 0
            || text.len() as u64 > LONGEST
        {
            return None;
        }
    }
    pipe.write_u8(1).await.ok()?;
    pipe.flush().await.ok()?;
    String::from_utf8(text).ok()
}

/// Tell Windows about this app, and remember the browser it is not yet.
pub(crate) fn register(icon: &[u8]) {
    let Ok(exe) = std::env::current_exe().and_then(|exe| ot_platform::files::canonicalize(&exe))
    else {
        return;
    };
    // Windows draws a notification's picture from a file.
    let picture = data_dir().join("app-icon.png");
    let kept = fs::read(&picture).is_ok_and(|now| now == icon)
        || (fs::create_dir_all(data_dir()).is_ok() && fs::write(&picture, icon).is_ok());
    if let Err(err) = app::register(&exe, kept.then_some(picture.as_path())) {
        eprintln!("ot-app: could not register the app's links: {err}");
    }
    remember();
}

/// Remember the browser that is the default now, unless it is this app.
fn remember() {
    let Some(current) = app::web_handler().filter(|handler| !handler.is_app()) else {
        return;
    };
    if let Err(err) = fs::write(previous_path(), format!("{}\n", current.id)) {
        eprintln!("ot-app: could not remember the previous browser: {err}");
    }
}

fn previous() -> Option<PreviousBrowser> {
    let id = fs::read_to_string(previous_path()).ok()?.trim().to_owned();
    if id.is_empty() {
        return None;
    }
    let name = app::name(&id).unwrap_or_else(|| id.clone());
    Some(PreviousBrowser {
        bundle_id: id,
        name,
    })
}

fn status() -> DefaultBrowserStatus {
    let handler = app::web_handler();
    let is_default = handler.as_ref().is_some_and(app::Handler::is_app);
    DefaultBrowserStatus {
        can_register: app::is_registered(),
        is_default,
        current: handler.and_then(|handler| handler.name),
        previous: previous(),
    }
}

/// Open the page of Settings where the user picks the default browser.
fn make_default() {
    remember();
    if let Err(err) = Command::new("explorer.exe")
        .arg("ms-settings:defaultapps?registeredAppUser=OpenThrottle")
        .spawn()
    {
        eprintln!("ot-app: could not open the Default apps settings: {err}");
    }
}

/// Open `url` in the browser before OpenThrottle while the app is the default, else in the default.
/// Only a web page: another scheme is not a browser's, and the caller asks the system.
fn open_in_other(url: &str) -> bool {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return false;
    }
    let handler = app::web_handler();
    let id = match handler {
        Some(handler) if !handler.is_app() => Some(handler.id),
        _ => previous().map(|browser| browser.bundle_id),
    };
    id.and_then(|id| app::program(&id))
        .is_some_and(|browser| Command::new(browser).arg(url).spawn().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_links_are_taken_from_a_launch() {
        let args = [
            "openthrottle://chat/1",
            "--flag",
            r"C:\a.html",
            "HTTPS://example.com/?a=1",
            "file:///c:/x",
            "https://a.example/\nopenthrottle://chat/2",
        ];
        assert_eq!(
            links(args.map(str::to_owned)),
            ["openthrottle://chat/1", "HTTPS://example.com/?a=1"]
        );
    }
}
