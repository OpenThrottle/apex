//! The whole app as one model: navigation between the screens, the connection, the status-event
//! cursor and the offline cache, around the five screen models.
//!
//! Both UIs hold exactly one [`App`] (through the driver): they send [`Intent`]s, and render the
//! [`AppView`] it publishes. See the crate docs for the flow.

use std::time::Duration;

use ot_client::domain::{
    ChatAccess, ChatId, ChatTurnId, CheckoutId, PlanId, PlanRun, RunId, TaskId,
};
use ot_client::{ChatSent, TaskStatusChanged};

use crate::cache::{self, CacheData};
use crate::chat_list::{self, ChatListScreen, ChatListView};
use crate::chat_prefs::ChatPrefs;
use crate::client::{ClientFailure, FailureKind};
use crate::common::{Clock, Tone};
use crate::composer::{self, ComposerScreen};
use crate::conversation::{self, ChatView, ConversationScreen, RETRY_TOKEN};
use crate::detail::{self, PlanDetailScreen, PlanDetailView};
use crate::effect::Effect;
use crate::plans::{self, PlanFilter, PlansScreen, PlansView};
use crate::run_screen::{self, POLL_INTERVAL, RunScreen, RunView};
use crate::search::{self, DEBOUNCE, SearchScreen, SearchView};
use crate::settings::{self, SettingsScreen, SettingsView};
use crate::task::{self, TaskDetailView};

/// The top-level destinations. The tab stays highlighted while a plan or run opened from it is
/// on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    Plans,
    Search,
    Settings,
    Chats,
}

/// What the user can do. Ids are the strings the views carry; one that does not parse is ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Intent {
    /// Switch to a top-level screen, dropping any plan or run stacked on the current one.
    OpenTab {
        tab: Tab,
    },
    /// Push the plan detail.
    OpenPlan {
        plan_id: String,
    },
    /// Show one task of a plan. From another task of the same plan (its previous or next) it
    /// replaces that task, so Back still returns to the plan; from anywhere else it is pushed.
    OpenTask {
        plan_id: String,
        task_id: String,
    },
    /// Push the live run screen: `run_id`, or by default the plan's active run, else its newest.
    OpenRun {
        plan_id: String,
        run_id: Option<String>,
    },
    /// Pop to the previous screen.
    Back,
    /// Reload what is on screen.
    Refresh,
    SetPlanFilter {
        filter: PlanFilter,
    },
    /// On the plans list: load the next page (the view's `can_load_more` says whether it would
    /// do anything; it is ignored otherwise).
    LoadMorePlans,
    /// On the plan detail or the run screen: start a run of the plan. From the detail it also
    /// opens the new run.
    StartRun,
    /// On the plan detail or the run screen: ask the active run to stop.
    CancelRun,
    /// The query box changed (every keystroke): searches after a pause.
    SetQuery {
        query: String,
    },
    /// Search now (the return key).
    SubmitQuery,
    /// On settings: show a one-time code to pair a phone.
    StartPairing,
    /// On settings: hide the pairing code.
    DismissPairing,
    /// On settings: revoke a paired device; its token stops working at once.
    RevokeDevice {
        device_id: String,
    },
    /// On settings: turn phone access (the daemon serving phones over TCP+TLS) on or off.
    SetPhoneAccess {
        enabled: bool,
    },
    /// On settings: save the address phone access listens on and the addresses a pairing code
    /// carries (comma-separated). An empty `bind` leaves it as it is.
    SetPhoneAddresses {
        bind: String,
        advertise: String,
    },

    // ----- chat (ADR-24) -----
    /// Show a conversation by pushing it over the chat list (the compact layout). `None` is a new
    /// chat. From a conversation it replaces that one instead of stacking another.
    OpenChat {
        chat_id: Option<String>,
    },
    /// Show a conversation beside the list (the wide layout): the route stays where it is. `None`
    /// is a new chat.
    SelectChat {
        chat_id: Option<String>,
    },
    RenameChat {
        chat_id: String,
        title: String,
    },
    PinChat {
        chat_id: String,
        pinned: bool,
    },
    /// Delete a chat now; the list view's `undo` offers to bring it back for five seconds.
    DeleteChat {
        chat_id: String,
    },
    UndoDeleteChat,
    LoadMoreChats,
    /// Stop the running turn of the conversation on screen.
    StopChat,
    LoadEarlierTurns,
    EditQueuedTurn {
        turn_id: String,
        prompt: String,
    },
    RemoveQueuedTurn {
        turn_id: String,
    },
    SendQueuedTurnNow {
        turn_id: String,
    },
    /// Send a failed turn's prompt again, with its settings.
    RetryTurn {
        turn_id: String,
    },
    SetChatDraft {
        text: String,
    },
    SetChatModel {
        model: String,
    },
    SetChatEffort {
        effort: String,
    },
    SetChatAccess {
        access: ChatAccess,
    },
    /// Add or remove a checkout from the composer's targets.
    ToggleChatTarget {
        checkout_id: String,
    },
    /// Make a selected target the working directory (first).
    SetChatPrimaryTarget {
        checkout_id: String,
    },
    /// Keep elevated access in the next app session.
    SetChatRemember {
        remember: bool,
    },
    /// Send the draft (the return key): it queues while a turn runs.
    SendChat,
    /// The local time zone as seconds east of UTC, so the sidebar's "Today" starts at local
    /// midnight. Send it at launch and when the zone changes.
    SetUtcOffset {
        seconds: i32,
    },
}

/// What the connection to the daemon is doing; the driver reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionEvent {
    Connected,
    Lost { reason: String },
}

/// Everything that can happen to the app.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Intent(Intent),
    Plans(plans::Event),
    Detail(detail::Event),
    Run(run_screen::Event),
    Search(search::Event),
    Settings(settings::Event),
    ChatList(chat_list::Event),
    Conversation(conversation::Event),
    Composer(composer::Event),
    /// A `chat.send` finished: the composer's (`token` from 1) or a Retry's ([`RETRY_TOKEN`]).
    ChatSendFinished {
        token: u64,
        result: Result<ChatSent, ClientFailure>,
    },
    /// A run was started (by either screen's intent).
    RunStarted {
        plan_id: PlanId,
        run: PlanRun,
    },
    StartFailed {
        plan_id: PlanId,
        failure: ClientFailure,
    },
    CancelRequested {
        run: PlanRun,
    },
    CancelFailed {
        plan_id: PlanId,
        failure: ClientFailure,
    },
    Connection(ConnectionEvent),
    /// The status stream is established: nothing between the cursor and now is missed from here.
    StatusSubscribed,
    StatusSubscribeFailed(ClientFailure),
    StatusChanged(TaskStatusChanged),
    /// The stream closed: the daemon went away.
    StatusStreamEnded,
}

