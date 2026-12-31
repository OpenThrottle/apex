//! Toasts (plan f0d67eeb): what a screen asks for, and what a UI draws.
//!
//! A screen never touches the queue. It returns [`Effect::Toast`](crate::Effect::Toast) next to
//! its other effects, built with [`Toast`], and [`App`](crate::App) pushes it into its
//! [`ot_toast::ToastQueue`]. The queue's timers become [`Effect::ToastTimer`](crate::Effect), and the
//! driver reports each one back as `Event::ToastExpired`. A UI draws [`ToastView`]s from
//! `AppView::toasts` and answers the user with `Intent::ToastAction`, `DismissToast` and
//! `SetToastHovered`.
//!
//! The glue that owns the queue is in `app/toasts.rs`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub use ot_toast::ToastTone;
use ot_toast::{MAX_ACTIONS, ToastDuration, ToastSpec};

use crate::app::{CommandPage, Intent};
use crate::client::ClientFailure;
use crate::common::clip;
use crate::effect::Effect;
use crate::settings::SettingsPage;
use ot_client::Conflict;
use ot_client::domain::{
    AutomationId, ChatId, LoopRefusal, PlanId, ProjectId, RepositoryId, RunId, TaskId,
};

/// How long a toast's detail runs before it is cut; the full text stays on the copy button.
const BODY_MAX: usize = 240;

/// How long the "Copied" confirmation stays.
pub const COPIED_FOR: Duration = Duration::from_secs(2);

/// The key of the "Copied" confirmation: copying again replaces it, so there is only ever one.
pub(crate) const COPIED_KEY: &str = "copied";

/// The label of the copy button every error toast gets.
const COPY_LABEL: &str = "Copy";

/// A screen a toast's action can open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastLink {
    Plan(PlanId),
    Task {
        plan_id: PlanId,
        task_id: TaskId,
    },
    Run {
        plan_id: PlanId,
        run_id: Option<RunId>,
    },
    Chat(ChatId),
    /// A thread on the linked machine `machine`, which opens in place when this app is connected
    /// to it and otherwise says where it is.
    ChatOn {
        chat_id: ChatId,
        machine: String,
    },
    Automation(AutomationId),
    Settings(SettingsPage),
    Project(ProjectId),
    /// A repository's page, at its Browser sites block.
    BrowserSites(RepositoryId),
    /// The thread of a page a terminal's command opened, with its Browser pane on that page.
    CommandPage(CommandPage),
}

impl ToastLink {
    /// The intent that opens it: the app's own navigation, nothing parallel.
    pub(crate) fn intent(&self) -> Intent {
        match self {
            Self::Plan(plan_id) => Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
            Self::Task { plan_id, task_id } => Intent::OpenTask {
                plan_id: plan_id.to_string(),
                task_id: task_id.to_string(),
            },
            Self::Run { plan_id, run_id } => Intent::OpenRun {
                plan_id: plan_id.to_string(),
                run_id: run_id.map(|id| id.to_string()),
            },
            // `App` shows the page as well (`open_command_page`).
            Self::Chat(chat_id) | Self::CommandPage(CommandPage { chat_id, .. }) => {
                Intent::OpenChat {
                    chat_id: Some(chat_id.to_string()),
                }
            }
            Self::ChatOn { chat_id, machine } => Intent::OpenLink {
                url: format!("{}?machine={machine}", crate::chat_ref::chat_link(chat_id)),
            },
            Self::Automation(automation_id) => Intent::OpenAutomation {
                automation_id: automation_id.to_string(),
            },
            Self::Settings(page) => Intent::OpenSettingsPage { page: *page },
            Self::Project(id) => Intent::OpenProject {
                project_id: id.to_string(),
            },
            Self::BrowserSites(repository_id) => Intent::OpenBrowserSites {
                repository_id: repository_id.to_string(),
            },
        }
    }
}

