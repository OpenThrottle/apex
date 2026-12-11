//! A repository's browser sites as its page shows them (plan 01a2631d): the hosts its committed
//! `.openthrottle/browser.json` names, whether the user approved that list, and Approve / Revoke.
//! Built the way [`crate::loop_validation`] shows a command list from a file.
//!
//! Approving sends the hash the user was shown; the daemon stores it only if the file still hashes
//! to it, so a list that changed since needs a new look. A write is
//! `Change::WorktreeSettingsChanged(Repository)`, which reads the list again.

use ot_client::BrowserStatus;
use ot_client::domain::{BrowserSites, RepositoryId, site_allowed};

use crate::Tone;
use crate::browser_settings::NOT_INSTALLED;
use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::toasts::Toast;

/// The id the UI gives the block, to scroll to it.
pub const ANCHOR: &str = "repository-browser-sites";

const FILE: &str = ".openthrottle/browser.json";

/// What the user does in the Browser sites block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepositoryBrowserInput {
    /// Approve the list that hashes to `hash` (the one the user was shown).
    Approve { hash: String },
    /// Withdraw the approval.
    Revoke,
}

/// What the daemon says about the block.
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    /// `browser.sites`.
    pub sites: BrowserSites,
    /// `browser.status`: whether a browser is installed, and the global Allowed sites list.
    pub status: BrowserStatus,
}

/// What can happen to the block.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Loaded(Box<Loaded>),
    LoadFailed {
        repository_id: RepositoryId,
        failure: ClientFailure,
    },
    /// A write finished; on success `outcome` is what `browser.sites` would now say.
    Written {
        repository_id: RepositoryId,
        write: Write,
        outcome: Result<BrowserSites, ClientFailure>,
    },
}

/// Which write finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    Approve,
    Revoke,
}

/// One repository's block.
#[derive(Debug)]
pub struct RepositoryBrowser {
    repository_id: RepositoryId,
    loaded: Option<Loaded>,
    /// The list was asked for on this connection.
    asked: bool,
    load_error: Option<String>,
    /// A write is on its way.
    working: bool,
    /// Bumped each time the user is sent here, so the UI scrolls to the block; 0 for never.
    reveal: u32,
}

impl RepositoryBrowser {
    #[must_use]
    pub const fn new(repository_id: RepositoryId) -> Self {
        Self {
            repository_id,
            loaded: None,
            asked: false,
            load_error: None,
            working: false,
            reveal: 0,
        }
    }

    #[must_use]
    pub const fn repository_id(&self) -> RepositoryId {
        self.repository_id
    }

    /// Ask for the list unless it was asked for on this connection.
    pub(crate) fn want(&mut self, online: bool) -> Vec<Effect> {
        if online && !self.asked {
            self.asked = true;
            vec![Effect::LoadRepositoryBrowser {
                repository_id: self.repository_id,
            }]
        } else {
            Vec::new()
        }
    }

    /// Read the list, and so the file, again.
    pub(crate) fn refresh(&mut self, online: bool) -> Vec<Effect> {
        self.asked = false;
        self.want(online)
    }

    /// A new connection: read again.
    pub(crate) fn reconnect(&mut self) {
        self.asked = false;
        self.working = false;
    }

    /// Send the user to the block.
    pub(crate) const fn reveal(&mut self) {
        self.reveal += 1;
    }

    /// The page was left: coming back does not scroll again.
    pub(crate) const fn left(&mut self) {
        self.reveal = 0;
    }

    pub(crate) fn update(&mut self, event: Event, online: bool) -> Vec<Effect> {
        match event {
            Event::Loaded(loaded) if loaded.sites.repository_id == self.repository_id => {
                self.load_error = None;
                self.loaded = Some(*loaded);
                Vec::new()
            }
            Event::LoadFailed {
                repository_id,
                failure,
            } if repository_id == self.repository_id => {
                self.load_error = failure.display();
                // Ask again the next time the block is wanted.
                self.asked = false;
                Vec::new()
            }
            Event::Written {
                repository_id,
                write,
                outcome,
            } if repository_id == self.repository_id => self.written(write, outcome, online),
            _ => Vec::new(),
        }
    }

