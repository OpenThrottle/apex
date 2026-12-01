//! UI-framework-free screen models: typed events to state plus effects, tested headless.
//!
//! # How a UI consumes the app model
//!
//! Every screen is a plain state machine: `update(event)` returns the [`Effect`]s to perform, and
//! `view()` flattens the state into a view struct that a UI renders without deciding anything. The
//! screens are tied together by one [`App`] (navigation, connection, status-event cursor, offline
//! cache), and the [`driver`] runs it. A UI never touches an `App` directly:
//!
//! 1. Start it: [`driver::spawn`] with a [`driver::Source`] (`Daemon { socket }` or `Demo(..)`),
//!    [`driver::Options`] (a `cache_dir` for the offline cache) and a [`driver::ViewSink`]. Over
//!    UniFFI that is `AppHandle.daemon(..)` / `AppHandle.demo(..)` and an `AppViewListener`.
//! 2. Render: the sink gets an [`AppView`] whenever something changed, at most once per 16 ms
//!    frame, on a driver thread. Hop to the UI thread and replace the previous view; never
//!    mutate it. `AppView::screen` is one of [`ScreenView`]'s screens, `title`, `tab` and
//!    `can_go_back` drive the chrome, and `connection` is the indicator.
//! 3. Act: send an [`Intent`] (`Controller::intent`, or `AppHandle.send`). Intents carry the string
//!    ids the views carry; the model decides what they mean and whether they are allowed. A button
//!    is enabled by the view's `can_*` flag and, when it is not, the sibling `*_disabled_reason`
//!    says why: show it.
//!
//! Views never need a client-side cache of their own: while the daemon is unreachable every view
//! has `stale: true`, keeps showing the last loaded data, and write intents are disabled with
//! [`OFFLINE_REASON`] (ADR-16). The screen models are:
//!
//! | Screen | Model | View |
//! | --- | --- | --- |
//! | plans list | [`plans::PlansScreen`] | [`PlansView`] |
//! | plan detail | [`detail::PlanDetailScreen`] | [`PlanDetailView`] |
//! | task detail | read from the plan's [`detail::PlanDetailScreen`] by [`task::view`] | [`TaskDetailView`] |
//! | live run | [`run_screen::RunScreen`] | [`RunView`] |
//! | search | [`search::SearchScreen`] | [`SearchView`] |
//! | settings (phone access, devices, pairing a phone) | [`settings::SettingsScreen`] | [`SettingsView`] |
//! | pairing this phone (iOS) | [`pairing::PairScreen`] | [`PairView`] |
//! | chat sidebar | [`chat_list::ChatListScreen`] | [`ChatListView`] |
//! | one conversation | [`conversation::ConversationScreen`] | [`ChatView`] |
//! | its composer | [`composer::ComposerScreen`] | [`ComposerView`] (inside [`ChatView`]) |
//!
//! Chat (ADR-24) has one tab: [`ScreenView::ChatList`] carries the sidebar and, for a wide layout,
//! the selected conversation beside it (`Intent::SelectChat`); a compact layout pushes the
//! conversation over the list (`Intent::OpenChat`, [`ScreenView::Chat`]). Both views carry the
//! sidebar, so either layout can draw both. The sidebar groups by age against a [`Clock`] and the
//! UI's time zone (`Intent::SetUtcOffset`).
//!
//! Everything about the daemon goes through [`client::AppClient`], which the real client and
//! [`memory::MemoryDaemon`] (the demo source, and the fake for tests) implement.

pub mod app;
pub mod cache;
pub mod chat_list;
pub mod chat_prefs;
pub mod client;
pub mod common;
pub mod composer;
pub mod conversation;
pub mod detail;
pub mod driver;
pub mod effect;
mod effects;
pub mod memory;
pub mod pairing;
pub mod plans;
mod probe;
pub mod run_screen;
pub mod search;
pub mod settings;
pub mod source;
pub mod task;
#[cfg(test)]
mod testing;
pub mod text_scale;

pub use app::{
    App, AppConfig, AppView, ConnectionEvent, ConnectionStatus, ConnectionView, Event, Intent,
    ScreenView, Tab,
};
pub use chat_list::{ChatListView, ChatRowView, ChatSectionKind, ChatSectionView, UndoView};
pub use chat_prefs::ChatPrefs;
pub use common::{Clock, OFFLINE_REASON, Tone};
pub use composer::{AccessChoiceView, ChoiceView, ComposerView, TargetChoiceView};
pub use conversation::{
    ChatPhase, ChatView, QueuedTurnView, ToolCallView, ToolCategory, TurnItemView, TurnView,
    UsageView,
};
pub use detail::{PlanDetailView, RunRowView, TaskDetailRowView};
pub use effect::Effect;
pub use ot_client::domain;
/// The Markdown tree the views carry (`description_doc`), and `is_safe_link` for opening links.
pub use ot_markdown as markdown;
pub use pairing::{Credentials, PairScreen, PairView};
pub use plans::{FilterChipView, PlanFilter, PlanRowView, PlansSnapshot, PlansView};
pub use probe::mark_first_frame;
pub use run_screen::{LOG_WINDOW, RunView, TaskRowView, TaskSnapshot};
pub use search::{SearchGroupView, SearchHitView, SearchView, SourceKind};
pub use settings::{DeviceRowView, PairingView, PhoneAccessView, SettingsView};
pub use source::{SourceError, source_from_env};
pub use task::TaskDetailView;
pub use text_scale::{TEXT_SCALE_STEPS, TextScale};
