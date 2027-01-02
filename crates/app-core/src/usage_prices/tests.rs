use ot_client::domain::{UsageListPrice, UsageListRates};

use super::*;

const LARGE: &str = "claude-large";
const NEW: &str = "claude-new";

fn model(id: &str) -> UsageModelRef {
    UsageModelRef {
        provider: "claude".to_owned(),
        model: id.to_owned(),
    }
}

fn entry(id: &str, calls: u64, shipped: bool) -> UsageModelPricing {
    UsageModelPricing {
        provider: "claude".to_owned(),
        model: id.to_owned(),
        calls,
        shipped: shipped.then_some(UsageListPrice {
            rates: UsageListRates {
                input: 4.0,
                output: 20.0,
                cache_read: 0.2,
                cache_write_5m: 5.0,
                cache_write_1h: 8.0,
            },
            long_prompt: None,
        }),
        custom: None,
        mapped_to: None,
    }
}

fn price(input: f64) -> UsagePrice {
    UsagePrice {
        input,
        output: 2.0,
        cache_read: 0.0,
        cache_write: 1.25,
    }
}

/// The sheet on `open`, over a priced model, an unpriced one and a shipped one never called.
fn opened(open: Option<&str>) -> UsagePrices {
    let mut prices = UsagePrices::default();
    prices.set_online(true);
    let effects = input(
        &mut prices,
        UsagePricesInput::Open {
            model: open.map(model),
        },
    );
    assert_eq!(effects, [Effect::LoadUsagePrices]);
    prices.update(Event::Loaded(listed()));
    prices
}

fn listed() -> Vec<UsageModelPricing> {
    vec![
        entry(LARGE, 1_204, true),
        entry(NEW, 1, false),
        entry("claude-uncalled", 0, true),
    ]
}

fn input(prices: &mut UsagePrices, input: UsagePricesInput) -> Vec<Effect> {
    prices.update(Event::Input(input))
}

fn type_rates(prices: &mut UsagePrices, texts: [&str; 4]) {
    for (rate, text) in UsageRate::ALL.into_iter().zip(texts) {
        let text = text.to_owned();
        input(prices, UsagePricesInput::SetRate { rate, text });
    }
}

fn rows(prices: &UsagePrices) -> Vec<UsagePriceRowView> {
    let groups = prices.view().map(|view| view.groups).unwrap_or_default();
    groups.into_iter().flat_map(|group| group.rows).collect()
}

fn editor(prices: &UsagePrices) -> UsagePriceEditorView {
    rows(prices)
        .into_iter()
        .find_map(|row| row.editor)
        .expect("an open model")
}

fn written(part: Part, id: &str, change: impl Fn(&mut UsageModelPricing)) -> Event {
    let mut models = listed();
    models.iter_mut().filter(|m| m.model == id).for_each(change);
    Event::Written {
        model: model(id),
        part,
        models,
    }
}

fn refused(part: Part, id: &str, kind: FailureKind, why: &str) -> Event {
    Event::WriteFailed {
        model: model(id),
        part,
        failure: ClientFailure::new(kind, why),
    }
}

#[test]
fn the_sheet_lists_the_models_with_usage_and_opens_on_the_one_asked_for() {
    let prices = opened(Some(NEW));
    let view = prices.view().expect("open");
    assert!(view.focus_rates);
    assert_eq!(view.groups.len(), 1);
    assert_eq!(view.groups[0].label, "Claude Code");
    let rows = rows(&prices);
    let shown: Vec<_> = rows
        .iter()
        .map(|r| (r.model.model.as_str(), r.calls.as_str(), r.price.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            (
                LARGE,
                "1,204 calls",
                "$4 input · $20 output · $0.20 cache read · $5 cache write"
            ),
            (NEW, "1 call", "Unpriced"),
        ]
    );
    assert!(rows[0].editor.is_none() && rows[1].editor.is_some());
    let editor = editor(&prices);
    assert_eq!(editor.targets, [LARGE, "claude-uncalled"]);
    assert_eq!(editor.reset_label, "Clear rates");
    assert!(!editor.can_save && !editor.can_reset);
    assert!(
        editor
            .save_note
            .is_some_and(|n| n.contains("all four rates"))
    );
}

