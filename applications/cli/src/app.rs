//! `ot app [path]` (plan 01a2d21b): open the desktop app, and with a folder a new thread for the
//! repository there, through the `openthrottle://new` link. macOS only for now.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use clap::Args as ClapArgs;
use ot_client::OtApiClient;
use ot_client::domain::{Repository, normalize_remote_url};

use crate::daemon::{Where, call_timeout, connect};
use crate::repo::rpc_error;

/// The desktop app's bundle id (`applications/app/Dioxus.toml`).
const BUNDLE_ID: &str = "ai.openthrottle.apex.dioxus";
/// Run instead of `/usr/bin/open`, so a test can see what would be opened.
const OPEN_ENV: &str = "OT_OPEN_BIN";

#[derive(Debug, ClapArgs)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// A folder in a registered repository: opens a new thread for it. Nothing is sent.
    path: Option<PathBuf>,
}

pub(crate) fn run(args: &Args) -> anyhow::Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("`ot app` opens the desktop app on macOS only for now");
    }
    let found = match &args.path {
        Some(path) => Some(repository_at(&args.at, path)?),
        None => None,
    };
    let url = found.as_ref().map(new_thread_link);
    open(url.as_deref())?;
    match found {
        Some(repository) => println!("Opened a new thread for {}.", repository.name),
        None => println!("Opened OpenThrottle."),
    }
    Ok(())
}

/// The registered repository whose checkout holds `path`.
fn repository_at(at: &Where, path: &Path) -> anyhow::Result<Repository> {
    let folder = std::fs::canonicalize(path)
        .ok()
        .filter(|folder| folder.is_dir())
        .with_context(|| format!("{} is not a folder", path.display()))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (repositories, checkouts) = runtime.block_on(async {
        tokio::time::timeout(call_timeout(), async {
            let client = connect(&at.socket()?).await?;
            let repositories = client
                .repository_list(Some(true))
                .await
                .map_err(rpc_error)?;
            let checkouts = client.checkout_list(None).await.map_err(rpc_error)?;
            anyhow::Ok((repositories, checkouts))
        })
        .await
        .context("timed out asking the daemon")?
    })?;
    // The root of the working tree the folder is in, then the repository's main one, which is
    // what is registered when the folder is in a worktree nothing recorded.
    let found = git_roots(&folder).into_iter().find_map(|root| {
        checkouts
            .iter()
            .find(|checkout| {
                std::fs::canonicalize(&checkout.path).is_ok_and(|checkout| checkout == root)
            })
            .and_then(|checkout| {
                repositories
                    .iter()
                    .find(|repository| repository.id == checkout.repository_id)
            })
    });
    let Some(repository) = found else {
        bail!(
            "{} is not in a registered repository; register it with `ot repo add {}`",
            folder.display(),
            folder.display()
        );
    };
    if repository.archived_at.is_some() {
        bail!(
            "{} is archived; unarchive it in the app to start a thread",
            repository.name
        );
    }
    Ok(repository.clone())
}

/// The folder's working tree root and its repository's main one; none outside git.
fn git_roots(folder: &Path) -> Vec<PathBuf> {
    let output = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
        ])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines().map(Path::new);
    let top = lines.next();
    let main = lines
        .next()
        .filter(|common| common.ends_with(".git"))
        .and_then(Path::parent);
    [top, main]
        .into_iter()
        .flatten()
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .collect()
}

/// The link that opens a new thread on `repository`. The app matches `repo` against a remote URL,
/// then a name.
fn new_thread_link(repository: &Repository) -> String {
    let repo = repository
        .remote_url
        .as_deref()
        .filter(|remote| normalize_remote_url(remote).as_deref() == Some(*remote))
        .unwrap_or(&repository.name);
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("repo", repo)
        .finish();
    format!("openthrottle://new?{query}")
}

/// What `open` is given: this `ot`'s own app when it runs from inside one, else the installed app.
fn open_args(bundle: Option<&Path>, url: Option<&str>) -> Vec<OsString> {
    let mut args: Vec<OsString> = match bundle {
        Some(bundle) => vec!["-a".into(), bundle.into()],
        None => vec!["-b".into(), BUNDLE_ID.into()],
    };
    args.extend(url.map(OsString::from));
    args
}

/// The `.app` that `exe` is a binary of.
fn bundle_of(exe: &Path) -> Option<&Path> {
    crate::cli_tools::in_bundle(exe)
        .then(|| {
            exe.ancestors()
                .find(|dir| dir.extension().is_some_and(|ext| ext == "app"))
        })
        .flatten()
}

fn open(url: Option<&str>) -> anyhow::Result<()> {
    let exe = std::env::current_exe().and_then(std::fs::canonicalize).ok();
    let program = std::env::var_os(OPEN_ENV).unwrap_or_else(|| "/usr/bin/open".into());
    let status = Command::new(program)
        .args(open_args(exe.as_deref().and_then(bundle_of), url))
        .status()
        .context("running `open`")?;
    if !status.success() {
        bail!("could not open the OpenThrottle app; is it installed?");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ot_inside_an_app_opens_that_app() {
        let exe = Path::new("/Applications/OpenThrottle.app/Contents/MacOS/ot");
        assert_eq!(
            open_args(bundle_of(exe), None),
            ["-a", "/Applications/OpenThrottle.app"]
        );
        assert_eq!(
            open_args(
                bundle_of(Path::new("/usr/local/bin/ot")),
                Some("openthrottle://new")
            ),
            ["-b", BUNDLE_ID, "openthrottle://new"]
        );
    }
}
