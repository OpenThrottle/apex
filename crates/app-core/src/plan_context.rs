//! The project context a plan's prompts get (plan 3ec070a7): its project's Specs, Designs and
//! Threads as the plan has them, on the plan's detail.
//!
//! The plan leaves out an item its project feeds by default, or pins one it does not. Both are
//! written to the daemon and shown once it answers; one at a time, so the controls wait meanwhile.
//!
//! **Budget.** A prompt holds [`CONTEXT_BUDGET`] characters of context, filled in prompt order by
//! [`fit_context`], which the run uses too. What is shown is an estimate: a file is read when a
//! run starts, so until then only its heading counts.

use ot_client::domain::{
    CONTEXT_BUDGET, ChatId, ContextFit, ContextKind, ContextOverrideMode, PlanId, ProjectId,
    context_heading, context_name, fit_context,
};
use ot_client::{ContextItemSummary, ContextSourceSummary, PlanContext};

use crate::Intent;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone, thousands};
use crate::effect::Effect;
use crate::project_context::ContextBadgeView;
use crate::toasts::Toast;

/// What the user did. Sent as `Intent::PlanContext`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanContextInput {
    /// Leave an item out of this plan: a pinned one is no longer pinned.
    Exclude { item_id: String },
    /// Take back an item that was left out.
    Restore { item_id: String },
    /// Add an item that its project does not feed by default.
    Pin { item_id: String },
}

/// What can happen to a plan's context.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// It, or the project's, changed: read it again.
    Load,
    Input(PlanContextInput),
    /// The plan's context and every item of its project.
    Loaded {
        generation: u64,
        outcome: Result<(PlanContext, Vec<ContextItemSummary>), ClientFailure>,
    },
    Wrote {
        seq: u64,
        outcome: Result<PlanContext, ClientFailure>,
    },
    /// A chat moved on or was deleted: an item made from it may be stale now.
    ChatChanged {
        chat_id: ChatId,
    },
}

/// One item, with the one thing that can be done to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanContextRowView {
    pub id: String,
    pub title: String,
    /// "Spec · 1,204 characters", "Design · file".
    pub detail: String,
    /// Pinned, Cut to fit, Won't fit, Stale.
    pub badges: Vec<ContextBadgeView>,
    /// "Exclude", "Include" or "Pin".
    pub action_label: String,
    pub intent: Intent,
}

/// A plan's context, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanContextView {
    /// What the plan's prompts get, in their order.
    pub items: Vec<PlanContextRowView>,
    /// What the project feeds by default and this plan leaves out.
    pub excluded: Vec<PlanContextRowView>,
    /// What "Pin more…" offers: the project's other items.
    pub pinnable: Vec<PlanContextRowView>,
    /// Said in place of the items.
    pub empty_label: Option<String>,
    /// "About 12,400 of 32,000 characters"; none without items.
    pub budget_label: Option<String>,
    /// 0.0 to 1.0.
    pub budget_used: f32,
    /// "1 item won't fit"; "1 file is measured when a run starts".
    pub budget_notes: Vec<String>,
    /// The budget cannot hold every item whole.
    pub over_budget: bool,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
}

/// A plan's context model, inside its detail.
#[derive(Debug)]
pub(crate) struct PlanContextModel {
    plan_id: PlanId,
    /// The plan's project: without one there is no context.
    project_id: Option<ProjectId>,
    online: bool,
    /// The plan's context and the project's items.
    data: Option<(PlanContext, Vec<ContextItemSummary>)>,
    /// Counts the reads and writes, so a late answer is told from the one wanted.
    counter: u64,
    list_wanted: Option<u64>,
    /// Something changed while a read was out: read again when it lands.
    list_again: bool,
    /// The write on its way.
    saving: Option<u64>,
    error: Option<String>,
}

impl PlanContextModel {
    pub(crate) const fn new(plan_id: PlanId) -> Self {
        Self {
            plan_id,
            project_id: None,
            online: false,
            data: None,
            counter: 0,
            list_wanted: None,
            list_again: false,
            saving: None,
            error: None,
        }
    }

    /// The plan's project, as the plan now has it. Another one starts over.
    pub(crate) fn set_project(&mut self, project_id: Option<ProjectId>) {
        if self.project_id != project_id {
            self.project_id = project_id;
            self.data = None;
            self.list_wanted = None;
            self.list_again = false;
            self.saving = None;
            self.error = None;
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.list_wanted = None;
            self.list_again = false;
            self.saving = None;
        }
    }

