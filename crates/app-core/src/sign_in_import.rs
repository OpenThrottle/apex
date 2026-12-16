//! Settings › Browser › Import sign-ins (plan 01a27bad-f70c): the sheet that copies some sites'
//! sign-ins from a browser the user already uses into one of the dedicated profiles, once.
//!
//! The user picks a source (a browser and one of its profiles), sees its sites by host with how
//! many cookies each has, none ticked, searches and ticks some, and imports: otd copies the ticked
//! hosts' cookies, and their subdomains', into the profile's browser and says how many it copied
//! and skipped. Safari without Full Disk Access says how to grant it instead of listing sites.
//! This model only ever sees hosts and counts; the cookies never reach the app.

use std::collections::BTreeSet;

use ot_client::domain::BrowserProfileId;
use ot_client::{BrowserImportSite, BrowserImportSites, BrowserImportSource, BrowserImported};

use crate::client::ClientFailure;
use crate::effect::Effect;

/// How many sites the list shows at once; a search narrows the rest down.
pub const SITES_SHOWN: usize = 200;

/// One source in the picker: a browser and one of its profiles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserImportSourceView {
    /// `<browser>/<profile>`: what [`crate::BrowserInput::ChooseImportSource`] takes.
    pub key: String,
    /// "Google Chrome: Personal".
    pub label: String,
    pub selected: bool,
}

/// One site in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserImportSiteView {
    pub host: String,
    /// "3 cookies".
    pub count_label: String,
    pub ticked: bool,
}

/// How to let OpenThrottle read Safari's cookies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserAccessView {
    pub heading: String,
    pub steps: Vec<String>,
}

/// The Import sign-ins sheet, ready to draw. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserImportView {
    pub heading: String,
    /// What is read, and that nothing is kept or sent, in one plain sentence.
    pub explanation: String,
    pub source_label: String,
    pub sources: Vec<BrowserImportSourceView>,
    /// Said instead of the picker while it is read or when there is nothing to pick.
    pub sources_note: Option<String>,
    pub search_placeholder: String,
    pub search: String,
    pub can_search: bool,
    pub sites: Vec<BrowserImportSiteView>,
    /// "Loading sites…", "No sites match …", "Showing 200 of 1,234 sites…".
    pub sites_note: Option<String>,
    /// Safari without Full Disk Access: how to grant it.
    pub access: Option<BrowserAccessView>,
    /// "2 sites ticked"; empty while none is.
    pub ticked_label: String,
    pub import_label: String,
    pub can_import: bool,
    pub importing: bool,
    /// What the import did.
    pub result: Option<String>,
    pub error: Option<String>,
    /// "Cancel", or "Done" once something was copied.
    pub close_label: String,
}

/// The sheet's state: which profile it copies into, the sources, the picked one's sites and what
/// is ticked. Dropped when the sheet closes, so nothing outlives it.
#[derive(Debug)]
pub(crate) struct ImportSheet {
    pub(crate) profile: BrowserProfileId,
    sources: Option<Vec<BrowserImportSource>>,
    /// The picked source's key.
    source: Option<String>,
    /// The picked source's sites, once read.
    sites: Option<BrowserImportSites>,
    ticked: BTreeSet<String>,
    search: String,
    importing: bool,
    imported: Option<BrowserImported>,
    error: Option<String>,
}

fn key(source: &BrowserImportSource) -> String {
    format!("{}/{}", source.browser, source.profile)
}

/// "1 cookie", "3 cookies", with thousands separated.
fn count(n: u32, one: &str, many: &str) -> String {
    let digits = n.to_string();
    let mut grouped = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{grouped} {}", if n == 1 { one } else { many })
}

fn count_usize(n: usize, one: &str, many: &str) -> String {
    count(u32::try_from(n).unwrap_or(u32::MAX), one, many)
}

impl ImportSheet {
    /// A sheet for `profile`, and the read of the sources it starts with.
    pub(crate) fn open(profile: BrowserProfileId) -> (Self, Vec<Effect>) {
        (
            Self {
                profile,
                sources: None,
                source: None,
                sites: None,
                ticked: BTreeSet::new(),
                search: String::new(),
                importing: false,
                imported: None,
                error: None,
            },
            vec![Effect::LoadImportSources],
        )
    }

