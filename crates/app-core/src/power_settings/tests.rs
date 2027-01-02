use super::*;
use crate::client::FailureKind;

const POLL: Duration = Duration::from_secs(1);

fn mac() -> PowerStatus {
    PowerStatus {
        profile: "balanced".to_owned(),
        supported: true,
        on_battery: Some(false),
        during_turns: true,
        ..PowerStatus::default()
    }
}

fn loaded(settings: &mut PowerSettings, status: PowerStatus) -> Vec<Effect> {
    let generation = settings.generation;
    settings.update(Event::Loaded { generation, status }, true, true, POLL)
}

fn state(settings: &PowerSettings) -> String {
    settings.view(None).expect("shown").state
}

#[test]
fn the_state_line_follows_each_read_and_reading_stops_off_the_page() {
    let mut settings = PowerSettings::default();
    assert!(settings.view(None).is_none());
    settings.open();
    let next = loaded(&mut settings, mac());
    assert!(matches!(next[..], [Effect::LoadPower { delay: POLL, .. }]));
    assert_eq!(
        state(&settings),
        "On mains power: background work is running"
    );

    loaded(
        &mut settings,
        PowerStatus {
            profile: "batterySaver".to_owned(),
            on_battery: Some(true),
            paused: true,
            ..mac()
        },
    );
    assert_eq!(state(&settings), "On battery: background work is paused");

    let generation = settings.generation;
    let event = Event::Loaded {
        generation,
        status: mac(),
    };
    assert_eq!(settings.update(event, true, false, POLL), []);
    let stale = Event::Loaded {
        generation: generation - 1,
        status: PowerStatus::default(),
    };
    assert_eq!(settings.update(stale, true, true, POLL), []);
    assert_eq!(
        state(&settings),
        "On mains power: background work is running"
    );
}

#[test]
fn off_macos_the_profile_stays_and_the_switch_goes() {
    let mut settings = PowerSettings::default();
    settings.open();
    loaded(
        &mut settings,
        PowerStatus {
            profile: "balanced".to_owned(),
            during_turns: true,
            ..PowerStatus::default()
        },
    );
    let view = settings.view(None).expect("shown");
    assert_eq!(view.turns, None);
    assert_eq!(view.profiles.len(), 3);
    assert_eq!(view.state, "Background work is running");
    assert!(
        view.profiles
            .iter()
            .all(|p| !p.description.contains("battery"))
    );
}

#[test]
fn a_choice_shows_at_once_and_a_refusal_puts_it_back() {
    let mut settings = PowerSettings::default();
    settings.open();
    loaded(&mut settings, mac());
    let choose = Event::Input(PowerInput::SetProfile {
        key: "performance".to_owned(),
    });
    assert_eq!(
        settings.update(choose, true, true, POLL),
        [Effect::SetPowerProfile {
            profile: PowerProfile::Performance
        }]
    );
    let busy = settings.view(None).expect("shown");
    assert!(busy.profiles[0].selected && !busy.can_change);

    let refused = ClientFailure::new(FailureKind::Invalid, "Method not found");
    settings.update(Event::Saved(Err(refused)), true, true, POLL);
    let view = settings.view(None).expect("shown");
    assert!(view.profiles[1].selected && view.can_change);
    assert!(view.error.is_some_and(|e| e.contains("admin")));
}
