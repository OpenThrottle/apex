//! The app's wiring of the plan chat dock (plan 43854e09): which conversation the dock drives and
//! when the Chats tab gets its own back, the subject a send carries, and the plan detail's reload
//! after a dock turn. The dock's own state is [`crate::dock`].

use ot_client::domain::{Chat, ChatId, ChatListItem, ChatSubject, ChatTurnId, PlanId, TaskId};

use super::{App, Route, in_stack};
use crate::chat_prefs::WidthClass;
use crate::client::ClientFailure;
use crate::composer::goal::{self, GoalCommand};
use crate::conversation::ConversationScreen;
use crate::detail::{self, PlanDetailScreen};
use crate::dock::{Dock, DockPlace, DockView, ParkedChat, PlanChat};
use crate::effect::Effect;
use crate::run_config;
use crate::session_commands::SessionCommand;

/// What a reconnect's reload does for the dock.
pub(super) struct DockReload {
    /// The dock drives the conversation on screen, which reloads with the Chats tab's.
    pub(super) drives_conversation: bool,
    /// The lookup of the plan's chat, when it never answered.
    pub(super) effects: Vec<Effect>,
}

impl App {
    /// What the screen on top is about: the plan on a plan screen, and the task on a task screen.
    fn dock_subject_on_screen(&self) -> Option<ChatSubject> {
        match self.tab.stack.last() {
            Some(&Route::Detail(plan_id)) => Some(ChatSubject {
                plan_id,
                task_id: None,
            }),
            Some(&Route::Task { plan_id, task_id }) => Some(ChatSubject {
                plan_id,
                task_id: Some(task_id),
            }),
            _ => None,
        }
    }

    /// The subject on screen, when the dock is on screen and drives the app's conversation: its
    /// sends go to the plan's chat.
    pub(super) fn dock_on_screen(&self) -> Option<ChatSubject> {
        self.dock_subject_on_screen()
            .filter(|subject| self.conversation_plan == Some(subject.plan_id))
            .filter(|subject| {
                self.dock
                    .as_ref()
                    .is_some_and(|d| d.plan_id() == subject.plan_id)
            })
    }

    /// After every event: a subject the user cleared comes back once the screen shows another,
    /// and the composer learns the plan's own checkout for a new plan chat's working folder.
    pub(super) fn dock_after_event(&mut self) {
        let on_screen = self.dock_subject_on_screen();
        if let Some(dock) = &mut self.dock {
            dock.subject_shown(on_screen);
        }
        let checkout = self.conversation_plan.and_then(|plan_id| {
            let plan = self
                .detail
                .as_ref()
                .filter(|d| d.plan_id() == plan_id)
                .and_then(PlanDetailScreen::plan)?;
            run_config::plan_checkout(plan.run_config.as_ref())
        });
        self.composer.set_plan_checkout(checkout);
    }

    /// A plan or task screen of `plan_id` came into view: its dock looks up the plan's chat and,
    /// once it is known, drives the app's conversation.
    pub(super) fn enter_dock(&mut self, plan_id: PlanId) -> Vec<Effect> {
        if self.dock.as_ref().map(Dock::plan_id) != Some(plan_id) {
            self.dock = Some(Dock::new(plan_id));
        }
        let online = self.online();
        let mut effects = self
            .dock
            .as_mut()
            .map_or_else(Vec::new, |dock| dock.find(online));
        effects.extend(self.show_dock_thread(None));
        effects
    }

    /// Make the plan's chat (or a new chat for the plan, when it has none) the app's conversation,
    /// while its plan or task screen is on top and the chat is known. The Chats tab's conversation
    /// is set aside, to come back when that tab opens. `found` is the chat's row, when on hand.
    fn show_dock_thread(&mut self, found: Option<ChatListItem>) -> Vec<Effect> {
        let Some(dock) = &self.dock else {
            return Vec::new();
        };
        let plan_id = dock.plan_id();
        if self.tab.stack.last().and_then(Route::detail_plan) != Some(plan_id) {
            return Vec::new();
        }
        let chat_id = match dock.chat() {
            PlanChat::Unknown => return Vec::new(),
            PlanChat::NoChat => None,
            PlanChat::Chat(id) => Some(id),
        };
        if self.conversation_plan.is_none() {
            self.parked_chat = self.conversation.as_ref().map_or(ParkedChat::Nothing, |c| {
                ParkedChat::conversation(c.chat_id())
            });
        }
        self.switch_conversation(chat_id, Some(plan_id), found)
    }

    /// The Chats tab opened: give it back the conversation a dock set aside (or none, when it
    /// had none).
    pub(super) fn restore_parked_chat(&mut self) -> Vec<Effect> {
        if self.conversation_plan.is_none() {
            return Vec::new();
        }
        match std::mem::take(&mut self.parked_chat) {
            ParkedChat::Chat(id) => self.switch_conversation(Some(id), None, None),
            ParkedChat::NewChat => self.switch_conversation(None, None, None),
            ParkedChat::Nothing => {
                self.remember();
                self.conversation = None;
                self.conversation_plan = None;
                vec![Effect::UnsubscribeChat]
            }
        }
    }

