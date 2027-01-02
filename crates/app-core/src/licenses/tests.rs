use super::*;
use crate::app::{App, AppConfig, ConnectionEvent, Event as AppEvent, Intent};
use crate::settings::{self, SettingsPage};

fn open() -> Licenses {
    let mut page = Licenses::default();
    assert_eq!(page.set_shown(true), [Effect::LoadLicenses]);
    page.update(Event::Loaded(load()));
    page
}

fn input(page: &mut Licenses, input: LicensesInput) -> Vec<Effect> {
    page.update(Event::Input(input))
}

fn query(page: &mut Licenses, text: &str) -> Vec<LicenseRow> {
    input(page, LicensesInput::SetQuery { text: text.into() });
    page.view().rows
}

#[test]
fn part_of_a_name_or_a_licence_narrows_the_list() {
    let mut page = open();
    let all = page.view().rows.len();

    let named = query(&mut page, "dioxus");
    assert!(!named.is_empty() && named.len() < all);
    assert!(named.iter().all(|row| row.name.contains("dioxus")));

    let mit = query(&mut page, "MIT");
    assert!(!mit.is_empty() && mit.len() < all);
    assert!(
        mit.iter()
            .all(|row| { row.license.contains("MIT") || row.name.to_lowercase().contains("mit") })
    );

    assert!(query(&mut page, "no such component zzz").is_empty());
    assert!(page.view().status.is_some());
}

#[test]
fn every_entry_opens_with_its_full_text_and_a_source_to_copy_and_follow() {
    let mut page = open();
    for row in page.view().rows {
        input(&mut page, LicensesInput::Open { index: row.index });
        let detail = page.view().detail.unwrap_or_else(|| panic!("{}", row.name));
        assert!(
            detail.files.iter().any(|file| !file.text.is_empty()),
            "{}",
            row.name
        );
        assert!(detail.source_url.is_some(), "{}", row.name);
        let copied = input(&mut page, LicensesInput::Copy);
        assert!(
            copied.iter().any(|effect| matches!(
                effect,
                Effect::CopyText { text } if text.contains(&detail.files[0].text)
            )),
            "{}",
            row.name
        );
    }
}

#[test]
fn the_list_is_asked_for_only_when_the_page_is_first_opened() {
    let mut app = App::new(AppConfig::default(), None, 0);
    let go = |page| AppEvent::Intent(Intent::OpenSettingsPage { page });
    let asks = |effects: &[Effect]| effects.contains(&Effect::LoadLicenses);

    assert!(!asks(
        &app.update(AppEvent::Connection(ConnectionEvent::Connected))
    ));
    assert!(!asks(&app.update(go(SettingsPage::Updates))));
    assert!(asks(&app.update(go(SettingsPage::Licenses))));
    app.update(AppEvent::Settings(settings::Event::Licenses(
        Event::Loaded(load()),
    )));
    app.update(go(SettingsPage::Updates));
    assert!(!asks(&app.update(go(SettingsPage::Licenses))));
}

#[test]
fn the_page_works_before_otd_is_reached() {
    let mut app = App::new(AppConfig::default(), None, 0);
    let effects = app.update(AppEvent::Intent(Intent::OpenSettingsPage {
        page: SettingsPage::Licenses,
    }));
    assert!(effects.contains(&Effect::LoadLicenses));
}
