//! The machines the Model prices sheet edits at once: their prices as one list, and one change stored
//! on each of them (plan 01a2d21c).

use ot_client::domain::UsageModelPricing;

use super::{CheckedPrice, NO_ACCESS, Part, Refusal, UsageModelRef, set_mapping, stored_price};
use crate::client::{ClientFailure, FailureKind};
use crate::effect::Effect;
use crate::subscription_limits::{capitalised, sentence};
use crate::toasts::Toast;
use crate::usage::ChosenMachine;
use crate::usage_prices::and_list;

/// One machine's prices.
#[derive(Debug)]
pub(super) struct Source {
    pub(super) machine: ChosenMachine,
    /// `None` until read.
    pub(super) models: Option<Vec<UsageModelPricing>>,
    /// Its `otd` has no such method.
    pub(super) unsupported: bool,
    pub(super) load_error: Option<String>,
}

impl Source {
    pub(super) const fn new(machine: ChosenMachine) -> Self {
        Self {
            machine,
            models: None,
            unsupported: false,
            load_error: None,
        }
    }
}

/// What the machines do not agree on for a model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Differs {
    pub(super) price: bool,
    pub(super) target: bool,
}

impl Differs {
    pub(super) const fn any(self) -> bool {
        self.price || self.target
    }
}

/// `effect` on the linked machine `id`, or on this app's own otd.
pub(super) fn on(id: &Option<String>, effect: Effect) -> Effect {
    match id {
        None => effect,
        Some(id) => Effect::OnEnvironment {
            id: id.clone(),
            effect: Box::new(effect),
        },
    }
}

/// Every machine's models once, of those that answer if any does. Where they differ it shows the first
/// price and mapping the user set on any of them.
pub(super) fn combined(sources: &[Source]) -> Vec<(UsageModelPricing, Differs)> {
    let read = |online: bool| {
        let read = sources.iter().filter(move |s| !online || s.machine.online);
        read.filter_map(|source| source.models.as_deref())
            .collect::<Vec<_>>()
    };
    let mut lists = read(true);
    if lists.is_empty() {
        lists = read(false);
    }
    if let [only] = lists.as_slice() {
        let same = |entry: &UsageModelPricing| (entry.clone(), Differs::default());
        return only.iter().map(same).collect();
    }
    let mut sum: Vec<UsageModelPricing> = Vec::new();
    for entry in lists.iter().copied().flatten() {
        match sum.iter_mut().find(|known| is_same(known, entry)) {
            Some(known) => {
                known.calls = known.calls.saturating_add(entry.calls);
                known.shipped = known.shipped.or(entry.shipped);
                known.custom = known.custom.or(entry.custom);
                known.mapped_to = known.mapped_to.take().or_else(|| entry.mapped_to.clone());
            }
            None => sum.push(entry.clone()),
        }
    }
    // As `otd` lists them.
    sum.sort_by(|a, b| {
        (a.provider.cmp(&b.provider))
            .then_with(|| b.calls.cmp(&a.calls))
            .then_with(|| a.model.cmp(&b.model))
    });
    sum.into_iter()
        .map(|known| {
            let mut differs = Differs::default();
            for list in &lists {
                // A machine that never saw the model has neither.
                let entry = list.iter().find(|entry| is_same(&known, entry));
                let custom = entry.and_then(|entry| entry.custom);
                differs.price |= custom.map(CheckedPrice) != known.custom.map(CheckedPrice)
                    || entry.is_some_and(|entry| {
                        stored_price(entry).is_none() && stored_price(&known).is_some()
                    });
                differs.target |=
                    entry.and_then(|e| e.mapped_to.as_ref()) != known.mapped_to.as_ref();
            }
            (known, differs)
        })
        .collect()
}

fn is_same(a: &UsageModelPricing, b: &UsageModelPricing) -> bool {
    a.provider == b.provider && a.model == b.model
}

/// Why some machine's prices could not be read, named when there are several.
pub(super) fn load_error(sources: &[Source], linked: bool) -> Option<String> {
    sources.iter().find_map(|source| {
        let error = source.load_error.as_ref()?;
        Some(if linked {
            capitalised(&format!("{}: {error}", source.machine.name))
        } else {
            error.clone()
        })
    })
}

/// Whose prices the sheet changes, and who keeps their own.
pub(super) fn note(sources: &[Source]) -> String {
    if let [only] = sources {
        return format!("These are the prices on {}.", only.machine.name);
    }
    let names: Vec<&str> = (sources.iter())
        .filter(|source| left_out(source).is_none())
        .map(|source| source.machine.name.as_str())
        .collect();
    let mut text = if names.is_empty() {
        String::new()
    } else {
        format!("A change is made on {}.", and_list(&names))
    };
    for source in sources {
        if let Some(why) = left_out(source) {
            let name = &source.machine.name;
            text.push_str(&format!(
                " {} keeps its own prices: {why}.",
                capitalised(name)
            ));
        }
    }
    text.trim_start().to_owned()
}

