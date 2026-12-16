//! `ot browser status|open`: the dedicated browser profile agents read signed-in pages with (OT plan
//! 01a25310).
//!
//! `open` shows the profile in a visible window so you can sign in to a site; a thread with the
//! browser on (`ot thread start --browser`, or the composer's Browser switch) then reads pages as
//! you. `otd` owns one browser process per profile and never reads its cookies. `--profile`
//! picks a profile by name or id (plan 01a27bad-f70c); without it, the default one.

use clap::Subcommand;
use ot_client::domain::{BrowserProfileId, BrowserSites, site_allowed};
use ot_client::{BrowserOpened, BrowserStatus, OtApiClient};

use crate::daemon::{Where, connect};
use crate::mcp::repository_id;

/// The file that gives a repository's loop runs the browser.
const SITES_FILE: &str = ".openthrottle/browser.json";

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Show the installed browser, the profile folder, whether the browser runs and the allowed
    /// sites. `--repo` adds the sites a repository's loop runs may open.
    Status {
        #[command(flatten)]
        at: Where,
        /// A repository (its id or a path inside one) whose `.openthrottle/browser.json` sites
        /// and their approval to show too.
        #[arg(long, value_name = "PATH|ID")]
        repo: Option<String>,
        /// A browser profile, by name or id; the default one when left out.
        #[arg(long, value_name = "NAME|ID")]
        profile: Option<String>,
        /// One JSON object instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Open the profile in a visible browser window, to sign in to the sites agents should read.
    /// Opens a new window when the browser already runs.
    Open {
        #[command(flatten)]
        at: Where,
        /// A browser profile, by name or id; the default one when left out.
        #[arg(long, value_name = "NAME|ID")]
        profile: Option<String>,
    },
}

/// The profile `--profile` names, by id or by name ignoring case; `None` when it was left out.
async fn profile_id(
    client: &impl OtApiClient,
    profile: Option<&str>,
) -> anyhow::Result<Option<BrowserProfileId>> {
    let Some(wanted) = profile else {
        return Ok(None);
    };
    let profiles = client.browser_profiles_list().await?;
    profiles
        .iter()
        .find(|profile| profile.id.to_string() == wanted)
        .or_else(|| {
            profiles
                .iter()
                .find(|profile| profile.name.eq_ignore_ascii_case(wanted))
        })
        .map(|profile| Some(profile.id))
        .ok_or_else(|| {
            let names: Vec<&str> = profiles
                .iter()
                .map(|profile| profile.name.as_str())
                .collect();
            anyhow::anyhow!(
                "no browser profile named {wanted:?}: the profiles are {}",
                names.join(", ")
            )
        })
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    match action {
        Action::Status {
            at,
            repo,
            profile,
            json,
        } => {
            let socket = at.socket()?;
            let (status, sites) = runtime.block_on(async {
                let client = connect(&socket).await?;
                let sites = match &repo {
                    Some(repo) => {
                        let id = repository_id(&client, repo).await?;
                        Some(client.browser_sites(id).await?)
                    }
                    None => None,
                };
                let profile = profile_id(&client, profile.as_deref()).await?;
                anyhow::Ok((client.browser_status(profile).await?, sites))
            })?;
            if json {
                let mut object = serde_json::to_value(&status)?;
                if let (Some(sites), Some(fields)) = (&sites, object.as_object_mut()) {
                    fields.insert("repository".to_owned(), serde_json::to_value(sites)?);
                }
                println!("{}", serde_json::to_string_pretty(&object)?);
            } else {
                print!("{}", report(&status));
                if let Some(sites) = &sites {
                    print!("{}", repository_report(sites, &status.allowed_sites));
                }
            }
            Ok(())
        }
        Action::Open { at, profile } => {
            let socket = at.socket()?;
            let opened = runtime.block_on(async {
                let client = connect(&socket).await?;
                let profile = profile_id(&client, profile.as_deref()).await?;
                anyhow::Ok(client.browser_open(profile).await?)
            })?;
            println!("{}", opened_line(&opened));
            Ok(())
        }
    }
}