    /// `chat.forPlan` answered.
    pub(super) fn plan_chat_loaded(
        &mut self,
        plan_id: PlanId,
        outcome: Result<Option<ChatListItem>, ClientFailure>,
    ) -> Vec<Effect> {
        let Some(dock) = self.dock.as_mut().filter(|d| d.plan_id() == plan_id) else {
            return Vec::new();
        };
        dock.found(&outcome);
        self.show_dock_thread(outcome.ok().flatten())
    }

    /// A send went through to `chat`: when it is the dock's plan's chat (the first send made it),
    /// the dock knows it from now on.
    pub(super) fn dock_chat_sent(&mut self, chat: &Chat) {
        if let Some(dock) = self
            .dock
            .as_mut()
            .filter(|d| Some(d.plan_id()) == chat.plan_id)
        {
            dock.set_chat(chat.id);
        }
    }

    /// The list's stream says `chat` was deleted, by this app or another client: the dock of its
    /// plan forgets it, and looks the plan's chat up again at once when it is on screen. A dock
    /// conversation showing the deleted chat becomes a new chat for the plan, so no send goes to
    /// the deleted one.
    pub(super) fn dock_chat_deleted(&mut self, chat: &Chat) -> Vec<Effect> {
        let Some(dock) = self
            .dock
            .as_mut()
            .filter(|d| Some(d.plan_id()) == chat.plan_id)
        else {
            return Vec::new();
        };
        dock.forget(chat.id);
        let mut effects = self.dock_reload().effects;
        if self.conversation_plan.is_some() {
            if self.parked_chat == ParkedChat::Chat(chat.id) {
                self.parked_chat = ParkedChat::Nothing;
            }
            if self.conversation_plan == chat.plan_id && self.selected_chat() == Some(chat.id) {
                effects.extend(self.switch_conversation(None, chat.plan_id, None));
                self.cache.conversations.retain(|s| s.chat.id != chat.id);
            }
        }
        effects
    }

    /// The list's stream or an undo's answer says `chat` is live: a chat of the dock's plan that
    /// came back after a delete is the plan's chat again, and the dock on screen shows it.
    pub(super) fn dock_chat_live(&mut self, chat: &Chat) -> Vec<Effect> {
        if chat.deleted_at.is_some() {
            return Vec::new();
        }
        let adopted = self
            .dock
            .as_mut()
            .filter(|d| Some(d.plan_id()) == chat.plan_id)
            .is_some_and(|dock| dock.adopt(chat.id));
        if adopted {
            self.show_dock_thread(None)
        } else {
            Vec::new()
        }
    }

    /// The dock chat's open turns, when the app's conversation is that chat.
    pub(super) fn dock_open_turns(&self) -> Vec<ChatTurnId> {
        let dock_chat = self.dock.as_ref().and_then(|dock| dock.chat().id());
        match &self.conversation {
            Some(c) if dock_chat.is_some() && c.chat_id() == dock_chat => c.open_turn_ids(),
            _ => Vec::new(),
        }
    }

    /// One of the dock chat's turns that were open has ended: the agent may have changed the plan
    /// and its tasks, so the plan detail reads them again.
    pub(super) fn refresh_after_dock_turn(&mut self, open_before: &[ChatTurnId]) -> Vec<Effect> {
        if open_before.is_empty()
            || !self
                .conversation
                .as_ref()
                .is_some_and(|c| c.any_settled(open_before))
        {
            return Vec::new();
        }
        let Some(plan_id) = self.dock.as_ref().map(Dock::plan_id) else {
            return Vec::new();
        };
        let on_screen = in_stack(&self.tab.stack, |r| r.detail_plan() == Some(plan_id));
        match self.detail.as_mut().filter(|d| d.plan_id() == plan_id) {
            Some(detail) if on_screen => detail.update(detail::Event::Refresh),
            _ => Vec::new(),
        }
    }

    /// A reconnect: the dock on screen asks for its chat again if it never got an answer.
    pub(super) fn dock_reload(&mut self) -> DockReload {
        let on_screen = self.dock_subject_on_screen().map(|s| s.plan_id);
        let online = self.online();
        let effects = match self.dock.as_mut() {
            Some(dock) if Some(dock.plan_id()) == on_screen => dock.find(online),
            _ => Vec::new(),
        };
        DockReload {
            drives_conversation: on_screen.is_some() && self.conversation_plan == on_screen,
            effects,
        }
    }

