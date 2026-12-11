//! The demo daemon's side of a repository's browser sites: a committed
//! `.openthrottle/browser.json` as the demo reads it (the first repository has one, unapproved,
//! the second an approved one, the others none) and the approval of its list.

use std::collections::HashMap;

use ot_client::Change;
use ot_client::domain::{
    BrowserSiteList, BrowserSites, RepositoryId, RunId, RunMcpServer, SettingsScope,
};

use super::multi_repo::hash_of;
use super::{MemoryDaemon, State, not_found};
use crate::client::{ClientFailure, FailureKind, Fallible};

#[derive(Debug, Default)]
pub(super) struct BrowserSitesState {
    /// Each repository's file list.
    files: HashMap<RepositoryId, Vec<String>>,
    /// The hash approved for each repository.
    approved: HashMap<RepositoryId, String>,
}

pub(super) fn seed(state: &mut State) {
    let ids: Vec<RepositoryId> = state.repositories.iter().map(|r| r.id).collect();
    let sites = vec!["claude.ai".to_owned()];
    if let Some(apex) = ids.first() {
        state.browser_sites.files.insert(*apex, sites.clone());
    }
    if let Some(second) = ids.get(1) {
        let hash = hash_of(&sites.join("\n"));
        state.browser_sites.files.insert(*second, sites);
        state.browser_sites.approved.insert(*second, hash);
    }
}

impl MemoryDaemon {
    fn browser_sites_of(state: &State, id: RepositoryId) -> Fallible<BrowserSites> {
        if !state.repositories.iter().any(|r| r.id == id) {
            return Err(not_found("repository"));
        }
        let list = state
            .browser_sites
            .files
            .get(&id)
            .filter(|sites| !sites.is_empty())
            .map(|sites| {
                let hash = hash_of(&sites.join("\n"));
                BrowserSiteList {
                    sites: sites.clone(),
                    approved: state.browser_sites.approved.get(&id) == Some(&hash),
                    hash,
                }
            });
        Ok(BrowserSites {
            repository_id: id,
            list,
            file_error: None,
        })
    }

    fn browser_sites_changed(state: &mut State, id: RepositoryId) {
        Self::publish(
            state,
            Change::WorktreeSettingsChanged(SettingsScope::Repository(id)),
        );
    }

    pub(crate) fn browser_sites_now(&self, id: RepositoryId) -> Fallible<BrowserSites> {
        Self::browser_sites_of(&self.state(), id)
    }

    pub(crate) fn browser_sites_approve_now(
        &self,
        id: RepositoryId,
        hash: &str,
    ) -> Fallible<BrowserSites> {
        let mut state = self.state();
        let current = Self::browser_sites_of(&state, id)?;
        if current.list.is_none_or(|list| list.hash != hash) {
            return Err(ClientFailure::new(
                FailureKind::Invalid,
                "the sites changed, review them again",
            ));
        }
        state.browser_sites.approved.insert(id, hash.to_owned());
        Self::browser_sites_changed(&mut state, id);
        Self::browser_sites_of(&state, id)
    }

    pub(crate) fn browser_sites_revoke_now(&self, id: RepositoryId) -> Fallible<BrowserSites> {
        let mut state = self.state();
        Self::browser_sites_of(&state, id)?;
        state.browser_sites.approved.remove(&id);
        Self::browser_sites_changed(&mut state, id);
        Self::browser_sites_of(&state, id)
    }

    /// What a demo run recorded: OpenThrottle's server, and the browser when a repository's list
    /// is approved.
    pub(crate) fn run_mcp_servers_now(&self, run_id: RunId) -> Vec<RunMcpServer> {
        let state = self.state();
        let server = |name: &str, sites: Vec<String>| RunMcpServer {
            run_id,
            name: name.to_owned(),
            included: true,
            skip_reason: None,
            repository_transport: false,
            sites,
        };
        let mut servers = vec![server("openthrottle", Vec::new())];
        let approved = state.browser_sites.files.iter().find(|(id, sites)| {
            state.browser_sites.approved.get(id) == Some(&hash_of(&sites.join("\n")))
        });
        if let Some((_, sites)) = approved {
            servers.push(server("browser", sites.clone()));
        }
        servers
    }
}