/// The status as aligned lines, ending with a newline.
fn report(status: &BrowserStatus) -> String {
    let browser = status.installed.as_ref().map_or_else(
        || "none installed: install Google Chrome, Chromium, Microsoft Edge or Brave".to_owned(),
        |install| format!("{} ({})", install.name, install.path),
    );
    let running = match (status.running, status.debugging_port) {
        (true, Some(port)) => format!("yes, DevTools on port {port}"),
        (true, None) => "yes".to_owned(),
        (false, _) => "no".to_owned(),
    };
    let profile = if status.profile_used {
        status.profile.folder.clone()
    } else {
        format!(
            "{} (never opened: run `ot browser open` to sign in)",
            status.profile.folder
        )
    };
    let sites = if status.allowed_sites.is_empty() {
        "any (the list is empty)".to_owned()
    } else {
        status.allowed_sites.join(", ")
    };
    format!(
        "Browser:        {browser}\nProfile:        {profile}\nRunning:        {running}\nAllowed sites:  {sites}\n"
    )
}

/// A repository's sites and their approval, one per line, ending with a newline. `global` is the
/// Allowed sites list, which narrows them when it is not empty.
fn repository_report(repository: &BrowserSites, global: &[String]) -> String {
    if let Some(why) = &repository.file_error {
        return format!("Repository:     {why}\n");
    }
    let Some(list) = &repository.list else {
        return format!(
            "Repository:     no sites: its loop runs do not get the browser ({SITES_FILE} turns it on)\n"
        );
    };
    let state = if list.approved {
        "approved"
    } else {
        "not approved: approve them on the repository's page in the app"
    };
    let mut out = format!("Repository:     {state}\n");
    for site in &list.sites {
        let note = if global.is_empty() || site_allowed(global, site) {
            ""
        } else {
            " (also needed in Settings › Browser › Allowed sites)"
        };
        out.push_str(&format!("  {site}{note}\n"));
    }
    out
}

fn opened_line(opened: &BrowserOpened) -> String {
    let how = if opened.new_window {
        "Opened a new window in the running browser"
    } else {
        "Started the browser"
    };
    format!(
        "{how} on {}. Sign in to the sites agents should read, then quit the browser: agents can use it once it has quit.",
        opened.status.profile.folder
    )
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{BrowserSiteList, RepositoryId};
    use ot_client::{BrowserInstall, BrowserLocation};

    use super::*;

    fn status() -> BrowserStatus {
        BrowserStatus {
            installed: Some(BrowserInstall {
                name: "Google Chrome".to_owned(),
                path: "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_owned(),
            }),
            profile: BrowserLocation::new(None, "/home/m/.openthrottle/browser".to_owned()),
            running: true,
            debugging_port: Some(9333),
            profile_used: true,
            allowed_sites: vec!["claude.ai".to_owned(), "github.com".to_owned()],
        }
    }

    #[test]
    fn the_report_names_the_browser_profile_port_and_sites() {
        let text = report(&status());
        assert!(text.contains("Google Chrome (/Applications/"), "{text}");
        assert!(
            text.contains("Profile:        /home/m/.openthrottle/browser\n"),
            "{text}"
        );
        assert!(text.contains("yes, DevTools on port 9333"), "{text}");
        assert!(text.contains("claude.ai, github.com"), "{text}");
    }

    #[test]
    fn the_report_says_what_to_do_when_nothing_is_set_up() {
        let mut bare = status();
        bare.installed = None;
        bare.running = false;
        bare.debugging_port = None;
        bare.profile_used = false;
        bare.allowed_sites.clear();
        let text = report(&bare);
        assert!(
            text.contains("none installed: install Google Chrome"),
            "{text}"
        );
        assert!(
            text.contains("never opened: run `ot browser open`"),
            "{text}"
        );
        assert!(text.contains("Running:        no"), "{text}");
        assert!(text.contains("any (the list is empty)"), "{text}");
    }

    #[test]
    fn a_repository_report_marks_a_site_the_global_list_leaves_out() {
        let repository = BrowserSites {
            repository_id: RepositoryId::new_v7(),
            list: Some(BrowserSiteList {
                sites: vec!["claude.ai".to_owned(), "example.com".to_owned()],
                hash: "h".to_owned(),
                approved: true,
            }),
            file_error: None,
        };
        let text = repository_report(&repository, &["claude.ai".to_owned()]);
        assert!(text.contains("Repository:     approved\n"), "{text}");
        assert!(text.contains("  claude.ai\n"), "{text}");
        assert!(
            text.contains("  example.com (also needed in Settings"),
            "{text}"
        );
        assert!(!repository_report(&repository, &[]).contains("also needed"));
    }

    #[test]
    fn opening_says_whether_it_started_the_browser() {
        let started = BrowserOpened {
            new_window: false,
            status: status(),
        };
        assert!(opened_line(&started).starts_with("Started the browser on /home/m/"));
        let window = BrowserOpened {
            new_window: true,
            status: status(),
        };
        assert!(opened_line(&window).starts_with("Opened a new window"));
    }
}
