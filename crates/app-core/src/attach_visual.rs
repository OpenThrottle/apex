//! "Attach to plan…" on a visual in a thread (plan 01a27cfe): the plan picker, and the plan-owned
//! design item it creates.
//!
//! The model belongs to one conversation. A visual's Attach to plan button sends
//! [`AttachVisualInput::Open`]; the model asks for the plans (the thread's project's first, then
//! every plan) and the view becomes a picker. Picking one resolves the visual's kept id
//! (`visual.forToolCall`), makes a design item the plan owns (`project.context.create`) and shows
//! a toast linking to the plan. It never touches the project's context: making a design
//! project-wide is a separate promote. A visual already attached to the plan is not attached
//! twice; the toast says so.

use ot_client::domain::{
    ChatId, ContextKind, ContextOwner, NewContextItem, NewContextSource, PlanId, WorkStatus,
};
use ot_client::{ContextItemSummary, ContextSourceSummary};

use crate::client::ClientFailure;
use crate::common::work_label;
use crate::effect::Effect;
use crate::toasts::{Toast, ToastLink};

/// How many plans the picker lists from each of its two reads.
pub const PICKER_PLANS: u32 = 100;

/// What the user can do in the picker. A UI sends these through `Intent::AttachVisual`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachVisualInput {
    /// A visual's Attach to plan button (the visual's tool call id).
    Open { call_id: String },
    /// A plan's row (`AttachPlanView::id`).
    Pick { plan_id: String },
    /// Close the picker.
    Cancel,
}

/// What can happen to the picker.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Input(AttachVisualInput),
    PlansLoaded {
        call_id: String,
        outcome: Result<Vec<PlanChoice>, ClientFailure>,
    },
    Done {
        call_id: String,
        plan_id: PlanId,
        plan_title: String,
        outcome: Result<Attached, ClientFailure>,
    },
}

/// What attaching did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attached {
    /// A new design item, owned by the plan.
    New,
    /// The plan already had this visual: nothing was added.
    AlreadyThere,
}

/// One plan the picker offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanChoice {
    pub id: PlanId,
    pub title: String,
    pub status: WorkStatus,
    /// The plan belongs to the project of the thread.
    pub in_project: bool,
}

/// One plan row of the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachPlanView {
    /// Send it in [`AttachVisualInput::Pick`].
    pub id: String,
    pub title: String,
    /// "Running", "Done"…
    pub status: String,
    /// This is the plan being attached to.
    pub attaching: bool,
}

/// A labelled run of plan rows: "This project", then "All plans".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachPlanGroupView {
    pub label: String,
    pub plans: Vec<AttachPlanView>,
}

/// The plan picker, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachVisualView {
    /// The tool call of the visual being attached.
    pub call_id: String,
    pub title: String,
    pub intro: String,
    pub groups: Vec<AttachPlanGroupView>,
    /// Reading the plans.
    pub loading: bool,
    /// A plan is being attached: the rows wait.
    pub busy: bool,
    /// What to say when there is no plan to pick.
    pub empty: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
enum Stage {
    Loading,
    Choosing,
    Attaching(PlanId),
}

#[derive(Clone, Debug)]
struct Open {
    call_id: String,
    stage: Stage,
    plans: Vec<PlanChoice>,
    error: Option<String>,
}

/// The picker of one conversation.
#[derive(Clone, Debug, Default)]
pub struct AttachVisualModel {
    chat_id: Option<ChatId>,
    /// The name of the project the thread works in, when the sidebar row said.
    project: Option<String>,
    online: bool,
    open: Option<Open>,
}

/// Whether `items` already hold `visual_id` as a design of `plan_id`'s own.
#[must_use]
pub fn already_attached(items: &[ContextItemSummary], plan_id: PlanId, visual_id: &str) -> bool {
    items.iter().any(|item| {
        item.owner == ContextOwner::Plan { plan_id }
            && matches!(&item.source, ContextSourceSummary::Visual { visual_id: id } if id == visual_id)
    })
}

/// The new item that attaches `visual_id` to `plan_id`: a design the plan owns, titled by the
/// visual itself.
#[must_use]
pub fn new_item(plan_id: PlanId, visual_id: String) -> NewContextItem {
    NewContextItem {
        owner: plan_id.into(),
        kind: ContextKind::Design,
        title: String::new(),
        source: NewContextSource::Visual { visual_id },
        feeds_plans: false,
    }
}

impl AttachVisualModel {
    #[must_use]
    pub fn new(chat_id: Option<ChatId>, project: Option<String>) -> Self {
        Self {
            chat_id,
            project,
            online: false,
            open: None,
        }
    }

