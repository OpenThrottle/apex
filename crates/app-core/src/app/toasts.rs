//! The app's toast queue (plan f0d67eeb): screens return `Effect::Toast`, intents act on the
//! queue, and every mutation ends in `Effect::ToastTimer`s for the driver to sleep on.
//!
//! The queue runs on the app's [`Clock`]: "now" is the milliseconds since the app was built, so a
//! test that injects a clock drives time by hand. The production clock is the wall clock while the
//! driver's timers sleep on a monotonic one, so a timer can fire a few ms early (or the clock step
//! back): the queue re-arms such a toast for the time left, and a jump backwards before the start
//! just holds it still (it never goes negative).

use std::time::Duration;

use ot_toast::{ToastActionId, ToastDuration, ToastId, ToastQueue};

use super::{App, Intent, Route, WindowTabInput};
use crate::common::Clock;
use crate::effect::Effect;
use crate::toasts::{
    COPIED_FOR, COPIED_KEY, RetryTarget, Toast, ToastAction, ToastActionView, ToastLink, ToastView,
};
use crate::window_group::{WindowEvent, tab_target};
use ot_client::domain::ChatId;

/// The queue and the clock it runs on.
#[derive(Debug)]
pub(super) struct Toasts {
    queue: ToastQueue<ToastAction>,
    clock: Clock,
    epoch_ms: i64,
}

impl Toasts {
    pub(super) fn new(clock: &Clock) -> Self {
        Self {
            queue: ToastQueue::new(),
            epoch_ms: clock.now_ms(),
            clock: clock.clone(),
        }
    }

    fn now(&self) -> Duration {
        let elapsed = self.clock.now_ms().saturating_sub(self.epoch_ms);
        Duration::from_millis(u64::try_from(elapsed).unwrap_or_default())
    }
}

/// Copy `text` and confirm it: one keyed toast, so copying twice shows one.
pub(crate) fn copy_text_effects(text: String, label: &str) -> Vec<Effect> {
    vec![
        Effect::CopyText { text },
        Effect::Toast(
            Toast::success(format!("Copied {label}"))
                .with_key(COPIED_KEY)
                .with_duration(ToastDuration::After(COPIED_FOR)),
        ),
    ]
}

/// Confirms a copied picture, or says why it was not.
pub(crate) fn image_copied_toast(error: Option<String>) -> Toast {
    match error {
        None => Toast::success("Copied table image")
            .with_key(COPIED_KEY)
            .with_duration(ToastDuration::After(COPIED_FOR)),
        Some(reason) => Toast::error("Table image not copied", reason).with_key("image-not-copied"),
    }
}

/// How long a sample toast stays, so a screenshot catches it with its progress bar.
const SAMPLE_FOR: Duration = Duration::from_secs(120);

/// The demo's first seeded chat, which the sample "Open chat" button opens.
const SAMPLE_CHAT: &str = "00000000-0000-7000-8000-0000000103e9";

/// One toast of each kind, oldest first, so three show and two wait behind them
/// (`Intent::ShowSampleToasts`, for screenshots).
pub(super) fn sample_toasts() -> Vec<Effect> {
    let mut pr = Toast::success("Pull request opened")
        .with_body("openthrottle/apex#70")
        .with_duration(ToastDuration::After(SAMPLE_FOR))
        .with_action(
            "Open PR",
            ToastAction::OpenUrl {
                url: "https://github.com/openthrottle/apex/pull/70".to_owned(),
            },
            true,
        );
    let mut merged = Toast::success("Pull request merged")
        .with_body("openthrottle/apex#68")
        .with_duration(ToastDuration::After(SAMPLE_FOR))
        .with_action(
            "Open PR",
            ToastAction::OpenUrl {
                url: "https://github.com/openthrottle/apex/pull/68".to_owned(),
            },
            true,
        );
    if let Ok(chat_id) = SAMPLE_CHAT.parse::<ChatId>() {
        pr = pr.with_link("Open chat", ToastLink::Chat(chat_id));
        merged = merged.with_link("Open chat", ToastLink::Chat(chat_id));
    }
    vec![
        Effect::Toast(
            Toast::warning("Reconnecting to otd").with_duration(ToastDuration::After(SAMPLE_FOR)),
        ),
        Effect::Toast(
            Toast::info("Plans refreshed")
                .with_body("12 plans, 3 in progress")
                .with_duration(ToastDuration::After(SAMPLE_FOR)),
        ),
        Effect::Toast(pr),
        Effect::Toast(merged),
        Effect::Toast(Toast::error(
            "Could not update the automation",
            "that time has already passed: a one-off automation cannot be turned back on after its time",
        )),
    ]
}