    /// The composer's draft goes: with the dock's subject when the dock is on screen, none from
    /// the Chats tab. A draft that is exactly a session command runs it instead.
    pub(super) fn send_draft(&mut self, other: bool) -> Vec<Effect> {
        // An archived chat takes no sends: its composer is the archived bar.
        if self
            .conversation
            .as_ref()
            .is_some_and(ConversationScreen::archived)
        {
            return Vec::new();
        }
        let subject = self
            .dock_on_screen()
            .and_then(|on_screen| self.dock.as_ref().and_then(|dock| dock.subject(on_screen)));
        self.composer.set_subject(subject);
        // Before any other command: a `/secret` in its text goes nowhere.
        if self.online() && self.composer.run_secret_command() {
            return Vec::new();
        }
        if self.online()
            && let Some(effects) = self.composer.run_limits_command()
        {
            return effects;
        }
        let draft = self.composer.draft().to_owned();
        match goal::parse(&draft) {
            Some(command) if !matches!(command, GoalCommand::Set { .. }) => {
                return self.goal_command(&command);
            }
            _ => {}
        }
        if let Some(text) = crate::side_chat::parse(&draft)
            && self.conversation_chat_id().is_some()
        {
            return self.side_chat(&draft, text);
        }
        match SessionCommand::parse(self.composer.draft()) {
            Some(command) if self.conversation_chat_id().is_some() => self.session_command(command),
            _ => {
                let running = self
                    .conversation
                    .as_ref()
                    .is_some_and(ConversationScreen::takes_follow_up);
                self.composer.send(running, other)
            }
        }
    }

    /// `Intent::SendDockChat`: send to the plan's chat. A collapsed dock stays collapsed, so a send
    /// from under a tab stays on that tab; the strip shows the reply's start as it comes.
    pub(super) fn send_dock_draft(&mut self, other: bool) -> Vec<Effect> {
        if self.dock_on_screen().is_none() {
            return Vec::new();
        }
        self.send_draft(other)
    }

    /// `Intent::ToggleChatDock`.
    pub(super) fn toggle_dock(&mut self) -> Vec<Effect> {
        if self.dock_subject_on_screen().is_none() {
            return Vec::new();
        }
        let expanded = self.composer.dock_expanded(self.width);
        self.composer.set_dock_expanded(self.width, !expanded)
    }

    /// `Intent::SetChatDockExpanded`: idempotent, for a presentation binding that writes its
    /// value back (the narrow dock's sheet); saves only a change.
    pub(super) fn set_dock_expanded(&mut self, expanded: bool) -> Vec<Effect> {
        if self.dock_subject_on_screen().is_none()
            || self.composer.dock_expanded(self.width) == expanded
        {
            return Vec::new();
        }
        self.composer.set_dock_expanded(self.width, expanded)
    }

    /// `Intent::ClearDockSubject`.
    pub(super) fn clear_dock_subject(&mut self) -> Vec<Effect> {
        if let Some(on_screen) = self.dock_subject_on_screen()
            && let Some(dock) = self
                .dock
                .as_mut()
                .filter(|d| d.plan_id() == on_screen.plan_id)
        {
            dock.clear_subject(on_screen);
        }
        Vec::new()
    }

    /// `Intent::OpenDockChat`: the plan's chat on the Chats tab, as any chat opens there.
    pub(super) fn open_dock_chat(&mut self) -> Vec<Effect> {
        let chat_id: Option<ChatId> = self.dock.as_ref().and_then(|dock| dock.chat().id());
        match chat_id {
            Some(chat_id) => {
                let push = self.width == WidthClass::Narrow;
                self.open_chat(Some(chat_id.to_string()), push)
            }
            None => Vec::new(),
        }
    }

    /// The dock as the plan screen (`task_id` none) or a task screen of `plan_id` draws it.
    pub(super) fn dock_view(&self, plan_id: PlanId, task_id: Option<TaskId>) -> DockView {
        let subject_label = match task_id {
            None => "Plan".to_owned(),
            Some(task_id) => self
                .detail
                .as_ref()
                .filter(|d| d.plan_id() == plan_id)
                .map(PlanDetailScreen::tasks)
                .and_then(|tasks| tasks.iter().position(|t| t.id == task_id))
                .map_or_else(|| "Task".to_owned(), |i| format!("Task {}", i + 1)),
        };
        let chat_is_tab = task_id.is_none();
        let place = DockPlace {
            expanded: self.composer.dock_expanded(self.width),
            chat_is_tab,
            on_chat_tab: chat_is_tab
                && self
                    .detail
                    .as_ref()
                    .filter(|d| d.plan_id() == plan_id)
                    .is_some_and(|d| d.tab() == crate::PlanTab::Chat),
        };
        let Some(dock) = self.dock.as_ref().filter(|d| d.plan_id() == plan_id) else {
            let mut view = DockView {
                subject_label,
                has_subject: true,
                ..DockView::default()
            };
            place.apply(&mut view);
            return view;
        };
        let thread = if self.conversation_plan == Some(plan_id) {
            self.conversation_view()
        } else {
            None
        };
        let has_subject = dock.subject(ChatSubject { plan_id, task_id }).is_some();
        dock.view(thread, subject_label, has_subject, place)
    }
}

#[cfg(test)]
mod tests {
    use ot_client::ChatSent;
    use ot_client::domain::{
        ChatAccess, ChatAttention, Checkout, CheckoutId, CheckoutKind, DriverCapabilities,
        ModelOption, Plan, RepositoryId, Task, TurnStatus, UnixMillis, WorkStatus,
    };

    use super::super::{AppConfig, ConnectionEvent, Event, Intent, ScreenView, Tab};
    use super::*;
    use crate::chat_list::{self, tests::chat};
    use crate::chat_prefs::ChatPrefs;
    use crate::composer;
    use crate::conversation;
    use crate::conversation::tests::turn;
    use crate::task::StepDirection;
    use crate::testing::{plan, task};