/// The screen a Retry belongs to. A failed action's Retry carries no target of its own (most
/// intents act on whichever screen is on top), so a toast names the entity that failed and
/// [`App`](crate::App) resends the intent only while that screen is the one on top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryTarget {
    /// A plan's detail screen.
    Plan(PlanId),
    /// A plan's run screen.
    Run(PlanId),
    Repository(RepositoryId),
    Project(ProjectId),
    Automation(AutomationId),
    /// The Automations list, or an automation's detail beside it (the list's rows toggle by id).
    AutomationsList,
    /// One project editor, told apart by [`next_screen_token`], so a new editor opened later is not
    /// the one that failed.
    ProjectEditor(u64),
    /// One automation editor, like [`ProjectEditor`](Self::ProjectEditor).
    AutomationEditor(u64),
    /// The Issues list of a repository: a change made from one of its rows.
    Issues(RepositoryId),
    /// A thread: the intent names it, so a retry is right from any screen.
    Chat(ChatId),
}

impl RetryTarget {
    /// What the user opens to retry, for the refusal toast.
    pub(crate) const fn noun(&self) -> &'static str {
        match self {
            Self::Plan(_) => "the plan",
            Self::Run(_) => "the run",
            Self::Repository(_) => "the repository",
            Self::Project(_) => "the project",
            Self::Automation(_) => "the automation",
            Self::AutomationsList => "the Automations list",
            Self::ProjectEditor(_) => "the project editor",
            Self::AutomationEditor(_) => "the automation editor",
            Self::Issues(_) => "the Issues list",
            Self::Chat(_) => "the thread",
        }
    }
}

/// A fresh token for one editor screen, for [`RetryTarget::ProjectEditor`] and
/// [`RetryTarget::AutomationEditor`]. Only compared for equality.
pub(crate) fn next_screen_token() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The repository whose browser sites refused a loop's start, if that is what `failure` is.
fn unapproved_sites(failure: &ClientFailure) -> Option<RepositoryId> {
    match failure.conflict.as_deref() {
        Some(Conflict::Loop(LoopRefusal::BrowserSitesRefused { repository_id, .. })) => {
            Some(*repository_id)
        }
        _ => None,
    }
}

/// What a save panel resolves to: the place chosen, or `None` when it was cancelled.
pub type SaveFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Option<std::path::PathBuf>> + Send>>;

/// What a toast button does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastAction {
    /// Put `text` on the clipboard (`Effect::CopyText`).
    Copy { text: String },
    /// Open `url` in the browser, only when [`ot_markdown::is_safe_link`] says so.
    OpenUrl { url: String },
    /// Reveal `path` in the file manager (`Effect::RevealPath`).
    Reveal { path: String },
    /// Open a screen.
    Navigate(ToastLink),
    /// Send `intent`, whatever screen is up: it names what it acts on.
    Send(Box<Intent>),
    /// Resend `intent`, only while `target` is the screen on top; otherwise it is refused and the
    /// toast stays.
    Retry {
        intent: Box<Intent>,
        target: RetryTarget,
    },
    /// Put back the draft that was discarded with this token ([`Intent::DiscardDraft`]).
    RestoreDraft { token: u64 },
    /// Take back the prompt a thread link put under the draft with this token (plan 01a29e9e).
    UndoLinkPrompt { token: u64 },
}

/// A toast to show: build it, return it as `Effect::Toast`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast(pub(crate) ToastSpec<ToastAction>);

impl Toast {
    fn of(tone: ToastTone, title: impl Into<String>) -> Self {
        Self(ToastSpec::new(tone, title))
    }

    /// Neutral information; gone after a few seconds.
    #[must_use]
    pub fn info(title: impl Into<String>) -> Self {
        Self::of(ToastTone::Info, title)
    }

    /// Something finished; gone after a few seconds.
    #[must_use]
    pub fn success(title: impl Into<String>) -> Self {
        Self::of(ToastTone::Success, title)
    }

    /// Something needs attention; stays a little longer.
    #[must_use]
    pub fn warning(title: impl Into<String>) -> Self {
        Self::of(ToastTone::Warning, title)
    }

