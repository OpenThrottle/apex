//! The Import sign-ins sheet through Settings › Browser's model.

use ot_client::{BrowserInstall, BrowserLocation, BrowserProfile, BrowserStatus};

use super::*;
use crate::browser_settings::{BrowserInput, BrowserSettings, Event};
use crate::client::FailureKind;

fn model() -> (BrowserSettings, BrowserProfile) {
    let mut model = BrowserSettings::new();
    model.set_online(true);
    model.update(Event::Loaded(BrowserStatus {
        installed: Some(BrowserInstall {
            name: "Google Chrome".to_owned(),
            path: "/Applications/Google Chrome.app".to_owned(),
        }),
        profile: BrowserLocation::new(None, "/Users/me/.openthrottle/browser".to_owned()),
        running: false,
        debugging_port: None,
        profile_used: true,
        allowed_sites: Vec::new(),
    }));
    let work = BrowserProfile {
        id: BrowserProfileId::new_v7(),
        name: "Work".to_owned(),
        location: BrowserLocation::new(None, "/Users/me/work".to_owned()),
        is_default: true,
        original: true,
    };
    model.update(Event::ProfilesLoaded {
        profiles: vec![work.clone()],
        running: vec![(work.id, false)],
    });
    (model, work)
}

fn input(model: &mut BrowserSettings, input: BrowserInput) -> Vec<Effect> {
    model.update(Event::Input(input))
}

fn sheet(model: &BrowserSettings) -> BrowserImportView {
    model.view().import.expect("the sheet is open")
}

fn sources() -> Vec<BrowserImportSource> {
    vec![
        BrowserImportSource {
            browser: "chrome".to_owned(),
            browser_name: "Google Chrome".to_owned(),
            profile: "Default".to_owned(),
            profile_name: "Personal".to_owned(),
        },
        BrowserImportSource {
            browser: "safari".to_owned(),
            browser_name: "Safari".to_owned(),
            profile: "Safari".to_owned(),
            profile_name: "Safari".to_owned(),
        },
    ]
}

fn sites(hosts: &[(&str, u32)]) -> BrowserImportSites {
    BrowserImportSites {
        sites: hosts
            .iter()
            .map(|(host, cookies)| BrowserImportSite {
                host: (*host).to_owned(),
                cookies: *cookies,
            })
            .collect(),
        needs_full_disk_access: false,
    }
}

/// The sheet open on Work, Chrome's sites read.
fn open_with_sites() -> (BrowserSettings, BrowserProfile) {
    let (mut model, work) = model();
    input(
        &mut model,
        BrowserInput::OpenImport {
            id: work.id.to_string(),
        },
    );
    model.update(Event::ImportSourcesLoaded(sources()));
    model.update(Event::ImportSitesLoaded {
        key: "chrome/Default".to_owned(),
        sites: sites(&[
            ("example.com", 1),
            ("github.com", 12),
            ("mail.example.org", 3),
        ]),
    });
    (model, work)
}

#[test]
fn opening_reads_the_sources_and_picks_the_first() {
    let (mut model, work) = model();
    assert!(
        model
            .view()
            .profiles
            .rows
            .iter()
            .all(|row| row.can_import && row.import_label == "Import sign-ins…")
    );
    assert_eq!(
        input(
            &mut model,
            BrowserInput::OpenImport {
                id: work.id.to_string()
            }
        ),
        [Effect::LoadImportSources]
    );
    let view = sheet(&model);
    assert_eq!(view.heading, "Import sign-ins into \u{201c}Work\u{201d}");
    assert_eq!(view.sources_note.as_deref(), Some("Looking for browsers…"));
    assert!(!view.can_import);

    assert_eq!(
        model.update(Event::ImportSourcesLoaded(sources())),
        [Effect::LoadImportSites {
            browser: "chrome".to_owned(),
            profile: "Default".to_owned(),
        }]
    );
    let view = sheet(&model);
    let labels: Vec<(&str, bool)> = view
        .sources
        .iter()
        .map(|source| (source.label.as_str(), source.selected))
        .collect();
    assert_eq!(
        labels,
        [("Google Chrome: Personal", true), ("Safari", false)]
    );
    assert_eq!(view.sites_note.as_deref(), Some("Loading sites…"));
    assert_eq!(
        view.explanation,
        "OpenThrottle reads the cookies of the sites you tick from Google Chrome, once, and copies them into the \u{201c}Work\u{201d} profile; it keeps no copy and sends them nowhere."
    );
}

