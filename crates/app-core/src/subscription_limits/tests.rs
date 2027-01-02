use ot_client::domain::{
    LimitWindow, LimitWindowKind, ResetCredits, UnixMillis, UsageSourceId, UsageSourceRef,
};

use super::*;

const NOW: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;
const WHEN: When = When {
    now_ms: NOW,
    utc_offset_secs: 0,
};
const STUDIO: &str = "machine:studio";

fn window(id: &str, used_percent: f64) -> LimitWindow {
    LimitWindow {
        id: id.to_owned(),
        label: id.to_owned(),
        kind: LimitWindowKind::Other,
        duration_minutes: None,
        used_percent,
        resets_at: Some(UnixMillis(NOW + 76 * 60 * MINUTE + 1)),
    }
}

/// An account of `agent` read `age` minutes ago.
fn account(agent: &str, id: &str, age: i64, used: f64) -> AccountLimits {
    AccountLimits {
        provider: Some(agent.to_owned()),
        account: Some(id.to_owned()),
        email: Some("dev@example.com".to_owned()),
        read_at: Some(UnixMillis(NOW - age * MINUTE)),
        windows: vec![window("Weekly", used)],
        ..AccountLimits::default()
    }
}

fn limits(accounts: Vec<AccountLimits>) -> UsageLimits {
    UsageLimits {
        accounts,
        reading: Vec::new(),
    }
}

