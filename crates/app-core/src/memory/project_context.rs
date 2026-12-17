//! The demo daemon's side of a project's context (plan 3ec070a7): the items, with the daemon's
//! rules the screens can run into. Nothing is fetched and no agent runs: a URL's snapshot and a
//! thread's summary are made up on the spot.

use ot_client::domain::{
    ContextCreator, ContextItem, ContextItemId, ContextItemPatch, ContextKind, ContextOverrideMode,
    ContextOwner, ContextSource, NewContextItem, NewContextSource, Patch, PlanContextOverride,
    PlanId, ProjectId, UnixMillis, check_context_image,
};
use ot_client::{Change, ContextItemSummary, PlanContext};

use super::{MemoryDaemon, State, not_found};
use crate::client::{ClientFailure, FailureKind, Fallible};

fn invalid(message: impl Into<String>) -> ClientFailure {
    ClientFailure::new(FailureKind::Invalid, message)
}

/// What an item's edit announces: its project's context, or its plan's.
fn item_change(item: &ContextItem) -> Change {
    match item.owner {
        ContextOwner::Project { project_id } => Change::ProjectContextChanged(project_id),
        ContextOwner::Plan { plan_id } => Change::PlanContextChanged(plan_id),
    }
}

fn source_of(source: NewContextSource, now: UnixMillis) -> ContextSource {
    match source {
        NewContextSource::Authored { body } => ContextSource::Authored {
            body,
            has_image: false,
        },
        NewContextSource::RepoFile {
            repository_id,
            path,
        } => ContextSource::RepoFile {
            repository_id: Some(repository_id),
            path,
        },
        NewContextSource::Url { url } => ContextSource::Url {
            snapshot: Some(format!("The text of {url}.")),
            fetched_at: Some(now),
            fetch_error: None,
            url,
        },
        NewContextSource::Visual { visual_id } => ContextSource::Visual { visual_id },
        NewContextSource::Thread { chat_id } => ContextSource::Thread {
            chat_id,
            summary: Some("What was decided, and why.".to_owned()),
            summarized_at: Some(now),
            stale: false,
            source_deleted: false,
            summarizing: false,
            summary_error: None,
        },
    }
}

/// One item of each kind and every source in the demo's first project, whose first plan excludes
/// one of them and pins another.
pub(super) fn seed(state: &mut State) {
    let Some(project_id) = state.projects.first().map(|p| p.id) else {
        return;
    };
    let repository_id = state
        .links
        .iter()
        .find(|(project, _)| *project == project_id)
        .map(|(_, repository)| *repository);
    let chat = state
        .chat
        .chats()
        .first()
        .map(|chat| (chat.id, chat.title.clone()));
    let now = UnixMillis::now();
    let ago = |hours: i64| UnixMillis(now.0 - hours * 3_600_000);
    let mut add = |kind, title: &str, source, feeds_plans| {
        let sort_order = (state.project_context.len() as i64 + 1) * 1000;
        state.project_context.push(ContextItem {
            id: ContextItemId::new_v7(),
            owner: project_id.into(),
            kind,
            title: title.to_owned(),
            source,
            feeds_plans,
            created_by: ContextCreator::User,
            sort_order,
            created_at: ago(48),
            updated_at: ago(3),
        });
    };
    add(
        ContextKind::Spec,
        "What the first release does",
        ContextSource::Authored {
            body: "# First release\n\nThe plans list, plan detail and the live run.".repeat(40),
            has_image: false,
        },
        true,
    );
    add(
        ContextKind::Spec,
        "Remote access",
        ContextSource::RepoFile {
            repository_id,
            path: "docs/remote-access.md".to_owned(),
        },
        true,
    );
    add(
        ContextKind::Design,
        "Project page",
        ContextSource::Authored {
            body: "Three tabs under the hero.".to_owned(),
            has_image: true,
        },
        true,
    );
    add(
        ContextKind::Design,
        "Navigation guidelines",
        ContextSource::Url {
            url: "https://example.com/guidelines/navigation".to_owned(),
            snapshot: Some("Keep it to one level.".to_owned()),
            fetched_at: Some(ago(26)),
            fetch_error: None,
        },
        false,
    );
    if let Some((chat_id, title)) = chat {
        add(
            ContextKind::Thread,
            &title,
            ContextSource::Thread {
                chat_id,
                summary: Some("Agreed on one crate for the shared types.".to_owned()),
                summarized_at: Some(ago(5)),
                stale: true,
                source_deleted: false,
                summarizing: false,
                summary_error: None,
            },
            true,
        );
    }
    // An agent added the guidelines, from the first plan's run, so the list shows its mark.
    let first_plan = state.plans.first().map(|p| p.id);
    if let Some(item) = state
        .project_context
        .iter_mut()
        .find(|i| i.title == "Navigation guidelines")
    {
        item.created_by = ContextCreator::Agent {
            plan_id: first_plan,
            chat_id: None,
        };
    }
    let Some(plan_id) = first_plan else {
        return;
    };
    for (title, mode) in [
        ("Remote access", ContextOverrideMode::Exclude),
        ("Navigation guidelines", ContextOverrideMode::Include),
    ] {
        if let Some(item) = state.project_context.iter().find(|i| i.title == title) {
            let item_id = item.id;
            state
                .plan_context
                .push((plan_id, PlanContextOverride { item_id, mode }));
        }
    }
}