    fn written(
        &mut self,
        write: Write,
        outcome: Result<BrowserSites, ClientFailure>,
        online: bool,
    ) -> Vec<Effect> {
        self.working = false;
        match outcome {
            Ok(sites) => {
                self.load_error = None;
                if let Some(loaded) = &mut self.loaded {
                    loaded.sites = sites;
                }
                let toast = match write {
                    Write::Approve => Toast::success("Approved the browser sites"),
                    Write::Revoke => Toast::info("Revoked the approval of the browser sites"),
                };
                vec![Effect::Toast(
                    toast.with_key(format!("browser-sites-{}", self.repository_id)),
                )]
            }
            Err(failure) => {
                let title = match write {
                    Write::Approve => "Could not approve the browser sites",
                    Write::Revoke => "Could not revoke the approval",
                };
                let mut effects = Toast::action_failed(title, &failure);
                // The file may have changed since it was read: read it again.
                effects.extend(self.refresh(online));
                effects
            }
        }
    }

    pub(crate) fn input(&mut self, input: RepositoryBrowserInput, online: bool) -> Vec<Effect> {
        let Some(list) = self.loaded.as_ref().and_then(|l| l.sites.list.as_ref()) else {
            return Vec::new();
        };
        if !online || self.working {
            return Vec::new();
        }
        let repository_id = self.repository_id;
        let effect = match input {
            RepositoryBrowserInput::Approve { hash } if !list.approved => {
                Effect::ApproveBrowserSites {
                    repository_id,
                    hash,
                }
            }
            RepositoryBrowserInput::Revoke if list.approved => {
                Effect::RevokeBrowserSites { repository_id }
            }
            RepositoryBrowserInput::Approve { .. } | RepositoryBrowserInput::Revoke => {
                return Vec::new();
            }
        };
        self.working = true;
        vec![effect]
    }

    /// The block as drawn.
    #[must_use]
    pub fn view(&self, online: bool) -> RepositoryBrowserView {
        let loaded = self.loaded.as_ref();
        let file_error = loaded.and_then(|l| l.sites.file_error.clone());
        let list = loaded.and_then(|l| l.sites.list.as_ref());
        let global = loaded.map_or(&[][..], |l| l.status.allowed_sites.as_slice());
        let can_write = online && !self.working;
        let list_view = list.map(|list| RepositoryBrowserListView {
            sites: list
                .sites
                .iter()
                .map(|host| RepositoryBrowserSiteView {
                    host: host.clone(),
                    note: (!global.is_empty() && !site_allowed(global, host)).then(|| {
                        "Also needed in Settings › Browser › Allowed sites".to_owned()
                    }),
                })
                .collect(),
            hash: list.hash.clone(),
            approved: list.approved,
            status_label: if list.approved {
                "Approved"
            } else {
                "Needs approval"
            }
            .to_owned(),
            tone: if list.approved {
                Tone::Success
            } else {
                Tone::Warning
            },
            notice: (!list.approved).then(|| {
                "Loop runs here get no browser until you approve these sites, and a loop refuses to start while they are unapproved."
                    .to_owned()
            }),
            can_approve: can_write && !list.approved,
            can_revoke: can_write && list.approved,
            approve_label: "Approve".to_owned(),
            revoke_label: "Revoke".to_owned(),
            not_installed: loaded
                .filter(|l| l.status.installed.is_none())
                .map(|_| NOT_INSTALLED.to_owned()),
            disabled_reason: (!online).then(|| OFFLINE_REASON.to_owned()),
        });
        RepositoryBrowserView {
            repository_id: self.repository_id.to_string(),
            anchor: ANCHOR.to_owned(),
            reveal: self.reveal,
            title: "Browser sites".to_owned(),
            note: format!("Sites loop runs may open, from {FILE}"),
            loading: (loaded.is_none() && self.load_error.is_none())
                .then(|| "Loading browser sites…".to_owned()),
            error: self.load_error.clone(),
            empty: (loaded.is_some() && list.is_none() && file_error.is_none()).then(|| {
                format!(
                    "Loop runs in this repository do not get the browser. Commit {FILE} to turn it on."
                )
            }),
            file_error,
            list: list_view,
        }
    }
}