    pub(crate) const fn loaded(&self) -> bool {
        self.data.is_some()
    }

    const fn next(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    pub(crate) fn load(&mut self) -> Vec<Effect> {
        let Some(project_id) = self.project_id.filter(|_| self.online) else {
            return Vec::new();
        };
        // The write reads it when it lands.
        if self.saving.is_some() {
            return Vec::new();
        }
        if self.list_wanted.is_some() {
            self.list_again = true;
            return Vec::new();
        }
        let generation = self.next();
        self.list_wanted = Some(generation);
        vec![Effect::LoadPlanContext {
            plan_id: self.plan_id,
            project_id,
            generation,
        }]
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Load => self.load(),
            Event::Input(input) => self.input(&input),
            Event::Loaded {
                generation,
                outcome,
            } => {
                if self.list_wanted != Some(generation) {
                    return Vec::new();
                }
                self.list_wanted = None;
                match outcome {
                    Ok(data) => {
                        self.error = None;
                        self.data = Some(data);
                    }
                    Err(failure) => self.error = failure.display(),
                }
                if std::mem::take(&mut self.list_again) {
                    self.load()
                } else {
                    Vec::new()
                }
            }
            Event::Wrote { seq, outcome } => {
                if self.saving != Some(seq) {
                    return Vec::new();
                }
                self.saving = None;
                let mut effects = match outcome {
                    Ok(context) => {
                        if let Some((plan, _)) = &mut self.data {
                            *plan = context;
                        }
                        Vec::new()
                    }
                    Err(failure) => {
                        Toast::action_failed("Could not change the plan's context", &failure)
                    }
                };
                // What changed while the write was out.
                effects.extend(self.load());
                effects
            }
            Event::ChatChanged { chat_id } => {
                let uses = |item: &ContextItemSummary| matches!(item.source, ContextSourceSummary::Thread { chat_id: id, .. } if id == chat_id);
                if self
                    .data
                    .as_ref()
                    .is_some_and(|(_, library)| library.iter().any(uses))
                {
                    self.load()
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// Why nothing can be changed now.
    fn block(&self) -> Option<&'static str> {
        if !self.online {
            Some(OFFLINE_REASON)
        } else if self.saving.is_some() {
            Some("Saving…")
        } else {
            None
        }
    }

    /// The project feeds these by default and the plan leaves them out.
    fn excluded(&self) -> impl Iterator<Item = &ContextItemSummary> {
        self.data.iter().flat_map(|(plan, library)| {
            library
                .iter()
                .filter(|i| i.feeds_plans && !plan.items.iter().any(|e| e.id == i.id))
        })
    }

    /// The project does not feed these by default, and the plan has not pinned them.
    fn pinnable(&self) -> impl Iterator<Item = &ContextItemSummary> {
        self.data.iter().flat_map(|(plan, library)| {
            library
                .iter()
                .filter(|i| !i.feeds_plans && !plan.items.iter().any(|e| e.id == i.id))
        })
    }

    fn input(&mut self, input: &PlanContextInput) -> Vec<Effect> {
        if self.block().is_some() {
            return Vec::new();
        }
        let Some((plan, _)) = &self.data else {
            return Vec::new();
        };
        let is = |item: &ContextItemSummary, id: &str| item.id.to_string() == id;
        let change = match input {
            PlanContextInput::Exclude { item_id } => plan
                .items
                .iter()
                .find(|i| is(i, item_id))
                // Only an item that is fed by default has to be left out; a pin is just undone.
                .map(|i| (i.id, i.feeds_plans.then_some(ContextOverrideMode::Exclude))),
            PlanContextInput::Restore { item_id } => self
                .excluded()
                .find(|i| is(i, item_id))
                .map(|i| (i.id, None)),
            PlanContextInput::Pin { item_id } => self
                .pinnable()
                .find(|i| is(i, item_id))
                .map(|i| (i.id, Some(ContextOverrideMode::Include))),
        };
        let Some((item_id, mode)) = change else {
            return Vec::new();
        };
        let seq = self.next();
        self.saving = Some(seq);
        // An answer read before this write no longer stands.
        self.list_wanted = None;
        self.list_again = false;
        vec![Effect::SetPlanContext {
            plan_id: self.plan_id,
            item_id,
            mode,
            seq,
        }]
    }

    /// `None` for a plan without a project.
    pub(crate) fn view(&self) -> Option<PlanContextView> {
        self.project_id?;
        let mut effective: Vec<&ContextItemSummary> =
            self.data.iter().flat_map(|(plan, _)| &plan.items).collect();
        effective.sort_by_key(|i| i.kind);
        let (mut used, mut cut, mut out, mut files) = (0, 0, 0, 0);
        let items: Vec<PlanContextRowView> = effective
            .into_iter()
            .map(|item| {
                let mut badges = Vec::new();
                if !item.feeds_plans {
                    badges.push(badge("Pinned", Tone::Active));
                }
                match fit(item, CONTEXT_BUDGET - used) {
                    ContextFit::Whole { used: takes } => used += takes,
                    ContextFit::Cut { used: takes, .. } => {
                        used += takes;
                        cut += 1;
                        badges.push(badge("Cut to fit", Tone::Warning));
                    }
                    ContextFit::Out => {
                        out += 1;
                        badges.push(badge("Won't fit", Tone::Warning));
                    }
                }
                if matches!(item.source, ContextSourceSummary::RepoFile { .. }) {
                    files += 1;
                }
                if stale(item) {
                    badges.push(badge("Stale", Tone::Warning));
                }
                let item_id = item.id.to_string();
                row(
                    item,
                    badges,
                    "Exclude",
                    PlanContextInput::Exclude { item_id },
                )
            })
            .collect();
        let excluded = self
            .excluded()
            .map(|item| {
                let item_id = item.id.to_string();
                let input = PlanContextInput::Restore { item_id };
                row(item, Vec::new(), "Include", input)
            })
            .collect();
        let mut pinnable: Vec<&ContextItemSummary> = self.pinnable().collect();
        pinnable.sort_by_key(|i| i.kind);
        let pinnable = pinnable
            .into_iter()
            .map(|item| {
                let item_id = item.id.to_string();
                let input = PlanContextInput::Pin { item_id };
                row(item, Vec::new(), "Pin", input)
            })
            .collect();
        let mut budget_notes = Vec::new();
        if cut > 0 {
            budget_notes.push(counted(cut, "item is cut to fit", "items are cut to fit"));
        }
        if out > 0 {
            budget_notes.push(counted(out, "item won't fit", "items won't fit"));
        }
        if files > 0 {
            budget_notes.push(counted(
                files,
                "file is measured when a run starts",
                "files are measured when a run starts",
            ));
        }
        let loading = self.data.is_none() && self.list_wanted.is_some();
        let empty_label = match &self.data {
            Some((_, library)) if library.is_empty() => {
                Some("Nothing yet. Add specs, designs and threads on the project's page.")
            }
            Some(_) if items.is_empty() => Some("This plan gets none of its project's context."),
            None if !self.online => Some(OFFLINE_REASON),
            _ => None,
        };
        Some(PlanContextView {
            empty_label: empty_label.map(str::to_owned),
            budget_label: (!items.is_empty()).then(|| {
                format!(
                    "About {} of {} characters",
                    thousands(used as u64),
                    thousands(CONTEXT_BUDGET as u64)
                )
            }),
            budget_used: used as f32 / CONTEXT_BUDGET as f32,
            budget_notes,
            over_budget: cut + out > 0,
            items,
            excluded,
            pinnable,
            can_change: self.block().is_none(),
            disabled_reason: self.block().map(str::to_owned),
            loading,
            error: self.error.clone(),
        })
    }
}

/// How `item` fits in the `room` left of the budget.
fn fit(item: &ContextItemSummary, room: usize) -> ContextFit {
    let heading = context_heading(&context_name(item.kind, &item.title), stale(item));
    let text = usize::try_from(item.text_chars.unwrap_or(0)).unwrap_or(usize::MAX);
    // The text is not here, so the fence is estimated at its shortest.
    fit_context(heading.chars().count(), 3, text, room)
}

/// A thread went on after the summary a prompt gets.
const fn stale(item: &ContextItemSummary) -> bool {
    matches!(
        item.source,
        ContextSourceSummary::Thread {
            stale: true,
            summary_bytes: Some(_),
            ..
        }
    )
}

fn badge(label: &str, tone: Tone) -> ContextBadgeView {
    ContextBadgeView {
        label: label.to_owned(),
        tone,
    }
}

/// "1 item won't fit", "2 items won't fit".
fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn row(
    item: &ContextItemSummary,
    badges: Vec<ContextBadgeView>,
    action_label: &str,
    input: PlanContextInput,
) -> PlanContextRowView {
    let kind = match item.kind {
        ContextKind::Spec => "Spec",
        ContextKind::Design => "Design",
        ContextKind::Thread => "Thread",
    };
    let size = match (&item.source, item.text_chars) {
        (ContextSourceSummary::RepoFile { .. }, _) => "file".to_owned(),
        (
            ContextSourceSummary::Authored {
                has_image: true, ..
            },
            Some(0),
        ) => "picture only".to_owned(),
        (_, None | Some(0)) => "no text yet".to_owned(),
        (_, Some(1)) => "1 character".to_owned(),
        (_, Some(n)) => format!("{} characters", thousands(n)),
    };
    PlanContextRowView {
        id: item.id.to_string(),
        title: item.title.clone(),
        detail: format!("{kind} · {size}"),
        badges,
        action_label: action_label.to_owned(),
        intent: Intent::PlanContext { input },
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ContextCreator, ContextItemId, PlanContextOverride, UnixMillis};

    use super::*;

    fn item(kind: ContextKind, title: &str, chars: u64, feeds_plans: bool) -> ContextItemSummary {
        ContextItemSummary {
            id: ContextItemId::new_v7(),
            project_id: ProjectId::new_v7(),
            kind,
            title: title.to_owned(),
            source: ContextSourceSummary::Authored {
                body_bytes: chars,
                has_image: false,
            },
            text_chars: Some(chars),
            feeds_plans,
            created_by: ContextCreator::User,
            sort_order: 0,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        }
    }

    /// Loaded with the project's `library`, of which the plan gets `effective`.
    fn model(library: &[ContextItemSummary], effective: &[usize]) -> PlanContextModel {
        let mut model = PlanContextModel::new(PlanId::new_v7());
        model.set_online(true);
        model.set_project(Some(ProjectId::new_v7()));
        answer(&mut model, library, effective);
        model
    }

    fn answer(model: &mut PlanContextModel, library: &[ContextItemSummary], effective: &[usize]) {
        let effects = model.load();
        let [Effect::LoadPlanContext { generation, .. }] = effects[..] else {
            panic!("{effects:?}");
        };
        model.update(Event::Loaded {
            generation,
            outcome: Ok((context(library, effective), library.to_vec())),
        });
    }

    fn context(library: &[ContextItemSummary], effective: &[usize]) -> PlanContext {
        PlanContext {
            items: effective.iter().map(|at| library[*at].clone()).collect(),
            overrides: Vec::<PlanContextOverride>::new(),
        }
    }

    fn titles(rows: &[PlanContextRowView]) -> Vec<&str> {
        rows.iter().map(|r| r.title.as_str()).collect()
    }

    fn labels(row: &PlanContextRowView) -> Vec<&str> {
        row.badges.iter().map(|b| b.label.as_str()).collect()
    }

    fn view(model: &PlanContextModel) -> PlanContextView {
        model.view().expect("a plan in a project")
    }

    /// Press a row's button, and what it writes.
    fn press(
        model: &mut PlanContextModel,
        row: &PlanContextRowView,
    ) -> (ContextItemId, Option<ContextOverrideMode>, u64) {
        let Intent::PlanContext { input } = row.intent.clone() else {
            panic!("{:?}", row.intent);
        };
        let effects = model.update(Event::Input(input));
        let [
            Effect::SetPlanContext {
                item_id, mode, seq, ..
            },
        ] = effects[..]
        else {
            panic!("{effects:?}");
        };
        (item_id, mode, seq)
    }

    #[test]
    fn a_plan_without_a_project_has_no_section_and_reads_nothing() {
        let mut model = PlanContextModel::new(PlanId::new_v7());
        model.set_online(true);
        assert_eq!(model.load(), []);
        assert_eq!(model.view(), None);
        model.set_project(Some(ProjectId::new_v7()));
        model.load();
        assert!(view(&model).loading);
        // Moved out of its project again.
        model.set_project(None);
        assert_eq!(model.view(), None);
    }

    #[test]
    fn the_items_are_in_prompt_order_and_the_rest_can_be_pinned() {
        let library = [
            item(ContextKind::Thread, "Chat", 10, true),
            item(ContextKind::Design, "Off", 10, false),
            item(ContextKind::Design, "Pinned", 10, false),
            item(ContextKind::Spec, "Spec", 1, true),
            item(ContextKind::Spec, "Left out", 10, true),
        ];
        let view = view(&model(&library, &[0, 2, 3]));
        assert_eq!(titles(&view.items), ["Spec", "Pinned", "Chat"]);
        assert_eq!(view.items[0].detail, "Spec · 1 character");
        assert_eq!(labels(&view.items[0]), [] as [&str; 0]);
        assert_eq!(labels(&view.items[1]), ["Pinned"]);
        assert_eq!(titles(&view.excluded), ["Left out"]);
        assert_eq!(titles(&view.pinnable), ["Off"]);
    }

    #[test]
    fn excluding_a_default_item_overrides_it_and_including_it_clears_that() {
        let library = [item(ContextKind::Spec, "Spec", 10, true)];
        let mut model = model(&library, &[0]);
        let row = view(&model).items[0].clone();
        let (id, mode, seq) = press(&mut model, &row);
        assert_eq!(
            (id, mode),
            (library[0].id, Some(ContextOverrideMode::Exclude))
        );
        // One write at a time.
        let waiting = view(&model);
        assert!(!waiting.can_change);
        assert_eq!(waiting.disabled_reason.as_deref(), Some("Saving…"));
        let Intent::PlanContext { input } = row.intent else {
            panic!();
        };
        assert_eq!(model.update(Event::Input(input)), []);
        // A change reported while it is out is read once it lands.
        assert_eq!(model.load(), []);
        let effects = model.update(Event::Wrote {
            seq,
            outcome: Ok(context(&library, &[])),
        });
        assert!(
            matches!(effects[..], [Effect::LoadPlanContext { .. }]),
            "{effects:?}"
        );
        let left_out = view(&model);
        assert!(left_out.items.is_empty() && left_out.can_change);
        assert_eq!(left_out.budget_label, None);
        assert!(left_out.empty_label.is_some());
        let row = left_out.excluded[0].clone();
        assert_eq!(row.action_label, "Include");
        let (id, mode, _) = press(&mut model, &row);
        assert_eq!((id, mode), (library[0].id, None));
    }

    #[test]
    fn pinning_overrides_an_item_and_excluding_it_clears_that() {
        let library = [item(ContextKind::Spec, "Off", 10, false)];
        let mut model = model(&library, &[]);
        let row = view(&model).pinnable[0].clone();
        let (id, mode, seq) = press(&mut model, &row);
        assert_eq!(
            (id, mode),
            (library[0].id, Some(ContextOverrideMode::Include))
        );
        model.update(Event::Wrote {
            seq,
            outcome: Ok(context(&library, &[0])),
        });
        let pinned = view(&model);
        assert!(pinned.pinnable.is_empty());
        let (id, mode, _) = press(&mut model, &pinned.items[0]);
        assert_eq!((id, mode), (library[0].id, None));
    }

    #[test]
    fn a_refused_change_says_so_and_reads_again() {
        let library = [item(ContextKind::Spec, "Spec", 10, true)];
        let mut model = model(&library, &[0]);
        let row = view(&model).items[0].clone();
        let (_, _, seq) = press(&mut model, &row);
        let effects = model.update(Event::Wrote {
            seq,
            outcome: Err(ClientFailure::new(
                crate::client::FailureKind::Invalid,
                "not in the project",
            )),
        });
        assert!(
            matches!(
                effects[..],
                [Effect::Toast(_), Effect::LoadPlanContext { .. }]
            ),
            "{effects:?}"
        );
        assert_eq!(titles(&view(&model).items), ["Spec"]);
    }

    #[test]
    fn an_answer_from_before_a_write_or_for_another_project_is_dropped() {
        let library = [item(ContextKind::Spec, "Spec", 10, true)];
        let mut model = model(&library, &[0]);
        let effects = model.load();
        let [Effect::LoadPlanContext { generation, .. }] = effects[..] else {
            panic!("{effects:?}");
        };
        let row = view(&model).items[0].clone();
        let (_, _, seq) = press(&mut model, &row);
        let late = |generation| Event::Loaded {
            generation,
            outcome: Ok((context(&library, &[]), library.to_vec())),
        };
        model.update(late(generation));
        assert_eq!(titles(&view(&model).items), ["Spec"]);
        model.set_project(Some(ProjectId::new_v7()));
        model.update(Event::Wrote {
            seq,
            outcome: Ok(context(&library, &[0])),
        });
        assert!(view(&model).items.is_empty());
    }

    #[test]
    fn offline_shows_what_was_read_and_changes_nothing() {
        let library = [item(ContextKind::Spec, "Spec", 10, true)];
        let mut model = model(&library, &[0]);
        model.set_online(false);
        let offline = view(&model);
        assert_eq!(titles(&offline.items), ["Spec"]);
        assert_eq!(offline.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        let Intent::PlanContext { input } = offline.items[0].intent.clone() else {
            panic!();
        };
        assert_eq!(model.update(Event::Input(input)), []);
    }

    #[test]
    fn the_budget_counts_headings_and_text() {
        // "\n## Spec: A\n", then the text fenced: "\n```\n", the text, "\n```\n".
        let library = [
            item(ContextKind::Spec, "A", 1000, true),
            item(ContextKind::Spec, "Off", 1000, false),
        ];
        let view = view(&model(&library, &[0]));
        assert_eq!(
            view.budget_label.as_deref(),
            Some("About 1,022 of 32,000 characters")
        );
        assert!((view.budget_used - 1022.0 / 32_000.0).abs() < 1e-6);
        assert!(!view.over_budget && view.budget_notes.is_empty());
    }

    #[test]
    fn items_over_the_budget_are_marked_and_a_smaller_one_still_fits() {
        let library = [
            item(ContextKind::Spec, "Long", 31_000, true),
            item(ContextKind::Design, "Cut", 5_000, true),
            item(ContextKind::Design, "Out", 5_000, true),
        ];
        let cut = view(&model(&library, &[0, 1, 2]));
        assert_eq!(labels(&cut.items[0]), [] as [&str; 0]);
        assert_eq!(labels(&cut.items[1]), ["Cut to fit"]);
        assert_eq!(labels(&cut.items[2]), ["Won't fit"]);
        assert!(cut.over_budget);
        assert_eq!(
            cut.budget_notes,
            ["1 item is cut to fit", "1 item won't fit"]
        );
        assert_eq!(
            cut.budget_label.as_deref(),
            Some("About 32,000 of 32,000 characters")
        );

        let library = [
            item(ContextKind::Spec, "Most", 31_800, true),
            item(ContextKind::Spec, "Out", 5_000, true),
            item(ContextKind::Thread, "Small", 20, true),
        ];
        let small = view(&model(&library, &[0, 1, 2]));
        assert_eq!(labels(&small.items[1]), ["Won't fit"]);
        assert_eq!(labels(&small.items[2]), [] as [&str; 0]);
    }

    #[test]
    fn a_file_is_measured_at_the_run_and_a_stale_thread_is_marked() {
        let mut file = item(ContextKind::Spec, "File", 0, true);
        file.source = ContextSourceSummary::RepoFile {
            repository_id: None,
            path: "docs/a.md".to_owned(),
        };
        file.text_chars = None;
        let chat_id = ChatId::new_v7();
        let mut thread = item(ContextKind::Thread, "Chat", 5, true);
        thread.source = ContextSourceSummary::Thread {
            chat_id,
            summary_bytes: Some(5),
            summarized_at: None,
            stale: true,
            source_deleted: false,
            summarizing: false,
            summary_error: None,
        };
        let mut model = model(&[file, thread], &[0, 1]);
        let view = view(&model);
        assert_eq!(view.items[0].detail, "Spec · file");
        assert_eq!(view.budget_notes, ["1 file is measured when a run starts"]);
        assert_eq!(labels(&view.items[1]), ["Stale"]);
        // Its chat moving on reads the context again; another chat's does not.
        let other = ChatId::new_v7();
        assert_eq!(model.update(Event::ChatChanged { chat_id: other }), []);
        let effects = model.update(Event::ChatChanged { chat_id });
        assert!(
            matches!(effects[..], [Effect::LoadPlanContext { .. }]),
            "{effects:?}"
        );
    }
}