impl MemoryDaemon {
    fn plan_context_of(state: &State, plan_id: PlanId) -> Fallible<PlanContext> {
        let plan = state
            .plans
            .iter()
            .find(|p| p.id == plan_id)
            .ok_or_else(|| not_found("plan"))?;
        // The plan's own items come first, in a project or not.
        let mut own: Vec<&ContextItem> = state
            .project_context
            .iter()
            .filter(|i| i.owner == ContextOwner::Plan { plan_id })
            .collect();
        own.sort_by_key(|i| i.created_at);
        let mut items: Vec<ContextItemSummary> = own
            .into_iter()
            .map(|i| ContextItemSummary::from(Self::context_read(state, i.clone())))
            .collect();
        let Some(project_id) = plan.project_id else {
            return Ok(PlanContext {
                items,
                overrides: Vec::new(),
            });
        };
        let mode = |id: ContextItemId| {
            state
                .plan_context
                .iter()
                .find(|(plan, o)| *plan == plan_id && o.item_id == id)
                .map(|(_, o)| o.mode)
        };
        let library = Self::context_of(state, project_id);
        let overrides = library
            .iter()
            .filter_map(|i| {
                mode(i.id).map(|mode| PlanContextOverride {
                    item_id: i.id,
                    mode,
                })
            })
            .collect();
        items.extend(library.into_iter().filter(|i| match mode(i.id) {
            Some(mode) => mode == ContextOverrideMode::Include,
            None => i.feeds_plans,
        }));
        Ok(PlanContext { items, overrides })
    }

    /// Move a plan's own item to its project; the plan keeps it.
    pub(crate) fn plan_context_promote_now(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
    ) -> Fallible<PlanContext> {
        let mut state = self.state();
        let project_id = state
            .plans
            .iter()
            .find(|p| p.id == plan_id)
            .ok_or_else(|| not_found("plan"))?
            .project_id
            .ok_or_else(|| invalid("planId: the plan has no project"))?;
        let item = state
            .project_context
            .iter_mut()
            .find(|i| i.id == item_id && i.owner == ContextOwner::Plan { plan_id })
            .ok_or_else(|| invalid("itemId: the plan does not own that item"))?;
        item.owner = ContextOwner::Project { project_id };
        item.feeds_plans = false;
        state.plan_context.push((
            plan_id,
            PlanContextOverride {
                item_id,
                mode: ContextOverrideMode::Include,
            },
        ));
        Self::publish(&mut state, Change::PlanContextChanged(plan_id));
        Self::plan_context_of(&state, plan_id)
    }

    pub(crate) fn plan_context_now(&self, plan_id: PlanId) -> Fallible<PlanContext> {
        Self::plan_context_of(&self.state(), plan_id)
    }

    pub(crate) fn plan_context_override_now(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
        mode: Option<ContextOverrideMode>,
    ) -> Fallible<PlanContext> {
        let mut state = self.state();
        let project_id = state
            .plans
            .iter()
            .find(|p| p.id == plan_id)
            .ok_or_else(|| not_found("plan"))?
            .project_id;
        let item = state
            .project_context
            .iter()
            .find(|i| i.id == item_id)
            .ok_or_else(|| not_found("context item"))?;
        if mode.is_some()
            && (item.owner.project_id().is_none() || item.owner.project_id() != project_id)
        {
            return Err(invalid(
                "itemId: the context item is not in the plan's project",
            ));
        }
        state
            .plan_context
            .retain(|(plan, o)| *plan != plan_id || o.item_id != item_id);
        if let Some(mode) = mode {
            state
                .plan_context
                .push((plan_id, PlanContextOverride { item_id, mode }));
        }
        Self::publish(&mut state, Change::PlanContextChanged(plan_id));
        Self::plan_context_of(&state, plan_id)
    }

