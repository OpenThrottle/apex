//! The chat composer (ADR-24): the draft, and the model, effort, access and target pickers that
//! the driver's `chat.capabilities` fill in. It remembers the last choices per driver through
//! [`Effect::SaveChatPrefs`], drops elevated access back to supervised in a new app session unless
//! "remember" is ticked, warns about full access on a primary checkout, and is disabled offline.

use std::collections::HashMap;

use ot_client::TurnSettings;
use ot_client::domain::{
    Chat, ChatAccess, ChatId, Checkout, CheckoutId, CheckoutKind, DriverCapabilities,
};

use crate::chat_prefs::{ChatPrefs, DriverPrefs, WidthClass};
use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::drawer::{self, DrawerView};
use crate::effect::Effect;

/// The driver a new chat uses when nothing says otherwise.
pub const DEFAULT_DRIVER: &str = "claude";

/// What can happen to the composer.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Ask for the capabilities and checkouts (once; again after a failure or reconnect).
    LoadSetup,
    SetupLoaded {
        capabilities: Vec<DriverCapabilities>,
        checkouts: Vec<Checkout>,
    },
    SetupFailed {
        failure: ClientFailure,
    },
    /// The conversation on screen changed: `None` for a new chat. `chat` is its row, when known.
    Opened {
        chat_id: Option<ChatId>,
        chat: Option<Chat>,
    },
    /// The row of the chat on screen arrived after it opened.
    ChatLoaded(Chat),
    DraftChanged(String),
    ModelSelected(String),
    EffortSelected(String),
    AccessSelected(ChatAccess),
    TargetToggled(CheckoutId),
    /// Make this selected target the working directory (first).
    TargetMadeFirst(CheckoutId),
    RememberChanged(bool),
    SendTapped,
    /// The send with `token` went through; `chat` is the chat it went to.
    Sent {
        token: u64,
        chat: Chat,
    },
    SendFailed {
        token: u64,
        failure: ClientFailure,
    },
}

/// One option of a picker.
#[derive(Clone, Debug, PartialEq)]
pub struct ChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// One access mode.
#[derive(Clone, Debug, PartialEq)]
pub struct AccessChoiceView {
    pub access: ChatAccess,
    pub label: String,
    pub description: String,
    pub selected: bool,
    /// More than supervised: it drops back to supervised next session unless remembered.
    pub elevated: bool,
}

/// One checkout the agent may work in.
#[derive(Clone, Debug, PartialEq)]
pub struct TargetChoiceView {
    pub id: String,
    pub label: String,
    /// "primary · main", "worktree · ot/chat".
    pub detail: String,
    pub is_primary_checkout: bool,
    pub selected: bool,
    /// 1 for the working directory, 2 and up for the extra folders; none when not selected.
    pub position: Option<u32>,
    pub can_toggle: bool,
    pub disabled_reason: Option<String>,
}

/// The composer, ready to draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComposerView {
    pub driver_name: String,
    pub draft: String,
    pub models: Vec<ChoiceView>,
    pub efforts: Vec<ChoiceView>,
    pub access_modes: Vec<AccessChoiceView>,
    pub targets: Vec<TargetChoiceView>,
    pub max_targets: u32,
    pub target_required: bool,
    pub remember_access: bool,
    /// The "remember" box matters: the chosen access is elevated.
    pub can_remember_access: bool,
    /// One line, e.g. full access on a primary checkout.
    pub warning: Option<String>,
    /// The capabilities have loaded.
    pub ready: bool,
    pub setup_error: Option<String>,
    /// The pickers and the draft can be changed.
    pub can_edit: bool,
    pub can_send: bool,
    pub send_disabled_reason: Option<String>,
    /// "Send", or "Queue" while a turn runs.
    pub send_label: String,
    pub will_queue: bool,
    pub sending: bool,
    pub error: Option<String>,
}

enum Blocker {
    /// Nothing to send yet: no reason to show.
    Empty,
    Reason(String),
}