/// The block, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryBrowserView {
    pub repository_id: String,
    /// The block's element id ([`ANCHOR`]).
    pub anchor: String,
    /// Changes when the user is sent to the block: scroll to it unless 0.
    pub reveal: u32,
    /// "Browser sites".
    pub title: String,
    pub note: String,
    /// Said until the first read arrives.
    pub loading: Option<String>,
    /// Why the list could not be read.
    pub error: Option<String>,
    /// Why `.openthrottle/browser.json` cannot be used.
    pub file_error: Option<String>,
    /// The one line for a repository with no file, or no site in it.
    pub empty: Option<String>,
    /// The file's sites and their approval.
    pub list: Option<RepositoryBrowserListView>,
}

/// The file's sites and their approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryBrowserListView {
    pub sites: Vec<RepositoryBrowserSiteView>,
    /// What an approval is keyed on; send it back with Approve.
    pub hash: String,
    pub approved: bool,
    pub status_label: String,
    pub tone: Tone,
    /// Said while the list is not approved.
    pub notice: Option<String>,
    pub can_approve: bool,
    pub can_revoke: bool,
    pub approve_label: String,
    pub revoke_label: String,
    /// Said when no Chromium-family browser is installed, as Settings › Browser says it.
    pub not_installed: Option<String>,
    pub disabled_reason: Option<String>,
}

/// One site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryBrowserSiteView {
    pub host: String,
    /// Said when the global Allowed sites list leaves the site out.
    pub note: Option<String>,
}

#[cfg(test)]
mod tests {
    use ot_client::domain::BrowserSiteList;
    use ot_client::{BrowserInstall, BrowserLocation};

    use super::*;
    use crate::client::FailureKind;

    fn sites(repository_id: RepositoryId, hosts: &[&str], approved: bool) -> BrowserSites {
        BrowserSites {
            repository_id,
            list: (!hosts.is_empty()).then(|| BrowserSiteList {
                sites: hosts.iter().map(|h| (*h).to_owned()).collect(),
                hash: hosts.join(","),
                approved,
            }),
            file_error: None,
        }
    }

    fn status(installed: bool, allowed: &[&str]) -> BrowserStatus {
        BrowserStatus {
            installed: installed.then(|| BrowserInstall {
                name: "Google Chrome".to_owned(),
                path: "/chrome".to_owned(),
            }),
            profile: BrowserLocation::new(None, "/home/m/.openthrottle/browser".to_owned()),
            running: false,
            debugging_port: None,
            profile_used: true,
            allowed_sites: allowed.iter().map(|h| (*h).to_owned()).collect(),
        }
    }

    fn model(hosts: &[&str], approved: bool, status: BrowserStatus) -> RepositoryBrowser {
        let id = RepositoryId::new_v7();
        let mut model = RepositoryBrowser::new(id);
        assert_eq!(
            model.want(true),
            [Effect::LoadRepositoryBrowser { repository_id: id }]
        );
        model.update(
            Event::Loaded(Box::new(Loaded {
                sites: sites(id, hosts, approved),
                status,
            })),
            true,
        );
        model
    }

    fn list(model: &RepositoryBrowser) -> RepositoryBrowserListView {
        model.view(true).list.expect("a list")
    }

