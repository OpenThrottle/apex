//! The Model prices sheet over the Usage page (plan 01a2d21c): what each model costs, the user's own
//! price for it, and the model its calls count as.
//!
//! `otd` keeps the prices and applies them when usage is read, so a change needs a new summary and
//! no scan: the app asks for one after every [`Event::Written`]. What is typed for a model is kept
//! apart from what is stored ([`Draft`]), so a refusal, a reload or a look at another model loses
//! none of it. Saving sends only what changed, the price first and then the mapping.
//!
//! Every otd keeps its own prices. The sheet edits those of the machines the Usage page shows: with
//! several, a change goes to each that answers, and the ones that did not take it are named
//! ([`machines`]).

use std::collections::BTreeMap;

use ot_client::domain::{UsageModelPricing, UsagePrice};

use crate::client::{ClientFailure, FailureKind};
use crate::common::{OFFLINE_REASON, thousands};
use crate::effect::Effect;
use crate::usage::ChosenMachine;
use crate::usage_consent::agent_label;

mod machines;

use machines::{Differs, Source, Writing};

/// Said instead of the models when `otd` has no such method.
fn too_old(machine: &str) -> String {
    format!("The OpenThrottle on {machine} is too old for your own prices. Update it to set them.")
}
const NO_ACCESS: &str = "This device needs full access to change prices.";
const EMPTY_RATE: &str = "Enter a rate, or 0 if it is free";

/// One of a price's four rates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UsageRate {
    Input,
    Output,
    CacheRead,
    CacheWrite,
}

impl UsageRate {
    pub const ALL: [Self; 4] = [Self::Input, Self::Output, Self::CacheRead, Self::CacheWrite];

    const fn index(self) -> usize {
        match self {
            Self::Input => 0,
            Self::Output => 1,
            Self::CacheRead => 2,
            Self::CacheWrite => 3,
        }
    }

    /// As in a sentence, and as `otd` names it in a refusal.
    const fn name(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Output => "output",
            Self::CacheRead => "cache read",
            Self::CacheWrite => "cache write",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Input => "Input",
            Self::Output => "Output",
            Self::CacheRead => "Cache read",
            Self::CacheWrite => "Cache write",
        }
    }
}

/// A model of one agent: two agents can have a model of one name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UsageModelRef {
    /// The agent, such as `claude`.
    pub provider: String,
    pub model: String,
}

/// What the user can do on the sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsagePricesInput {
    /// Open the sheet, on `model` when one is given.
    Open {
        model: Option<UsageModelRef>,
    },
    Close,
    /// Press a model's row: show its price to edit, or fold it.
    Toggle {
        model: UsageModelRef,
    },
    /// Type in one of the open model's rates.
    SetRate {
        rate: UsageRate,
        text: String,
    },
    /// Pick the model the open one counts as; `None` for itself.
    SetTarget {
        target: Option<String>,
    },
    Save,
    /// Back to the shipped price, or to none.
    Reset,
}

/// A price whose rates are all finite, so that an effect that carries it can be compared.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CheckedPrice(pub(crate) UsagePrice);

impl Eq for CheckedPrice {}

/// What a write changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Price,
    Mapping,
}

/// What can happen to the sheet.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Input(UsagePricesInput),
    Loaded(Vec<UsageModelPricing>),
    LoadFailed(ClientFailure),
    /// A change was stored; `models` is every model's pricing since.
    Written {
        model: UsageModelRef,
        part: Part,
        models: Vec<UsageModelPricing>,
    },
    WriteFailed {
        model: UsageModelRef,
        part: Part,
        failure: ClientFailure,
    },
    /// What a linked machine's otd answered.
    Of {
        machine: String,
        event: Box<Event>,
    },
}

impl Event {
    /// The same, as the linked machine `id` answered it.
    pub(crate) fn of(self, id: String) -> Self {
        Self::Of {
            machine: id,
            event: Box::new(self),
        }
    }
}