    pub(crate) const fn set_chat(&mut self, chat_id: ChatId) {
        if self.chat_id.is_none() {
            self.chat_id = Some(chat_id);
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Input(AttachVisualInput::Open { call_id }) => {
                let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
                    return vec![Effect::Toast(Toast::warning(
                        "Attaching a visual needs a connection to otd",
                    ))];
                };
                self.open = Some(Open {
                    call_id: call_id.clone(),
                    stage: Stage::Loading,
                    plans: Vec::new(),
                    error: None,
                });
                vec![Effect::LoadAttachPlans {
                    chat_id,
                    call_id,
                    project: self.project.clone(),
                }]
            }
            Event::Input(AttachVisualInput::Pick { plan_id }) => {
                let (Some(chat_id), Some(open)) = (self.chat_id, self.open.as_mut()) else {
                    return Vec::new();
                };
                let Some(plan) = open
                    .plans
                    .iter()
                    .find(|plan| plan.id.to_string() == plan_id)
                    .filter(|_| matches!(open.stage, Stage::Choosing))
                else {
                    return Vec::new();
                };
                open.stage = Stage::Attaching(plan.id);
                open.error = None;
                vec![Effect::AttachVisual {
                    chat_id,
                    call_id: open.call_id.clone(),
                    plan_id: plan.id,
                    plan_title: plan.title.clone(),
                }]
            }
            Event::Input(AttachVisualInput::Cancel) => {
                // The plan being attached to still gets the item: closing only hides the picker.
                self.open = None;
                Vec::new()
            }
            Event::PlansLoaded { call_id, outcome } => {
                let Some(open) = self.open.as_mut().filter(|o| o.call_id == call_id) else {
                    return Vec::new();
                };
                match outcome {
                    Ok(plans) => {
                        open.plans = plans;
                        open.stage = Stage::Choosing;
                    }
                    Err(failure) => {
                        open.stage = Stage::Choosing;
                        open.error = Some(
                            failure
                                .display()
                                .unwrap_or_else(|| "Could not read the plans".to_owned()),
                        );
                    }
                }
                Vec::new()
            }
            Event::Done {
                call_id,
                plan_id,
                plan_title,
                outcome,
            } => {
                let shown = self.open.as_ref().is_some_and(|o| o.call_id == call_id);
                match outcome {
                    Ok(attached) => {
                        if shown {
                            self.open = None;
                        }
                        let toast = match attached {
                            Attached::New => Toast::success(format!("Attached to {plan_title}")),
                            Attached::AlreadyThere => {
                                Toast::info(format!("Already attached to {plan_title}"))
                            }
                        };
                        vec![Effect::Toast(
                            toast.with_link("Open plan", ToastLink::Plan(plan_id)),
                        )]
                    }
                    Err(failure) => {
                        if let Some(open) = self.open.as_mut().filter(|o| o.call_id == call_id) {
                            open.stage = Stage::Choosing;
                            open.error = failure.display();
                        }
                        vec![Effect::Toast(Toast::error_from(
                            "Could not attach the visual",
                            &failure,
                        ))]
                    }
                }
            }
        }
    }

    /// The picker, while one is open.
    #[must_use]
    pub fn view(&self) -> Option<AttachVisualView> {
        let open = self.open.as_ref()?;
        let attaching = match open.stage {
            Stage::Attaching(id) => Some(id),
            _ => None,
        };
        let row = |plan: &PlanChoice| AttachPlanView {
            id: plan.id.to_string(),
            title: plan.title.clone(),
            status: work_label(plan.status).to_owned(),
            attaching: attaching == Some(plan.id),
        };
        let mut groups = Vec::new();
        let project: Vec<_> = open
            .plans
            .iter()
            .filter(|p| p.in_project)
            .map(row)
            .collect();
        let others: Vec<_> = open
            .plans
            .iter()
            .filter(|p| !p.in_project)
            .map(row)
            .collect();
        let labelled = !project.is_empty();
        if labelled {
            groups.push(AttachPlanGroupView {
                label: "This project".to_owned(),
                plans: project,
            });
        }
        if !others.is_empty() {
            groups.push(AttachPlanGroupView {
                label: if labelled { "All plans" } else { "Plans" }.to_owned(),
                plans: others,
            });
        }
        let loading = matches!(open.stage, Stage::Loading);
        Some(AttachVisualView {
            call_id: open.call_id.clone(),
            title: "Attach to plan".to_owned(),
            intro: "The plan keeps this visual as a design of its own, for you and for the agents \
                    that work it. The project's context is not changed."
                .to_owned(),
            empty: (!loading && groups.is_empty() && open.error.is_none())
                .then(|| "There are no plans yet.".to_owned()),
            groups,
            loading,
            busy: attaching.is_some(),
            error: open.error.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::UnixMillis;

    use super::*;

    fn plan(title: &str, in_project: bool) -> PlanChoice {
        PlanChoice {
            id: PlanId::new_v7(),
            title: title.to_owned(),
            status: WorkStatus::Pending,
            in_project,
        }
    }

    fn open_picker(plans: Vec<PlanChoice>) -> (AttachVisualModel, ChatId) {
        let chat = ChatId::new_v7();
        let mut model = AttachVisualModel::new(Some(chat), Some("Apex".to_owned()));
        model.set_online(true);
        let effects = model.update(Event::Input(AttachVisualInput::Open {
            call_id: "c1".to_owned(),
        }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadAttachPlans { .. }]
        ));
        assert!(model.view().is_some_and(|v| v.loading));
        model.update(Event::PlansLoaded {
            call_id: "c1".to_owned(),
            outcome: Ok(plans),
        });
        (model, chat)
    }

    #[test]
    fn the_projects_plans_come_first_and_a_pick_attaches() {
        let mine = plan("Tabs follow-up", true);
        let (mut model, chat) = open_picker(vec![plan("Other", false), mine.clone()]);
        let view = model.view().expect("open");
        let labels: Vec<_> = view.groups.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(labels, ["This project", "All plans"]);
        assert_eq!(view.groups[0].plans[0].title, "Tabs follow-up");

        let effects = model.update(Event::Input(AttachVisualInput::Pick {
            plan_id: mine.id.to_string(),
        }));
        assert_eq!(
            effects,
            [Effect::AttachVisual {
                chat_id: chat,
                call_id: "c1".to_owned(),
                plan_id: mine.id,
                plan_title: "Tabs follow-up".to_owned(),
            }]
        );
        assert!(model.view().is_some_and(|v| v.busy));
        // A second pick while one is under way does nothing.
        assert!(
            model
                .update(Event::Input(AttachVisualInput::Pick {
                    plan_id: mine.id.to_string()
                }))
                .is_empty()
        );
    }

    #[test]
    fn done_closes_the_picker_and_links_to_the_plan() {
        let mine = plan("Tabs follow-up", true);
        let (mut model, _) = open_picker(vec![mine.clone()]);
        model.update(Event::Input(AttachVisualInput::Pick {
            plan_id: mine.id.to_string(),
        }));
        for (attached, toast) in [
            (Attached::New, Toast::success("Attached to Tabs follow-up")),
            (
                Attached::AlreadyThere,
                Toast::info("Already attached to Tabs follow-up"),
            ),
        ] {
            let effects = model.update(Event::Done {
                call_id: "c1".to_owned(),
                plan_id: mine.id,
                plan_title: "Tabs follow-up".to_owned(),
                outcome: Ok(attached),
            });
            assert_eq!(
                effects,
                [Effect::Toast(
                    toast.with_link("Open plan", ToastLink::Plan(mine.id))
                )]
            );
            assert!(model.view().is_none());
        }
    }

    #[test]
    fn an_offline_app_does_not_open_the_picker() {
        let mut model = AttachVisualModel::new(Some(ChatId::new_v7()), None);
        let effects = model.update(Event::Input(AttachVisualInput::Open {
            call_id: "c1".to_owned(),
        }));
        assert!(matches!(effects.as_slice(), [Effect::Toast(_)]));
        assert!(model.view().is_none());
    }

    #[test]
    fn the_same_visual_is_found_among_a_plans_own_items_only() {
        let plan_id = PlanId::new_v7();
        let item = |owner: ContextOwner, visual: &str| ContextItemSummary {
            id: ot_client::domain::ContextItemId::new_v7(),
            owner,
            kind: ContextKind::Design,
            title: "Tabs".to_owned(),
            source: ContextSourceSummary::Visual {
                visual_id: visual.to_owned(),
            },
            text_chars: None,
            feeds_plans: false,
            created_by: ot_client::domain::ContextCreator::default(),
            sort_order: 0,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        };
        let project = ContextOwner::Project {
            project_id: ot_client::domain::ProjectId::new_v7(),
        };
        let own = ContextOwner::Plan { plan_id };
        // A project's item the plan gets is not the plan's own: attaching still adds one.
        assert!(!already_attached(&[item(project, "v1")], plan_id, "v1"));
        assert!(!already_attached(&[item(own, "v2")], plan_id, "v1"));
        assert!(already_attached(&[item(own, "v1")], plan_id, "v1"));
    }
}