#[test]
fn sites_start_unticked_and_only_the_ticked_ones_are_imported() {
    let (mut model, work) = open_with_sites();
    let view = sheet(&model);
    assert!(view.sites.iter().all(|site| !site.ticked));
    assert_eq!(view.sites[0].count_label, "1 cookie");
    assert_eq!(view.sites[1].count_label, "12 cookies");
    assert!(!view.can_import, "nothing is ticked");
    assert!(input(&mut model, BrowserInput::StartImport).is_empty());

    input(
        &mut model,
        BrowserInput::ToggleImportSite {
            host: "github.com".to_owned(),
        },
    );
    input(
        &mut model,
        BrowserInput::ToggleImportSite {
            host: "mail.example.org".to_owned(),
        },
    );
    input(
        &mut model,
        BrowserInput::ToggleImportSite {
            host: "nowhere.test".to_owned(),
        },
    );
    let view = sheet(&model);
    assert_eq!(view.ticked_label, "2 sites ticked");
    assert!(view.can_import);

    assert_eq!(
        input(&mut model, BrowserInput::StartImport),
        [Effect::ImportSignIns {
            profile: work.id,
            browser: "chrome".to_owned(),
            source_profile: "Default".to_owned(),
            hosts: vec!["github.com".to_owned(), "mail.example.org".to_owned()],
        }]
    );
    let view = sheet(&model);
    assert!(view.importing && !view.can_import);
    assert_eq!(view.import_label, "Importing…");

    assert_eq!(
        model.update(Event::Imported {
            profile: work.id,
            imported: BrowserImported {
                copied: 14,
                skipped: 1,
            },
        }),
        [Effect::LoadBrowserProfiles]
    );
    let view = sheet(&model);
    assert_eq!(
        view.result.as_deref(),
        Some(
            "Copied 14 cookies into \u{201c}Work\u{201d}. Skipped 1 cookie: expired, or refused by the browser."
        )
    );
    assert_eq!(view.close_label, "Done");
    assert!(view.sites.iter().all(|site| !site.ticked));

    input(&mut model, BrowserInput::CloseImport);
    assert!(model.view().import.is_none());
}

#[test]
fn search_narrows_the_sites_and_a_long_list_is_cut_short() {
    let (mut model, _) = open_with_sites();
    input(
        &mut model,
        BrowserInput::SetImportSearch {
            text: "EXAMPLE".to_owned(),
        },
    );
    let hosts: Vec<String> = sheet(&model)
        .sites
        .into_iter()
        .map(|site| site.host)
        .collect();
    assert_eq!(hosts, ["example.com", "mail.example.org"]);
    input(
        &mut model,
        BrowserInput::SetImportSearch {
            text: "zzz".to_owned(),
        },
    );
    assert_eq!(
        sheet(&model).sites_note.as_deref(),
        Some("No sites match \u{201c}zzz\u{201d}.")
    );

    let many: Vec<(String, u32)> = (0..1234).map(|n| (format!("s{n:04}.test"), 1)).collect();
    let many: Vec<(&str, u32)> = many.iter().map(|(h, c)| (h.as_str(), *c)).collect();
    input(
        &mut model,
        BrowserInput::SetImportSearch {
            text: String::new(),
        },
    );
    model.update(Event::ImportSitesLoaded {
        key: "chrome/Default".to_owned(),
        sites: sites(&many),
    });
    let view = sheet(&model);
    assert_eq!(view.sites.len(), SITES_SHOWN);
    assert_eq!(
        view.sites_note.as_deref(),
        Some("Showing 200 of 1,234 sites: search to find the others.")
    );
}

#[test]
fn safari_without_full_disk_access_says_how_to_grant_it() {
    let (mut model, _) = open_with_sites();
    assert_eq!(
        input(
            &mut model,
            BrowserInput::ChooseImportSource {
                key: "safari/Safari".to_owned(),
            }
        ),
        [Effect::LoadImportSites {
            browser: "safari".to_owned(),
            profile: "Safari".to_owned(),
        }]
    );
    // Chrome's answer arriving late is dropped.
    model.update(Event::ImportSitesLoaded {
        key: "chrome/Default".to_owned(),
        sites: sites(&[("late.test", 1)]),
    });
    assert!(sheet(&model).sites.is_empty());
    model.update(Event::ImportSitesLoaded {
        key: "safari/Safari".to_owned(),
        sites: BrowserImportSites {
            sites: Vec::new(),
            needs_full_disk_access: true,
        },
    });
    let view = sheet(&model);
    let access = view.access.expect("how to grant Full Disk Access");
    assert!(access.heading.contains("Full Disk Access"));
    assert_eq!(
        access.steps[0],
        "Open System Settings › Privacy & Security › Full Disk Access."
    );
    assert!(view.sites_note.is_none() && !view.can_search && !view.can_import);
}

#[test]
fn a_failed_import_says_why_and_keeps_the_ticks() {
    let (mut model, _) = open_with_sites();
    input(
        &mut model,
        BrowserInput::ToggleImportSite {
            host: "example.com".to_owned(),
        },
    );
    input(&mut model, BrowserInput::StartImport);
    model.update(Event::ImportFailed(ClientFailure::new(
        FailureKind::Invalid,
        "quit the browser first",
    )));
    let view = sheet(&model);
    assert_eq!(view.error.as_deref(), Some("quit the browser first"));
    assert!(view.can_import && view.sites[0].ticked);
    assert_eq!(view.close_label, "Cancel");
    // An answer for another profile's sheet changes nothing here.
    model.update(Event::Imported {
        profile: BrowserProfileId::new_v7(),
        imported: BrowserImported::default(),
    });
    assert!(sheet(&model).result.is_none());
}

#[test]
fn offline_nothing_can_be_imported() {
    let (mut model, _) = open_with_sites();
    input(
        &mut model,
        BrowserInput::ToggleImportSite {
            host: "example.com".to_owned(),
        },
    );
    model.set_online(false);
    assert!(!sheet(&model).can_import);
    assert!(input(&mut model, BrowserInput::StartImport).is_empty());
}