/// What a machine that has no connection answers `effect` with: nobody waits for good.
pub(crate) fn unreachable(effect: &Effect) -> Option<Event> {
    let failure = ClientFailure::unreachable("it did not answer");
    let (model, part) = match effect {
        Effect::LoadUsagePrices => return Some(Event::LoadFailed(failure)),
        Effect::SetUsagePrice { model, .. } => (model.clone(), Part::Price),
        Effect::SetUsageMapping { model, .. } => (model.clone(), Part::Mapping),
        _ => return None,
    };
    Some(Event::WriteFailed {
        model,
        part,
        failure,
    })
}

/// The sheet, ready to draw. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsagePricesView {
    /// "Model prices".
    pub heading: String,
    pub description: String,
    /// Whose prices these are, when a machine is linked: "A change is made on this computer and
    /// studio. attic is offline and keeps its own prices."
    pub machines_note: Option<String>,
    /// The models with usage, a price of the user's or a mapping, by agent.
    pub groups: Vec<UsagePriceGroupView>,
    /// In place of the models: loading, none yet, or `otd` is too old.
    pub empty_label: Option<String>,
    /// The models could not be read.
    pub error: Option<String>,
    /// The sheet was opened on a model: put the keyboard in its first rate.
    pub focus_rates: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsagePriceGroupView {
    /// "Claude Code".
    pub label: String,
    pub rows: Vec<UsagePriceRowView>,
}

/// One model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsagePriceRowView {
    pub model: UsageModelRef,
    /// "1,204 calls", over all time.
    pub calls: String,
    /// "$4 input · $20 output · $0.20 cache read · $5 cache write", or "Unpriced".
    pub price: String,
    pub unpriced: bool,
    /// The price is the user's.
    pub custom: bool,
    /// "Counted as claude-opus-5-5".
    pub mapped: Option<String>,
    /// "Not the same on every machine".
    pub differs_note: Option<String>,
    /// Something typed for it is not saved.
    pub unsaved: bool,
    /// Its price, while the row is open.
    pub editor: Option<UsagePriceEditorView>,
}

/// An open model's price, to edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsagePriceEditorView {
    /// What it costs without a price of the user's.
    pub shipped: String,
    pub rates: Vec<UsageRateFieldView>,
    /// The model it counts as; empty for itself.
    pub target: String,
    /// What can be picked besides itself.
    pub targets: Vec<String>,
    pub can_map: bool,
    /// What mapping does, or why this model cannot be mapped.
    pub target_note: String,
    /// Why `otd` refused the pick.
    pub target_error: Option<String>,
    pub can_save: bool,
    /// Why Save cannot be pressed, when no field says it.
    pub save_note: Option<String>,
    /// "Reset to shipped price"; for a model that has none "Remove price", or "Clear rates" while
    /// only typed ones would go.
    pub reset_label: String,
    pub can_reset: bool,
    /// A failure about no one field.
    pub error: Option<String>,
    /// "Saving…", "Saved".
    pub status: Option<String>,
    /// A change is being stored: the fields keep the keyboard but do not change.
    pub saving: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageRateFieldView {
    pub rate: UsageRate,
    /// "Cache read".
    pub label: String,
    pub text: String,
    pub error: Option<String>,
}

/// Why a write was refused, by where it is said.
#[derive(Clone, Debug)]
enum Refusal {
    Rate(UsageRate, String),
    Target(String),
    Other(String),
}

/// What was typed for a model and is not stored.
#[derive(Clone, Debug, Default)]
struct Draft {
    /// `None` shows the stored price.
    rates: Option<[String; 4]>,
    /// The rates typed in: only those say they are empty.
    touched: [bool; 4],
    /// `None` shows the stored mapping.
    target: Option<Option<String>>,
    refusal: Option<Refusal>,
    status: Option<&'static str>,
}

#[derive(Debug, Default)]
struct Sheet {
    open: Option<UsageModelRef>,
    focus_rates: bool,
    drafts: BTreeMap<UsageModelRef, Draft>,
}