impl App {
    /// Take every `Effect::Toast` out of `effects` into the queue, then turn the timers the queue
    /// now wants into `Effect::ToastTimer`s. Runs after every event, so a mutation made anywhere
    /// (an intent, an expiry, a screen's effect) is scheduled.
    pub(super) fn resolve_toasts(&mut self, effects: &mut Vec<Effect>) {
        let ours = |e: &Effect| {
            matches!(e, Effect::Toast(_))
                || (!self.window_group && matches!(e, Effect::NewsToast(_)))
        };
        if effects.iter().any(ours) {
            let now = self.toasts.now();
            let mut kept = Vec::with_capacity(effects.len());
            for effect in effects.drain(..) {
                match effect {
                    Effect::Toast(toast) => {
                        self.toasts.queue.push(toast.into_spec(), now);
                    }
                    // Alone, news is a toast like any other; in a window group the driver hands
                    // it to the group, which shows it once, in the front window.
                    Effect::NewsToast(toast) if !self.window_group => {
                        self.toasts.queue.push(toast.into_spec(), now);
                    }
                    other => kept.push(other),
                }
            }
            *effects = kept;
        }
        let now = self.toasts.now();
        effects.extend(self.toasts.queue.take_timers(now).into_iter().map(|timer| {
            Effect::ToastTimer {
                toast_id: timer.id.0,
                generation: timer.generation,
                after: timer.after,
            }
        }));
    }

    /// Show `toast` from outside the screen models (a headless embedder, a test): the same path
    /// as an `Effect::Toast`. Returns the timers to schedule.
    pub fn push_toast(&mut self, toast: Toast) -> Vec<Effect> {
        let mut effects = vec![Effect::Toast(toast)];
        self.resolve_toasts(&mut effects);
        effects
    }

    pub(super) fn toast_expired(&mut self, toast_id: u64, generation: u64) {
        let now = self.toasts.now();
        self.toasts.queue.expire(ToastId(toast_id), generation, now);
    }

    pub(super) fn dismiss_toast(&mut self, toast_id: u64) {
        self.toasts.queue.dismiss(ToastId(toast_id));
    }

    pub(super) fn dismiss_toast_key(&mut self, key: &str) {
        self.toasts.queue.dismiss_key(key);
    }

    pub(super) fn hover_toast(&mut self, toast_id: u64, hovered: bool) {
        let now = self.toasts.now();
        self.toasts
            .queue
            .set_hovered(ToastId(toast_id), hovered, now);
    }