    /// Change the stored item, and say so to the watchers.
    fn context_edit(
        &self,
        id: ContextItemId,
        edit: impl FnOnce(&mut ContextItem) -> Fallible<()>,
    ) -> Fallible<ContextItem> {
        let mut state = self.state();
        let item = state
            .project_context
            .iter_mut()
            .find(|i| i.id == id)
            .ok_or_else(|| not_found("context item"))?;
        let mut edited = item.clone();
        edit(&mut edited)?;
        edited.updated_at = UnixMillis::now();
        *item = edited.clone();
        Self::publish(&mut state, item_change(&edited));
        Ok(edited)
    }

    /// The item as it is read: whether a Thread's chat is gone is looked up now.
    fn context_read(state: &State, mut item: ContextItem) -> ContextItem {
        if let ContextSource::Thread {
            chat_id,
            source_deleted,
            ..
        } = &mut item.source
        {
            *source_deleted = !state
                .chat
                .chats()
                .iter()
                .any(|c| c.id == *chat_id && c.deleted_at.is_none());
        }
        item
    }

    fn context_of(state: &State, project_id: ProjectId) -> Vec<ContextItemSummary> {
        let mut items: Vec<&ContextItem> = state
            .project_context
            .iter()
            .filter(|i| i.owner.project_id() == Some(project_id))
            .collect();
        items.sort_by_key(|i| i.sort_order);
        items
            .into_iter()
            .map(|i| ContextItemSummary::from(Self::context_read(state, i.clone())))
            .collect()
    }

    pub(crate) fn context_list_now(
        &self,
        project_id: ProjectId,
    ) -> Fallible<Vec<ContextItemSummary>> {
        let state = self.state();
        if !state.projects.iter().any(|p| p.id == project_id) {
            return Err(not_found("project"));
        }
        Ok(Self::context_of(&state, project_id))
    }

    pub(crate) fn context_get_now(&self, id: ContextItemId) -> Option<ContextItem> {
        let state = self.state();
        let item = state.project_context.iter().find(|i| i.id == id)?;
        Some(Self::context_read(&state, item.clone()))
    }

    pub(crate) fn context_create_now(&self, new: NewContextItem) -> Fallible<ContextItem> {
        new.validate().map_err(|e| invalid(e.to_string()))?;
        if let NewContextSource::Thread { chat_id } = &new.source
            && self.chat_row(*chat_id).is_none()
        {
            return Err(not_found("chat"));
        }
        let mut state = self.state();
        match new.owner {
            ContextOwner::Project { project_id } => {
                if !state.projects.iter().any(|p| p.id == project_id) {
                    return Err(not_found("project"));
                }
            }
            ContextOwner::Plan { plan_id } => {
                if !state.plans.iter().any(|p| p.id == plan_id) {
                    return Err(not_found("plan"));
                }
            }
        }
        let now = UnixMillis::now();
        let item = ContextItem {
            id: ContextItemId::new_v7(),
            owner: new.owner,
            kind: new.kind,
            title: new.title,
            source: source_of(new.source, now),
            feeds_plans: new.feeds_plans && new.owner.project_id().is_some(),
            created_by: ContextCreator::User,
            sort_order: state
                .project_context
                .iter()
                .map(|i| i.sort_order)
                .max()
                .unwrap_or(0)
                + 1000,
            created_at: now,
            updated_at: now,
        };
        state.project_context.push(item.clone());
        Self::publish(&mut state, item_change(&item));
        Ok(item)
    }