/// The model.
#[derive(Debug)]
pub(crate) struct UsagePrices {
    /// The machines whose prices the sheet edits, this app's own otd first when it is one.
    sources: Vec<Source>,
    /// Some machine is linked, so the sheet says whose prices it shows.
    linked: bool,
    sheet: Option<Sheet>,
    writing: Option<Writing>,
}

impl Default for UsagePrices {
    fn default() -> Self {
        let own = ChosenMachine {
            id: None,
            name: "this computer".to_owned(),
            online: false,
        };
        Self {
            sources: vec![Source::new(own)],
            linked: false,
            sheet: None,
            writing: None,
        }
    }
}

impl UsagePrices {
    pub(crate) fn set_online(&mut self, online: bool) {
        let own = self.sources.iter_mut().filter(|s| s.machine.id.is_none());
        own.for_each(|source| source.machine.online = online);
        if online {
            return;
        }
        if self.sources.len() == 1 {
            self.writing = None;
        } else if let Some(model) = self.writing.as_ref().map(|w| w.model.clone()) {
            // Nobody waits for an answer that cannot come. The app says itself that it went away.
            let gone = ClientFailure::unreachable("it did not answer");
            self.write_failed(None, &model, Part::Price, gone);
        }
    }

    /// The machines the Usage page shows, and whether any is linked at all. One already known keeps
    /// what was read of it; one that answers again is read, when the sheet shows it.
    pub(crate) fn set_machines(
        &mut self,
        machines: Vec<ChosenMachine>,
        linked: bool,
    ) -> Vec<Effect> {
        self.linked = linked;
        let mut old = std::mem::take(&mut self.sources);
        let mut effects = Vec::new();
        for machine in machines {
            let known = old.iter().position(|s| s.machine.id == machine.id);
            let known = known.map(|at| old.swap_remove(at));
            let was_online = known.as_ref().is_some_and(|source| source.machine.online);
            if machine.online && !was_online && self.sheet.is_some() {
                effects.push(machines::on(&machine.id, Effect::LoadUsagePrices));
            }
            self.sources.push(match known {
                Some(source) => Source { machine, ..source },
                None => Source::new(machine),
            });
        }
        effects
    }

    fn is_online(&self) -> bool {
        self.sources.iter().any(|source| source.machine.online)
    }