    fn online(prefs: ChatPrefs) -> App {
        let mut app = App::new(
            AppConfig {
                chat_prefs: prefs,
                ..AppConfig::default()
            },
            None,
            0,
        );
        app.update(Event::Connection(ConnectionEvent::Connected));
        setup(&mut app, false, Vec::new());
        app
    }

    /// The composer's capabilities (one driver) and the registered checkouts.
    fn setup(app: &mut App, target_required: bool, checkouts: Vec<Checkout>) {
        app.update(Event::Composer(composer::Event::SetupLoaded {
            capabilities: vec![DriverCapabilities {
                id: "claude".to_owned(),
                name: "Claude Code".to_owned(),
                models: vec![ModelOption {
                    id: "opus".to_owned(),
                    name: "Opus".to_owned(),
                    is_default: true,
                    context_window: None,
                    removed: false,
                }],
                efforts: vec!["high".to_owned()],
                default_effort: "high".to_owned(),
                access_modes: ChatAccess::ALL.to_vec(),
                max_targets: 3,
                target_required,
                fork: false,
                permission_prompts: false,
                steer: false,
                native_compact: true,
                allowed_commands: false,
                hide_skills: false,
                no_tools: false,
                mcp: true,
                images: false,
                native_subagents: false,
            }],
            checkouts,
            repositories: Vec::new(),
        }));
    }

    fn checkout() -> Checkout {
        Checkout {
            id: CheckoutId::new_v7(),
            repository_id: RepositoryId::new_v7(),
            kind: CheckoutKind::Primary,
            path: "/Users/demo/Development/apex".to_owned(),
            branch: Some("main".to_owned()),
            display_name: "apex".to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy: false,
            missing_since: None,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        }
    }

    fn intent(app: &mut App, intent: Intent) -> Vec<Effect> {
        app.update(Event::Intent(intent))
    }