    pub(crate) fn context_update_now(
        &self,
        id: ContextItemId,
        patch: ContextItemPatch,
    ) -> Fallible<ContextItem> {
        self.context_edit(id, |item| {
            patch
                .validate(item.source.kind())
                .map_err(|e| invalid(e.to_string()))?;
            if let Some(title) = patch.title {
                item.title = title;
            }
            if let Some(on) = patch.feeds_plans {
                item.feeds_plans = on;
            }
            match &mut item.source {
                ContextSource::Authored { body, .. } => match patch.body {
                    Patch::Keep => {}
                    Patch::Clear => body.clear(),
                    Patch::Set(text) => *body = text,
                },
                ContextSource::RepoFile {
                    repository_id,
                    path,
                } => {
                    if patch.repository_id.is_some() {
                        *repository_id = patch.repository_id;
                    }
                    if let Some(new) = patch.path {
                        *path = new;
                    }
                }
                ContextSource::Url {
                    url,
                    snapshot,
                    fetched_at,
                    fetch_error,
                } => {
                    if let Some(new) = patch.url {
                        *snapshot = Some(format!("The text of {new}."));
                        *fetched_at = Some(UnixMillis::now());
                        *fetch_error = None;
                        *url = new;
                    }
                }
                ContextSource::Thread { summary, .. } => match patch.summary {
                    Patch::Keep => {}
                    Patch::Clear => *summary = None,
                    Patch::Set(text) => *summary = Some(text),
                },
                ContextSource::Visual { .. } => {}
            }
            Ok(())
        })
    }

    pub(crate) fn context_delete_now(&self, id: ContextItemId) -> Fallible<()> {
        let mut state = self.state();
        let at = state
            .project_context
            .iter()
            .position(|i| i.id == id)
            .ok_or_else(|| not_found("context item"))?;
        let item = state.project_context.remove(at);
        Self::publish(&mut state, item_change(&item));
        Ok(())
    }

    pub(crate) fn context_reorder_now(
        &self,
        project_id: ProjectId,
        ids: &[ContextItemId],
    ) -> Fallible<Vec<ContextItemSummary>> {
        let mut state = self.state();
        let mine: Vec<ContextItemId> = state
            .project_context
            .iter()
            .filter(|i| i.owner.project_id() == Some(project_id))
            .map(|i| i.id)
            .collect();
        if mine.len() != ids.len() || mine.iter().any(|id| !ids.contains(id)) {
            return Err(invalid("itemIds: name every item of the project once"));
        }
        for item in &mut state.project_context {
            if let Some(at) = ids.iter().position(|id| *id == item.id) {
                item.sort_order = (at as i64 + 1) * 1000;
            }
        }
        Self::publish(&mut state, Change::ProjectContextChanged(project_id));
        Ok(Self::context_of(&state, project_id))
    }

    /// Set (`Some`) or clear a design's picture.
    pub(crate) fn context_image_now(
        &self,
        id: ContextItemId,
        data: Option<&[u8]>,
    ) -> Fallible<ContextItem> {
        if let Some(data) = data {
            check_context_image(data).map_err(|e| invalid(e.to_string()))?;
        }
        self.context_edit(id, |item| match &mut item.source {
            ContextSource::Authored { has_image, .. } if item.kind == ContextKind::Design => {
                *has_image = data.is_some();
                Ok(())
            }
            _ => Err(invalid("image: only a design has one")),
        })
    }

    pub(crate) fn context_refresh_now(&self, id: ContextItemId) -> Fallible<ContextItem> {
        self.context_edit(id, |item| {
            let now = UnixMillis::now();
            match &mut item.source {
                ContextSource::Url {
                    url,
                    snapshot,
                    fetched_at,
                    fetch_error,
                } => {
                    *snapshot = Some(format!("The text of {url}."));
                    *fetched_at = Some(now);
                    *fetch_error = None;
                    Ok(())
                }
                ContextSource::Thread {
                    summarizing,
                    summary_error,
                    ..
                } => {
                    *summarizing = true;
                    *summary_error = None;
                    Ok(())
                }
                _ => Err(invalid("a source that keeps no copy")),
            }
        })
    }

    /// A summary ends: the job wrote one (`written`) or was stopped.
    fn context_summary_ends(&self, id: ContextItemId, written: bool) -> Fallible<ContextItem> {
        self.context_edit(id, |item| {
            if let ContextSource::Thread {
                summary,
                summarized_at,
                stale,
                summarizing,
                ..
            } = &mut item.source
            {
                *summarizing = false;
                if written {
                    *summary = Some("What was decided, and why.".to_owned());
                    *summarized_at = Some(UnixMillis::now());
                    *stale = false;
                }
            }
            Ok(())
        })
    }

    pub(crate) fn context_cancel_refresh_now(&self, id: ContextItemId) -> Fallible<ContextItem> {
        self.context_summary_ends(id, false)
    }

    /// The summary a refresh started is written.
    pub(crate) fn finish_context_summary(&self, id: ContextItemId) -> Fallible<ContextItem> {
        self.context_summary_ends(id, true)
    }
}