    /// Read the prices again, when the sheet shows them.
    pub(crate) fn refresh(&self) -> Vec<Effect> {
        if self.sheet.is_none() {
            return Vec::new();
        }
        let online = self.sources.iter().filter(|s| s.machine.online);
        online
            .map(|source| machines::on(&source.machine.id, Effect::LoadUsagePrices))
            .collect()
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Of { machine, event } => self.answered(Some(&machine), *event),
            event => self.answered(None, event),
        }
    }

    /// `event` of the linked machine `of`, or of this app's own otd.
    fn answered(&mut self, of: Option<&str>, event: Event) -> Vec<Effect> {
        let writing = self.writing.is_some();
        let source = self
            .sources
            .iter_mut()
            .find(|source| source.machine.id.as_deref() == of);
        match event {
            Event::Input(input) => return self.input(input),
            Event::Of { .. } => {}
            Event::Loaded(models) => {
                if let Some(source) = source {
                    source.unsupported = false;
                    source.load_error = None;
                    // A read that started before a write does not undo what the write answers.
                    if !writing {
                        source.models = Some(models);
                    }
                }
            }
            Event::LoadFailed(failure) => {
                if let Some(source) = source {
                    if failure.kind == FailureKind::MethodNotFound {
                        source.unsupported = true;
                        source.models = None;
                        source.load_error = None;
                    } else {
                        source.load_error = failure.display();
                    }
                }
            }
            Event::Written {
                model,
                part,
                models,
            } => {
                if let Some(source) = source {
                    source.models = Some(models);
                }
                return self.written(of, &model, part);
            }
            Event::WriteFailed {
                model,
                part,
                failure,
            } => return self.write_failed(of, &model, part, failure),
        }
        Vec::new()
    }

    fn input(&mut self, input: UsagePricesInput) -> Vec<Effect> {
        match input {
            UsagePricesInput::Open { model } => {
                let sheet = self.sheet.get_or_insert_default();
                sheet.focus_rates = model.is_some();
                if model.is_some() {
                    sheet.open = model;
                }
                return self.refresh();
            }
            UsagePricesInput::Close => self.sheet = None,
            UsagePricesInput::Toggle { model } => {
                if let Some(sheet) = &mut self.sheet {
                    sheet.focus_rates = false;
                    // "Saved" is about the last look at a model.
                    for draft in sheet.drafts.values_mut() {
                        draft.status = None;
                    }
                    sheet.open = (sheet.open.as_ref() != Some(&model)).then_some(model);
                }
            }
            UsagePricesInput::SetRate { rate, text } => {
                if let Some((entry, _, draft)) = self.editing() {
                    let mut rates = draft.rates.take().unwrap_or_else(|| stored_rates(&entry));
                    if let Some(slot) = rates.get_mut(rate.index()) {
                        *slot = text;
                    }
                    if let Some(touched) = draft.touched.get_mut(rate.index()) {
                        *touched = true;
                    }
                    draft.rates = Some(rates);
                    draft.edited();
                }
            }
            UsagePricesInput::SetTarget { target } => {
                if let Some((_, _, draft)) = self.editing() {
                    draft.target = Some(target.filter(|target| !target.is_empty()));
                    draft.edited();
                }
            }
            UsagePricesInput::Save => return self.save(),
            UsagePricesInput::Reset => return self.reset(),
        }
        Vec::new()
    }

    /// The open model, how the machines differ on it, and its draft, unless a change is being stored.
    fn editing(&mut self) -> Option<(UsageModelPricing, Differs, &mut Draft)> {
        if self.writing.is_some() {
            return None;
        }
        let model = self.sheet.as_ref()?.open.clone()?;
        let (entry, differs) = machines::combined(&self.sources)
            .into_iter()
            .find(|(entry, _)| reference(entry) == model)?;
        let draft = self.sheet.as_mut()?.drafts.entry(model).or_default();
        Some((entry, differs, draft))
    }

    fn save(&mut self) -> Vec<Effect> {
        let online = self.is_online();
        let Some((entry, differs, draft)) = self.editing() else {
            return Vec::new();
        };
        let Ok(change) = draft.change(&entry, differs) else {
            return Vec::new();
        };
        if !online {
            return Vec::new();
        }
        draft.refusal = None;
        let price = change.price.map(Some);
        self.write(reference(&entry), price, change.target, "Saved")
    }

    fn reset(&mut self) -> Vec<Effect> {
        let online = self.is_online();
        let Some((entry, _, draft)) = self.editing() else {
            return Vec::new();
        };
        if entry.custom.is_none() {
            // Only what was typed is in the way.
            draft.forget_rates();
            return Vec::new();
        }
        if !online {
            return Vec::new();
        }
        draft.refusal = None;
        let done = if entry.shipped.is_some() {
            "Back to the shipped price"
        } else {
            "Price removed"
        };
        self.write(reference(&entry), Some(None), None, done)
    }

    /// Store a price, a mapping or both on every machine of the sheet that answers.
    fn write(
        &mut self,
        model: UsageModelRef,
        price: Option<Option<UsagePrice>>,
        target: Option<Option<String>>,
        done: &'static str,
    ) -> Vec<Effect> {
        let (effect, then) = match (price, target) {
            (Some(price), then) => (set_price(&model, price), then),
            (None, Some(target)) => (set_mapping(&model, target), None),
            (None, None) => return Vec::new(),
        };
        let writing = Writing::new(&self.sources, model, then, done);
        let effects = writing.sent_to(&effect);
        if !effects.is_empty() {
            self.writing = Some(writing);
        }
        effects
    }

    fn written(&mut self, of: Option<&str>, model: &UsageModelRef, part: Part) -> Vec<Effect> {
        let Some(writing) = self.writing.as_mut().filter(|w| w.model == *model) else {
            return Vec::new();
        };
        if let Some(effect) = writing.taken(of, part) {
            return vec![effect];
        }
        self.finish()
    }

    fn write_failed(
        &mut self,
        of: Option<&str>,
        model: &UsageModelRef,
        part: Part,
        failure: ClientFailure,
    ) -> Vec<Effect> {
        let Some(writing) = self.writing.as_mut().filter(|w| w.model == *model) else {
            return Vec::new();
        };
        writing.failed(of, part, failure);
        self.finish()
    }

    /// Once every machine answered: say how it went, and keep what was typed while one refused it.
    fn finish(&mut self) -> Vec<Effect> {
        let Some(writing) = self.writing.take_if(|writing| writing.is_done()) else {
            return Vec::new();
        };
        let refused = writing.refusal();
        let Some(sheet) = &mut self.sheet else {
            // Closed since: nowhere else says that it was not stored.
            return writing.toast(refused.as_ref()).into_iter().collect();
        };
        let draft = sheet.drafts.entry(writing.model.clone()).or_default();
        if writing.price_taken() {
            draft.forget_rates();
        }
        if writing.target_taken() {
            draft.target = None;
        }
        draft.status = writing.took_some().then_some(writing.done);
        draft.refusal = refused;
        Vec::new()
    }

    /// The sheet, while it is open.
    pub(crate) fn view(&self) -> Option<UsagePricesView> {
        let sheet = self.sheet.as_ref()?;
        let mut groups: Vec<UsagePriceGroupView> = Vec::new();
        let mut agent = None;
        let models = machines::combined(&self.sources);
        let listed = models.iter().filter(|(entry, _)| {
            entry.calls > 0
                || entry.custom.is_some()
                || entry.mapped_to.is_some()
                || sheet.open.as_ref() == Some(&reference(entry))
        });
        for (entry, differs) in listed {
            if agent != Some(&entry.provider) {
                agent = Some(&entry.provider);
                groups.push(UsagePriceGroupView {
                    label: agent_label(&entry.provider),
                    rows: Vec::new(),
                });
            }
            if let Some(group) = groups.last_mut() {
                group.rows.push(self.row(entry, *differs, &models, sheet));
            }
        }
        let old = self.sources.iter().find(|source| source.unsupported);
        let old = old.filter(|_| self.sources.iter().all(|source| source.models.is_none()));
        let load_error = machines::load_error(&self.sources, self.linked);
        let empty_label = if let Some(old) = old {
            Some(too_old(&old.machine.name))
        } else if !groups.is_empty() {
            None
        } else if self.sources.iter().any(|source| source.models.is_some()) {
            Some("No models yet. They show here once an agent's usage was read.".to_owned())
        } else if !self.is_online() {
            Some(OFFLINE_REASON.to_owned())
        } else {
            load_error.is_none().then(|| "Loading…".to_owned())
        };
        Some(UsagePricesView {
            heading: "Model prices".to_owned(),
            description:
                "In USD per million tokens. A price of yours applies to every call of that \
                          model, the ones already counted too."
                    .to_owned(),
            machines_note: self.linked.then(|| machines::note(&self.sources)),
            groups,
            empty_label,
            error: load_error,
            focus_rates: sheet.focus_rates,
        })
    }

    fn row(
        &self,
        entry: &UsageModelPricing,
        differs: Differs,
        models: &[(UsageModelPricing, Differs)],
        sheet: &Sheet,
    ) -> UsagePriceRowView {
        let model = reference(entry);
        let none = Draft::default();
        let draft = sheet.drafts.get(&model).unwrap_or(&none);
        let stored = stored_price(entry);
        UsagePriceRowView {
            calls: format!(
                "{} {}",
                thousands(entry.calls),
                if entry.calls == 1 { "call" } else { "calls" }
            ),
            price: stored.map_or_else(
                || "Unpriced".to_owned(),
                |price| {
                    UsageRate::ALL
                        .map(|rate| format!("{} {}", dollars(rate_of(&price, rate)), rate.name()))
                        .join(" · ")
                },
            ),
            unpriced: stored.is_none(),
            custom: entry.custom.is_some(),
            mapped: entry
                .mapped_to
                .as_ref()
                .map(|target| format!("Counted as {target}")),
            differs_note: differs
                .any()
                .then(|| "Not the same on every machine".to_owned()),
            unsaved: draft.rates_changed(entry) || draft.target_changed(entry),
            editor: (sheet.open.as_ref() == Some(&model))
                .then(|| self.editor(entry, differs, models, draft)),
            model,
        }
    }

    fn editor(
        &self,
        entry: &UsageModelPricing,
        differs: Differs,
        models: &[(UsageModelPricing, Differs)],
        draft: &Draft,
    ) -> UsagePriceEditorView {
        let saving = self
            .writing
            .as_ref()
            .is_some_and(|writing| writing.model == reference(entry));
        let change = draft.change(entry, differs);
        let online = self.is_online();
        let unchanged = !draft.rates_changed(entry) && !draft.target_changed(entry);
        let target = draft.target(entry);
        let peers = || {
            models
                .iter()
                .map(|(peer, _)| peer)
                .filter(|peer| peer.provider == entry.provider && peer.model != entry.model)
        };
        // A mapping is one step, so a model others count as stays itself.
        let source = peers().find(|peer| peer.mapped_to.as_ref() == Some(&entry.model));
        let mut targets: Vec<String> = peers()
            .filter(|peer| peer.mapped_to.is_none())
            .map(|peer| peer.model.clone())
            .collect();
        if let Some(target) = target
            && !targets.contains(target)
        {
            targets.insert(0, target.clone());
        }
        let can_map = source.is_none() || entry.mapped_to.is_some();
        let (target_error, error) = match &draft.refusal {
            Some(Refusal::Target(why)) => (Some(why.clone()), None),
            Some(Refusal::Other(why)) => (None, Some(why.clone())),
            _ => (None, None),
        };
        UsagePriceEditorView {
            shipped: shipped_text(entry),
            rates: UsageRate::ALL
                .map(|rate| UsageRateFieldView {
                    rate,
                    label: rate.label().to_owned(),
                    text: draft.rate(entry, rate),
                    error: draft.rate_error(entry, rate),
                })
                .to_vec(),
            target: target.cloned().unwrap_or_default(),
            targets,
            can_map,
            target_note: match source {
                Some(source) if !can_map => {
                    format!("{} counts as this model, so it stays itself.", source.model)
                }
                _ => "Its calls join that model's row. A call with no price takes that model's."
                    .to_owned(),
            },
            target_error,
            can_save: online && self.writing.is_none() && change.is_ok(),
            save_note: if !online {
                Some(OFFLINE_REASON.to_owned())
            } else if differs.any() && unchanged && change.is_ok() {
                Some("Save to set this on every machine".to_owned())
            } else {
                change.err().flatten()
            },
            reset_label: if entry.shipped.is_some() {
                "Reset to shipped price"
            } else if entry.custom.is_some() {
                "Remove price"
            } else {
                "Clear rates"
            }
            .to_owned(),
            can_reset: self.writing.is_none()
                && ((online && entry.custom.is_some()) || draft.rates_changed(entry)),
            error,
            status: if saving {
                Some("Saving…".to_owned())
            } else {
                draft.status.map(str::to_owned)
            },
            saving,
        }
    }
}