    fn picked(&self) -> Option<&BrowserImportSource> {
        let picked = self.source.as_ref()?;
        self.sources
            .as_ref()?
            .iter()
            .find(|source| key(source) == *picked)
    }

    pub(crate) fn sources_loaded(&mut self, sources: Vec<BrowserImportSource>) -> Vec<Effect> {
        self.sources = Some(sources);
        // The first source is picked, so its sites show without another click.
        match self.sources.as_ref().and_then(|all| all.first()).map(key) {
            Some(first) if self.source.is_none() => self.choose(&first),
            _ => Vec::new(),
        }
    }

    pub(crate) fn sources_failed(&mut self, failure: ClientFailure) {
        self.sources = Some(Vec::new());
        self.error = Some(failure.message);
    }

    pub(crate) fn choose(&mut self, picked: &str) -> Vec<Effect> {
        if self.importing || self.source.as_deref() == Some(picked) {
            return Vec::new();
        }
        let Some(source) = self
            .sources
            .iter()
            .flatten()
            .find(|source| key(source) == picked)
            .cloned()
        else {
            return Vec::new();
        };
        self.source = Some(picked.to_owned());
        self.sites = None;
        self.ticked.clear();
        self.search.clear();
        self.imported = None;
        self.error = None;
        vec![Effect::LoadImportSites {
            browser: source.browser,
            profile: source.profile,
        }]
    }

    /// A source's sites arrived; ones for a source no longer picked are dropped.
    pub(crate) fn sites_loaded(&mut self, picked: &str, sites: BrowserImportSites) {
        if self.source.as_deref() == Some(picked) {
            self.sites = Some(sites);
        }
    }

    pub(crate) fn sites_failed(&mut self, picked: &str, failure: ClientFailure) {
        if self.source.as_deref() == Some(picked) {
            self.sites = Some(BrowserImportSites::default());
            self.error = Some(failure.message);
        }
    }

    pub(crate) fn set_search(&mut self, text: String) {
        self.search = text;
    }

    pub(crate) fn toggle(&mut self, host: &str) {
        if self.importing {
            return;
        }
        let known = self
            .sites
            .as_ref()
            .is_some_and(|sites| sites.sites.iter().any(|site| site.host == host));
        if !known {
            return;
        }
        if !self.ticked.remove(host) {
            self.ticked.insert(host.to_owned());
        }
        self.imported = None;
    }

    /// Copy the ticked sites, when `online`.
    pub(crate) fn start(&mut self, online: bool) -> Vec<Effect> {
        if !online || self.importing || self.ticked.is_empty() {
            return Vec::new();
        }
        let Some(source) = self.picked().cloned() else {
            return Vec::new();
        };
        self.importing = true;
        self.imported = None;
        self.error = None;
        vec![Effect::ImportSignIns {
            profile: self.profile,
            browser: source.browser,
            source_profile: source.profile,
            hosts: self.ticked.iter().cloned().collect(),
        }]
    }

    pub(crate) fn imported(&mut self, imported: BrowserImported) {
        self.importing = false;
        self.imported = Some(imported);
        self.ticked.clear();
    }

    pub(crate) fn import_failed(&mut self, failure: ClientFailure) {
        self.importing = false;
        self.error = Some(failure.message);
    }

    /// The sites the search matches, ticked or not, in host order.
    fn matching(&self) -> Vec<&BrowserImportSite> {
        let needle = self.search.trim().to_ascii_lowercase();
        self.sites
            .iter()
            .flat_map(|sites| sites.sites.iter())
            .filter(|site| needle.is_empty() || site.host.contains(&needle))
            .collect()
    }