/// How the app is configured.
#[derive(Clone, Debug)]
pub struct AppConfig {
    /// Where the daemon is, as settings shows it.
    pub socket_label: String,
    /// Where the offline cache lives, as settings shows it.
    pub cache_label: Option<String>,
    /// How often an open run's output is polled.
    pub poll_interval: Duration,
    /// How long typing pauses before a search is sent.
    pub debounce: Duration,
    /// Why this app cannot pair phones, when it cannot (a phone is a client of the daemon, not a
    /// place to start pairing). `None` on the desktop.
    pub pairing_unavailable: Option<String>,
    /// Where "now" comes from, for the chat sidebar's age sections.
    pub clock: Clock,
    /// The composer's remembered choices, read by the driver at startup.
    pub chat_prefs: ChatPrefs,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            socket_label: String::new(),
            cache_label: None,
            poll_interval: POLL_INTERVAL,
            debounce: DEBOUNCE,
            pairing_unavailable: None,
            clock: Clock::system(),
            chat_prefs: ChatPrefs::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Route {
    Plans,
    Detail(PlanId),
    Task {
        plan_id: PlanId,
        task_id: TaskId,
    },
    Run {
        plan_id: PlanId,
        run_id: Option<RunId>,
    },
    Search,
    Settings,
    /// The chat list; on a wide layout it also shows the selected conversation.
    Chats,
    /// One conversation (the chat on the app's conversation screen, or a new one) over the list.
    Chat,
}

impl Route {
    /// The plan whose detail screen this route reads from.
    const fn detail_plan(&self) -> Option<PlanId> {
        match self {
            Self::Detail(plan_id) | Self::Task { plan_id, .. } => Some(*plan_id),
            _ => None,
        }
    }