/// What Save sends: each part only when it changed.
struct Change {
    price: Option<UsagePrice>,
    target: Option<Option<String>>,
}

impl Draft {
    fn edited(&mut self) {
        self.refusal = None;
        self.status = None;
    }

    fn forget_rates(&mut self) {
        self.rates = None;
        self.touched = [false; 4];
        self.edited();
    }

    fn rate(&self, entry: &UsageModelPricing, rate: UsageRate) -> String {
        let text = |rates: &[String; 4]| rates.get(rate.index()).cloned().unwrap_or_default();
        self.rates
            .as_ref()
            .map_or_else(|| text(&stored_rates(entry)), text)
    }

    fn rates_changed(&self, entry: &UsageModelPricing) -> bool {
        self.rates.as_ref().is_some_and(|rates| {
            let stored = stored_rates(entry);
            rates.iter().zip(&stored).any(|(a, b)| a.trim() != b)
        })
    }

    fn target<'a>(&'a self, entry: &'a UsageModelPricing) -> Option<&'a String> {
        self.target
            .as_ref()
            .map_or(entry.mapped_to.as_ref(), Option::as_ref)
    }

    fn target_changed(&self, entry: &UsageModelPricing) -> bool {
        self.target
            .as_ref()
            .is_some_and(|target| *target != entry.mapped_to)
    }

