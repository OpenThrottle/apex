//! The forge and owner choice that Clone, New project and Publish share: which forges can be used
//! (from the source control probe the daemon already runs), and where the signed-in account can
//! create repositories (`sourceControl.listOwners`).

use std::collections::BTreeMap;

use ot_client::domain::{ForgeKind, OwnerKind, RemoteOwner, RepositoryId};
use ot_client::{ForgeAuth, ForgeRow, SourceControlStatus};

use crate::client::ClientFailure;
use crate::effect::Effect;

/// Which flow asked for the forges, so the answer finds its way back to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForgeFlow {
    Clone,
    NewProject,
    /// Publishing one repository, from its detail.
    Publish(RepositoryId),
}

/// What came back about forges.
#[derive(Clone, Debug, PartialEq)]
pub enum ForgeEvent {
    /// `sourceControl.status`.
    Status(Result<SourceControlStatus, ClientFailure>),
    /// `sourceControl.listOwners` for one forge.
    Owners {
        kind: ForgeKind,
        result: Result<Vec<RemoteOwner>, ClientFailure>,
    },
}

/// One forge, as a tab or a menu entry. Only an `enabled` one can be picked; an unavailable one
/// shows its `reason`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeTabView {
    /// The forge's id: `github`, `gitlab`, `bitbucket`, `forgejo` or `azureDevOps`.
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Why it cannot be used ("Not signed in"); none while it can.
    pub reason: Option<String>,
    pub selected: bool,
}

/// One place a repository can be created: the account's own namespace, or an organization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerChoiceView {
    /// What the daemon spells it as; send it back to pick it.
    pub id: String,
    pub label: String,
    /// The account's own namespace.
    pub personal: bool,
    pub selected: bool,
}

#[derive(Debug)]
enum Owners {
    Loading,
    Loaded(Vec<RemoteOwner>),
    Failed(String),
}

/// The picker's state.
#[derive(Debug)]
pub(crate) struct ForgePicker {
    flow: ForgeFlow,
    /// A forge is picked as soon as the probe answers (Clone, Publish); New project starts with
    /// no remote.
    auto_select: bool,
    rows: Option<Vec<ForgeRow>>,
    loading: bool,
    error: Option<String>,
    selected: Option<ForgeKind>,
    owners: BTreeMap<ForgeKind, Owners>,
    owner: Option<String>,
}

fn problem(row: &ForgeRow) -> Option<String> {
    if !row.enabled.value {
        return Some("Turned off in Settings".to_owned());
    }
    match row.authenticated {
        ForgeAuth::Yes => None,
        ForgeAuth::No => Some(
            row.reason
                .clone()
                .unwrap_or_else(|| "Not signed in".to_owned()),
        ),
        ForgeAuth::Unknown => Some(
            row.reason
                .clone()
                .unwrap_or_else(|| "Not installed".to_owned()),
        ),
    }
}

impl ForgePicker {
    pub(crate) fn new(flow: ForgeFlow, auto_select: bool) -> Self {
        Self {
            flow,
            auto_select,
            rows: None,
            loading: false,
            error: None,
            selected: None,
            owners: BTreeMap::new(),
            owner: None,
        }
    }

    /// Ask the daemon which forges work.
    pub(crate) fn load(&mut self) -> Vec<Effect> {
        self.loading = true;
        vec![Effect::LoadForges { flow: self.flow }]
    }

    pub(crate) fn update(&mut self, event: ForgeEvent) -> Vec<Effect> {
        match event {
            ForgeEvent::Status(Ok(status)) => {
                self.loading = false;
                self.error = None;
                self.rows = Some(status.forges);
                if self.selected.is_some_and(|kind| !self.usable(kind)) {
                    self.selected = None;
                    self.owner = None;
                }
                if self.selected.is_none() && self.auto_select {
                    self.selected = self
                        .rows
                        .iter()
                        .flatten()
                        .find_map(|row| problem(row).is_none().then_some(row.kind));
                }
                self.ensure_owners()
            }
            ForgeEvent::Status(Err(failure)) => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            ForgeEvent::Owners { kind, result } => {
                let state = match result {
                    Ok(owners) => Owners::Loaded(owners),
                    Err(failure) => Owners::Failed(failure.message),
                };
                self.owners.insert(kind, state);
                Vec::new()
            }
        }
    }