    /// Run a toast's button. A refused link shows a warning toast instead of opening.
    pub(super) fn toast_action(&mut self, toast_id: u64, action_id: u8) -> Vec<Effect> {
        let id = ToastId(toast_id);
        let Some(button) = self
            .toasts
            .queue
            .action(id, ToastActionId(action_id))
            .cloned()
        else {
            return Vec::new();
        };
        let mut dismiss = button.dismiss_on_run;
        let effects = match button.action {
            ToastAction::Copy { text } => copy_text_effects(text, "to clipboard"),
            ToastAction::OpenUrl { url } if ot_markdown::is_safe_link(&url) => {
                vec![Effect::OpenUrl { url }]
            }
            ToastAction::OpenUrl { .. } => vec![Effect::Toast(
                Toast::warning("Link not opened")
                    .with_body("Only web and mail links open from a notification.")
                    .with_key("link-refused"),
            )],
            // In a window group the link goes to the window and tab that already show it.
            ToastAction::Reveal { path } => vec![Effect::RevealPath { path }],
            ToastAction::Navigate(link) if self.window_group && tab_target(&link).is_some() => {
                vec![Effect::OpenLink(link)]
            }
            ToastAction::Navigate(ToastLink::CommandPage(page)) => self.open_command_page(page),
            ToastAction::Navigate(link) => self.intent(link.intent()),
            ToastAction::Send(intent) => self.intent(*intent),
            ToastAction::RestoreDraft { token } => self.restore_discarded_draft(token),
            ToastAction::UndoLinkPrompt { token } => self.undo_link_prompt(token),
            ToastAction::Retry { intent, target } => {
                if self.retry_target_open(&target) {
                    self.intent(*intent)
                } else {
                    // Another screen is on top: resending would act on the wrong entity. The
                    // toast stays, so Retry works once the failed screen is open again.
                    dismiss = false;
                    vec![Effect::Toast(
                        Toast::info(format!("Open {} to retry", target.noun()))
                            .with_key("retry-refused"),
                    )]
                }
            }
        };
        if dismiss {
            self.toasts.queue.dismiss(id);
        }
        effects
    }

    /// The Discard draft action: throw the open draft away and offer to put it back.
    pub(super) fn discard_draft(&mut self) -> Vec<Effect> {
        let Some(draft) = self.composer.discard_draft() else {
            return Vec::new();
        };
        self.discard_token += 1;
        let token = self.discard_token;
        self.discarded_draft = Some((token, draft));
        vec![Effect::Toast(
            Toast::info("Draft discarded")
                .with_action("Undo", ToastAction::RestoreDraft { token }, true)
                .with_duration(ToastDuration::After(crate::chat_list::UNDO_WINDOW))
                .with_key("draft-discarded"),
        )]
    }

    /// The Undo of the discard numbered `token`, while it is still the last one.
    pub(super) fn restore_discarded_draft(&mut self, token: u64) -> Vec<Effect> {
        match self.discarded_draft.take() {
            Some((held, draft)) if held == token => {
                if self.composer.restore_draft(draft) {
                    Vec::new()
                } else {
                    vec![Effect::Toast(
                        Toast::info("Draft not restored")
                            .with_body("Something new was typed or attached since.")
                            .with_key("draft-not-restored"),
                    )]
                }
            }
            other => {
                self.discarded_draft = other;
                Vec::new()
            }
        }
    }

    /// What the other windows of the group send (plan 01a2785b).
    pub(super) fn window_event(&mut self, event: WindowEvent) -> Vec<Effect> {
        match event {
            WindowEvent::ShowToast(toast) => vec![Effect::Toast(toast)],
            WindowEvent::ChatPrefs(prefs) => {
                self.snap_shots
                    .adopted(self.composer.snap_shots(), &prefs.snap_shots);
                self.composer.adopt_prefs(&prefs);
                if let Some(conversation) = &mut self.conversation {
                    conversation.set_visibility(self.composer.activity_visibility());
                    conversation.set_announcement_level(self.composer.announcements());
                }
                Vec::new()
            }
            WindowEvent::CommanderPrefs(prefs) => {
                self.commander.adopt_prefs(prefs);
                Vec::new()
            }
            WindowEvent::LinkPrefs(prefs) => {
                self.settings.set_link_prefs(prefs);
                Vec::new()
            }
            WindowEvent::OfflineQueue(change) => self
                .chat_list
                .update(crate::chat_list::Event::QueueChanged(change)),
            WindowEvent::Show(ToastLink::CommandPage(page)) => self.open_command_page(page),
            WindowEvent::Show(link) => self.show_link(link),
            WindowEvent::CommandPage(page) => vec![Effect::FindCommandPage { page, asked: false }],
            WindowEvent::OtherWindows(others) => {
                self.other_windows = others;
                Vec::new()
            }
            // The driver's business: it writes the windows file.
            WindowEvent::SaveWindows => Vec::new(),
            WindowEvent::TakeTab { tab, to } => self.take_window_tab(&tab, to),
            WindowEvent::MoveTabOut { id, to } => self.move_tab_out(id.as_deref(), to),
            WindowEvent::ShowTarget(target) => match self.go_to_shown(&target) {
                Some(effects) => effects,
                // Closed since: open it again, in front.
                None => self.intent(Intent::WindowTab {
                    input: WindowTabInput::Open {
                        target,
                        background: false,
                    },
                }),
            },
        }
    }