    /// What is wrong with a rate, once it was typed in.
    fn rate_error(&self, entry: &UsageModelPricing, rate: UsageRate) -> Option<String> {
        if let Some(Refusal::Rate(refused, why)) = &self.refusal
            && *refused == rate
        {
            return Some(why.clone());
        }
        if !self.rates_changed(entry) {
            return None;
        }
        let text = self.rate(entry, rate);
        let touched = self.touched.get(rate.index()).copied().unwrap_or(false);
        if text.trim().is_empty() && !touched {
            return None;
        }
        parse_rate(&text).err().map(str::to_owned)
    }

    /// What to store, or why nothing can be; `Err(None)` when there is nothing to say.
    fn change(
        &self,
        entry: &UsageModelPricing,
        differs: Differs,
    ) -> Result<Change, Option<String>> {
        let price = if self.rates_changed(entry) {
            let rates = UsageRate::ALL.map(|rate| (rate, parse_rate(&self.rate(entry, rate))));
            let wrong: Vec<&str> = rates
                .iter()
                .filter(|(_, parsed)| parsed.is_err())
                .map(|(rate, _)| rate.name())
                .collect();
            if !wrong.is_empty() {
                return Err(Some(format!(
                    "To save, enter a rate for {}. Use 0 for a free one.",
                    and_list(&wrong)
                )));
            }
            let [input, output, cache_read, cache_write] =
                rates.map(|(_, parsed)| parsed.unwrap_or_default());
            Some(UsagePrice {
                input,
                output,
                cache_read,
                cache_write,
            })
        } else if differs.price {
            // What is shown, for the machines that have another price or none.
            stored_price(entry)
        } else {
            None
        };
        let target =
            (self.target_changed(entry) || differs.target).then(|| self.target(entry).cloned());
        if price.is_none() && target.is_none() {
            return Err(stored_price(entry).is_none().then(|| {
                "Enter all four rates, or map it to a model that has a price.".to_owned()
            }));
        }
        Ok(Change { price, target })
    }
}