/// Why nothing is sent to a machine.
fn left_out(source: &Source) -> Option<&'static str> {
    if !source.machine.online {
        Some("it is offline")
    } else if source.unsupported {
        Some("its OpenThrottle is too old")
    } else {
        None
    }
}

/// The change being stored.
#[derive(Debug)]
pub(super) struct Writing {
    pub(super) model: UsageModelRef,
    /// The mapping to store on a machine once the price is.
    then: Option<Option<String>>,
    /// What to say when all of it is stored.
    pub(super) done: &'static str,
    /// The sheet is about one machine.
    only: bool,
    /// Who is still to answer, by id and name.
    pending: Vec<(Option<String>, String)>,
    /// What some machine stored.
    price: bool,
    target: bool,
    refused: Vec<(String, Part, ClientFailure)>,
    /// Who was not asked, and why.
    skipped: Vec<(String, &'static str)>,
}

impl Writing {
    pub(super) fn new(
        sources: &[Source],
        model: UsageModelRef,
        then: Option<Option<String>>,
        done: &'static str,
    ) -> Self {
        let mut writing = Self {
            model,
            then,
            done,
            only: sources.len() == 1,
            pending: Vec::new(),
            price: false,
            target: false,
            refused: Vec::new(),
            skipped: Vec::new(),
        };
        for source in sources {
            let name = source.machine.name.clone();
            match left_out(source) {
                Some(why) => writing.skipped.push((name, why)),
                None => writing.pending.push((source.machine.id.clone(), name)),
            }
        }
        writing
    }

    pub(super) fn sent_to(&self, effect: &Effect) -> Vec<Effect> {
        let to = self.pending.iter();
        to.map(|(id, _)| on(id, effect.clone())).collect()
    }

    fn answered(&mut self, of: Option<&str>) -> Option<String> {
        let at = (self.pending.iter()).position(|(id, _)| id.as_deref() == of)?;
        Some(self.pending.remove(at).1)
    }

    /// The machine `of` stored `part`: what to store there next.
    pub(super) fn taken(&mut self, of: Option<&str>, part: Part) -> Option<Effect> {
        let (id, _) = (self.pending.iter())
            .find(|(id, _)| id.as_deref() == of)?
            .clone();
        match part {
            Part::Price => self.price = true,
            Part::Mapping => self.target = true,
        }
        if part == Part::Price
            && let Some(target) = &self.then
        {
            return Some(on(&id, set_mapping(&self.model, target.clone())));
        }
        self.answered(of);
        None
    }

    pub(super) fn failed(&mut self, of: Option<&str>, part: Part, failure: ClientFailure) {
        if let Some(name) = self.answered(of) {
            self.refused.push((name, part, failure));
        }
    }

    pub(super) const fn is_done(&self) -> bool {
        self.pending.is_empty()
    }

    pub(super) const fn took_some(&self) -> bool {
        // A price stored without its mapping is not all of it.
        if self.then.is_some() {
            self.target
        } else {
            self.price || self.target
        }
    }

    /// Every machine asked has the price now.
    pub(super) fn price_taken(&self) -> bool {
        self.price && !self.refused.iter().any(|(_, part, _)| *part == Part::Price)
    }

    pub(super) const fn target_taken(&self) -> bool {
        self.target && self.refused.is_empty()
    }

    /// What to say of the machines that did not take it. One machine's refusal, or a value all of them
    /// refuse, is said beside its field.
    pub(super) fn refusal(&self) -> Option<Refusal> {
        if let Some((_, part, failure)) = self.refused.first()
            && (self.only || (!self.price && !self.target && failure.kind == FailureKind::Invalid))
        {
            return Some(super::refusal(*part, failure));
        }
        let refused = self.refused.iter();
        let untaken: Vec<String> = refused
            .map(|(name, _, failure)| (name, why_not(failure)))
            .chain((self.skipped.iter()).map(|(name, why)| (name, (*why).to_owned())))
            .map(|(name, why)| format!("Not changed on {name}: {}", sentence(&why)))
            .collect();
        (!untaken.is_empty()).then(|| Refusal::Other(untaken.join(" ")))
    }

    /// The same once the sheet is closed.
    pub(super) fn toast(&self, refusal: Option<&Refusal>) -> Option<Effect> {
        let (Refusal::Rate(_, why) | Refusal::Target(why) | Refusal::Other(why)) = refusal?;
        let model = &self.model.model;
        let title = if self.only {
            format!("Could not change the price of {model}")
        } else {
            format!("The price of {model} was not changed on every machine")
        };
        Some(Effect::Toast(Toast::error(title, why.clone())))
    }
}

/// Why a machine did not store a change, after its name.
fn why_not(failure: &ClientFailure) -> String {
    match failure.kind {
        FailureKind::MethodNotFound | FailureKind::Forbidden => {
            NO_ACCESS.replace("This device", "this device")
        }
        FailureKind::Unreachable | FailureKind::TimedOut => "it did not answer".to_owned(),
        _ => failure.message.clone(),
    }
}