    /// Open `p` with `tasks` loaded, as the plans list would.
    fn open_plan(app: &mut App, p: &Plan, tasks: &[Task]) -> Vec<Effect> {
        intent(app, Intent::OpenTab { tab: Tab::Plans });
        let effects = intent(
            app,
            Intent::OpenPlan {
                plan_id: p.id.to_string(),
            },
        );
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id: p.id,
            plan: Some(p.clone()),
            tasks: tasks.to_vec(),
            runs: Vec::new(),
        }));
        effects
    }

    /// Open `p` with one task, then that task: the screen whose dock expands in place.
    fn open_task_screen(app: &mut App, p: &Plan) {
        let t = task(p.id, 1, WorkStatus::Pending);
        open_plan(app, p, std::slice::from_ref(&t));
        intent(
            app,
            Intent::OpenTask {
                plan_id: p.id.to_string(),
                task_id: t.id.to_string(),
            },
        );
    }

    fn found(app: &mut App, plan_id: PlanId, chat: Option<&Chat>) -> Vec<Effect> {
        app.update(Event::PlanChatLoaded {
            plan_id,
            outcome: Ok(chat.map(|chat| ChatListItem {
                detail: Default::default(),
                chat: chat.clone(),
                running: false,
                attention: ChatAttention::Idle,
            })),
        })
    }

    fn dock(app: &App) -> DockView {
        match app.view().screen {
            ScreenView::PlanDetail { view } => view.dock,
            ScreenView::TaskDetail { view } => view.dock,
            other => panic!("no plan or task screen: {other:?}"),
        }
    }

    fn targets(effects: &[Effect]) -> Option<Vec<CheckoutId>> {
        effects.iter().find_map(|e| match e {
            Effect::SendChat { settings, .. } => Some(settings.targets.clone()),
            _ => None,
        })?
    }

    fn sent(effects: &[Effect]) -> (u64, Option<ChatId>, Option<PlanId>, Option<ChatSubject>) {
        effects
            .iter()
            .find_map(|e| match e {
                Effect::SendChat {
                    token,
                    chat_id,
                    settings,
                    ..
                } => Some((*token, *chat_id, settings.plan_id, settings.subject)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no send in {effects:?}"))
    }

    fn send(app: &mut App, text: &str) -> Vec<Effect> {
        intent(
            app,
            Intent::SetChatDraft {
                text: text.to_owned(),
            },
        );
        intent(app, Intent::SendDockChat)
    }

    fn loads(effects: &[Effect], chat_id: ChatId) -> bool {
        effects
            .iter()
            .any(|e| matches!(e, Effect::LoadConversation { chat_id: id, .. } if *id == chat_id))
    }

    #[test]
    fn the_dock_finds_an_existing_plan_chat_and_the_chats_tab_keeps_its_own() {
        let mut app = online(ChatPrefs::default());
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let mine = chat("Elsewhere", 1, false);
        let mut plan_chat = chat("Iterate", 2, false);
        plan_chat.plan_id = Some(p.id);

        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(mine.id.to_string()),
            },
        );
        let effects = open_plan(&mut app, &p, &[]);
        assert!(effects.contains(&Effect::LoadPlanChat { plan_id: p.id }));
        let view = dock(&app);
        assert!(view.finding && view.thread.is_none() && view.chat_id.is_none());
        assert_eq!(view.subject_label, "Plan");
        assert!(view.has_subject && !view.expanded, "collapsed by default");

        let effects = found(&mut app, p.id, Some(&plan_chat));
        assert!(loads(&effects, plan_chat.id), "{effects:?}");
        let view = dock(&app);
        assert_eq!(view.chat_id, Some(plan_chat.id.to_string()));
        assert_eq!(
            view.thread.and_then(|t| t.chat_id),
            Some(plan_chat.id.to_string())
        );

        // The Chats tab shows the chat it had open, not the plan's.
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let selected = |app: &App| match app.view().screen {
            ScreenView::ChatList { selected, .. } => selected.and_then(|s| s.chat_id),
            other => panic!("not the chat list: {other:?}"),
        };
        assert_eq!(selected(&app), Some(mine.id.to_string()));

        // Back on the plan, the chat is known: no second lookup, and the dock drives it again.
        let effects = open_plan(&mut app, &p, &[]);
        assert!(!effects.contains(&Effect::LoadPlanChat { plan_id: p.id }));
        assert!(loads(&effects, plan_chat.id), "{effects:?}");

        // Opened on the Chats tab, it is a normal chat there, and stays the one shown.
        intent(&mut app, Intent::OpenDockChat);
        assert_eq!(app.view().tab, Tab::Chats);
        assert_eq!(selected(&app), Some(plan_chat.id.to_string()));
        intent(&mut app, Intent::OpenTab { tab: Tab::Search });
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        assert_eq!(selected(&app), Some(plan_chat.id.to_string()));
    }

    #[test]
    fn a_first_send_creates_the_plan_chat_and_each_turn_carries_the_task_on_screen() {
        let mut app = online(ChatPrefs::default());
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let tasks: Vec<_> = (1..=4)
            .map(|n| task(p.id, n, WorkStatus::Pending))
            .collect();
        open_plan(&mut app, &p, &tasks);
        found(&mut app, p.id, None);
        assert!(
            dock(&app).thread.is_some_and(|t| t.is_new),
            "a plan without a chat gets a new one"
        );
        intent(
            &mut app,
            Intent::OpenTask {
                plan_id: p.id.to_string(),
                task_id: tasks[2].id.to_string(),
            },
        );
        assert_eq!(dock(&app).subject_label, "Task 3");

        let effects = send(&mut app, "tighten this");
        let (token, chat_id, plan_id, subject) = sent(&effects);
        assert_eq!(
            (chat_id, plan_id),
            (None, Some(p.id)),
            "created with the plan"
        );
        let on_task = |t: &Task| ChatSubject {
            plan_id: p.id,
            task_id: Some(t.id),
        };
        assert_eq!(subject, Some(on_task(&tasks[2])));
        assert!(
            !dock(&app).expanded,
            "sending from the collapsed dock stays where it is"
        );

        let mut created = chat("tighten this", 3, false);
        created.plan_id = Some(p.id);
        app.update(Event::ChatSendFinished {
            token,
            result: Ok(ChatSent {
                chat: created.clone(),
                turn: turn(created.id, 1, TurnStatus::Running, "tighten this"),
                queued: false,
            }),
        });
        assert_eq!(dock(&app).chat_id, Some(created.id.to_string()));

        // Stepping retargets the next turn; the chat stays the same.
        intent(
            &mut app,
            Intent::StepTask {
                direction: StepDirection::Next,
            },
        );
        assert_eq!(dock(&app).subject_label, "Task 4");
        let (_, chat_id, plan_id, subject) = sent(&send(&mut app, "and this"));
        assert_eq!((chat_id, plan_id), (Some(created.id), None));
        assert_eq!(subject, Some(on_task(&tasks[3])));
    }

    #[test]
    fn a_cleared_chip_sends_without_a_subject_until_a_step_brings_it_back() {
        let mut app = online(ChatPrefs::default());
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let tasks: Vec<_> = (1..=2)
            .map(|n| task(p.id, n, WorkStatus::Pending))
            .collect();
        let mut plan_chat = chat("Iterate", 2, false);
        plan_chat.plan_id = Some(p.id);
        open_plan(&mut app, &p, &tasks);
        found(&mut app, p.id, Some(&plan_chat));
        intent(
            &mut app,
            Intent::OpenTask {
                plan_id: p.id.to_string(),
                task_id: tasks[0].id.to_string(),
            },
        );
        intent(&mut app, Intent::ClearDockSubject);
        assert!(!dock(&app).has_subject);
        let (_, chat_id, _, subject) = sent(&send(&mut app, "general question"));
        assert_eq!((chat_id, subject), (Some(plan_chat.id), None));
        intent(
            &mut app,
            Intent::StepTask {
                direction: StepDirection::Next,
            },
        );
        assert!(dock(&app).has_subject, "a new subject brings the chip back");
    }

    #[test]
    fn a_finished_dock_turn_reloads_the_plan_detail() {
        let mut app = online(ChatPrefs::default());
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let mut plan_chat = chat("Iterate", 2, false);
        plan_chat.plan_id = Some(p.id);
        open_plan(&mut app, &p, &[]);
        found(&mut app, p.id, Some(&plan_chat));
        let (token, ..) = sent(&send(&mut app, "split task 2"));
        let running = turn(plan_chat.id, 1, TurnStatus::Running, "split task 2");
        app.update(Event::ChatSendFinished {
            token,
            result: Ok(ChatSent {
                chat: plan_chat.clone(),
                turn: running.clone(),
                queued: false,
            }),
        });
        let mut done = running;
        done.status = TurnStatus::Completed;
        let effects = app.update(Event::Conversation(conversation::Event::TurnChanged {
            turn: done.clone(),
        }));
        assert!(
            effects.contains(&Effect::LoadPlan { plan_id: p.id }),
            "{effects:?}"
        );
        let effects = app.update(Event::Conversation(conversation::Event::TurnChanged {
            turn: done,
        }));
        assert!(
            !effects.contains(&Effect::LoadPlan { plan_id: p.id }),
            "only the end of a turn reloads"
        );
    }

    #[test]
    fn the_dock_is_remembered_expanded_per_width_class_across_a_relaunch() {
        let mut app = online(ChatPrefs::default());
        assert!(
            intent(&mut app, Intent::ToggleChatDock).is_empty(),
            "off a plan screen it does nothing"
        );
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        open_task_screen(&mut app, &p);
        let effects = intent(&mut app, Intent::ToggleChatDock);
        let Some(Effect::SaveChatPrefs { prefs }) = effects.first().cloned() else {
            panic!("expected the prefs to be saved, got {effects:?}");
        };
        assert!(dock(&app).expanded);

        let mut relaunched = online(prefs.for_new_session());
        open_task_screen(&mut relaunched, &p);
        assert!(dock(&relaunched).expanded, "wide: expanded");
        intent(
            &mut relaunched,
            Intent::SetWidthClass {
                width: WidthClass::Narrow,
            },
        );
        assert!(!dock(&relaunched).expanded, "narrow: its own default");
    }

    #[test]
    fn on_the_plan_screen_the_chat_is_a_tab_and_the_dock_a_strip() {
        let mut app = online(ChatPrefs::default());
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        open_plan(&mut app, &p, &[]);
        intent(&mut app, Intent::SetChatDockExpanded { expanded: true });
        let view = dock(&app);
        assert!(view.chat_is_tab && !view.on_chat_tab);
        assert!(!view.expanded, "the Chat tab is the expanded chat");
        assert_eq!(view.messages_label, "No messages yet");
        assert_eq!(view.last_reply, None);

        intent(
            &mut app,
            Intent::SetPlanTab {
                tab: crate::PlanTab::Chat,
            },
        );
        assert!(dock(&app).on_chat_tab);

        // Sent from under another tab, the message lands in the plan's chat and the tab stays.
        intent(
            &mut app,
            Intent::SetPlanTab {
                tab: crate::PlanTab::Tasks,
            },
        );
        found(&mut app, p.id, None);
        let (token, chat_id, plan_id, _) = sent(&send(&mut app, "split task 2"));
        assert_eq!((chat_id, plan_id), (None, Some(p.id)));
        let mut created = chat("split task 2", 3, false);
        created.plan_id = Some(p.id);
        app.update(Event::ChatSendFinished {
            token,
            result: Ok(ChatSent {
                chat: created.clone(),
                turn: turn(created.id, 1, TurnStatus::Running, "split task 2"),
                queued: false,
            }),
        });
        let ScreenView::PlanDetail { view } = app.view().screen else {
            panic!("left the plan screen");
        };
        assert_eq!(view.tab, crate::PlanTab::Tasks, "the send stays on the tab");
        assert!(!view.dock.expanded && !view.dock.on_chat_tab);
        assert_eq!(view.dock.chat_id, Some(created.id.to_string()));
        assert_eq!(
            view.dock.thread.as_ref().map(|t| t.turns.len()),
            Some(1),
            "the Chat tab draws the same thread"
        );
        assert_eq!(view.dock.messages_label, "1 message");
        let chat_tab = view.tabs.iter().find(|t| t.label == "Chat");
        assert_eq!(chat_tab.and_then(|t| t.count), Some(1));
    }

    #[test]
    fn a_plan_chat_row_is_marked_with_the_plans_title() {
        let mut app = online(ChatPrefs::default());
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        open_plan(&mut app, &p, &[]);
        let mut plan_chat = chat("Iterate", 2, false);
        plan_chat.plan_id = Some(p.id);
        app.chat_list.upsert_chat(plan_chat.clone(), false);
        let row = app
            .chat_list_view()
            .sections
            .into_iter()
            .flat_map(|s| s.rows)
            .find(|r| r.id == plan_chat.id.to_string())
            .expect("the plan chat's row");
        assert_eq!(row.plan_id, Some(p.id.to_string()));
        assert_eq!(row.plan_title.as_deref(), Some("Spikes"));
    }

    #[test]
    fn a_deleted_plan_chat_is_looked_up_again_and_the_next_send_makes_a_new_one() {
        let mut app = online(ChatPrefs::default());
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let mut plan_chat = chat("Iterate", 2, false);
        plan_chat.plan_id = Some(p.id);
        open_plan(&mut app, &p, &[]);
        found(&mut app, p.id, Some(&plan_chat));
        app.chat_list.upsert_chat(plan_chat.clone(), false);

        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let effects = intent(
            &mut app,
            Intent::DeleteChat {
                chat_id: plan_chat.id.to_string(),
            },
        );
        assert!(effects.contains(&Effect::DeleteChat {
            chat_id: plan_chat.id
        }));

        let effects = open_plan(&mut app, &p, &[]);
        assert!(
            effects.contains(&Effect::LoadPlanChat { plan_id: p.id }),
            "looked up again: {effects:?}"
        );
        found(&mut app, p.id, None);
        let (_, chat_id, plan_id, _) = sent(&send(&mut app, "start over"));
        assert_eq!((chat_id, plan_id), (None, Some(p.id)), "a new plan chat");
    }

    /// The chat list's stream says another client deleted `chat`.
    fn deleted_elsewhere(app: &mut App, chat: &Chat) -> Vec<Effect> {
        let mut chat = chat.clone();
        chat.deleted_at = Some(UnixMillis(3));
        app.update(Event::ChatList(chat_list::Event::Changed {
            generation: 0,
            item: ChatListItem {
                detail: Default::default(),
                chat,
                running: false,
                attention: ChatAttention::Idle,
            },
        }))
    }

    #[test]
    fn a_plan_chat_deleted_by_another_client_is_looked_up_again_and_the_next_send_makes_a_new_one()
    {
        let mut app = online(ChatPrefs::default());
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let mut plan_chat = chat("Iterate", 2, false);
        plan_chat.plan_id = Some(p.id);
        open_plan(&mut app, &p, &[]);
        found(&mut app, p.id, Some(&plan_chat));

        // Another chat's delete is nothing to the dock.
        deleted_elsewhere(&mut app, &chat("Elsewhere", 1, false));
        assert_eq!(dock(&app).chat_id, Some(plan_chat.id.to_string()));

        let effects = deleted_elsewhere(&mut app, &plan_chat);
        assert!(
            effects.contains(&Effect::LoadPlanChat { plan_id: p.id }),
            "looked up again at once: {effects:?}"
        );
        let view = dock(&app);
        assert!(view.finding && view.chat_id.is_none());

        // Even before the lookup answers, a send goes to a new chat.
        let (_, chat_id, plan_id, _) = sent(&send(&mut app, "start over"));
        assert_eq!((chat_id, plan_id), (None, Some(p.id)), "a new plan chat");
    }

    /// The chat list's stream says `chat` is live again (restored).
    fn restored_elsewhere(app: &mut App, chat: &Chat) -> Vec<Effect> {
        app.update(Event::ChatList(chat_list::Event::Changed {
            generation: 0,
            item: ChatListItem {
                detail: Default::default(),
                chat: chat.clone(),
                running: false,
                attention: ChatAttention::Idle,
            },
        }))
    }

    #[test]
    fn undoing_the_delete_of_the_plan_chat_brings_the_dock_back_to_it() {
        let mut app = online(ChatPrefs::default());
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let mut plan_chat = chat("Iterate", 2, false);
        plan_chat.plan_id = Some(p.id);
        open_plan(&mut app, &p, &[]);
        found(&mut app, p.id, Some(&plan_chat));
        app.chat_list.upsert_chat(plan_chat.clone(), false);

        // Deleted (the list's stream reports it first), and the lookup that follows finds none.
        let effects = intent(
            &mut app,
            Intent::DeleteChat {
                chat_id: plan_chat.id.to_string(),
            },
        );
        assert!(effects.contains(&Effect::DeleteChat {
            chat_id: plan_chat.id
        }));
        deleted_elsewhere(&mut app, &plan_chat);
        let mut deleted = plan_chat.clone();
        deleted.deleted_at = Some(UnixMillis(3));
        app.update(Event::ChatList(chat_list::Event::Deleted { chat: deleted }));
        found(&mut app, p.id, None);
        assert!(dock(&app).thread.is_some_and(|t| t.is_new));

        // Undo: the restored chat is the plan's chat again.
        let effects = intent(&mut app, Intent::UndoDeleteChat);
        assert!(effects.contains(&Effect::RestoreChat {
            chat_id: plan_chat.id
        }));
        let effects = app.update(Event::ChatList(chat_list::Event::Restored {
            chat: plan_chat.clone(),
        }));
        assert!(loads(&effects, plan_chat.id), "{effects:?}");
        restored_elsewhere(&mut app, &plan_chat);
        let view = dock(&app);
        assert_eq!(view.chat_id, Some(plan_chat.id.to_string()));
        assert_eq!(
            view.thread.and_then(|t| t.chat_id),
            Some(plan_chat.id.to_string())
        );
        let (_, chat_id, plan_id, _) = sent(&send(&mut app, "carry on"));
        assert_eq!(
            (chat_id, plan_id),
            (Some(plan_chat.id), None),
            "no second plan chat"
        );
    }

    #[test]
    fn a_plan_chat_restored_by_another_client_is_the_docks_chat_again() {
        let mut app = online(ChatPrefs::default());
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let mut plan_chat = chat("Iterate", 2, false);
        plan_chat.plan_id = Some(p.id);
        open_plan(&mut app, &p, &[]);
        found(&mut app, p.id, Some(&plan_chat));
        deleted_elsewhere(&mut app, &plan_chat);
        found(&mut app, p.id, None);

        // Another plan's chat coming back is nothing to the dock.
        restored_elsewhere(&mut app, &chat("Elsewhere", 1, false));
        assert_eq!(dock(&app).chat_id, None);

        let effects = restored_elsewhere(&mut app, &plan_chat);
        assert!(loads(&effects, plan_chat.id), "{effects:?}");
        assert_eq!(dock(&app).chat_id, Some(plan_chat.id.to_string()));
        let (_, chat_id, plan_id, _) = sent(&send(&mut app, "carry on"));
        assert_eq!((chat_id, plan_id), (Some(plan_chat.id), None));
    }

    #[test]
    fn a_plan_chat_deleted_by_another_client_off_screen_is_looked_up_on_the_next_visit() {
        let mut app = online(ChatPrefs::default());
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let mut plan_chat = chat("Iterate", 2, false);
        plan_chat.plan_id = Some(p.id);
        open_plan(&mut app, &p, &[]);
        found(&mut app, p.id, Some(&plan_chat));
        intent(&mut app, Intent::OpenTab { tab: Tab::Plans });

        let effects = deleted_elsewhere(&mut app, &plan_chat);
        assert!(!effects.contains(&Effect::LoadPlanChat { plan_id: p.id }));

        let effects = open_plan(&mut app, &p, &[]);
        assert!(effects.contains(&Effect::LoadPlanChat { plan_id: p.id }));
        found(&mut app, p.id, None);
        let (_, chat_id, plan_id, _) = sent(&send(&mut app, "start over"));
        assert_eq!((chat_id, plan_id), (None, Some(p.id)), "a new plan chat");
    }

    #[test]
    fn setting_the_dock_expanded_saves_only_a_change_per_width_class() {
        let mut app = online(ChatPrefs::default());
        assert!(
            intent(&mut app, Intent::SetChatDockExpanded { expanded: true }).is_empty(),
            "off a plan screen it does nothing"
        );
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        open_task_screen(&mut app, &p);

        // Collapsed by default: collapsing again (a binding writing its value back) saves nothing.
        assert!(intent(&mut app, Intent::SetChatDockExpanded { expanded: false }).is_empty());
        let effects = intent(&mut app, Intent::SetChatDockExpanded { expanded: true });
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("expected one save, got {effects:?}");
        };
        assert_eq!((prefs.dock_wide, prefs.dock_narrow), (Some(true), None));
        assert!(intent(&mut app, Intent::SetChatDockExpanded { expanded: true }).is_empty());
        assert!(dock(&app).expanded);

        // Narrow keeps its own value: collapsed by default, so collapsing saves nothing.
        intent(
            &mut app,
            Intent::SetWidthClass {
                width: WidthClass::Narrow,
            },
        );
        assert!(intent(&mut app, Intent::SetChatDockExpanded { expanded: false }).is_empty());
        let effects = intent(&mut app, Intent::SetChatDockExpanded { expanded: true });
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("expected one save, got {effects:?}");
        };
        assert_eq!(
            (prefs.dock_wide, prefs.dock_narrow),
            (Some(true), Some(true))
        );
    }

    #[test]
    fn a_new_plan_chat_with_no_target_works_in_the_plans_own_checkout() {
        let mut app = online(ChatPrefs::default());
        let own = checkout();
        setup(&mut app, true, vec![own.clone(), checkout()]);
        let with_workspace = |checkout_id: CheckoutId| {
            let mut p = plan("Spikes", WorkStatus::InProgress, 1);
            p.run_config = Some(serde_json::json!({
                "workspace": {
                    "checkoutId": checkout_id.to_string(),
                    "repositoryId": own.repository_id.to_string(),
                }
            }));
            p
        };

        let p = with_workspace(own.id);
        open_plan(&mut app, &p, &[]);
        found(&mut app, p.id, None);
        intent(
            &mut app,
            Intent::SetChatDraft {
                text: "go".to_owned(),
            },
        );
        assert!(
            dock(&app).thread.is_some_and(|t| t.composer.can_send),
            "the plan's checkout satisfies a driver that needs a folder"
        );
        let effects = intent(&mut app, Intent::SendDockChat);
        assert_eq!(sent(&effects).2, Some(p.id));
        assert_eq!(targets(&effects), Some(vec![own.id]));

        // A checkout that is not registered is no default: today's behaviour.
        let other = with_workspace(CheckoutId::new_v7());
        open_plan(&mut app, &other, &[]);
        found(&mut app, other.id, None);
        intent(
            &mut app,
            Intent::SetChatDraft {
                text: "go".to_owned(),
            },
        );
        assert!(dock(&app).thread.is_some_and(|t| !t.composer.can_send));
        assert!(intent(&mut app, Intent::SendDockChat).is_empty());
    }
}