#[test]
fn an_empty_or_invalid_rate_cannot_be_saved_and_says_why() {
    let mut prices = opened(Some(NEW));
    let set = |prices: &mut UsagePrices, text: &str| {
        let (rate, text) = (UsageRate::Input, text.to_owned());
        input(prices, UsagePricesInput::SetRate { rate, text });
    };
    set(&mut prices, "3");
    let view = editor(&prices);
    assert!(
        view.rates.iter().all(|f| f.error.is_none()),
        "not typed yet"
    );
    assert_eq!(
        view.save_note.as_deref(),
        Some("To save, enter a rate for output, cache read and cache write. Use 0 for a free one.")
    );
    type_rates(&mut prices, ["3", "15", "0", "$1.25"]);
    assert!(editor(&prices).can_save);
    for (text, why) in [
        ("", EMPTY_RATE),
        ("  ", EMPTY_RATE),
        ("-1", "A rate cannot be below 0"),
        ("1,5", "Use a point for decimals, as in 1.25"),
        ("1e3", "Enter a number, such as 1.25"),
        ("NaN", "Enter a number, such as 1.25"),
        ("inf", "Enter a number, such as 1.25"),
        ("1.2.3", "Enter a number, such as 1.25"),
        (".", "Enter a number, such as 1.25"),
    ] {
        set(&mut prices, text);
        let view = editor(&prices);
        assert_eq!(view.rates[0].error.as_deref(), Some(why), "{text:?}");
        assert_eq!(view.rates[0].text, text);
        assert!(!view.can_save && view.save_note.is_some());
        assert_eq!(input(&mut prices, UsagePricesInput::Save), []);
    }
}

#[test]
fn saving_sends_the_price_then_the_mapping_and_only_what_changed() {
    let mut prices = opened(Some(NEW));
    type_rates(&mut prices, ["3", "2", "0", "1.25"]);
    let target = Some(LARGE.to_owned());
    input(
        &mut prices,
        UsagePricesInput::SetTarget {
            target: target.clone(),
        },
    );
    assert!(rows(&prices)[1].unsaved);
    assert_eq!(
        input(&mut prices, UsagePricesInput::Save),
        [set_price(&model(NEW), Some(price(3.0)))]
    );
    let view = editor(&prices);
    assert!(view.saving && !view.can_save);
    assert_eq!(view.status.as_deref(), Some("Saving…"));
    assert_eq!(input(&mut prices, UsagePricesInput::Save), [], "once");

    let stored = written(Part::Price, NEW, |m| m.custom = Some(price(3.0)));
    assert_eq!(
        prices.update(stored),
        [set_mapping(&model(NEW), target.clone())]
    );
    let stored = written(Part::Mapping, NEW, |m| {
        m.custom = Some(price(3.0));
        m.mapped_to.clone_from(&target);
    });
    assert_eq!(prices.update(stored), []);
    let row = rows(&prices).remove(1);
    assert!(row.custom && !row.unsaved && !row.unpriced);
    assert_eq!(row.mapped.as_deref(), Some("Counted as claude-large"));
    let view = editor(&prices);
    assert_eq!(view.status.as_deref(), Some("Saved"));
    assert!(!view.can_save && !view.saving);

    // Only the mapping now: back to itself.
    input(&mut prices, UsagePricesInput::SetTarget { target: None });
    assert_eq!(
        input(&mut prices, UsagePricesInput::Save),
        [set_mapping(&model(NEW), None)]
    );
}

#[test]
fn a_refusal_is_said_beside_its_field_and_keeps_what_was_typed() {
    let mut prices = opened(Some(NEW));
    type_rates(&mut prices, ["3", "2", "0", "1.25"]);
    input(
        &mut prices,
        UsagePricesInput::SetTarget {
            target: Some(LARGE.to_owned()),
        },
    );
    let invalid = FailureKind::Invalid;
    input(&mut prices, UsagePricesInput::Save);
    let why = "the cache write price must be zero or more";
    prices.update(refused(Part::Price, NEW, invalid, why));
    let view = editor(&prices);
    assert_eq!(view.rates[3].error.as_deref(), Some(why));
    assert_eq!(view.rates[3].text, "1.25");
    assert_eq!((view.target.as_str(), view.can_save), (LARGE, true));

    input(&mut prices, UsagePricesInput::Save);
    prices.update(written(Part::Price, NEW, |m| m.custom = Some(price(3.0))));
    prices.update(refused(
        Part::Mapping,
        NEW,
        invalid,
        "claude-large is itself mapped",
    ));
    let view = editor(&prices);
    assert_eq!(
        view.target_error.as_deref(),
        Some("claude-large is itself mapped")
    );
    assert_eq!(view.target, LARGE);
    assert_eq!(view.rates[0].text, "3", "the price was stored");

    input(&mut prices, UsagePricesInput::Save);
    prices.update(refused(Part::Mapping, NEW, FailureKind::Forbidden, "no"));
    assert_eq!(editor(&prices).error.as_deref(), Some(NO_ACCESS));

    // Nobody would see it in a closed sheet.
    input(&mut prices, UsagePricesInput::Save);
    input(&mut prices, UsagePricesInput::Close);
    assert!(matches!(
        prices
            .update(refused(Part::Mapping, NEW, invalid, "no"))
            .as_slice(),
        [Effect::Toast(_)]
    ));
}