/// The calls among `effects`, each with the machine it goes to.
fn asks(effects: &[Effect]) -> Vec<(Option<String>, Ask)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::AskLimits { ask } => Some((None, ask.clone())),
            Effect::OnEnvironment { id, effect } => match &**effect {
                Effect::AskLimits { ask } => Some((Some(id.clone()), ask.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn of(effects: &[Effect], machine: Option<&str>, question: &Question) -> Ask {
    let mut all = asks(effects).into_iter();
    all.find(|(to, ask)| to.as_deref() == machine && ask.question == *question)
        .map(|(_, ask)| ask)
        .expect("asked")
}

/// This otd, and `studio` and `attic` linked to it, on the Limits view. The linked ones are being reached.
fn model() -> (SubscriptionLimits, Vec<Effect>) {
    let mut model = SubscriptionLimits::default();
    model.set_online(true);
    model.set_linked(vec![
        (STUDIO.to_owned(), "studio".to_owned(), State::Connecting),
        (
            "machine:attic".to_owned(),
            "attic".to_owned(),
            State::Connecting,
        ),
    ]);
    model.show(true);
    let effects = model.read(true);
    (model, effects)
}

fn answer(model: &mut SubscriptionLimits, ask: &Ask, limits: UsageLimits) -> Vec<Effect> {
    model.answered(ask, Ok(Answer::Limits(limits)))
}

fn consent(agent: &str, limits: UsageConsentAnswer) -> UsageConsent {
    UsageConsent {
        agent: agent.to_owned(),
        limits,
        ..UsageConsent::default()
    }
}

#[test]
fn one_account_on_two_machines_shows_once_with_the_newest_reading() {
    let (mut model, mut effects) = model();
    effects.extend(model.heard(STUDIO, &State::Online));
    let here = of(&effects, None, &Question::Stored);
    let there = of(&effects, Some(STUDIO), &Question::Stored);
    answer(
        &mut model,
        &there,
        limits(vec![account("claude", "org:dev", 2, 60.0)]),
    );
    answer(
        &mut model,
        &here,
        limits(vec![account("claude", "org:dev", 9, 10.0)]),
    );
    let view = model.view(None, WHEN);
    assert_eq!(view.groups.len(), 1);
    let [shown] = view.groups[0].accounts.as_slice() else {
        panic!("{:?}", view.groups);
    };
    assert_eq!(shown.machines, "On this computer and studio");
    assert_eq!(shown.windows[0].left_label, "40% left");
    assert_eq!(shown.read_label.as_deref(), Some("Read 2 min ago"));
}

#[test]
fn one_email_in_two_organisations_is_two_accounts() {
    let (mut model, effects) = model();
    let ask = of(&effects, None, &Question::Stored);
    let accounts = vec![
        account("claude", "org-own:dev", 1, 10.0),
        account("claude", "org-team:dev", 1, 20.0),
    ];
    answer(&mut model, &ask, limits(accounts));
    let shown = &model.view(None, WHEN).groups[0].accounts;
    assert_eq!(shown.len(), 2);
    // Nothing else tells them apart here, and the ends of their ids are the same.
    assert_eq!(shown[0].title, "dev@example.com (…-own)");
    assert_eq!(shown[1].title, "dev@example.com (…team)");
}

#[test]
fn a_source_s_accounts_match_within_one_endpoint_only() {
    let of_source = |endpoint: &str| AccountLimits {
        source: Some(UsageSourceRef {
            id: UsageSourceId::new_v7(),
            label: "My plans".to_owned(),
            endpoint: endpoint.to_owned(),
        }),
        ..account("claude", "1", 1, 10.0)
    };
    let entries = [
        of_source("a"),
        of_source("a"),
        of_source("b"),
        account("claude", "1", 1, 1.0),
    ];
    let read = ["here", "studio", "studio", "here"]
        .into_iter()
        .zip(&entries);
    let machines: Vec<String> = merged(read)
        .iter()
        .map(|one| account_view(one, false, WHEN).machines)
        .collect();
    assert_eq!(machines, ["On here and studio", "On studio", "On here"]);
}

#[test]
fn an_offline_or_older_machine_is_named_while_the_others_show() {
    let (mut model, mut effects) = model();
    let offline = State::Offline("Nothing answered at the address.".to_owned());
    assert_eq!(model.heard("machine:attic", &offline), []);
    effects.extend(model.heard(STUDIO, &State::Online));
    let here = of(&effects, None, &Question::Stored);
    answer(
        &mut model,
        &here,
        limits(vec![account("codex", "1", 0, 6.0)]),
    );
    let old = ClientFailure::new(FailureKind::MethodNotFound, "Method not found");
    let there = of(&effects, Some(STUDIO), &Question::Stored);
    assert_eq!(model.answered(&there, Err(old)), []);
    let view = model.view(None, WHEN);
    let notes: Vec<&str> = view
        .machines
        .iter()
        .map(|note| note.text.as_str())
        .collect();
    assert_eq!(
        notes,
        [
            "Studio: its OpenThrottle is too old to show limits. Update it there.",
            "Attic is offline: Nothing answered at the address.",
        ]
    );
    // One bar for the one window, whatever its length.
    assert_eq!(view.groups[0].accounts[0].windows.len(), 1);
    // It answers again: it is read without a press.
    let back = model.heard("machine:attic", &State::Online);
    of(&back, Some("machine:attic"), &Question::Stored);
}

#[test]
fn a_reason_keeps_the_mark_it_ends_with() {
    assert_eq!(sentence("It is off"), "It is off.");
    assert_eq!(sentence("It is off."), "It is off.");
    assert_eq!(sentence("Is it on?"), "Is it on?");
}

#[test]
fn the_stored_reading_shows_first_and_a_fresh_one_is_followed_until_it_is_there() {
    let (mut model, effects) = model();
    let stored = of(&effects, None, &Question::Stored);
    let fresh = Question::Fresh { agent: None };
    let effects = answer(
        &mut model,
        &stored,
        limits(vec![account("claude", "1", 30, 10.0)]),
    );
    let view = model.view(None, WHEN);
    assert_eq!(view.groups[0].accounts.len(), 1);
    assert!(view.reading_label.is_some() && !view.can_refresh);
    let still = UsageLimits {
        reading: vec!["claude".to_owned()],
        ..limits(Vec::new())
    };
    let effects = answer(&mut model, &of(&effects, None, &fresh), still);
    let later = of(&effects, None, &Question::Later { delay: POLL });
    assert_eq!(answer(&mut model, &later, limits(Vec::new())), []);
    assert!(model.view(None, WHEN).can_refresh);
    // An answer to a reading that was started over changes nothing.
    model.read(false);
    let old = account("claude", "1", 1, 1.0);
    assert_eq!(
        answer(&mut model, &stored, limits(vec![old])),
        [] as [Effect; 0]
    );
}

#[test]
fn a_device_that_may_only_look_keeps_what_is_stored_without_an_error() {
    let (mut model, effects) = model();
    let stored = of(&effects, None, &Question::Stored);
    let effects = answer(
        &mut model,
        &stored,
        limits(vec![account("claude", "1", 30, 10.0)]),
    );
    let fresh = of(&effects, None, &Question::Fresh { agent: None });
    let refused = ClientFailure::new(FailureKind::MethodNotFound, "Method not found");
    model.answered(&fresh, Err(refused));
    let view = model.view(None, WHEN);
    assert_eq!(view.groups[0].accounts.len(), 1);
    assert!(view.can_refresh && view.machines.iter().all(|note| note.tone == Tone::Neutral));
}

#[test]
fn an_unanswered_agent_is_asked_about_per_machine_where_it_is_installed() {
    let (mut model, mut effects) = model();
    effects.extend(model.heard(STUDIO, &State::Online));
    let unanswered = vec![
        consent("claude", UsageConsentAnswer::Unanswered),
        consent("codex", UsageConsentAnswer::Unanswered),
    ];
    let gap = |agent: &str| AccountLimits::of_agent(agent, Some(LimitsGap::NotAllowed));
    for (machine, agent) in [(None, "claude"), (Some(STUDIO), "codex")] {
        let stored = of(&effects, machine, &Question::Stored);
        answer(
            &mut model,
            &stored,
            limits(vec![gap("claude"), gap("codex")]),
        );
        let consents = of(&effects, machine, &Question::Consents);
        model.answered(&consents, Ok(Answer::Consents(unanswered.clone())));
        assert!(
            model
                .machine(machine)
                .expect("known")
                .questions()
                .is_empty(),
            "not known yet"
        );
        let installed = of(&effects, machine, &Question::Installed);
        model.answered(&installed, Ok(Answer::Installed(vec![agent.to_owned()])));
    }
    let view = model.view(None, WHEN);
    let ids: Vec<&str> = view.questions.iter().map(|q| q.id.as_str()).collect();
    assert_eq!(ids, ["claude", "codex@machine:studio"]);
    assert!(view.questions[1].title.ends_with("on studio?"));
    assert!(
        view.groups.is_empty(),
        "a question says it all: {:?}",
        view.groups
    );

    // Not now: the question goes, and the agent says why it has nothing.
    let effects = model.answer(Some(STUDIO), "codex".to_owned(), false);
    let question = Question::Consent {
        agent: "codex".to_owned(),
        allowed: false,
    };
    assert_eq!(
        model.answer(Some(STUDIO), "codex".to_owned(), true),
        [],
        "one at a time"
    );
    let refused = vec![consent("codex", UsageConsentAnswer::Refused)];
    let ask = of(&effects, Some(STUDIO), &question);
    assert_eq!(model.answered(&ask, Ok(Answer::Consents(refused))), []);
    let view = model.view(None, WHEN);
    assert_eq!(view.questions.len(), 1);
    assert_eq!(
        view.groups[0].notes[0].text,
        "Reading its limits is turned off on studio. Turn it on in Settings › Agent CLIs on studio."
    );

    // Allowed: read at once, although another reading is under way.
    let effects = model.answer(None, "claude".to_owned(), true);
    let question = Question::Consent {
        agent: "claude".to_owned(),
        allowed: true,
    };
    let ask = of(&effects, None, &question);
    let allowed = vec![consent("claude", UsageConsentAnswer::Allowed)];
    let effects = model.answered(&ask, Ok(Answer::Consents(allowed)));
    of(&effects, None, &Question::Stored);
}

#[test]
fn an_agent_with_nothing_to_show_says_why() {
    let failed = LimitsGap::Failed {
        at: UnixMillis(NOW - 3 * MINUTE),
        message: "Codex did not answer in time.".to_owned(),
    };
    for (gap, text) in [
        (
            LimitsGap::ApiKey,
            "Codex uses an API key, which has no subscription limits.",
        ),
        (LimitsGap::NotSignedIn, "Codex is not signed in."),
        (
            failed.clone(),
            "Could not be read, last tried 3 min ago: Codex did not answer in time.",
        ),
    ] {
        let entry = AccountLimits::of_agent("codex", Some(gap));
        let note = gap_note(&entry, "this computer", true, false, WHEN);
        assert_eq!(note.map(|note| note.text).as_deref(), Some(text));
    }
    let (mut model, effects) = model();
    let silent = |agent: &str| AccountLimits::of_agent(agent, Some(LimitsGap::NotReported));
    let older = AccountLimits {
        gap: Some(failed),
        ..account("codex", "1", 90, 6.0)
    };
    let entries = vec![older, silent("pi"), silent("opencode")];
    answer(
        &mut model,
        &of(&effects, None, &Question::Stored),
        limits(entries),
    );
    let view = model.view(None, WHEN);
    assert_eq!(
        view.silent_note.as_deref(),
        Some("OpenCode and Pi do not report their limits.")
    );
    let shown = &view.groups[0].accounts[0];
    assert_eq!(shown.read_label.as_deref(), Some("Read 1 hr ago"));
    assert_eq!(
        shown.problem.as_deref(),
        Some("No newer reading, last tried 3 min ago: Codex did not answer in time.")
    );
    assert_eq!(shown.windows.len(), 1, "the older reading stays");
}

#[test]
fn a_window_says_how_near_it_is_in_words_and_for_a_screen_reader() {
    let view = |used: f64| {
        let limits = AccountLimits {
            windows: vec![window("Weekly", used)],
            ..account("codex", "1", 0, 0.0)
        };
        let one = merged(std::iter::once(("here", &limits))).remove(0);
        account_view(&one, true, WHEN).windows.remove(0)
    };
    for (used, left, state, tone) in [
        (0.0, "100% left", None, Tone::Active),
        (0.2, "99% left", None, Tone::Active),
        (79.0, "21% left", None, Tone::Active),
        (84.0, "16% left", Some("Near the limit"), Tone::Warning),
        (99.6, "Under 1% left", Some("Near the limit"), Tone::Warning),
        (100.0, "0% left", Some("Limit reached"), Tone::Danger),
    ] {
        let window = view(used);
        assert_eq!(window.left_label, left);
        assert_eq!(window.state_label.as_deref(), state);
        assert_eq!(window.tone, tone);
    }
    assert_eq!(
        view(84.0).spoken,
        "16% left, near the limit, resets in 3 days 4 hr"
    );
}

#[test]
fn a_window_that_started_again_since_it_was_read_claims_no_number() {
    let limits = AccountLimits {
        windows: vec![LimitWindow {
            resets_at: Some(UnixMillis(NOW - MINUTE)),
            ..window("Weekly", 90.0)
        }],
        ..account("codex", "1", 30, 0.0)
    };
    let one = merged(std::iter::once(("here", &limits))).remove(0);
    let window = account_view(&one, true, WHEN).windows.remove(0);
    assert_eq!((window.percent_left, window.tone), (None, Tone::Neutral));
    assert_eq!(window.left_label, "Reset since it was read");
}

#[test]
fn banked_resets_are_counted_with_the_next_expiry_and_where_to_use_them() {
    let limits = AccountLimits {
        reset_credits: Some(ResetCredits {
            available: 2,
            next_expires_at: Some(UnixMillis(NOW + 10 * 24 * 60 * MINUTE)),
        }),
        ..account("codex", "1", 0, 6.0)
    };
    let one = merged(std::iter::once(("here", &limits))).remove(0);
    let view = account_view(&one, true, WHEN);
    assert_eq!(
        view.credits.as_deref(),
        Some("2 banked resets, the next expires Jan 25, 8:00 AM")
    );
    assert_eq!(view.credits_note.as_deref(), Some("Redeem them in Codex."));
}