    const fn tab(&self) -> Tab {
        match self {
            Self::Plans | Self::Detail(_) | Self::Task { .. } | Self::Run { .. } => Tab::Plans,
            Self::Search => Tab::Search,
            Self::Settings => Tab::Settings,
            Self::Chats | Self::Chat => Tab::Chats,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Link {
    Connecting,
    Online,
    Offline(String),
}

/// The connection, ready to draw. Every screen's `stale` and disabled write intents follow it.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnectionView {
    pub status: ConnectionStatus,
    pub online: bool,
    /// "Connecting…", "Connected" or "Offline: showing the last known state".
    pub label: String,
    pub tone: Tone,
    /// Why the daemon is unreachable.
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionStatus {
    Connecting,
    Online,
    Offline,
}

/// The current screen's view.
#[derive(Clone, Debug, PartialEq)]
pub enum ScreenView {
    Plans {
        view: PlansView,
    },
    PlanDetail {
        view: PlanDetailView,
    },
    TaskDetail {
        view: TaskDetailView,
    },
    Run {
        view: RunView,
    },
    Search {
        view: SearchView,
    },
    Settings {
        view: SettingsView,
    },
    /// The chat list, with the selected conversation beside it on a wide layout (a compact one
    /// draws only the list).
    ChatList {
        view: ChatListView,
        selected: Option<ChatView>,
    },
    /// One conversation; `list` is the sidebar for a wide layout to keep beside it.
    Chat {
        view: ChatView,
        list: ChatListView,
    },
}

/// The whole app, ready to draw: render [`AppView::screen`] under a navigation bar showing
/// `title` (and a back button when `can_go_back`), a tab bar with `tab` selected, and a
/// connection indicator from `connection`.
#[derive(Clone, Debug, PartialEq)]
pub struct AppView {
    pub screen: ScreenView,
    /// The navigation bar's title.
    pub title: String,
    /// The selected tab.
    pub tab: Tab,
    /// `Intent::Back` does something.
    pub can_go_back: bool,
    pub connection: ConnectionView,
}

/// The app model.
#[derive(Debug)]
pub struct App {
    config: AppConfig,
    link: Link,
    stack: Vec<Route>,
    plans: PlansScreen,
    detail: Option<PlanDetailScreen>,
    run: Option<RunScreen>,
    search: SearchScreen,
    settings: SettingsScreen,
    chat_list: ChatListScreen,
    conversation: Option<ConversationScreen>,
    composer: ComposerScreen,
    /// Counts the conversations opened, so a late answer for an earlier one is never applied.
    conversation_epoch: u64,
    /// The newest status event seen: where the stream resumes.
    cursor: Option<i64>,
    cache: CacheData,
}

impl App {
    /// A new app, optionally restoring the offline `cache`. It starts connecting: the driver
    /// reports the connection.
    #[must_use]
    pub fn new(config: AppConfig, cache: Option<CacheData>, now_ms: i64) -> Self {
        let cache = cache.unwrap_or(CacheData {
            version: cache::VERSION,
            ..CacheData::default()
        });
        let mut plans = PlansScreen::new();
        plans.restore(cache.plans.clone());
        let mut settings =
            SettingsScreen::new(config.socket_label.clone(), config.cache_label.clone());
        settings.set_cache_saved_at((cache.saved_at > 0).then_some(cache.saved_at));
        settings.set_pairing_unavailable(config.pairing_unavailable.clone());
        settings.set_poll(config.poll_interval);
        Self {
            search: SearchScreen::new(config.debounce),
            cursor: cache.usable_cursor(now_ms),
            chat_list: ChatListScreen::new(config.clock.clone()),
            conversation: None,
            composer: ComposerScreen::new(config.chat_prefs.clone()),
            conversation_epoch: 0,
            config,
            link: Link::Connecting,
            stack: vec![Route::Plans],
            plans,
            detail: None,
            run: None,
            settings,
            cache,
        }
    }

    /// The offline cache as it should be written now.
    pub fn snapshot(&mut self, now_ms: i64) -> CacheData {
        self.remember();
        self.cache.version = cache::VERSION;
        self.cache.saved_at = now_ms;
        self.cache.cursor = self.cursor;
        self.cache.plans = self.plans.snapshot();
        self.settings.set_cache_saved_at(Some(now_ms));
        self.cache.clone()
    }

    fn remember(&mut self) {
        fn upsert<T>(list: &mut Vec<T>, item: T, same: impl Fn(&T) -> bool) {
            list.retain(|existing| !same(existing));
            list.insert(0, item);
            list.truncate(cache::MAX_PLANS);
        }
        if let Some(snapshot) = self.detail.as_ref().and_then(PlanDetailScreen::snapshot) {
            let id = snapshot.plan.id;
            upsert(&mut self.cache.details, snapshot, |s| s.plan.id == id);
        }
        if let Some(snapshot) = self.run.as_ref().and_then(RunScreen::snapshot) {
            let id = snapshot.plan_id;
            upsert(&mut self.cache.runs, snapshot, |s| s.plan_id == id);
        }
    }

    fn online(&self) -> bool {
        self.link == Link::Online
    }

    fn set_online(&mut self, online: bool) {
        self.plans.set_online(online);
        if let Some(detail) = &mut self.detail {
            detail.set_online(online);
        }
        if let Some(run) = &mut self.run {
            run.set_online(online);
        }
        self.search.set_online(online);
        self.settings.set_online(online);
        self.chat_list.set_online(online);
        self.composer.set_online(online);
        if let Some(conversation) = &mut self.conversation {
            conversation.set_online(online);
        }
    }

    /// Apply an event and return the effects it calls for.
    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = match event {
            Event::Intent(intent) => self.intent(intent),
            Event::Plans(event) => self.plans.update(event),
            Event::Detail(event) => self
                .detail
                .as_mut()
                .map_or_else(Vec::new, |d| d.update(event)),
            Event::Run(event) => self.run.as_mut().map_or_else(Vec::new, |r| r.update(event)),
            Event::Search(event) => {
                let effects = self.search.update(event);
                self.settings.set_search_mode(self.search.last_mode());
                effects
            }
            Event::Settings(event) => self.settings.update(event),
            Event::ChatList(event) => self.chat_list.update(event),
            Event::Conversation(event) => self.conversation_event(event),
            Event::Composer(event) => self.composer.update(event),
            Event::ChatSendFinished { token, result } => self.chat_send_finished(token, result),
            Event::RunStarted { plan_id, run } => self.run_started(plan_id, run),
            Event::StartFailed { plan_id, failure } => self.for_plan(
                plan_id,
                |d| {
                    d.update(detail::Event::StartFailed {
                        failure: failure.clone(),
                    })
                },
                |r| {
                    r.update(run_screen::Event::StartFailed {
                        failure: failure.clone(),
                    })
                },
            ),
            Event::CancelRequested { run } => {
                let mut effects = self.detail.as_mut().map_or_else(Vec::new, |d| {
                    d.update(detail::Event::CancelRequested { run: run.clone() })
                });
                effects.extend(self.run.as_mut().map_or_else(Vec::new, |r| {
                    r.update(run_screen::Event::CancelRequested { run })
                }));
                effects
            }
            Event::CancelFailed { plan_id, failure } => self.for_plan(
                plan_id,
                |d| {
                    d.update(detail::Event::CancelFailed {
                        failure: failure.clone(),
                    })
                },
                |r| {
                    r.update(run_screen::Event::CancelFailed {
                        failure: failure.clone(),
                    })
                },
            ),
            Event::Connection(ConnectionEvent::Connected) => {
                self.link = Link::Online;
                self.set_online(true);
                vec![Effect::Subscribe { since: self.cursor }]
            }
            Event::Connection(ConnectionEvent::Lost { reason }) => self.lost(reason),
            Event::StatusSubscribed => self.reload(),
            Event::StatusSubscribeFailed(failure) => match failure.kind {
                FailureKind::CursorTooOld => {
                    // The daemon no longer holds what we missed: forget the cursor and every
                    // cached detail, subscribe from now and reload.
                    self.cursor = None;
                    self.cache.details.clear();
                    self.cache.runs.clear();
                    vec![Effect::Subscribe { since: None }]
                }
                _ => self.lost(format!("Could not follow task updates: {failure}")),
            },
            Event::StatusChanged(change) => self.status_changed(&change),
            Event::StatusStreamEnded => {
                if self.online() {
                    self.lost("The daemon closed the connection".to_owned())
                } else {
                    Vec::new()
                }
            }
        };
        self.resolve_reload_plans(&mut effects);
        effects.dedup();
        effects
    }

    /// Turn a screen's [`Effect::ReloadPlans`] into the list's own first-page load, in its place:
    /// only the list knows its filter and which page load is current.
    fn resolve_reload_plans(&mut self, effects: &mut Vec<Effect>) {
        if let Some(at) = effects.iter().position(|e| *e == Effect::ReloadPlans) {
            effects.retain(|e| *e != Effect::ReloadPlans);
            let reload = self.plans.update(plans::Event::Refresh);
            effects.splice(at..at, reload);
        }
    }

    /// Run `detail` and `run` on the screens showing `plan_id`.
    fn for_plan(
        &mut self,
        plan_id: PlanId,
        detail: impl FnOnce(&mut PlanDetailScreen) -> Vec<Effect>,
        run: impl FnOnce(&mut RunScreen) -> Vec<Effect>,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        if let Some(d) = self.detail.as_mut().filter(|d| d.plan_id() == plan_id) {
            effects.extend(detail(d));
        }
        if let Some(r) = self.run.as_mut().filter(|r| r.plan_id() == plan_id) {
            effects.extend(run(r));
        }
        effects
    }

    fn lost(&mut self, reason: String) -> Vec<Effect> {
        let was_offline = matches!(self.link, Link::Offline(_));
        self.link = Link::Offline(reason);
        self.set_online(false);
        if was_offline {
            Vec::new()
        } else {
            vec![Effect::Reconnect]
        }
    }

    /// Everything on screen is read again: after (re)connecting, once the stream is up, so
    /// nothing changes unseen between the snapshot and the first event.
    fn reload(&mut self) -> Vec<Effect> {
        let mut effects = self.plans.update(plans::Event::Refresh);
        if let Some(detail) = self
            .detail
            .as_mut()
            .filter(|d| in_stack(&self.stack, |r| r.detail_plan() == Some(d.plan_id())))
        {
            effects.extend(detail.update(detail::Event::Refresh));
        }
        if let Some(run) = self.run.as_mut().filter(|r| {
            in_stack(
                &self.stack,
                |route| matches!(route, Route::Run { plan_id, .. } if *plan_id == r.plan_id()),
            )
        }) {
            effects.extend(run.update(run_screen::Event::Refresh));
        }
        effects.extend(self.search.update(search::Event::Refresh));
        if self.stack.last() == Some(&Route::Settings) {
            effects.extend(self.settings.update(settings::Event::Refresh));
        }
        if self.chat_list.is_open() {
            effects.extend(self.chat_list.update(chat_list::Event::Refresh));
            effects.extend(self.composer.update(composer::Event::LoadSetup));
            if let Some(conversation) = &mut self.conversation {
                effects.extend(conversation.update(conversation::Event::Refresh));
            }
        }
        effects
    }

    fn conversation_event(&mut self, event: conversation::Event) -> Vec<Effect> {
        let loaded_chat = match &event {
            conversation::Event::Loaded {
                chat: Some(item), ..
            } => Some(item.chat.clone()),
            _ => None,
        };
        let mut effects = self
            .conversation
            .as_mut()
            .map_or_else(Vec::new, |c| c.update(event));
        if let Some(chat) = loaded_chat
            && self
                .conversation
                .as_ref()
                .and_then(ConversationScreen::chat_id)
                == Some(chat.id)
        {
            effects.extend(self.composer.update(composer::Event::ChatLoaded(chat)));
        }
        effects
    }

    fn chat_send_finished(
        &mut self,
        token: u64,
        result: Result<ChatSent, ClientFailure>,
    ) -> Vec<Effect> {
        let mine = self.composer.owns(token);
        let mut effects = Vec::new();
        match result {
            Ok(sent) => {
                let running = !sent.queued;
                self.chat_list.upsert_chat(sent.chat.clone(), running);
                let applies = self.conversation.as_ref().is_some_and(|c| {
                    c.chat_id() == Some(sent.chat.id) || (c.chat_id().is_none() && mine)
                });
                if mine {
                    effects.extend(self.composer.update(composer::Event::Sent {
                        token,
                        chat: sent.chat.clone(),
                    }));
                }
                if applies && let Some(conversation) = &mut self.conversation {
                    effects.extend(conversation.update(conversation::Event::Sent { sent }));
                }
            }
            Err(failure) => {
                if mine {
                    effects.extend(
                        self.composer
                            .update(composer::Event::SendFailed { token, failure }),
                    );
                } else if token == RETRY_TOKEN
                    && let Some(conversation) = &mut self.conversation
                {
                    effects.extend(conversation.update(conversation::Event::ActionFailed {
                        message: Some(failure.message),
                    }));
                }
            }
        }
        effects
    }

    /// Show the conversation for `chat_id` (`None`: a new chat), unless it is the one showing.
    fn show_conversation(&mut self, chat_id: Option<ChatId>) -> Vec<Effect> {
        if self
            .conversation
            .as_ref()
            .is_some_and(|c| c.chat_id() == chat_id)
        {
            return Vec::new();
        }
        let known = chat_id.and_then(|id| self.chat_list.chat(id)).cloned();
        self.conversation_epoch += 1;
        let mut conversation =
            ConversationScreen::new(chat_id, known.as_ref()).with_epoch(self.conversation_epoch);
        conversation.set_online(self.online());
        let mut effects = self.composer.update(composer::Event::Opened {
            chat_id,
            chat: known.map(|item| item.chat),
        });
        effects.extend(conversation.update(conversation::Event::Opened));
        self.conversation = Some(conversation);
        effects.extend(self.composer.update(composer::Event::LoadSetup));
        effects
    }

    fn open_chat(&mut self, chat_id: Option<String>, push: bool) -> Vec<Effect> {
        let chat_id = match chat_id.map(|id| id.parse::<ChatId>()).transpose() {
            Ok(chat_id) => chat_id,
            Err(_) => return Vec::new(),
        };
        let mut effects = self.show_conversation(chat_id);
        match self.stack.last() {
            Some(Route::Chat) => {}
            Some(Route::Chats) if push => self.stack.push(Route::Chat),
            Some(Route::Chats) => {}
            _ => {
                self.stack = if push {
                    vec![Route::Chats, Route::Chat]
                } else {
                    vec![Route::Chats]
                };
                effects.extend(self.chat_list.update(chat_list::Event::Opened));
            }
        }
        effects
    }

    fn status_changed(&mut self, change: &TaskStatusChanged) -> Vec<Effect> {
        self.cursor = Some(
            self.cursor
                .map_or(change.event_id, |c| c.max(change.event_id)),
        );
        self.plans.update(plans::Event::TaskStatus {
            plan_id: change.plan_id,
            task_id: change.task_id,
            status: change.status,
        });
        if let Some(detail) = &mut self.detail {
            detail.update(detail::Event::TaskStatus {
                plan_id: change.plan_id,
                task_id: change.task_id,
                status: change.status,
            });
        }
        if let Some(run) = &mut self.run {
            run.update(run_screen::Event::TaskStatusChanged {
                plan_id: change.plan_id,
                task_id: change.task_id,
                status: change.status,
            });
        }
        vec![Effect::Persist]
    }

    fn run_started(&mut self, plan_id: PlanId, run: PlanRun) -> Vec<Effect> {
        let from_detail = matches!(self.stack.last(), Some(Route::Detail(id)) if *id == plan_id);
        let mut effects = self.for_plan(
            plan_id,
            |d| d.update(detail::Event::RunStarted { run: run.clone() }),
            |r| r.update(run_screen::Event::RunStarted { run: run.clone() }),
        );
        if from_detail {
            // Starting from the detail takes you to the live run.
            self.stack.push(Route::Run {
                plan_id,
                run_id: Some(run.id),
            });
            effects.extend(self.enter());
            if let Some(screen) = self.run.as_mut() {
                effects.extend(screen.update(run_screen::Event::RunStarted { run }));
            }
        }
        effects
    }

    fn intent(&mut self, intent: Intent) -> Vec<Effect> {
        match intent {
            Intent::OpenTab { tab } => {
                self.stack = vec![match tab {
                    Tab::Plans => Route::Plans,
                    Tab::Search => Route::Search,
                    Tab::Settings => Route::Settings,
                    Tab::Chats => Route::Chats,
                }];
                self.enter()
            }
            Intent::OpenPlan { plan_id } => match plan_id.parse() {
                Ok(plan_id) => {
                    self.stack.push(Route::Detail(plan_id));
                    self.enter()
                }
                Err(_) => Vec::new(),
            },
            Intent::OpenTask { plan_id, task_id } => {
                let (Ok(plan_id), Ok(task_id)) = (plan_id.parse(), task_id.parse()) else {
                    return Vec::new();
                };
                let route = Route::Task { plan_id, task_id };
                match self.stack.last() {
                    Some(Route::Task { plan_id: on, .. }) if *on == plan_id => {
                        // Stepping along the plan: no reload, the plan is already on hand.
                        if let Some(top) = self.stack.last_mut() {
                            *top = route;
                        }
                        Vec::new()
                    }
                    _ => {
                        self.stack.push(route);
                        self.enter()
                    }
                }
            }
            Intent::OpenRun { plan_id, run_id } => {
                let Ok(plan_id) = plan_id.parse() else {
                    return Vec::new();
                };
                let run_id = run_id.and_then(|id| id.parse().ok());
                self.stack.push(Route::Run { plan_id, run_id });
                self.enter()
            }
            Intent::Back => {
                if self.stack.len() > 1 {
                    self.stack.pop();
                    self.enter()
                } else {
                    Vec::new()
                }
            }
            Intent::Refresh => match self.stack.last().cloned() {
                Some(Route::Plans) => self.plans.update(plans::Event::Refresh),
                Some(Route::Detail(_) | Route::Task { .. }) => self
                    .detail
                    .as_mut()
                    .map_or_else(Vec::new, |d| d.update(detail::Event::Refresh)),
                Some(Route::Run { .. }) => self
                    .run
                    .as_mut()
                    .map_or_else(Vec::new, |r| r.update(run_screen::Event::Refresh)),
                Some(Route::Search) => self.search.update(search::Event::Refresh),
                Some(Route::Settings) => self.settings.update(settings::Event::Refresh),
                Some(Route::Chats) => self.chat_list.update(chat_list::Event::Refresh),
                Some(Route::Chat) => self
                    .conversation
                    .as_mut()
                    .map_or_else(Vec::new, |c| c.update(conversation::Event::Refresh)),
                None => Vec::new(),
            },
            Intent::SetPlanFilter { filter } => self.plans.update(plans::Event::SetFilter(filter)),
            Intent::LoadMorePlans => self.plans.update(plans::Event::LoadMore),
            Intent::StartRun => match self.stack.last() {
                Some(Route::Detail(_)) => self
                    .detail
                    .as_mut()
                    .map_or_else(Vec::new, |d| d.update(detail::Event::StartTapped)),
                Some(Route::Run { .. }) => self
                    .run
                    .as_mut()
                    .map_or_else(Vec::new, |r| r.update(run_screen::Event::StartTapped)),
                _ => Vec::new(),
            },
            Intent::CancelRun => match self.stack.last() {
                Some(Route::Detail(_)) => self
                    .detail
                    .as_mut()
                    .map_or_else(Vec::new, |d| d.update(detail::Event::CancelTapped)),
                Some(Route::Run { .. }) => self
                    .run
                    .as_mut()
                    .map_or_else(Vec::new, |r| r.update(run_screen::Event::CancelTapped)),
                _ => Vec::new(),
            },
            Intent::SetQuery { query } => {
                self.update(Event::Search(search::Event::QueryChanged(query)))
            }
            Intent::SubmitQuery => self.update(Event::Search(search::Event::Submit)),
            Intent::StartPairing => self.settings.update(settings::Event::PairTapped),
            Intent::DismissPairing => self.settings.update(settings::Event::DismissPairing),
            Intent::SetPhoneAccess { enabled } => self
                .settings
                .update(settings::Event::PhoneAccessTapped { enabled }),
            Intent::SetPhoneAddresses { bind, advertise } => self
                .settings
                .update(settings::Event::PhoneAddressesTapped { bind, advertise }),
            Intent::RevokeDevice { device_id } => match device_id.parse() {
                Ok(device_id) => self
                    .settings
                    .update(settings::Event::RevokeTapped { device_id }),
                Err(_) => Vec::new(),
            },
            Intent::OpenChat { chat_id } => self.open_chat(chat_id, true),
            Intent::SelectChat { chat_id } => self.open_chat(chat_id, false),
            Intent::RenameChat { chat_id, title } => match chat_id.parse() {
                Ok(chat_id) => self
                    .chat_list
                    .update(chat_list::Event::RenameTapped { chat_id, title }),
                Err(_) => Vec::new(),
            },
            Intent::PinChat { chat_id, pinned } => match chat_id.parse() {
                Ok(chat_id) => self
                    .chat_list
                    .update(chat_list::Event::PinTapped { chat_id, pinned }),
                Err(_) => Vec::new(),
            },
            Intent::DeleteChat { chat_id } => match chat_id.parse() {
                Ok(chat_id) => self
                    .chat_list
                    .update(chat_list::Event::DeleteTapped { chat_id }),
                Err(_) => Vec::new(),
            },
            Intent::UndoDeleteChat => self.chat_list.update(chat_list::Event::UndoTapped),
            Intent::LoadMoreChats => self.chat_list.update(chat_list::Event::LoadMore),
            Intent::SetUtcOffset { seconds } => self
                .chat_list
                .update(chat_list::Event::SetUtcOffset(seconds)),
            Intent::StopChat => self.conversation_intent(conversation::Event::StopTapped),
            Intent::LoadEarlierTurns => self.conversation_intent(conversation::Event::LoadEarlier),
            Intent::EditQueuedTurn { turn_id, prompt } => match turn_id.parse::<ChatTurnId>() {
                Ok(turn_id) => self
                    .conversation_intent(conversation::Event::QueueEditTapped { turn_id, prompt }),
                Err(_) => Vec::new(),
            },
            Intent::RemoveQueuedTurn { turn_id } => match turn_id.parse::<ChatTurnId>() {
                Ok(turn_id) => {
                    self.conversation_intent(conversation::Event::QueueRemoveTapped { turn_id })
                }
                Err(_) => Vec::new(),
            },
            Intent::SendQueuedTurnNow { turn_id } => match turn_id.parse::<ChatTurnId>() {
                Ok(turn_id) => {
                    self.conversation_intent(conversation::Event::QueueSendNowTapped { turn_id })
                }
                Err(_) => Vec::new(),
            },
            Intent::RetryTurn { turn_id } => match turn_id.parse::<ChatTurnId>() {
                Ok(turn_id) => {
                    self.conversation_intent(conversation::Event::RetryTapped { turn_id })
                }
                Err(_) => Vec::new(),
            },
            Intent::SetChatDraft { text } => {
                self.composer.update(composer::Event::DraftChanged(text))
            }
            Intent::SetChatModel { model } => {
                self.composer.update(composer::Event::ModelSelected(model))
            }
            Intent::SetChatEffort { effort } => self
                .composer
                .update(composer::Event::EffortSelected(effort)),
            Intent::SetChatAccess { access } => self
                .composer
                .update(composer::Event::AccessSelected(access)),
            Intent::ToggleChatTarget { checkout_id } => match checkout_id.parse::<CheckoutId>() {
                Ok(id) => self.composer.update(composer::Event::TargetToggled(id)),
                Err(_) => Vec::new(),
            },
            Intent::SetChatPrimaryTarget { checkout_id } => {
                match checkout_id.parse::<CheckoutId>() {
                    Ok(id) => self.composer.update(composer::Event::TargetMadeFirst(id)),
                    Err(_) => Vec::new(),
                }
            }
            Intent::SetChatRemember { remember } => self
                .composer
                .update(composer::Event::RememberChanged(remember)),
            Intent::SendChat => self.composer.update(composer::Event::SendTapped),
        }
    }

    fn conversation_intent(&mut self, event: conversation::Event) -> Vec<Effect> {
        self.conversation
            .as_mut()
            .map_or_else(Vec::new, |c| c.update(event))
    }

    /// The screen on top of the stack came into view: build it if needed and let it refresh.
    fn enter(&mut self) -> Vec<Effect> {
        match self.stack.last().cloned() {
            Some(Route::Plans) => self.plans.update(plans::Event::Opened),
            Some(Route::Detail(plan_id) | Route::Task { plan_id, .. }) => {
                if self.detail.as_ref().map(PlanDetailScreen::plan_id) != Some(plan_id) {
                    self.remember();
                    let mut screen = PlanDetailScreen::new(plan_id);
                    if let Some(snapshot) = self.cache.details.iter().find(|s| s.plan.id == plan_id)
                    {
                        screen.restore(snapshot.clone());
                    }
                    screen.set_online(self.online());
                    self.detail = Some(screen);
                }
                self.detail
                    .as_mut()
                    .map_or_else(Vec::new, |d| d.update(detail::Event::Opened))
            }
            Some(Route::Run { plan_id, run_id }) => {
                let same = self
                    .run
                    .as_ref()
                    .is_some_and(|r| r.plan_id() == plan_id && r.requested_run() == run_id);
                if !same {
                    self.remember();
                    let mut screen = RunScreen::new(plan_id, run_id, self.config.poll_interval);
                    if let Some(snapshot) = self.cache.runs.iter().find(|s| {
                        s.plan_id == plan_id
                            && run_id.is_none_or(|id| s.run.as_ref().is_some_and(|r| r.id == id))
                    }) {
                        screen.restore(snapshot.clone());
                    }
                    screen.set_online(self.online());
                    self.run = Some(screen);
                }
                self.run
                    .as_mut()
                    .map_or_else(Vec::new, |r| r.update(run_screen::Event::Refresh))
            }
            Some(Route::Search) => Vec::new(),
            Some(Route::Settings) => self.settings.update(settings::Event::Opened),
            Some(Route::Chats) => {
                let mut effects = self.chat_list.update(chat_list::Event::Opened);
                effects.extend(self.composer.update(composer::Event::LoadSetup));
                effects
            }
            Some(Route::Chat) => {
                if self.conversation.is_none() {
                    self.show_conversation(None)
                } else {
                    Vec::new()
                }
            }
            None => Vec::new(),
        }
    }

    fn connection_view(&self) -> ConnectionView {
        match &self.link {
            Link::Connecting => ConnectionView {
                status: ConnectionStatus::Connecting,
                online: false,
                label: "Connecting…".to_owned(),
                tone: Tone::Neutral,
                detail: None,
            },
            Link::Online => ConnectionView {
                status: ConnectionStatus::Online,
                online: true,
                label: "Connected".to_owned(),
                tone: Tone::Success,
                detail: None,
            },
            Link::Offline(reason) => ConnectionView {
                status: ConnectionStatus::Offline,
                online: false,
                label: "Offline: showing the last known state".to_owned(),
                tone: Tone::Warning,
                detail: Some(reason.clone()),
            },
        }
    }

    fn selected_chat(&self) -> Option<ChatId> {
        self.conversation
            .as_ref()
            .and_then(ConversationScreen::chat_id)
    }

    fn conversation_view(&self) -> Option<ChatView> {
        let conversation = self.conversation.as_ref()?;
        let title = conversation
            .chat_id()
            .and_then(|id| self.chat_list.chat(id))
            .map(|item| item.chat.title.as_str());
        Some(conversation.view(title, self.composer.view(conversation.has_open_turn())))
    }

    /// The app as a UI should draw it.
    #[must_use]
    pub fn view(&self) -> AppView {
        let connection = self.connection_view();
        let route = self.stack.last().cloned().unwrap_or(Route::Plans);
        let (screen, title) = match &route {
            Route::Plans => (
                ScreenView::Plans {
                    view: self.plans.view(),
                },
                "Plans".to_owned(),
            ),
            Route::Detail(plan_id) => {
                let view = match self.detail.as_ref().filter(|d| d.plan_id() == *plan_id) {
                    Some(screen) => screen.view(),
                    None => PlanDetailScreen::new(*plan_id).view(),
                };
                let title = view.title.clone();
                (ScreenView::PlanDetail { view }, title)
            }
            Route::Task { plan_id, task_id } => {
                let view = match self.detail.as_ref().filter(|d| d.plan_id() == *plan_id) {
                    Some(screen) => task::view(screen, *task_id),
                    None => task::view(&PlanDetailScreen::new(*plan_id), *task_id),
                };
                let title = view.title.clone();
                (ScreenView::TaskDetail { view }, title)
            }
            Route::Run { plan_id, .. } => {
                let screen = self.run.as_ref().filter(|r| r.plan_id() == *plan_id);
                let view = screen.map_or_else(
                    || RunScreen::new(*plan_id, None, self.config.poll_interval).view(),
                    RunScreen::view,
                );
                (ScreenView::Run { view }, "Run".to_owned())
            }
            Route::Search => (
                ScreenView::Search {
                    view: self.search.view(),
                },
                "Search".to_owned(),
            ),
            Route::Settings => (
                ScreenView::Settings {
                    view: self.settings.view((
                        &connection.label,
                        connection.tone,
                        connection.detail.as_deref(),
                    )),
                },
                "Settings".to_owned(),
            ),
            Route::Chats => (
                ScreenView::ChatList {
                    view: self.chat_list.view(self.selected_chat()),
                    selected: self.conversation_view(),
                },
                "Chats".to_owned(),
            ),
            Route::Chat => {
                let view = self.conversation_view().unwrap_or_else(|| {
                    ConversationScreen::new(None, None).view(None, self.composer.view(false))
                });
                let title = view.title.clone();
                (
                    ScreenView::Chat {
                        view,
                        list: self.chat_list.view(self.selected_chat()),
                    },
                    title,
                )
            }
        };
        AppView {
            screen,
            title,
            tab: self.stack.first().map_or(Tab::Plans, Route::tab),
            can_go_back: self.stack.len() > 1,
            connection,
        }
    }
}

fn in_stack(stack: &[Route], pred: impl Fn(&Route) -> bool) -> bool {
    stack.iter().any(pred)
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{RunStatus, WorkStatus};

    use super::*;
    use crate::testing::{plan, run, task};

    fn app() -> App {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app
    }

    fn screen_name(app: &App) -> &'static str {
        match app.view().screen {
            ScreenView::Plans { .. } => "plans",
            ScreenView::PlanDetail { .. } => "detail",
            ScreenView::TaskDetail { .. } => "task",
            ScreenView::Run { .. } => "run",
            ScreenView::Search { .. } => "search",
            ScreenView::Settings { .. } => "settings",
            ScreenView::ChatList { .. } => "chats",
            ScreenView::Chat { .. } => "chat",
        }
    }

    fn intent(app: &mut App, intent: Intent) -> Vec<Effect> {
        app.update(Event::Intent(intent))
    }

    /// The plans list's page as the daemon would send it, answering the load of `generation`.
    fn plans_loaded(
        generation: u64,
        more: bool,
        items: Vec<plans::PlanSnapshot>,
        next: Option<ot_client::Cursor>,
    ) -> Event {
        let mut counts: Vec<(WorkStatus, u32)> = Vec::new();
        for item in &items {
            match counts.iter_mut().find(|(s, _)| *s == item.plan.status) {
                Some((_, n)) => *n += 1,
                None => counts.push((item.plan.status, 1)),
            }
        }
        Event::Plans(plans::Event::Loaded {
            generation,
            more,
            page: ot_client::PlanPage {
                page: ot_client::Page { items, next },
                counts,
            },
        })
    }

    #[test]
    fn load_more_pages_the_list_and_a_finished_run_reloads_its_first_page() {
        let mut app = app();
        let [newer, older] = [2, 1].map(|created| plans::PlanSnapshot {
            plan: plan("p", WorkStatus::Pending, created),
            tasks: Vec::new(),
        });
        let next = ot_client::Cursor::new(newer.plan.created_at, newer.plan.id);
        app.update(plans_loaded(0, false, vec![newer], Some(next.clone())));
        assert!(matches!(&app.view().screen, ScreenView::Plans { view } if view.can_load_more));
        assert_eq!(
            intent(&mut app, Intent::LoadMorePlans),
            [Effect::LoadPlans {
                filter: PlanFilter::All,
                after: Some(next),
                generation: 0,
            }]
        );
        app.update(plans_loaded(0, true, vec![older], None));
        assert!(
            matches!(&app.view().screen, ScreenView::Plans { view } if view.rows.len() == 2 && !view.has_more)
        );
        assert_eq!(intent(&mut app, Intent::LoadMorePlans), []);

        // A screen that asks for the plans to be reloaded gets the list's own first-page load.
        intent(
            &mut app,
            Intent::SetPlanFilter {
                filter: PlanFilter::Blocked,
            },
        );
        let mut effects = vec![Effect::Ping, Effect::ReloadPlans, Effect::ReloadPlans];
        app.resolve_reload_plans(&mut effects);
        assert_eq!(
            effects,
            [
                Effect::Ping,
                Effect::LoadPlans {
                    filter: PlanFilter::Blocked,
                    after: None,
                    generation: 2,
                }
            ]
        );
    }

    #[test]
    fn connecting_subscribes_from_the_cursor_and_the_stream_triggers_the_reload() {
        let mut app = App::new(AppConfig::default(), None, 0);
        assert_eq!(app.view().connection.status, ConnectionStatus::Connecting);
        assert_eq!(
            app.update(Event::Connection(ConnectionEvent::Connected)),
            [Effect::Subscribe { since: None }]
        );
        assert_eq!(
            app.update(Event::StatusSubscribed),
            [Effect::LoadPlans {
                filter: PlanFilter::All,
                after: None,
                generation: 1,
            }]
        );
    }

    #[test]
    fn navigation_pushes_pops_and_switches_tabs() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        assert_eq!(screen_name(&app), "plans");
        assert!(!app.view().can_go_back);

        let effects = intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
        );
        assert_eq!(effects, [Effect::LoadPlan { plan_id }]);
        assert_eq!(screen_name(&app), "detail");
        assert!(app.view().can_go_back);