    /// Go to what `link` opens: the tab already on it, else open it in the active tab.
    fn show_link(&mut self, link: ToastLink) -> Vec<Effect> {
        if let Some(target) = tab_target(&link)
            && let Some(effects) = self.go_to_shown(&target)
        {
            return effects;
        }
        self.intent(link.intent())
    }

    /// Whether the screen a Retry belongs to is the one on top.
    fn retry_target_open(&self, target: &RetryTarget) -> bool {
        let top = self.tab.stack.last();
        match *target {
            RetryTarget::Plan(id) => matches!(top, Some(Route::Detail(on)) if *on == id),
            RetryTarget::Run(id) => {
                matches!(top, Some(Route::Run { plan_id, .. }) if *plan_id == id)
            }
            RetryTarget::Repository(id) => matches!(top, Some(Route::Repository(on)) if *on == id),
            RetryTarget::Project(id) => matches!(top, Some(Route::Project(on)) if *on == id),
            RetryTarget::Automation(id) => matches!(top, Some(Route::Automation(on)) if *on == id),
            RetryTarget::AutomationsList => {
                matches!(
                    top,
                    Some(Route::Automations | Route::Automation(_) | Route::AutomationRun { .. })
                )
            }
            RetryTarget::ProjectEditor(token) => {
                matches!(top, Some(Route::ProjectEditor))
                    && self.editor.as_ref().is_some_and(|e| e.token() == token)
            }
            RetryTarget::Chat(_) => true,
            RetryTarget::Issues(id) => {
                matches!(top, Some(Route::Issues)) && self.issues.repository_id() == Some(id)
            }
            RetryTarget::AutomationEditor(token) => {
                matches!(top, Some(Route::AutomationEditor))
                    && self
                        .automation_editor
                        .as_ref()
                        .is_some_and(|e| e.token() == token)
            }
        }
    }

    /// The visible toasts, drawn, and how many wait behind them.
    pub(super) fn toast_views(&self) -> (Vec<ToastView>, u32) {
        let views = self
            .toasts
            .queue
            .visible()
            .map(|toast| {
                let spec = toast.spec();
                ToastView {
                    id: toast.id().0,
                    tone: spec.tone,
                    title: spec.title.clone(),
                    body: spec.body.clone(),
                    copy_text: spec.copy_text.clone(),
                    actions: spec
                        .actions
                        .iter()
                        .enumerate()
                        .map(|(index, action)| ToastActionView {
                            id: u8::try_from(index).unwrap_or(u8::MAX),
                            label: action.label.clone(),
                        })
                        .collect(),
                    dismissible: spec.dismissible,
                    // Fixed for the life of the timer generation, so a view built while time
                    // passes is equal to the last one and the UIs do not restart the bar.
                    remaining_ms: toast.remaining_at_generation_start().map(millis),
                    timer_generation: toast.generation(),
                    total_ms: toast.total().map(millis),
                    hovered: toast.is_hovered(),
                }
            })
            .collect();
        let overflow = u32::try_from(self.toasts.queue.overflow()).unwrap_or(u32::MAX);
        (views, overflow)
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