/// The composer's model.
#[derive(Debug)]
pub struct ComposerScreen {
    capabilities: Vec<DriverCapabilities>,
    checkouts: Vec<Checkout>,
    setup_loaded: bool,
    setup_loading: bool,
    setup_error: Option<String>,
    prefs: ChatPrefs,
    chat_id: Option<ChatId>,
    /// The settings came from the chat's own row (or there is no row to wait for).
    synced: bool,
    driver: String,
    model: Option<String>,
    effort: Option<String>,
    access: ChatAccess,
    targets: Vec<CheckoutId>,
    remember: bool,
    draft: String,
    drafts: HashMap<ChatId, String>,
    new_draft: String,
    sending: Option<u64>,
    token: u64,
    error: Option<String>,
    online: bool,
}

/// The one-line warning for full access on a primary checkout.
pub(crate) const FULL_ACCESS_WARNING: &str =
    "Full access on a primary checkout can change your working tree with no isolation";

const fn is_elevated(access: ChatAccess) -> bool {
    !matches!(access, ChatAccess::Supervised)
}

pub(crate) const fn access_text(access: ChatAccess) -> (&'static str, &'static str) {
    match access {
        ChatAccess::Supervised => (
            "Supervised",
            "Asks before editing files or running commands",
        ),
        ChatAccess::AutoAcceptEdits => ("Auto-accept edits", "Edits files without asking"),
        ChatAccess::FullAccess => (
            "Full access",
            "Edits files and runs commands without asking",
        ),
    }
}