    /// Something failed: stays until dismissed. `full_text` (the whole error, with any detail) is
    /// shown cut to a few lines and is what the automatic Copy action copies.
    #[must_use]
    pub fn error(title: impl Into<String>, full_text: impl Into<String>) -> Self {
        let full = full_text.into();
        let mut spec = ToastSpec::new(ToastTone::Error, title);
        if !full.is_empty() {
            spec = spec.with_body(clip(&full, BODY_MAX)).with_copy_text(full);
        }
        Self(spec)
    }

    /// An error toast for a failed call; Copy carries its full message.
    #[must_use]
    pub fn error_from(title: impl Into<String>, failure: &ClientFailure) -> Self {
        Self::error(title, failure.message.clone())
    }

    /// The effects for a failed user action that left its screen as it was: an error toast with
    /// Copy. An unreachable daemon raises none, since the app-level connection state already says
    /// so (the same rule as `ClientFailure::display`).
    #[must_use]
    pub(crate) fn action_failed(title: impl Into<String>, failure: &ClientFailure) -> Vec<Effect> {
        if failure.is_unreachable() {
            Vec::new()
        } else if let Some(repository_id) = unapproved_sites(failure) {
            vec![Effect::Toast(
                Self::error_from(title, failure).with_browser_sites_link(repository_id),
            )]
        } else {
            vec![Effect::Toast(Self::error_from(title, failure))]
        }
    }

    /// Like [`action_failed`](Self::action_failed), with a Retry that resends `intent` while
    /// `target` is on top. The target is required: a Retry must never act on another screen.
    #[must_use]
    pub(crate) fn action_failed_retry(
        title: impl Into<String>,
        failure: &ClientFailure,
        intent: Intent,
        target: RetryTarget,
    ) -> Vec<Effect> {
        if failure.is_unreachable() {
            Vec::new()
        } else if unapproved_sites(failure).is_some() {
            // Retrying fails the same way until the sites are approved: offer that instead.
            Self::action_failed(title, failure)
        } else {
            vec![Effect::Toast(
                Self::error_from(title, failure).with_retry("Retry", intent, target),
            )]
        }
    }

    /// The way out of a start refused for its repository's browser sites.
    pub(crate) fn with_browser_sites_link(self, repository_id: RepositoryId) -> Self {
        self.with_link(
            "Review browser sites",
            ToastLink::BrowserSites(repository_id),
        )
    }

    /// Sets the detail text.
    #[must_use]
    pub fn with_body(self, body: impl Into<String>) -> Self {
        Self(self.0.with_body(body))
    }

    /// Its key, when it has one: what a repeat replaces it by.
    #[must_use]
    pub fn key(&self) -> Option<&str> {
        self.0.key.as_deref()
    }

    /// A toast with the same key replaces the earlier one in place.
    #[must_use]
    pub fn with_key(self, key: impl Into<String>) -> Self {
        Self(self.0.with_key(key))
    }

    /// Adds a button (at most two fit; an error toast keeps one for Copy).
    #[must_use]
    pub fn with_action(
        self,
        label: impl Into<String>,
        action: ToastAction,
        dismiss_on_run: bool,
    ) -> Self {
        Self(self.0.with_action(label, action, dismiss_on_run))
    }

    /// A button that opens a screen and dismisses the toast.
    #[must_use]
    pub fn with_link(self, label: impl Into<String>, link: ToastLink) -> Self {
        self.with_action(label, ToastAction::Navigate(link), true)
    }

    /// A button that resends `intent` while `target` is on top, and dismisses the toast once it
    /// has run.
    #[must_use]
    pub fn with_retry(self, label: impl Into<String>, intent: Intent, target: RetryTarget) -> Self {
        self.with_action(
            label,
            ToastAction::Retry {
                intent: Box::new(intent),
                target,
            },
            true,
        )
    }

    /// Sets how long it stays.
    #[must_use]
    pub fn with_duration(self, duration: ToastDuration) -> Self {
        Self(self.0.with_duration(duration))
    }