#[test]
fn reset_brings_back_the_shipped_price_or_unpriced() {
    for (id, label, after) in [
        (LARGE, "Reset to shipped price", "$4 input"),
        (NEW, "Remove price", "Unpriced"),
    ] {
        let mut prices = opened(Some(id));
        // Nothing stored: it only drops what was typed.
        type_rates(&mut prices, ["3", "2", "0", "1.25"]);
        assert!(editor(&prices).can_reset);
        assert_eq!(input(&mut prices, UsagePricesInput::Reset), []);
        assert!(rows(&prices).iter().all(|row| !row.unsaved));

        prices.update(written(Part::Price, id, |m| m.custom = Some(price(3.0))));
        let view = editor(&prices);
        assert_eq!((view.reset_label.as_str(), view.can_reset), (label, true));
        assert_eq!(
            input(&mut prices, UsagePricesInput::Reset),
            [set_price(&model(id), None)]
        );
        prices.update(written(Part::Price, id, |_| {}));
        let row = rows(&prices)
            .into_iter()
            .find(|row| row.model.model == id)
            .expect("listed");
        assert!(row.price.starts_with(after), "{}", row.price);
        assert!(!row.custom && !editor(&prices).can_reset);
    }
}

#[test]
fn a_model_others_count_as_is_not_mapped_and_a_mapped_one_is_no_target() {
    let mut prices = opened(Some(LARGE));
    prices.update(written(Part::Mapping, NEW, |m| {
        m.mapped_to = Some(LARGE.to_owned());
    }));
    let view = editor(&prices);
    assert!(!view.can_map);
    assert!(view.target_note.starts_with("claude-new counts as"));
    assert_eq!(view.targets, ["claude-uncalled"]);
}

#[test]
fn what_was_typed_stays_while_another_model_is_looked_at() {
    let mut prices = opened(Some(NEW));
    type_rates(&mut prices, ["3", "", "", ""]);
    input(
        &mut prices,
        UsagePricesInput::Toggle {
            model: model(LARGE),
        },
    );
    assert_eq!(editor(&prices).rates[0].text, "4");
    assert!(rows(&prices)[1].unsaved);
    prices.update(Event::Loaded(listed()));
    input(&mut prices, UsagePricesInput::Toggle { model: model(NEW) });
    assert_eq!(editor(&prices).rates[0].text, "3");
    input(&mut prices, UsagePricesInput::Toggle { model: model(NEW) });
    assert!(rows(&prices).iter().all(|row| row.editor.is_none()));
}

#[test]
fn an_older_daemon_and_a_lost_connection_say_so() {
    let mut prices = opened(None);
    prices.update(Event::LoadFailed(ClientFailure::new(
        FailureKind::MethodNotFound,
        "no such method",
    )));
    let view = prices.view().expect("open");
    assert_eq!(
        view.empty_label.as_deref(),
        Some(too_old("this computer").as_str())
    );
    assert!(view.groups.is_empty() && view.error.is_none());

    let mut prices = opened(Some(NEW));
    type_rates(&mut prices, ["3", "2", "0", "1.25"]);
    prices.set_online(false);
    let view = editor(&prices);
    assert!(!view.can_save);
    assert_eq!(view.save_note.as_deref(), Some(OFFLINE_REASON));
    assert_eq!(input(&mut prices, UsagePricesInput::Save), []);
}

const STUDIO: &str = "machine:studio";

fn machine(id: Option<&str>, name: &str, online: bool) -> ChosenMachine {
    ChosenMachine {
        id: id.map(str::to_owned),
        name: name.to_owned(),
        online,
    }
}

fn on_studio(effect: Effect) -> Effect {
    Effect::OnEnvironment {
        id: STUDIO.to_owned(),
        effect: Box::new(effect),
    }
}

/// The sheet on [`NEW`] over this computer, studio and attic, which is offline. Studio has `there`.
fn everywhere(there: Vec<UsageModelPricing>) -> UsagePrices {
    let mut prices = UsagePrices::default();
    prices.set_machines(
        vec![
            machine(None, "this computer", true),
            machine(Some(STUDIO), "studio", true),
            machine(Some("machine:attic"), "attic", false),
        ],
        true,
    );
    let open = UsagePricesInput::Open {
        model: Some(model(NEW)),
    };
    assert_eq!(
        input(&mut prices, open),
        [Effect::LoadUsagePrices, on_studio(Effect::LoadUsagePrices)]
    );
    prices.update(Event::Loaded(listed()));
    prices.update(Event::Loaded(there).of(STUDIO.to_owned()));
    prices
}