impl ComposerScreen {
    /// A composer starting from `prefs` (already with the new session's access applied, see
    /// [`ChatPrefs::for_new_session`]).
    #[must_use]
    pub fn new(prefs: ChatPrefs) -> Self {
        let mut screen = Self {
            capabilities: Vec::new(),
            checkouts: Vec::new(),
            setup_loaded: false,
            setup_loading: false,
            setup_error: None,
            prefs,
            chat_id: None,
            synced: true,
            driver: DEFAULT_DRIVER.to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            remember: false,
            draft: String::new(),
            drafts: HashMap::new(),
            new_draft: String::new(),
            sending: None,
            token: 0,
            error: None,
            online: false,
        };
        screen.apply_prefs();
        screen
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.setup_loading = false;
        }
    }

    /// Whether `token` is the send this composer is waiting on.
    pub(crate) fn owns(&self, token: u64) -> bool {
        self.sending == Some(token)
    }

    fn caps(&self) -> Option<&DriverCapabilities> {
        self.capabilities
            .iter()
            .find(|c| c.id == self.driver)
            .or_else(|| self.capabilities.first())
    }

    fn max_targets(&self) -> usize {
        self.caps().map_or(1, |c| (c.max_targets as usize).max(1))
    }

    fn apply_prefs(&mut self) {
        let prefs = self.prefs.driver(&self.driver).cloned();
        let prefs = prefs.unwrap_or_else(|| DriverPrefs::new(&self.driver));
        self.model = prefs.model;
        self.effort = prefs.effort;
        self.access = prefs.access;
        self.targets = prefs.targets;
        self.remember = prefs.remember_access;
        self.normalize();
    }

    fn apply_chat(&mut self, chat: &Chat) {
        self.driver.clone_from(&chat.driver);
        let remember = self
            .prefs
            .driver(&chat.driver)
            .is_some_and(|p| p.remember_access);
        self.model.clone_from(&chat.model);
        self.effort.clone_from(&chat.effort);
        self.access = if is_elevated(chat.access) && !remember {
            ChatAccess::Supervised
        } else {
            chat.access
        };
        self.targets.clone_from(&chat.targets);
        self.remember = remember;
        self.normalize();
    }

    /// Make every choice one the driver offers, filling in its defaults.
    fn normalize(&mut self) {
        let known: Vec<CheckoutId> = self.checkouts.iter().map(|c| c.id).collect();
        let max = self.max_targets();
        if self.setup_loaded {
            self.targets.retain(|id| known.contains(id));
        }
        self.targets.dedup();
        self.targets.truncate(max);
        let Some(caps) = self.caps().cloned() else {
            return;
        };
        self.driver = caps.id.clone();
        if !self
            .model
            .as_ref()
            .is_some_and(|m| caps.models.iter().any(|o| &o.id == m))
        {
            self.model = caps
                .models
                .iter()
                .find(|o| o.is_default)
                .or_else(|| caps.models.first())
                .map(|o| o.id.clone());
        }
        if !self
            .effort
            .as_ref()
            .is_some_and(|e| caps.efforts.contains(e))
        {
            self.effort = Some(caps.default_effort.clone());
        }
        if !caps.access_modes.contains(&self.access) {
            self.access = ChatAccess::Supervised;
        }
    }

    fn remember_choices(&mut self) -> Vec<Effect> {
        self.prefs.set(DriverPrefs {
            driver: self.driver.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            access: self.access,
            targets: self.targets.clone(),
            remember_access: self.remember,
        });
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    fn store_draft(&mut self) {
        match self.chat_id {
            Some(id) => {
                if self.draft.is_empty() {
                    self.drafts.remove(&id);
                } else {
                    self.drafts.insert(id, self.draft.clone());
                }
            }
            None => self.new_draft.clone_from(&self.draft),
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::LoadSetup => {
                if !self.online || self.setup_loading {
                    return Vec::new();
                }
                self.setup_loading = true;
                vec![Effect::LoadChatSetup]
            }
            Event::SetupLoaded {
                capabilities,
                mut checkouts,
            } => {
                checkouts.sort_by(|a, b| {
                    (a.kind != CheckoutKind::Primary, &a.display_name)
                        .cmp(&(b.kind != CheckoutKind::Primary, &b.display_name))
                });
                self.capabilities = capabilities;
                self.checkouts = checkouts;
                self.setup_loaded = true;
                self.setup_loading = false;
                self.setup_error = None;
                self.normalize();
                Vec::new()
            }
            Event::SetupFailed { failure } => {
                self.setup_loading = false;
                self.setup_error = failure.display();
                Vec::new()
            }
            Event::Opened { chat_id, chat } => {
                self.store_draft();
                self.chat_id = chat_id;
                self.error = None;
                self.sending = None;
                self.draft = match chat_id {
                    Some(id) => self.drafts.get(&id).cloned().unwrap_or_default(),
                    None => self.new_draft.clone(),
                };
                match chat {
                    Some(chat) => {
                        self.apply_chat(&chat);
                        self.synced = true;
                    }
                    None => {
                        self.driver = DEFAULT_DRIVER.to_owned();
                        self.apply_prefs();
                        self.synced = chat_id.is_none();
                    }
                }
                Vec::new()
            }
            Event::ChatLoaded(chat) => {
                if Some(chat.id) == self.chat_id && !self.synced {
                    self.apply_chat(&chat);
                    self.synced = true;
                }
                Vec::new()
            }
            Event::DraftChanged(text) => {
                self.draft = text;
                self.error = None;
                Vec::new()
            }
            Event::ModelSelected(id) => {
                let offered = self
                    .caps()
                    .is_some_and(|c| c.models.iter().any(|m| m.id == id));
                if offered && self.online {
                    self.model = Some(id);
                    return self.remember_choices();
                }
                Vec::new()
            }
            Event::EffortSelected(effort) => {
                let offered = self.caps().is_some_and(|c| c.efforts.contains(&effort));
                if offered && self.online {
                    self.effort = Some(effort);
                    return self.remember_choices();
                }
                Vec::new()
            }
            Event::AccessSelected(access) => {
                let offered = self
                    .caps()
                    .is_some_and(|c| c.access_modes.contains(&access));
                if offered && self.online {
                    self.access = access;
                    return self.remember_choices();
                }
                Vec::new()
            }
            Event::TargetToggled(id) => {
                if !self.online || !self.checkouts.iter().any(|c| c.id == id) {
                    return Vec::new();
                }
                if let Some(at) = self.targets.iter().position(|t| *t == id) {
                    self.targets.remove(at);
                } else if self.targets.len() < self.max_targets() {
                    self.targets.push(id);
                } else {
                    return Vec::new();
                }
                self.remember_choices()
            }
            Event::TargetMadeFirst(id) => match self.targets.iter().position(|t| *t == id) {
                Some(at) if at > 0 && self.online => {
                    let target = self.targets.remove(at);
                    self.targets.insert(0, target);
                    self.remember_choices()
                }
                _ => Vec::new(),
            },
            Event::RememberChanged(remember) => {
                if self.online && self.remember != remember {
                    self.remember = remember;
                    return self.remember_choices();
                }
                Vec::new()
            }
            Event::SendTapped => {
                if self.blocker().is_some() {
                    return Vec::new();
                }
                self.token += 1;
                self.sending = Some(self.token);
                self.error = None;
                vec![Effect::SendChat {
                    token: self.token,
                    chat_id: self.chat_id,
                    prompt: self.draft.trim().to_owned(),
                    driver: self.chat_id.is_none().then(|| self.driver.clone()),
                    settings: TurnSettings {
                        model: self.model.clone(),
                        effort: self.effort.clone(),
                        access: Some(self.access),
                        targets: (!self.targets.is_empty()).then(|| self.targets.clone()),
                    },
                }]
            }
            Event::Sent { token, chat } => {
                if self.sending == Some(token) {
                    self.sending = None;
                    self.draft.clear();
                    self.new_draft.clear();
                    self.drafts.remove(&chat.id);
                    self.chat_id = Some(chat.id);
                    self.synced = true;
                }
                Vec::new()
            }
            Event::SendFailed { token, failure } => {
                if self.sending == Some(token) {
                    self.sending = None;
                    self.error = Some(failure.message);
                }
                Vec::new()
            }
        }
    }

    fn blocker(&self) -> Option<Blocker> {
        if !self.online {
            return Some(Blocker::Reason(OFFLINE_REASON.to_owned()));
        }
        if self.sending.is_some() {
            return Some(Blocker::Empty);
        }
        if !self.setup_loaded {
            return Some(match &self.setup_error {
                Some(error) => Blocker::Reason(error.clone()),
                None => Blocker::Reason("Loading models and folders…".to_owned()),
            });
        }
        if self.draft.trim().is_empty() {
            return Some(Blocker::Empty);
        }
        let caps = self.caps()?;
        if caps.target_required && self.targets.is_empty() {
            return Some(Blocker::Reason(
                "Choose a folder for the agent to work in".to_owned(),
            ));
        }
        if self.targets.len() > self.max_targets() {
            return Some(Blocker::Reason(format!(
                "Choose at most {} folders",
                self.max_targets()
            )));
        }
        None
    }

    fn warning(&self) -> Option<String> {
        (self.access == ChatAccess::FullAccess
            && self.targets.iter().any(|id| {
                self.checkouts
                    .iter()
                    .any(|c| c.id == *id && c.kind == CheckoutKind::Primary)
            }))
        .then(|| FULL_ACCESS_WARNING.to_owned())
    }

    /// The drawer for a chat not started yet: where it will run and with what, from the pickers.
    /// None until the capabilities have loaded.
    #[must_use]
    pub(crate) fn drawer(&self, home: Option<&str>) -> Option<DrawerView> {
        let caps = self.caps()?;
        let model = self
            .model
            .as_ref()
            .or_else(|| caps.models.iter().find(|m| m.is_default).map(|m| &m.id))
            .and_then(|id| caps.models.iter().find(|m| m.id == *id))
            .map(|m| m.name.as_str());
        let environment =
            drawer::environment(self.targets.iter().enumerate().filter_map(|(at, id)| {
                let checkout = self.checkouts.iter().find(|c| c.id == *id)?;
                Some(drawer::environment_row_of(
                    &checkout.display_name,
                    checkout.kind,
                    &checkout.path,
                    checkout.branch.as_deref(),
                    at == 0,
                    home,
                ))
            }));
        Some(DrawerView {
            environment,
            session: Some(drawer::session_view(
                &caps.name,
                model,
                self.effort.as_deref(),
                self.access,
                self.warning().is_some(),
            )),
            ..DrawerView::default()
        })
    }

    /// Whether the session drawer is open for `width`.
    #[must_use]
    pub(crate) fn drawer_open(&self, width: WidthClass) -> bool {
        self.prefs.drawer_open(width)
    }

    /// Open or close the session drawer for `width`, and remember it.
    pub(crate) fn set_drawer_open(&mut self, width: WidthClass, open: bool) -> Vec<Effect> {
        self.prefs.set_drawer_open(width, open);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// The composer as a UI draws it. `busy` is whether a turn of this chat is running, so a send
    /// will queue.
    #[must_use]
    pub fn view(&self, busy: bool) -> ComposerView {
        let caps = self.caps();
        let blocker = self.blocker();
        let max = self.max_targets();
        let choices = |ids: Vec<(String, String)>, selected: Option<&String>| {
            ids.into_iter()
                .map(|(id, label)| ChoiceView {
                    selected: selected == Some(&id),
                    id,
                    label,
                })
                .collect::<Vec<_>>()
        };
        ComposerView {
            driver_name: caps.map(|c| c.name.clone()).unwrap_or_default(),
            draft: self.draft.clone(),
            models: caps.map_or_else(Vec::new, |c| {
                choices(
                    c.models
                        .iter()
                        .map(|m| (m.id.clone(), m.name.clone()))
                        .collect(),
                    self.model.as_ref(),
                )
            }),
            efforts: caps.map_or_else(Vec::new, |c| {
                choices(
                    c.efforts.iter().map(|e| (e.clone(), e.clone())).collect(),
                    self.effort.as_ref(),
                )
            }),
            access_modes: caps.map_or_else(Vec::new, |c| {
                c.access_modes
                    .iter()
                    .map(|access| {
                        let (label, description) = access_text(*access);
                        AccessChoiceView {
                            access: *access,
                            label: label.to_owned(),
                            description: description.to_owned(),
                            selected: *access == self.access,
                            elevated: is_elevated(*access),
                        }
                    })
                    .collect()
            }),
            targets: self
                .checkouts
                .iter()
                .map(|checkout| {
                    let at = self.targets.iter().position(|t| *t == checkout.id);
                    let full = at.is_none() && self.targets.len() >= max;
                    let primary = checkout.kind == CheckoutKind::Primary;
                    TargetChoiceView {
                        id: checkout.id.to_string(),
                        label: checkout.display_name.clone(),
                        detail: format!(
                            "{} · {}",
                            checkout.kind,
                            checkout.branch.as_deref().unwrap_or(&checkout.path)
                        ),
                        is_primary_checkout: primary,
                        selected: at.is_some(),
                        position: at.map(|i| u32::try_from(i + 1).unwrap_or(u32::MAX)),
                        can_toggle: self.online && !full,
                        disabled_reason: if !self.online {
                            Some(OFFLINE_REASON.to_owned())
                        } else if full {
                            Some(format!("At most {max} folders"))
                        } else {
                            None
                        },
                    }
                })
                .collect(),
            max_targets: u32::try_from(max).unwrap_or(u32::MAX),
            target_required: caps.is_some_and(|c| c.target_required),
            remember_access: self.remember,
            can_remember_access: is_elevated(self.access),
            warning: self.warning(),
            ready: self.setup_loaded,
            setup_error: self.setup_error.clone(),
            can_edit: self.online,
            can_send: blocker.is_none(),
            send_disabled_reason: match blocker {
                Some(Blocker::Reason(reason)) => Some(reason),
                _ => None,
            },
            send_label: if busy { "Queue" } else { "Send" }.to_owned(),
            will_queue: busy,
            sending: self.sending.is_some(),
            error: self.error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ModelOption, RepositoryId, UnixMillis};

    use super::*;
    use crate::chat_list::tests::chat;

    fn caps() -> DriverCapabilities {
        DriverCapabilities {
            id: "claude".to_owned(),
            name: "Claude Code".to_owned(),
            models: vec![
                ModelOption {
                    id: "sonnet".to_owned(),
                    name: "Sonnet".to_owned(),
                    is_default: false,
                    context_window: None,
                },
                ModelOption {
                    id: "opus".to_owned(),
                    name: "Opus".to_owned(),
                    is_default: true,
                    context_window: None,
                },
            ],
            efforts: ["low", "medium", "high"].map(str::to_owned).to_vec(),
            default_effort: "medium".to_owned(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: 2,
            target_required: true,
        }
    }

    fn checkout(name: &str, kind: CheckoutKind) -> Checkout {
        Checkout {
            id: CheckoutId::new_v7(),
            repository_id: RepositoryId::new_v7(),
            kind,
            path: format!("/work/{name}"),
            branch: Some(format!("b-{name}")),
            display_name: name.to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy: false,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        }
    }

    fn ready(prefs: ChatPrefs) -> (ComposerScreen, Vec<Checkout>) {
        let mut screen = ComposerScreen::new(prefs);
        screen.set_online(true);
        assert_eq!(screen.update(Event::LoadSetup), [Effect::LoadChatSetup]);
        assert_eq!(screen.update(Event::LoadSetup), [], "once at a time");
        let checkouts = vec![
            checkout("wt-a", CheckoutKind::Worktree),
            checkout("main", CheckoutKind::Primary),
            checkout("wt-b", CheckoutKind::Worktree),
        ];
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts: checkouts.clone(),
        });
        (screen, checkouts)
    }

    fn id_of(checkouts: &[Checkout], name: &str) -> CheckoutId {
        checkouts
            .iter()
            .find(|c| c.display_name == name)
            .map(|c| c.id)
            .expect("checkout")
    }

    #[test]
    fn the_pickers_come_from_the_capabilities_with_the_drivers_defaults() {
        let (screen, _) = ready(ChatPrefs::default());
        let v = screen.view(false);
        assert!(v.ready);
        assert_eq!(v.driver_name, "Claude Code");
        assert_eq!(
            v.models
                .iter()
                .filter(|m| m.selected)
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["opus"]
        );
        assert_eq!(
            v.efforts
                .iter()
                .filter(|m| m.selected)
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["medium"]
        );
        assert_eq!(v.access_modes.len(), 3);
        assert!(v.access_modes[0].selected && !v.access_modes[0].elevated);
        assert!(v.access_modes[2].elevated);
        // Primary first, then worktrees by name.
        assert_eq!(
            v.targets
                .iter()
                .map(|t| t.label.as_str())
                .collect::<Vec<_>>(),
            ["main", "wt-a", "wt-b"]
        );
        assert!(v.targets[0].is_primary_checkout);
        assert_eq!(v.targets[0].detail, "primary · b-main");
        assert_eq!((v.max_targets, v.target_required), (2, true));
        assert!(!v.can_remember_access);
    }

    #[test]
    fn targets_are_a_capped_ordered_multi_select_and_send_needs_one() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let [main, a, b] = ["main", "wt-a", "wt-b"].map(|n| id_of(&checkouts, n));
        screen.update(Event::DraftChanged("hello".to_owned()));
        let v = screen.view(false);
        assert!(!v.can_send);
        assert_eq!(
            v.send_disabled_reason.as_deref(),
            Some("Choose a folder for the agent to work in")
        );

        screen.update(Event::TargetToggled(a));
        screen.update(Event::TargetToggled(main));
        assert_eq!(
            screen.update(Event::TargetToggled(b)),
            [],
            "capped at the driver's maximum"
        );
        let v = screen.view(false);
        assert_eq!(
            v.targets.iter().map(|t| t.position).collect::<Vec<_>>(),
            [Some(2), Some(1), None]
        );
        assert!(!v.targets[2].can_toggle);
        assert_eq!(
            v.targets[2].disabled_reason.as_deref(),
            Some("At most 2 folders")
        );
        assert!(v.can_send);

        // Make the primary checkout the working directory.
        screen.update(Event::TargetMadeFirst(main));
        assert_eq!(screen.targets, [main, a]);
        screen.update(Event::TargetToggled(a));
        assert_eq!(screen.targets, [main]);
    }

    #[test]
    fn sending_builds_the_turn_settings_and_clears_the_draft_when_it_lands() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let main = id_of(&checkouts, "main");
        screen.update(Event::TargetToggled(main));
        screen.update(Event::ModelSelected("sonnet".to_owned()));
        screen.update(Event::EffortSelected("high".to_owned()));
        screen.update(Event::AccessSelected(ChatAccess::AutoAcceptEdits));
        assert_eq!(
            screen.update(Event::ModelSelected("gpt".to_owned())),
            [],
            "not offered"
        );
        screen.update(Event::DraftChanged("  fix it  ".to_owned()));
        let effects = screen.update(Event::SendTapped);
        assert_eq!(
            effects,
            [Effect::SendChat {
                token: 1,
                chat_id: None,
                prompt: "fix it".to_owned(),
                driver: Some("claude".to_owned()),
                settings: TurnSettings {
                    model: Some("sonnet".to_owned()),
                    effort: Some("high".to_owned()),
                    access: Some(ChatAccess::AutoAcceptEdits),
                    targets: Some(vec![main]),
                },
            }]
        );
        assert!(screen.view(false).sending && !screen.view(false).can_send);
        assert_eq!(screen.update(Event::SendTapped), [], "no double send");

        let created = chat("fix it", 1, false);
        screen.update(Event::Sent {
            token: 1,
            chat: created.clone(),
        });
        let v = screen.view(false);
        assert!(v.draft.is_empty() && !v.sending);
        // The next send goes to the chat it created, and does not name a driver.
        screen.update(Event::DraftChanged("more".to_owned()));
        let effects = screen.update(Event::SendTapped);
        assert!(matches!(
            &effects[0],
            Effect::SendChat { chat_id: Some(id), driver: None, token: 2, .. } if *id == created.id
        ));
    }

    #[test]
    fn a_failed_send_keeps_the_draft_and_says_why() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        screen.update(Event::TargetToggled(id_of(&checkouts, "main")));
        screen.update(Event::DraftChanged("hello".to_owned()));
        screen.update(Event::SendTapped);
        screen.update(Event::SendFailed {
            token: 1,
            failure: ClientFailure::new(crate::client::FailureKind::Other, "no such folder"),
        });
        let v = screen.view(false);
        assert_eq!(v.draft, "hello");
        assert_eq!(v.error.as_deref(), Some("no such folder"));
        assert!(v.can_send);
    }

    #[test]
    fn choices_are_remembered_per_driver_and_elevated_access_drops_in_a_new_session() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let main = id_of(&checkouts, "main");
        screen.update(Event::TargetToggled(main));
        screen.update(Event::ModelSelected("sonnet".to_owned()));
        let effects = screen.update(Event::AccessSelected(ChatAccess::FullAccess));
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("expected a save, got {effects:?}");
        };
        let saved = prefs.driver("claude").expect("driver prefs");
        assert_eq!(saved.access, ChatAccess::FullAccess);
        assert_eq!(saved.model.as_deref(), Some("sonnet"));
        assert_eq!(saved.targets, [main]);
        assert!(screen.view(false).can_remember_access);
        let full = screen.view(false).warning;
        assert!(full.is_some(), "full access on a primary checkout warns");

        // Next session: model and targets come back, elevated access does not.
        let (next, _) = ready_with(prefs.clone().for_new_session(), &checkouts);
        let v = next.view(false);
        assert!(v.access_modes[0].selected);
        assert_eq!(
            v.models.iter().find(|m| m.selected).map(|m| m.id.as_str()),
            Some("sonnet")
        );
        assert!(v.targets[0].selected);
        assert!(v.warning.is_none());

        // Ticking "remember" keeps it.
        screen.update(Event::RememberChanged(true));
        let Some(Effect::SaveChatPrefs { prefs }) =
            screen.update(Event::EffortSelected("low".to_owned())).pop()
        else {
            panic!("expected a save");
        };
        let (kept, _) = ready_with(prefs.for_new_session(), &checkouts);
        assert!(kept.view(false).access_modes[2].selected);
    }

    fn ready_with(prefs: ChatPrefs, checkouts: &[Checkout]) -> (ComposerScreen, ()) {
        let mut screen = ComposerScreen::new(prefs);
        screen.set_online(true);
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts: checkouts.to_vec(),
        });
        (screen, ())
    }

    #[test]
    fn the_warning_needs_full_access_and_a_primary_target() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let [main, a] = ["main", "wt-a"].map(|n| id_of(&checkouts, n));
        screen.update(Event::AccessSelected(ChatAccess::FullAccess));
        screen.update(Event::TargetToggled(a));
        assert!(
            screen.view(false).warning.is_none(),
            "a worktree is isolated"
        );
        screen.update(Event::TargetToggled(main));
        assert!(screen.view(false).warning.is_some());
        screen.update(Event::AccessSelected(ChatAccess::AutoAcceptEdits));
        assert!(screen.view(false).warning.is_none());
    }

    #[test]
    fn an_existing_chat_starts_from_its_own_settings_and_keeps_drafts_per_chat() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let a = id_of(&checkouts, "wt-a");
        let mut existing = chat("old", 1, false);
        existing.model = Some("sonnet".to_owned());
        existing.effort = Some("low".to_owned());
        existing.access = ChatAccess::FullAccess;
        existing.targets = vec![a, CheckoutId::new_v7()];

        screen.update(Event::DraftChanged("new chat draft".to_owned()));
        // The row is not known yet: prefs for now, the chat's own settings once it arrives.
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: None,
        });
        assert!(screen.view(false).draft.is_empty());
        screen.update(Event::DraftChanged("half a thought".to_owned()));
        screen.update(Event::ChatLoaded(existing.clone()));
        let v = screen.view(false);
        assert_eq!(
            v.models.iter().find(|m| m.selected).map(|m| m.id.as_str()),
            Some("sonnet")
        );
        assert!(
            v.access_modes[0].selected,
            "elevated access does not carry over unremembered"
        );
        assert_eq!(screen.targets, [a], "unknown checkouts are dropped");
        assert_eq!(v.draft, "half a thought");

        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
        });
        assert_eq!(screen.view(false).draft, "new chat draft");
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: Some(existing),
        });
        assert_eq!(screen.view(false).draft, "half a thought");
    }

    #[test]
    fn it_is_disabled_offline_and_queues_while_a_turn_runs() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        screen.update(Event::TargetToggled(id_of(&checkouts, "main")));
        screen.update(Event::DraftChanged("go".to_owned()));
        let v = screen.view(true);
        assert!(v.can_send && v.will_queue);
        assert_eq!(v.send_label, "Queue");
        assert_eq!(screen.view(false).send_label, "Send");

        screen.set_online(false);
        let v = screen.view(false);
        assert!(!v.can_send && !v.can_edit);
        assert_eq!(v.send_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert!(v.targets.iter().all(|t| !t.can_toggle));
        assert_eq!(screen.update(Event::SendTapped), []);
        assert_eq!(
            screen.update(Event::AccessSelected(ChatAccess::FullAccess)),
            []
        );
        assert_eq!(v.draft, "go", "the draft survives");
    }

    #[test]
    fn before_the_setup_loads_the_composer_says_so() {
        let mut screen = ComposerScreen::new(ChatPrefs::default());
        screen.set_online(true);
        screen.update(Event::DraftChanged("hi".to_owned()));
        let v = screen.view(false);
        assert!(!v.ready && !v.can_send);
        assert_eq!(
            v.send_disabled_reason.as_deref(),
            Some("Loading models and folders…")
        );
        screen.update(Event::LoadSetup);
        screen.update(Event::SetupFailed {
            failure: ClientFailure::new(crate::client::FailureKind::Other, "boom"),
        });
        assert_eq!(screen.view(false).setup_error.as_deref(), Some("boom"));
        assert_eq!(
            screen.update(Event::LoadSetup),
            [Effect::LoadChatSetup],
            "retry"
        );
    }
}