    fn ensure_owners(&mut self) -> Vec<Effect> {
        let Some(kind) = self.selected else {
            return Vec::new();
        };
        if self.owners.contains_key(&kind) {
            return Vec::new();
        }
        self.owners.insert(kind, Owners::Loading);
        vec![Effect::LoadOwners {
            flow: self.flow,
            kind,
        }]
    }

    /// Pick a forge, or none (a New project without a remote). A forge that cannot be used is
    /// ignored.
    pub(crate) fn select(&mut self, kind: Option<ForgeKind>) -> Vec<Effect> {
        if kind.is_some_and(|kind| !self.usable(kind)) {
            return Vec::new();
        }
        // Picking the forge again asks for its owners again after a failure.
        let retry =
            kind.is_some_and(|kind| matches!(self.owners.get(&kind), Some(Owners::Failed(_))));
        if kind == self.selected && !retry {
            return Vec::new();
        }
        if retry && let Some(kind) = kind {
            self.owners.remove(&kind);
        }
        if kind != self.selected {
            self.owner = None;
        }
        self.selected = kind;
        self.ensure_owners()
    }

    /// Pick an owner by id, or the default (`None`). An owner the forge did not list is ignored.
    pub(crate) fn select_owner(&mut self, owner: Option<String>) {
        match owner {
            None => self.owner = None,
            Some(id) => {
                if self.listed_owners().iter().any(|o| o.id == id) {
                    self.owner = Some(id);
                }
            }
        }
    }

    pub(crate) fn usable(&self, kind: ForgeKind) -> bool {
        self.rows
            .iter()
            .flatten()
            .find(|row| row.kind == kind)
            .is_some_and(|row| problem(row).is_none())
    }

    pub(crate) const fn selected(&self) -> Option<ForgeKind> {
        self.selected
    }

    /// The owner the user picked, if they did.
    pub(crate) fn chosen_owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    /// The owner shown: the picked one, else the first listed (the personal namespace).
    pub(crate) fn shown_owner(&self) -> Option<&str> {
        self.owner
            .as_deref()
            .or_else(|| self.listed_owners().first().map(|o| o.id.as_str()))
    }

    fn listed_owners(&self) -> &[RemoteOwner] {
        match self.selected.and_then(|kind| self.owners.get(&kind)) {
            Some(Owners::Loaded(owners)) => owners,
            _ => &[],
        }
    }

    pub(crate) fn probing(&self) -> bool {
        self.loading || self.rows.is_none() && self.error.is_none()
    }

    pub(crate) fn owners_loading(&self) -> bool {
        matches!(
            self.selected.and_then(|kind| self.owners.get(&kind)),
            Some(Owners::Loading)
        )
    }

    /// Why the forges or owners could not be read.
    pub(crate) fn error(&self) -> Option<String> {
        self.error.clone().or_else(
            || match self.selected.and_then(|kind| self.owners.get(&kind)) {
                Some(Owners::Failed(message)) => Some(message.clone()),
                _ => None,
            },
        )
    }

    pub(crate) fn tabs(&self) -> Vec<ForgeTabView> {
        self.rows
            .iter()
            .flatten()
            .map(|row| {
                let reason = problem(row);
                ForgeTabView {
                    id: row.kind.as_str().to_owned(),
                    name: row.display_name.clone(),
                    enabled: reason.is_none(),
                    reason,
                    selected: self.selected == Some(row.kind),
                }
            })
            .collect()
    }

    /// The listed owners. With `default_first` the first shows as picked until another is (the
    /// account's own namespace); without, none does (Clone's "All owners").
    pub(crate) fn owner_views(&self, default_first: bool) -> Vec<OwnerChoiceView> {
        let shown = if default_first {
            self.shown_owner()
        } else {
            self.chosen_owner()
        };
        self.listed_owners()
            .iter()
            .map(|owner| OwnerChoiceView {
                id: owner.id.clone(),
                label: owner.display.clone(),
                personal: owner.kind == OwnerKind::Personal,
                selected: shown == Some(owner.id.as_str()),
            })
            .collect()
    }
}