fn reference(entry: &UsageModelPricing) -> UsageModelRef {
    UsageModelRef {
        provider: entry.provider.clone(),
        model: entry.model.clone(),
    }
}

fn set_price(model: &UsageModelRef, price: Option<UsagePrice>) -> Effect {
    Effect::SetUsagePrice {
        model: model.clone(),
        price: price.map(CheckedPrice),
    }
}

fn set_mapping(model: &UsageModelRef, target: Option<String>) -> Effect {
    Effect::SetUsageMapping {
        model: model.clone(),
        target,
    }
}

/// Where a refusal is said: at the rate it names, at Map to, or under both.
fn refusal(part: Part, failure: &ClientFailure) -> Refusal {
    match failure.kind {
        FailureKind::MethodNotFound | FailureKind::Forbidden => {
            Refusal::Other(NO_ACCESS.to_owned())
        }
        FailureKind::Unreachable => Refusal::Other(format!("Not saved. {OFFLINE_REASON}")),
        FailureKind::Invalid => match part {
            Part::Mapping => Refusal::Target(failure.message.clone()),
            Part::Price => UsageRate::ALL
                .into_iter()
                .find(|rate| {
                    failure
                        .message
                        .contains(&format!("the {} price", rate.name()))
                })
                .map_or_else(
                    || Refusal::Other(failure.message.clone()),
                    |rate| Refusal::Rate(rate, failure.message.clone()),
                ),
        },
        _ => Refusal::Other(failure.message.clone()),
    }
}