#[test]
fn a_price_goes_to_every_online_machine_and_the_others_are_named() {
    let mut prices = everywhere(listed());
    let note = prices.view().and_then(|view| view.machines_note);
    assert_eq!(
        note.as_deref(),
        Some(
            "A change is made on this computer and studio. Attic keeps its own prices: it is offline."
        )
    );
    assert_eq!(rows(&prices)[0].calls, "2,408 calls");
    type_rates(&mut prices, ["3", "2", "0", "1.25"]);
    let sent = set_price(&model(NEW), Some(price(3.0)));
    assert_eq!(
        input(&mut prices, UsagePricesInput::Save),
        [sent.clone(), on_studio(sent)]
    );
    let stored = || written(Part::Price, NEW, |m| m.custom = Some(price(3.0)));
    prices.update(stored());
    assert!(editor(&prices).saving, "studio has not answered");
    prices.update(stored().of(STUDIO.to_owned()));
    let view = editor(&prices);
    assert_eq!(view.status.as_deref(), Some("Saved"));
    assert_eq!(
        view.error.as_deref(),
        Some("Not changed on attic: it is offline.")
    );
    assert_eq!(rows(&prices)[1].differs_note, None);
}

#[test]
fn a_machine_that_refuses_is_named_and_can_be_tried_again() {
    let mut prices = everywhere(listed());
    type_rates(&mut prices, ["3", "2", "0", "1.25"]);
    input(&mut prices, UsagePricesInput::Save);
    prices.update(written(Part::Price, NEW, |m| m.custom = Some(price(3.0))));
    let gone = refused(Part::Price, NEW, FailureKind::Unreachable, "gone");
    prices.update(gone.of(STUDIO.to_owned()));
    let view = editor(&prices);
    assert!(
        view.error
            .is_some_and(|e| e.starts_with("Not changed on studio: it did not answer."))
    );
    assert!(rows(&prices)[1].differs_note.is_some());
    assert!(view.can_save, "the same again");
    assert_eq!(input(&mut prices, UsagePricesInput::Save).len(), 2);

    // Nobody would see it in a closed sheet.
    input(&mut prices, UsagePricesInput::Close);
    prices.update(written(Part::Price, NEW, |m| m.custom = Some(price(3.0))));
    let gone = refused(Part::Price, NEW, FailureKind::Unreachable, "gone");
    assert!(matches!(
        prices.update(gone.of(STUDIO.to_owned())).as_slice(),
        [Effect::Toast(_)]
    ));
}

#[test]
fn a_price_only_one_machine_has_is_shown_and_can_be_given_to_all() {
    let mut there = listed();
    there[1].custom = Some(price(7.0));
    let mut prices = everywhere(there);
    let view = editor(&prices);
    assert_eq!(view.rates[0].text, "7");
    assert_eq!(
        view.save_note.as_deref(),
        Some("Save to set this on every machine")
    );
    let sent = set_price(&model(NEW), Some(price(7.0)));
    assert_eq!(
        input(&mut prices, UsagePricesInput::Save),
        [sent.clone(), on_studio(sent)]
    );
}

#[test]
fn a_value_every_machine_refuses_is_said_beside_its_field() {
    let mut prices = everywhere(listed());
    type_rates(&mut prices, ["3", "2", "0", "1.25"]);
    input(&mut prices, UsagePricesInput::Save);
    let why = "the input price must be zero or more";
    let no = || refused(Part::Price, NEW, FailureKind::Invalid, why);
    prices.update(no());
    prices.update(no().of(STUDIO.to_owned()));
    let view = editor(&prices);
    assert_eq!(view.rates[0].error.as_deref(), Some(why));
    assert_eq!((view.rates[0].text.as_str(), view.status), ("3", None));
}

#[test]
fn with_one_machine_chosen_only_its_prices_change() {
    let mut prices = UsagePrices::default();
    prices.set_machines(vec![machine(Some(STUDIO), "studio", true)], true);
    let open = UsagePricesInput::Open {
        model: Some(model(NEW)),
    };
    assert_eq!(
        input(&mut prices, open),
        [on_studio(Effect::LoadUsagePrices)]
    );
    prices.update(Event::Loaded(listed()));
    assert!(rows(&prices).is_empty(), "this computer's are not studio's");
    prices.update(Event::Loaded(listed()).of(STUDIO.to_owned()));
    let note = prices.view().and_then(|view| view.machines_note);
    assert_eq!(note.as_deref(), Some("These are the prices on studio."));
    type_rates(&mut prices, ["3", "2", "0", "1.25"]);
    let sent = set_price(&model(NEW), Some(price(3.0)));
    assert_eq!(
        input(&mut prices, UsagePricesInput::Save),
        [on_studio(sent)]
    );
}
