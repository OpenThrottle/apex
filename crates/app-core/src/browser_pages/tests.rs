use ot_client::domain::SettingsScope;
use serde_json::json;

use super::*;

fn url(text: &str) -> Result<AddressText, String> {
    Ok(AddressText::Url(text.to_owned()))
}

fn search(text: &str) -> Result<AddressText, String> {
    Ok(AddressText::Search(text.to_owned()))
}

#[test]
fn addresses_are_opened_and_made_whole() {
    assert_eq!(
        classify_address("https://example.com/a?b"),
        url("https://example.com/a?b")
    );
    assert_eq!(
        classify_address("HTTP://Example.com"),
        url("HTTP://Example.com")
    );
    assert_eq!(classify_address("example.com"), url("https://example.com"));
    assert_eq!(
        classify_address(" docs.rs/serde "),
        url("https://docs.rs/serde")
    );
    assert_eq!(classify_address("localhost"), url("http://localhost"));
    assert_eq!(
        classify_address("localhost:5173/app"),
        url("http://localhost:5173/app")
    );
    assert_eq!(
        classify_address("app.localhost:3000"),
        url("http://app.localhost:3000")
    );
    assert_eq!(
        classify_address("127.0.0.1:8080"),
        url("http://127.0.0.1:8080")
    );
    assert_eq!(classify_address("[::1]:4000"), url("http://[::1]:4000"));
    assert_eq!(
        classify_address("192.168.1.20"),
        url("https://192.168.1.20")
    );
}

#[test]
fn words_and_sentences_are_searched_for() {
    assert_eq!(classify_address("rust"), search("rust"));
    assert_eq!(
        classify_address("rust borrow checker"),
        search("rust borrow checker")
    );
    assert_eq!(
        classify_address("what is example.com"),
        search("what is example.com")
    );
    assert_eq!(
        classify_address("example.com is down"),
        search("example.com is down")
    );
    // A host-like word without a dot is not a site.
    assert_eq!(classify_address("intranet"), search("intranet"));
    // A scheme with a space after it is a sentence.
    assert_eq!(classify_address("note: hello"), search("note: hello"));
    // A leading ? searches whatever follows, even an address.
    assert_eq!(classify_address("? example.com"), search("example.com"));
    assert_eq!(classify_address("?localhost"), search("localhost"));
}

#[test]
fn other_schemes_and_empty_text_are_refused() {
    for text in [
        "javascript:alert(1)",
        "file:///etc/hosts",
        "ftp://example.com",
        "about:blank",
    ] {
        assert_eq!(classify_address(text), Err(ONLY_WEB.to_owned()), "{text}");
    }
    assert!(classify_address("   ").is_err());
    assert!(classify_address("?  ").is_err());
}

#[test]
fn a_search_goes_to_the_chosen_engine() -> Result<(), String> {
    let google = SearchEngine::default();
    assert_eq!(
        address_or_search("rust lifetimes", &google)?,
        "https://www.google.com/search?q=rust+lifetimes"
    );
    assert_eq!(
        address_or_search("example.com", &google)?,
        "https://example.com"
    );
    let custom = SearchEngine::parse("https://search.example/?q=%s").ok_or("parses")?;
    assert_eq!(
        address_or_search("c++ & rust", &custom)?,
        "https://search.example/?q=c%2B%2B+%26+rust"
    );
    Ok(())
}

#[test]
fn zoom_steps_through_the_levels_and_stops_at_the_ends() {
    assert_eq!(step_zoom(100, true), 110);
    assert_eq!(step_zoom(100, false), 90);
    assert_eq!(step_zoom(500, true), 500);
    assert_eq!(step_zoom(25, false), 25);
    // A level between two steps to the next one either way.
    assert_eq!(step_zoom(115, true), 125);
    assert_eq!(step_zoom(115, false), 110);
    assert_eq!(zoom_label(125), "125%");
}

#[test]
fn defaults_are_read_from_the_settings() {
    let entry = |key: SettingKey, value: serde_json::Value| SettingEntry {
        scope: SettingsScope::Global,
        key,
        is_set: true,
        value,
    };
    let defaults = PageDefaults::from_entries(&[
        entry(SettingKey::BrowserPageZoom, json!(150)),
        entry(SettingKey::BrowserPageColorScheme, json!("dark")),
        entry(SettingKey::BrowserNewWindowTarget, json!("sameTab")),
        entry(SettingKey::BrowserSearchEngine, json!("duckduckgo")),
        entry(SettingKey::BrowserOpenedLinkTarget, json!("threadPane")),
        entry(SettingKey::BrowserAgentTabsFloat, json!(false)),
        entry(SettingKey::BrowserRecordingFrameRate, json!(24)),
        entry(SettingKey::BrowserRecordingShowInput, json!(false)),
        entry(SettingKey::TerminalShell, json!("/bin/zsh")),
    ]);
    assert_eq!(
        defaults,
        PageDefaults {
            zoom: 150,
            color_scheme: PageColorScheme::Dark,
            new_window: NewWindowTarget::SameTab,
            search: SearchEngine::Preset("duckduckgo"),
            opened_links: OpenedLinkTarget::ThreadPane,
            agent_tabs_float: false,
            recording_fps: 24,
            recording_show_input: false,
        }
    );
    assert_eq!(PageDefaults::from_entries(&[]), PageDefaults::default());
}