/// The price a model is under: the user's, else the shipped base rates.
fn stored_price(entry: &UsageModelPricing) -> Option<UsagePrice> {
    entry.custom.or_else(|| {
        entry.shipped.map(|shipped| UsagePrice {
            input: shipped.rates.input,
            output: shipped.rates.output,
            cache_read: shipped.rates.cache_read,
            cache_write: shipped.rates.cache_write_5m,
        })
    })
}

const fn rate_of(price: &UsagePrice, rate: UsageRate) -> f64 {
    match rate {
        UsageRate::Input => price.input,
        UsageRate::Output => price.output,
        UsageRate::CacheRead => price.cache_read,
        UsageRate::CacheWrite => price.cache_write,
    }
}

/// The stored price as the fields show it; empty for a model with none.
fn stored_rates(entry: &UsageModelPricing) -> [String; 4] {
    let price = stored_price(entry);
    UsageRate::ALL.map(|rate| {
        price
            .as_ref()
            .map_or_else(String::new, |price| rate_of(price, rate).to_string())
    })
}

/// A rate as typed: digits with a decimal point, and a dollar sign if they like.
fn parse_rate(text: &str) -> Result<f64, &'static str> {
    let text = text.trim();
    let text = text.strip_prefix('$').unwrap_or(text).trim();
    if text.is_empty() {
        return Err(EMPTY_RATE);
    }
    if text.starts_with('-') {
        return Err("A rate cannot be below 0");
    }
    if text.contains(',') {
        return Err("Use a point for decimals, as in 1.25");
    }
    // `f64` also reads `1e3`, `inf` and `NaN`, which are no price anyone means.
    if !text.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Err("Enter a number, such as 1.25");
    }
    text.parse::<f64>()
        .ok()
        .filter(|rate| rate.is_finite())
        .ok_or("Enter a number, such as 1.25")
}

/// "$4", "$0.20", "$0.125": every digit of the rate, and cents when it has any.
fn dollars(rate: f64) -> String {
    let text = rate.to_string();
    match text.split_once('.') {
        Some((_, decimals)) if decimals.len() == 1 => format!("${text}0"),
        _ => format!("${text}"),
    }
}

fn shipped_text(entry: &UsageModelPricing) -> String {
    let Some(shipped) = &entry.shipped else {
        return "There is no shipped price for this model.".to_owned();
    };
    let rates = &shipped.rates;
    let mut text = format!(
        "Shipped price: {} input, {} output, {} cache read, {} cache write",
        dollars(rates.input),
        dollars(rates.output),
        dollars(rates.cache_read),
        dollars(rates.cache_write_5m),
    );
    if rates.cache_write_1h.to_bits() != rates.cache_write_5m.to_bits() {
        text.push_str(&format!(" ({} for an hour)", dollars(rates.cache_write_1h)));
    }
    text.push('.');
    if let Some(long) = &shipped.long_prompt {
        text.push_str(&format!(
            " Prompts over {} tokens cost more. Your price has no such step.",
            thousands(long.over_tokens)
        ));
    }
    text
}

/// "a", "a and b", "a, b and c".
pub(crate) fn and_list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

#[cfg(test)]
mod tests;
