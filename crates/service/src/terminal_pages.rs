//! Pages that a terminal's commands open (plan 01a2bf4e): the launcher named in a terminal's
//! `BROWSER`, and `terminals.openUrl`, which it calls.
//!
//! The launcher is a script `<data folder>/bin/ot-open-url` that runs `ot terminal open-url` from
//! the `ot` beside otd. It is one path with nothing a program could split or expand, because
//! programs read `BROWSER` in different ways (a path, a shell line, a `:` list, a `%s` template).
//! Only shells and project actions get it: never an agent.

use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ot_api::domain::{ChatId, CommandPageTarget, SettingKey, SettingsScope, command_page_target};
use ot_api::{
    BrowserTab, RpcResult, TERMINAL_ID_ENV, TerminalEvent, TerminalId, TerminalUrlTarget,
};
use ot_browser::tabs::http_url;
use ot_terminal::TerminalSpec;

use crate::Service;
use crate::command_runs::private_folder;
use crate::rpc::store_error;

/// The launcher's file name.
pub const LAUNCHER_NAME: &str = "ot-open-url";
/// Its folder, beside the database.
const FOLDER: &str = "bin";
const BROWSER_ENV: &str = "BROWSER";

/// Whether every program reads `path` in `BROWSER` as this one path: no space, quote or character
/// a shell, a `:` list or a `%s` template gives a meaning to.
fn is_plain(path: &str) -> bool {
    path.starts_with('/')
        && path
            .chars()
            .all(|c| c.is_alphanumeric() || "/._-+,@=".contains(c))
}

fn quote(path: &Path) -> Option<String> {
    Some(format!("'{}'", path.to_str()?.replace('\'', r"'\''")))
}

/// The launcher's text; `None` when a path is not UTF-8.
fn script(ot: &Path, socket: &Path) -> Option<String> {
    Some(format!(
        "#!/bin/sh\n\
         # Written by otd: opens a page for a command in an OpenThrottle terminal.\n\
         exec {} terminal open-url --socket {} -- \"$@\"\n",
        quote(ot)?,
        quote(socket)?
    ))
}

/// Make `path` hold `text`, executable. Written beside it and renamed, so a program starting it now
/// never sees half of it.
fn write_launcher(path: &Path, text: &str) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if std::fs::read_to_string(path).is_ok_and(|now| now == text)
        && std::fs::metadata(path)?.permissions().mode() & 0o777 == 0o700
    {
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        private_folder(folder)?;
    }
    let part = path.with_extension(format!("{}.part", NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&part, text)?;
    std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o700))?;
    std::fs::rename(&part, path)
}

/// The launcher in the data folder `data`, written if it is not there as it should be. `None` when
/// its path is not plain, or there is no `ot` beside otd to run.
fn launcher(data: &Path, ot: &Path, socket: &Path) -> Option<String> {
    let path = std::path::absolute(data)
        .ok()?
        .join(FOLDER)
        .join(LAUNCHER_NAME);
    let name = path.to_str().filter(|name| is_plain(name))?.to_owned();
    // A bare `ot` would be looked up on the PATH.
    if !(ot.is_absolute() && ot.is_file()) {
        return None;
    }
    if let Err(err) = write_launcher(&path, &script(ot, socket)?) {
        tracing::warn!(%err, path = %path.display(), "could not write the page launcher");
        return None;
    }
    Some(name)
}

impl Service {
    /// Tell a shell or project action its terminal's id, and name the launcher in its `BROWSER`
    /// unless one is set, even to nothing.
    pub(crate) fn give_launcher(&self, spec: &mut TerminalSpec) {
        spec.id_env = Some(TERMINAL_ID_ENV.to_owned());
        if spec.env.contains_key(BROWSER_ENV) {
            return;
        }
        let Some(hooks) = &self.config.hooks else {
            return;
        };
        let data = self
            .db_path
            .parent()
            .map_or_else(PathBuf::new, Path::to_path_buf);
        if let Some(path) = launcher(&data, &hooks.ot_bin, &hooks.socket) {
            spec.env.insert(BROWSER_ENV.to_owned(), path);
        }
    }

    pub(crate) async fn terminals_open_url_impl(
        &self,
        terminal_id: TerminalId,
        url: &str,
    ) -> RpcResult<TerminalUrlTarget> {
        self.terminal_access("open a page from a terminal").await?;
        let terminal = self.terminal(&terminal_id)?;
        let Some(chat_id) = self.terminals.summarize(&terminal).chat_id else {
            return Ok(TerminalUrlTarget::Computer);
        };
        // The pane takes web pages only; the computer knows what to do with the rest.
        if http_url(url).is_err() || !self.pages_go_to_threads().await? {
            return Ok(TerminalUrlTarget::Computer);
        }
        // Whatever keeps the tab from opening, the page is not lost: the computer opens it.
        let tab = match self.open_command_page(chat_id, url).await {
            Ok(Some(tab)) => tab,
            Ok(None) => return Ok(TerminalUrlTarget::Computer),
            Err(err) => {
                tracing::info!(%err, %chat_id, "a terminal's page goes to the computer's browser");
                return Ok(TerminalUrlTarget::Computer);
            }
        };
        self.emit_terminal_event(TerminalEvent::OpenedUrl {
            id: terminal_id,
            chat_id,
            tab_id: tab.id,
            url: tab.url,
        });
        Ok(TerminalUrlTarget::Thread {
            chat_id,
            tab_id: tab.id,
        })
    }

    async fn pages_go_to_threads(&self) -> RpcResult<bool> {
        let stored = self
            .store
            .get_setting(SettingsScope::Global, SettingKey::TerminalOpenPagesIn)
            .await
            .map_err(store_error)?;
        let target = stored.as_ref().map(command_page_target).unwrap_or_default();
        Ok(target == CommandPageTarget::Thread)
    }

    /// A new tab of the thread on `url`, or `None` when its profile has no browser to draw it. A
    /// page on this machine is a tab like any other here: the app draws it natively by its address.
    async fn open_command_page(&self, chat_id: ChatId, url: &str) -> RpcResult<Option<BrowserTab>> {
        let profile = self.chat_browser_profile(chat_id).await?;
        if !self.browser_drivable(profile).await? {
            return Ok(None);
        }
        self.browser_tabs_open_now(chat_id, url).await.map(Some)
    }
}

#[cfg(test)]
mod tests;