        let effects = intent(
            &mut app,
            Intent::OpenRun {
                plan_id: plan_id.to_string(),
                run_id: None,
            },
        );
        assert_eq!(effects, [Effect::LoadRun { plan_id }]);
        assert_eq!(screen_name(&app), "run");

        intent(&mut app, Intent::Back);
        assert_eq!(screen_name(&app), "detail");
        intent(&mut app, Intent::Back);
        assert_eq!(screen_name(&app), "plans");
        assert!(
            intent(&mut app, Intent::Back).is_empty(),
            "nothing to pop at the root"
        );

        intent(&mut app, Intent::OpenTab { tab: Tab::Search });
        assert_eq!((screen_name(&app), app.view().tab), ("search", Tab::Search));
        // A plan opened from a search hit keeps the search tab selected, and Back returns to it.
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
        );
        assert_eq!((screen_name(&app), app.view().tab), ("detail", Tab::Search));
        intent(&mut app, Intent::Back);
        assert_eq!(screen_name(&app), "search");
        assert_eq!(
            intent(&mut app, Intent::OpenTab { tab: Tab::Settings }),
            [
                Effect::Ping,
                Effect::LoadDevices {
                    delay: Duration::ZERO,
                    generation: 0
                },
                Effect::LoadPhoneAccess
            ]
        );
        assert!(
            intent(
                &mut app,
                Intent::OpenPlan {
                    plan_id: "junk".to_owned()
                }
            )
            .is_empty()
        );
        assert_eq!(
            screen_name(&app),
            "settings",
            "an id that does not parse is ignored"
        );
    }

    #[test]
    fn a_task_opens_from_its_plan_steps_along_it_and_backs_out_to_the_plan() {
        let mut app = app();
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let tasks = [
            task(p.id, 1, WorkStatus::Completed),
            task(p.id, 2, WorkStatus::Pending),
        ];
        let open_task = |t: &ot_client::domain::Task| Intent::OpenTask {
            plan_id: p.id.to_string(),
            task_id: t.id.to_string(),
        };
        intent(
            &mut app,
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

        assert_eq!(
            intent(&mut app, open_task(&tasks[0])),
            [Effect::LoadPlan { plan_id: p.id }],
            "opening refreshes the plan it reads from"
        );
        let view = app.view();
        assert_eq!((screen_name(&app), view.tab), ("task", Tab::Plans));
        assert_eq!(view.title, "task 1");
        let ScreenView::TaskDetail { view: shown } = view.screen else {
            panic!("expected the task screen");
        };
        assert_eq!(shown.next_task_id, Some(tasks[1].id.to_string()));

        assert_eq!(
            intent(&mut app, open_task(&tasks[1])),
            [],
            "the next task of the same plan needs no reload"
        );
        assert_eq!(app.view().title, "task 2");
        assert_eq!(
            intent(&mut app, Intent::Refresh),
            [Effect::LoadPlan { plan_id: p.id }]
        );
        intent(&mut app, Intent::Back);
        assert_eq!(screen_name(&app), "detail", "stepping replaced, not pushed");

        assert!(
            intent(
                &mut app,
                Intent::OpenTask {
                    plan_id: p.id.to_string(),
                    task_id: "junk".to_owned(),
                }
            )
            .is_empty()
        );
        assert_eq!(
            screen_name(&app),
            "detail",
            "an id that does not parse is ignored"
        );
    }

    #[test]
    fn a_task_opened_away_from_its_plan_loads_the_plan_and_follows_status() {
        let mut app = app();
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let t = task(p.id, 1, WorkStatus::Pending);
        intent(&mut app, Intent::OpenTab { tab: Tab::Search });
        assert_eq!(
            intent(
                &mut app,
                Intent::OpenTask {
                    plan_id: p.id.to_string(),
                    task_id: t.id.to_string(),
                }
            ),
            [Effect::LoadPlan { plan_id: p.id }]
        );
        assert_eq!(app.view().title, "Loading…");
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id: p.id,
            plan: Some(p.clone()),
            tasks: vec![t.clone()],
            runs: Vec::new(),
        }));
        app.update(Event::StatusChanged(TaskStatusChanged {
            event_id: 1,
            task_id: t.id,
            plan_id: p.id,
            status: WorkStatus::InProgress,
            at: ot_client::domain::UnixMillis(0),
        }));
        let view = app.view();
        assert_eq!(view.tab, Tab::Search);
        assert!(matches!(&view.screen, ScreenView::TaskDetail { view } if view.is_active));
        intent(&mut app, Intent::Back);
        assert_eq!(screen_name(&app), "search");
    }

    #[test]
    fn losing_the_connection_marks_everything_stale_once_and_reconnects() {
        let mut app = app();
        let lost = || {
            Event::Connection(ConnectionEvent::Lost {
                reason: "gone".to_owned(),
            })
        };
        assert_eq!(app.update(lost()), [Effect::Reconnect]);
        assert_eq!(
            app.update(lost()),
            [],
            "already offline: one reconnect loop is enough"
        );
        let view = app.view();
        assert_eq!(view.connection.status, ConnectionStatus::Offline);
        assert_eq!(view.connection.detail.as_deref(), Some("gone"));
        assert!(matches!(&view.screen, ScreenView::Plans { view } if view.stale));
        // A stream that ends while offline changes nothing.
        assert_eq!(app.update(Event::StatusStreamEnded), []);
    }

    #[test]
    fn starting_from_the_detail_opens_the_new_run() {
        let mut app = app();
        let p = plan("Spikes", WorkStatus::Pending, 1);
        let t = task(p.id, 1, WorkStatus::Pending);
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: p.id.to_string(),
            },
        );
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id: p.id,
            plan: Some(p.clone()),
            tasks: vec![t],
            runs: Vec::new(),
        }));
        assert_eq!(
            intent(&mut app, Intent::StartRun),
            [Effect::StartRun { plan_id: p.id }]
        );
        let started = run(p.id, RunStatus::InProgress);
        let effects = app.update(Event::RunStarted {
            plan_id: p.id,
            run: started.clone(),
        });
        assert_eq!(screen_name(&app), "run");
        assert!(effects.contains(&Effect::LoadRun { plan_id: p.id }));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::PollOutput { run_id, .. } if *run_id == started.id))
        );
    }

    #[test]
    fn a_status_event_moves_every_screen_and_the_cursor_only_forward() {
        let mut app = app();
        let p = plan("Spikes", WorkStatus::Pending, 1);
        let t = task(p.id, 1, WorkStatus::Pending);
        app.update(plans_loaded(
            0,
            false,
            vec![plans::PlanSnapshot {
                plan: p.clone(),
                tasks: vec![(t.id, t.status)],
            }],
            None,
        ));
        let change = |event_id, status| {
            Event::StatusChanged(TaskStatusChanged {
                event_id,
                task_id: t.id,
                plan_id: p.id,
                status,
                at: ot_client::domain::UnixMillis(0),
            })
        };
        app.update(change(7, WorkStatus::Completed));
        app.update(change(3, WorkStatus::Completed));
        assert_eq!(app.snapshot(1).cursor, Some(7));
        assert!(matches!(&app.view().screen, ScreenView::Plans { view } if view.rows[0].done == 1));
    }

    #[test]
    fn the_cache_round_trips_through_a_new_app_and_a_stale_one_drops_its_cursor() {
        let mut first = app();
        let p = plan("Spikes", WorkStatus::Pending, 1);
        first.update(plans_loaded(
            0,
            false,
            vec![plans::PlanSnapshot {
                plan: p,
                tasks: Vec::new(),
            }],
            None,
        ));
        first.update(Event::StatusChanged(TaskStatusChanged {
            event_id: 4,
            task_id: ot_client::domain::TaskId::new_v7(),
            plan_id: PlanId::new_v7(),
            status: WorkStatus::Completed,
            at: ot_client::domain::UnixMillis(0),
        }));
        let saved = first.snapshot(1_000);

        let mut second = App::new(AppConfig::default(), Some(saved.clone()), 2_000);
        assert!(
            matches!(&second.view().screen, ScreenView::Plans { view } if view.stale && view.total == 1)
        );
        assert_eq!(
            second.update(Event::Connection(ConnectionEvent::Connected)),
            [Effect::Subscribe { since: Some(4) }]
        );
        let mut old = App::new(
            AppConfig::default(),
            Some(saved),
            1_000 + cache::CURSOR_MAX_AGE_MS + 1,
        );
        assert_eq!(
            old.update(Event::Connection(ConnectionEvent::Connected)),
            [Effect::Subscribe { since: None }]
        );
    }

    #[test]
    fn chats_open_beside_the_list_or_pushed_over_it() {
        let mut app = app();
        let effects = intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadChats { .. }))
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::SubscribeChatList { .. }))
        );
        assert!(effects.contains(&Effect::LoadChatSetup));
        assert_eq!(screen_name(&app), "chats");
        assert_eq!(app.view().tab, Tab::Chats);
        assert!(matches!(
            &app.view().screen,
            ScreenView::ChatList { selected: None, .. }
        ));

        // A new chat beside the list: the route stays, the view carries the conversation.
        let effects = intent(&mut app, Intent::SelectChat { chat_id: None });
        assert!(effects.contains(&Effect::UnsubscribeChat));
        assert_eq!(screen_name(&app), "chats");
        assert!(matches!(
            &app.view().screen,
            ScreenView::ChatList { selected: Some(chat), .. } if chat.is_new
        ));

        // The same chat pushed over the list (compact): Back returns to the list, keeping it.
        intent(&mut app, Intent::OpenChat { chat_id: None });
        assert_eq!(screen_name(&app), "chat");
        assert!(app.view().can_go_back);
        assert_eq!(app.view().title, "New chat");
        assert_eq!(app.view().tab, Tab::Chats);
        intent(&mut app, Intent::Back);
        assert_eq!(screen_name(&app), "chats");

        // An id that is not a chat's does nothing.
        assert_eq!(
            intent(
                &mut app,
                Intent::OpenChat {
                    chat_id: Some("nope".to_owned())
                }
            ),
            []
        );
        assert_eq!(screen_name(&app), "chats");

        // Another tab drops the stack; coming back finds the conversation still there.
        intent(&mut app, Intent::OpenTab { tab: Tab::Search });
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        assert!(matches!(
            &app.view().screen,
            ScreenView::ChatList {
                selected: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn opening_a_chat_loads_its_turns_and_a_late_answer_for_another_chat_is_ignored() {
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let first = ot_client::domain::ChatId::new_v7();
        let second = ot_client::domain::ChatId::new_v7();
        let effects = intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(first.to_string()),
            },
        );
        let Some(Effect::LoadConversation {
            generation: stale, ..
        }) = effects
            .iter()
            .find(|e| matches!(e, Effect::LoadConversation { .. }))
            .cloned()
        else {
            panic!("expected a load, got {effects:?}");
        };
        intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(second.to_string()),
            },
        );
        let page = ot_client::ChatTurnsPage {
            turns: Vec::new(),
            earlier: None,
            last_event_id: 3,
        };
        let effects = app.update(Event::Conversation(conversation::Event::Loaded {
            generation: stale,
            before: None,
            chat: None,
            page,
        }));
        assert_eq!(
            effects,
            [],
            "the first chat's answer does not touch the second's screen"
        );
    }

    #[test]
    fn a_reconnect_reloads_an_open_chat_screen_and_its_stream() {
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(ot_client::domain::ChatId::new_v7().to_string()),
            },
        );
        app.update(Event::Connection(ConnectionEvent::Lost {
            reason: "gone".to_owned(),
        }));
        app.update(Event::Connection(ConnectionEvent::Connected));
        let effects = app.update(Event::StatusSubscribed);
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadChats { after: None, .. }))
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::SubscribeChatList { .. }))
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadConversation { before: None, .. }))
        );
        assert!(effects.contains(&Effect::LoadChatSetup));
    }
}