    #[test]
    fn approve_sends_the_shown_hash_and_then_offers_revoke() {
        let mut model = model(&["claude.ai"], false, status(true, &[]));
        let id = model.repository_id();
        let shown = list(&model);
        assert_eq!(shown.status_label, "Needs approval");
        assert!(shown.can_approve && !shown.can_revoke && shown.notice.is_some());
        assert_eq!(shown.sites[0].host, "claude.ai");

        // Nothing to revoke yet.
        assert!(model.input(RepositoryBrowserInput::Revoke, true).is_empty());
        let effects = model.input(
            RepositoryBrowserInput::Approve {
                hash: shown.hash.clone(),
            },
            true,
        );
        assert_eq!(
            effects,
            [Effect::ApproveBrowserSites {
                repository_id: id,
                hash: shown.hash,
            }]
        );
        assert!(!list(&model).can_approve, "one write at a time");

        model.update(
            Event::Written {
                repository_id: id,
                write: Write::Approve,
                outcome: Ok(sites(id, &["claude.ai"], true)),
            },
            true,
        );
        let approved = list(&model);
        assert_eq!(approved.status_label, "Approved");
        assert!(approved.can_revoke && !approved.can_approve && approved.notice.is_none());
    }

    #[test]
    fn revoke_asks_the_daemon_and_the_list_is_unapproved_again() {
        let mut model = model(&["claude.ai"], true, status(true, &[]));
        let id = model.repository_id();
        assert_eq!(
            model.input(RepositoryBrowserInput::Revoke, true),
            [Effect::RevokeBrowserSites { repository_id: id }]
        );
        model.update(
            Event::Written {
                repository_id: id,
                write: Write::Revoke,
                outcome: Ok(sites(id, &["claude.ai"], false)),
            },
            true,
        );
        assert!(list(&model).can_approve);
    }

    #[test]
    fn a_list_that_changed_shows_its_new_sites_unapproved() {
        let mut model = model(&["claude.ai"], true, status(true, &[]));
        let id = model.repository_id();
        assert_eq!(
            model.refresh(true),
            [Effect::LoadRepositoryBrowser { repository_id: id }]
        );
        model.update(
            Event::Loaded(Box::new(Loaded {
                sites: sites(id, &["claude.ai", "example.com"], false),
                status: status(true, &[]),
            })),
            true,
        );
        let changed = list(&model);
        assert!(!changed.approved && changed.can_approve);
        let hosts: Vec<_> = changed.sites.iter().map(|s| s.host.as_str()).collect();
        assert_eq!(hosts, ["claude.ai", "example.com"]);
    }

    #[test]
    fn a_failed_approval_reads_the_file_again() {
        let mut model = model(&["claude.ai"], false, status(true, &[]));
        let id = model.repository_id();
        model.input(
            RepositoryBrowserInput::Approve {
                hash: "claude.ai".to_owned(),
            },
            true,
        );
        let effects = model.update(
            Event::Written {
                repository_id: id,
                write: Write::Approve,
                outcome: Err(ClientFailure::new(
                    FailureKind::Other,
                    "the sites changed, review them again",
                )),
            },
            true,
        );
        assert!(effects.contains(&Effect::LoadRepositoryBrowser { repository_id: id }));
    }

    #[test]
    fn a_repository_with_no_file_says_so_and_has_no_controls() {
        let mut model = model(&[], false, status(false, &[]));
        let view = model.view(true);
        assert!(view.list.is_none() && view.file_error.is_none());
        let line = view.empty.expect("the explanation");
        assert!(line.contains("do not get the browser"), "{line}");
        assert!(line.contains(".openthrottle/browser.json"), "{line}");
        assert!(model.input(RepositoryBrowserInput::Revoke, true).is_empty());
    }

    #[test]
    fn a_site_the_global_list_leaves_out_is_marked() {
        let model = model(
            &["claude.ai", "docs.example.com"],
            true,
            status(true, &["example.com"]),
        );
        let sites = list(&model).sites;
        assert!(
            sites[0]
                .note
                .as_deref()
                .is_some_and(|n| n.contains("Settings › Browser › Allowed sites"))
        );
        assert_eq!(sites[1].note, None);
    }

    #[test]
    fn it_says_when_no_browser_is_installed() {
        let missing = model(&["claude.ai"], true, status(false, &[]));
        assert_eq!(list(&missing).not_installed.as_deref(), Some(NOT_INSTALLED));
        let there = model(&["claude.ai"], true, status(true, &[]));
        assert_eq!(list(&there).not_installed, None);
    }
}