    pub(crate) fn view(&self, profile_name: &str, online: bool) -> BrowserImportView {
        let picked = self.picked();
        let browser_name = picked.map_or("the browser you pick", |source| {
            source.browser_name.as_str()
        });
        let sources: Vec<BrowserImportSourceView> = self
            .sources
            .iter()
            .flatten()
            .map(|source| BrowserImportSourceView {
                key: key(source),
                label: if source.browser == "safari" {
                    source.browser_name.clone()
                } else {
                    format!("{}: {}", source.browser_name, source.profile_name)
                },
                selected: self.source.as_deref() == Some(key(source).as_str()),
            })
            .collect();
        let sources_note = match &self.sources {
            None => Some("Looking for browsers…".to_owned()),
            Some(all) if all.is_empty() => Some(
                "No browser to import from was found. Chrome, Chromium, Edge, Brave, Arc, Helium, Firefox, Zen and Safari can be imported from."
                    .to_owned(),
            ),
            Some(_) => None,
        };
        let access = self
            .sites
            .as_ref()
            .is_some_and(|sites| sites.needs_full_disk_access)
            .then(|| BrowserAccessView {
                heading: format!(
                    "{browser_name} keeps its cookies where macOS asks for Full Disk Access."
                ),
                steps: vec![
                    "Open System Settings › Privacy & Security › Full Disk Access.".to_owned(),
                    "Turn on OpenThrottle (or add it with +), then quit and reopen OpenThrottle."
                        .to_owned(),
                    format!("Pick {browser_name} here again."),
                ],
            });
        let matching = self.matching();
        let total = self.sites.as_ref().map_or(0, |sites| sites.sites.len());
        let sites_note = match &self.sites {
            _ if picked.is_none() => None,
            None => Some("Loading sites…".to_owned()),
            Some(sites) if sites.needs_full_disk_access => None,
            Some(_) if total == 0 => Some(format!("{browser_name} has no sign-ins to import.")),
            Some(_) if matching.is_empty() => Some(format!(
                "No sites match \u{201c}{}\u{201d}.",
                self.search.trim()
            )),
            Some(_) if matching.len() > SITES_SHOWN => Some(format!(
                "Showing {SITES_SHOWN} of {}: search to find the others.",
                count_usize(matching.len(), "site", "sites")
            )),
            Some(_) => None,
        };
        let sites = matching
            .into_iter()
            .take(SITES_SHOWN)
            .map(|site| BrowserImportSiteView {
                host: site.host.clone(),
                count_label: count(site.cookies, "cookie", "cookies"),
                ticked: self.ticked.contains(&site.host),
            })
            .collect();
        let ticked = self.ticked.len();
        let result = self.imported.map(|imported| {
            let copied = count(imported.copied, "cookie", "cookies");
            let mut text = format!("Copied {copied} into \u{201c}{profile_name}\u{201d}.");
            if imported.skipped > 0 {
                text.push_str(&format!(
                    " Skipped {}: expired, or refused by the browser.",
                    count(imported.skipped, "cookie", "cookies")
                ));
            }
            text
        });
        BrowserImportView {
            heading: format!("Import sign-ins into \u{201c}{profile_name}\u{201d}"),
            explanation: format!(
                "OpenThrottle reads the cookies of the sites you tick from {browser_name}, once, and copies them into the \u{201c}{profile_name}\u{201d} profile; it keeps no copy and sends them nowhere."
            ),
            source_label: "Copy from".to_owned(),
            sources,
            sources_note,
            search_placeholder: "Search sites".to_owned(),
            search: self.search.clone(),
            can_search: total > 0 && !self.importing,
            sites,
            sites_note,
            access,
            ticked_label: if ticked == 0 {
                String::new()
            } else {
                format!("{} ticked", count_usize(ticked, "site", "sites"))
            },
            import_label: if self.importing {
                "Importing…".to_owned()
            } else {
                "Import".to_owned()
            },
            can_import: online && !self.importing && ticked > 0 && picked.is_some(),
            importing: self.importing,
            result,
            error: self.error.clone(),
            close_label: if self.imported.is_some() {
                "Done"
            } else {
                "Cancel"
            }
            .to_owned(),
        }
    }
}

#[cfg(test)]
mod tests;