    /// The spec to queue: an error with text to copy gets its Copy action, in the last slot.
    pub(crate) fn into_spec(self) -> ToastSpec<ToastAction> {
        let mut spec = self.0;
        if spec.tone == ToastTone::Error
            && let Some(text) = spec.copy_text.clone()
            && !spec
                .actions
                .iter()
                .any(|a| matches!(a.action, ToastAction::Copy { .. }))
        {
            spec.actions.truncate(MAX_ACTIONS - 1);
            spec = spec.with_action(COPY_LABEL, ToastAction::Copy { text }, false);
        }
        spec
    }
}

/// A button on a toast.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastActionView {
    /// Send it back in `Intent::ToastAction`.
    pub id: u8,
    pub label: String,
}

/// One toast, ready to draw (at most three at a time, newest first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastView {
    /// Send it back in `Intent::ToastAction`, `DismissToast` and `SetToastHovered`.
    pub id: u64,
    pub tone: ToastTone,
    pub title: String,
    pub body: Option<String>,
    /// The full text of an error, for a copy affordance of the UI's own.
    pub copy_text: Option<String>,
    pub actions: Vec<ToastActionView>,
    /// Draw a close button.
    pub dismissible: bool,
    /// Time left as of the start (or pause) of the current timer, for a progress bar; `None` while
    /// it stays until dismissed. It does not tick: the bar animates from it on its own, and it
    /// changes only with `timer_generation`.
    pub remaining_ms: Option<u64>,
    /// Bumps whenever the timer restarts or pauses (a repeated keyed toast, hover, promotion from
    /// the queue). Key the bar on it: the view is otherwise identical push to push.
    pub timer_generation: u64,
    /// The full duration the bar counts down from; `None` while it stays until dismissed.
    pub total_ms: Option<u64>,
    /// The pointer is over it, so the timer is paused.
    pub hovered: bool,
}

/// What only the platform can do, performed by the driver for `Effect::CopyText` and
/// `Effect::OpenUrl`. Every call must return quickly. With none set the driver logs and drops
/// them.
pub trait Platform: Send + Sync + 'static {
    /// Ask where to save a copy of a file named `suggested_name`: a save panel, resolving to the
    /// place chosen, or `None` when it was cancelled. `None` instead of a future: the platform has
    /// no panel, and the copy goes to the Downloads folder.
    fn save_file(&self, _suggested_name: &str) -> Option<SaveFuture> {
        None
    }
    /// Offer the file at `path` to the system's share sheet (iOS). `false` when there is none.
    fn share_file(&self, _path: &std::path::Path) -> bool {
        false
    }
    /// Put `text` on the system clipboard.
    fn copy_text(&self, text: &str);
    /// Put a PNG on the system clipboard, then report how it went with `Intent::ImageCopied`.
    /// Only a UI that can copy images sends `Intent::CopyImage`, so the default drops it.
    fn copy_image(&self, _png: Vec<u8>) {}
    /// Open `url` in the default browser. app-core only asks for a safe link.
    fn open_url(&self, url: &str);
    /// Open `url` in the browser that was the default before OpenThrottle (plan 01a27bad): a
    /// link in a scheme the app does not handle. Without one, the default browser opens it.
    fn open_in_previous_browser(&self, url: &str) {
        self.open_url(url);
    }
    /// Change this device's color scheme to the next one, then report it with
    /// `Intent::AppearanceCycled`. The UI keeps the appearance, so the default does nothing.
    fn cycle_appearance(&self) {}
    /// Turn broadcast mode on or off, then report it with `Intent::BroadcastModeChanged`. The UI
    /// keeps it with the appearance, so the default does nothing.
    fn toggle_broadcast_mode(&self) {}
    /// The themes `otd` publishes, now and whenever one or the machine's default changes. The UI
    /// keeps the themes, so the default does nothing.
    fn machine_themes(&self, _themes: crate::published_themes::MachineThemes) {}
}
