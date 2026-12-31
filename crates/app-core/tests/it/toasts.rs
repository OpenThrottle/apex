//! Toasts (plan f0d67eeb) headless: the app's queue on an injected clock, its intents and effects,
//! and the driver handing a copy to the platform.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::common::Frames;
use ot_api::Page;
use ot_app_core::chat_list;
use ot_app_core::detail;
use ot_app_core::domain::{
    Chat, ChatAccess, ChatAttention, ChatId, ChatListItem, PlanId, PlanRun, RunId, RunStatus,
    UnixMillis,
};
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::run_screen;
use ot_app_core::window_group::WindowEvent;
use ot_app_core::{
    App, AppConfig, AppView, Clock, Effect, Event, Intent, Platform, RetryTarget, ScreenView,
    TabTarget, Toast, ToastAction, ToastLink, ToastTone, WindowTabInput,
};

/// An app whose clock the test moves.
struct Harness {
    app: App,
    ms: Arc<AtomicI64>,
}

#[test]
fn a_changed_appearance_is_said_in_one_toast() {
    use ot_app_core::AppearanceScheme;
    let mut h = Harness::new();
    let mut scheme = AppearanceScheme::System;
    for expected in ["Light", "Dark", "System"] {
        scheme = scheme.next();
        for effect in h.send(Intent::AppearanceCycled { scheme }) {
            if let Effect::Toast(toast) = effect {
                h.raise(toast);
            }
        }
        let toasts = h.view().toasts;
        let titles: Vec<&str> = toasts.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, [format!("Appearance: {expected}")]);
    }
}

impl Harness {
    fn new() -> Self {
        let ms = Arc::new(AtomicI64::new(1_000_000));
        let clock = Clock::from_fn({
            let ms = Arc::clone(&ms);
            move || ms.load(Ordering::SeqCst)
        });
        let config = AppConfig {
            clock,
            ..AppConfig::default()
        };
        Self {
            app: App::new(config, None, 1_000_000),
            ms,
        }
    }

    fn advance(&self, ms: i64) {
        self.ms.fetch_add(ms, Ordering::SeqCst);
    }

    fn send(&mut self, intent: Intent) -> Vec<Effect> {
        self.app.update(Event::Intent(intent))
    }

    fn raise(&mut self, toast: Toast) -> Vec<Effect> {
        self.app.push_toast(toast)
    }

    fn view(&self) -> AppView {
        self.app.view()
    }

    fn fire(&mut self, effects: &[Effect]) -> Vec<Effect> {
        let mut out = Vec::new();
        for effect in effects {
            if let Effect::ToastTimer {
                toast_id,
                generation,
                after,
            } = effect
            {
                self.advance(i64::try_from(after.as_millis()).unwrap_or(i64::MAX));
                out.extend(self.app.update(Event::ToastExpired {
                    toast_id: *toast_id,
                    generation: *generation,
                }));
            }
        }
        out
    }
}

fn timers(effects: &[Effect]) -> Vec<&Effect> {
    effects
        .iter()
        .filter(|e| matches!(e, Effect::ToastTimer { .. }))
        .collect()
}

fn copies(effects: &[Effect]) -> Vec<&str> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::CopyText { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_pushed_toast_shows_and_its_timer_expires_it() {
    let mut h = Harness::new();
    let effects = h.raise(Toast::success("Saved"));
    let view = h.view();
    assert_eq!(view.toasts.len(), 1);
    assert_eq!(view.toasts[0].title, "Saved");
    assert_eq!(view.toasts[0].tone, ToastTone::Success);
    assert_eq!(view.toasts[0].remaining_ms, Some(4_000));
    assert_eq!(timers(&effects).len(), 1);

    h.advance(1_500);
    assert_eq!(
        h.view().toasts[0].remaining_ms,
        Some(4_000),
        "the bar animates on its own: the view holds the time left when the timer started"
    );
    h.fire(&effects);
    assert!(h.view().toasts.is_empty());
}

#[test]
fn views_with_no_queue_change_have_equal_toasts_while_time_passes() {
    let mut h = Harness::new();
    let effects = h.raise(Toast::success("Saved"));
    let first = h.view().toasts;
    h.advance(1_000);
    let second = h.view().toasts;
    h.advance(1_500);
    let third = h.view().toasts;
    assert_eq!(
        first, second,
        "no per-push churn: a UI would restart the bar"
    );
    assert_eq!(second, third);
    assert_eq!(first[0].remaining_ms, Some(4_000));

    // Hover pauses (a real change: the generation bumps and the time left is frozen)...
    let id = first[0].id;
    h.send(Intent::SetToastHovered {
        toast_id: id,
        hovered: true,
    });
    let paused = h.view().toasts;
    assert_ne!(paused, third);
    assert_eq!(paused[0].remaining_ms, Some(1_500));
    h.advance(5_000);
    assert_eq!(h.view().toasts, paused);

    // ...and leaving restarts from there.
    h.send(Intent::SetToastHovered {
        toast_id: id,
        hovered: false,
    });
    let resumed = h.view().toasts;
    assert_ne!(resumed[0].timer_generation, paused[0].timer_generation);
    assert_eq!(resumed[0].remaining_ms, Some(1_500));
    h.advance(500);
    assert_eq!(h.view().toasts, resumed);
    h.fire(&effects);
}

#[test]
fn an_early_toast_expiry_schedules_a_new_timer_for_the_time_left() {
    let mut h = Harness::new();
    let effects = h.raise(Toast::success("Saved"));
    let Some(Effect::ToastTimer {
        toast_id,
        generation,
        ..
    }) = timers(&effects).first().copied().cloned()
    else {
        panic!("a timer");
    };
    h.advance(3_990);
    let out = h.app.update(Event::ToastExpired {
        toast_id,
        generation,
    });
    assert_eq!(h.view().toasts.len(), 1, "not due yet");
    assert!(matches!(
        timers(&out).as_slice(),
        [Effect::ToastTimer { toast_id: id, generation: g, after }]
            if *id == toast_id && *g == generation && *after == Duration::from_millis(10)
    ));
    h.fire(&out);
    assert!(h.view().toasts.is_empty());
}

#[test]
fn a_stale_timer_is_ignored() {
    let mut h = Harness::new();
    let first = h.raise(Toast::info("One").with_key("k"));
    // Replacing in place restarts the timer: the first one is now stale.
    let second = h.raise(Toast::info("Two").with_key("k"));
    assert_eq!(h.view().toasts.len(), 1);
    h.fire(&first);
    assert_eq!(h.view().toasts.len(), 1, "the stale timer does nothing");
    assert_eq!(h.view().toasts[0].title, "Two");
    h.fire(&second);
    assert!(h.view().toasts.is_empty());
}

#[test]
fn hovering_pauses_the_timer_and_leaving_resumes_it() {
    let mut h = Harness::new();
    let effects = h.raise(Toast::info("Hello"));
    let id = h.view().toasts[0].id;
    h.advance(1_000);
    let paused = h.send(Intent::SetToastHovered {
        toast_id: id,
        hovered: true,
    });
    assert!(h.view().toasts[0].hovered);
    h.advance(10_000);
    assert_eq!(h.view().toasts[0].remaining_ms, Some(3_000));
    // The timer scheduled before the pause is stale now.
    h.fire(&effects);
    assert_eq!(h.view().toasts.len(), 1);
    assert!(timers(&paused).is_empty());

    let resumed = h.send(Intent::SetToastHovered {
        toast_id: id,
        hovered: false,
    });
    let timers = timers(&resumed);
    assert_eq!(timers.len(), 1);
    assert!(matches!(
        timers[0],
        Effect::ToastTimer { after, .. } if *after == Duration::from_secs(3)
    ));
    h.fire(&resumed);
    assert!(h.view().toasts.is_empty());
}

#[test]
fn a_keyed_toast_replaces_in_place_and_dismiss_removes_it() {
    let mut h = Harness::new();
    h.raise(Toast::info("Uploading").with_key("upload"));
    let id = h.view().toasts[0].id;
    h.raise(Toast::success("Uploaded").with_key("upload"));
    let view = h.view();
    assert_eq!(view.toasts.len(), 1);
    assert_eq!(
        (view.toasts[0].id, view.toasts[0].title.as_str()),
        (id, "Uploaded")
    );

    h.send(Intent::DismissToast { toast_id: id });
    assert!(h.view().toasts.is_empty());
}

#[test]
fn only_three_show_and_the_rest_overflow() {
    let mut h = Harness::new();
    for n in 0..5 {
        h.raise(Toast::info(format!("Toast {n}")));
    }
    let view = h.view();
    assert_eq!(view.toasts.len(), 3);
    assert_eq!(view.toast_overflow, 2);
    assert_eq!(view.toasts[0].title, "Toast 4", "newest first");
}

#[test]
fn an_error_toast_carries_the_full_text_and_a_copy_action() {
    let mut h = Harness::new();
    let full = "x".repeat(600);
    let effects = h.raise(Toast::error("Could not save", full.clone()));
    // Errors stay until dismissed.
    assert!(timers(&effects).is_empty());
    let view = h.view();
    let toast = &view.toasts[0];
    assert_eq!(toast.copy_text.as_deref(), Some(full.as_str()));
    assert_eq!(toast.remaining_ms, None);
    assert!(toast.body.as_deref().is_some_and(|b| b.len() < full.len()));
    let copy = toast
        .actions
        .iter()
        .find(|a| a.label == "Copy")
        .expect("a Copy action");

    let effects = h.send(Intent::ToastAction {
        toast_id: toast.id,
        action_id: copy.id,
    });
    assert_eq!(copies(&effects), vec![full.as_str()]);
    let view = h.view();
    assert_eq!(
        view.toasts.len(),
        2,
        "copying leaves the error up and confirms"
    );
    assert!(view.toasts.iter().any(|t| t.title == "Copied to clipboard"));
}

#[test]
fn an_error_toast_keeps_its_own_button_beside_copy() {
    let mut h = Harness::new();
    let retry = Intent::Refresh;
    h.send(Intent::OpenTab {
        tab: ot_app_core::Tab::Automations,
    });
    h.raise(Toast::error("Failed", "boom").with_retry(
        "Retry",
        retry.clone(),
        RetryTarget::AutomationsList,
    ));
    let view = h.view();
    let labels: Vec<_> = view.toasts[0]
        .actions
        .iter()
        .map(|a| a.label.as_str())
        .collect();
    assert_eq!(labels, ["Retry", "Copy"]);
    let id = view.toasts[0].id;
    h.send(Intent::ToastAction {
        toast_id: id,
        action_id: 0,
    });
    assert!(h.view().toasts.is_empty(), "Retry dismisses the toast");
}

#[test]
fn a_retry_for_another_screen_is_refused_and_leaves_the_toast_up() {
    let mut h = Harness::new();
    // The Plans list is on top, not the Automations list the toast belongs to.
    h.raise(Toast::error("Failed", "boom").with_retry(
        "Retry",
        Intent::Refresh,
        RetryTarget::AutomationsList,
    ));
    let id = h.view().toasts[0].id;
    let effects = h.send(Intent::ToastAction {
        toast_id: id,
        action_id: 0,
    });
    assert!(
        !effects
            .iter()
            .any(|e| !matches!(e, Effect::ToastTimer { .. })),
        "{effects:?}"
    );
    let titles: Vec<_> = h.view().toasts.iter().map(|t| t.title.clone()).collect();
    assert!(titles.contains(&"Failed".to_owned()), "{titles:?}");
    assert!(titles.contains(&"Open the Automations list to retry".to_owned()));
}

#[test]
fn an_unsafe_url_is_refused_and_a_safe_one_opens() {
    let mut h = Harness::new();
    h.raise(
        Toast::info("Links")
            .with_action(
                "Bad",
                ToastAction::OpenUrl {
                    url: "javascript:alert(1)".to_owned(),
                },
                false,
            )
            .with_action(
                "Good",
                ToastAction::OpenUrl {
                    url: "https://example.com/docs".to_owned(),
                },
                false,
            ),
    );
    let id = h.view().toasts[0].id;

    let refused = h.send(Intent::ToastAction {
        toast_id: id,
        action_id: 0,
    });
    assert!(!refused.iter().any(|e| matches!(e, Effect::OpenUrl { .. })));
    assert!(
        h.view().toasts.iter().any(|t| t.title == "Link not opened"),
        "a refused link says so"
    );

    let opened = h.send(Intent::ToastAction {
        toast_id: id,
        action_id: 1,
    });
    assert!(opened.contains(&Effect::OpenUrl {
        url: "https://example.com/docs".to_owned()
    }));
}

#[test]
fn a_navigate_action_opens_the_screen_and_dismisses() {
    let mut h = Harness::new();
    let plan_id = PlanId::new_v7();
    h.raise(Toast::success("Plan done").with_link("Open plan", ToastLink::Plan(plan_id)));
    let toast = h.view().toasts[0].clone();
    h.send(Intent::ToastAction {
        toast_id: toast.id,
        action_id: toast.actions[0].id,
    });
    let view = h.view();
    assert!(
        matches!(view.screen, ScreenView::PlanDetail { .. }),
        "the plan detail is on top"
    );
    assert!(view.can_go_back);
    assert!(view.toasts.is_empty());
}

#[test]
fn copy_text_copies_and_confirms_with_one_keyed_toast() {
    let mut h = Harness::new();
    let first = h.send(Intent::CopyText {
        text: "abc".to_owned(),
        label: "plan id".to_owned(),
    });
    assert_eq!(copies(&first), vec!["abc"]);
    let view = h.view();
    assert_eq!(view.toasts.len(), 1);
    assert_eq!(view.toasts[0].title, "Copied plan id");
    assert_eq!(view.toasts[0].tone, ToastTone::Success);
    assert_eq!(view.toasts[0].total_ms, Some(2_000));
    let id = view.toasts[0].id;

    h.advance(1_000);
    let again = h.send(Intent::CopyText {
        text: "def".to_owned(),
        label: "task id".to_owned(),
    });
    assert_eq!(copies(&again), vec!["def"]);
    let view = h.view();
    assert_eq!(view.toasts.len(), 1, "repeated copies keep one toast");
    assert_eq!(view.toasts[0].id, id);
    assert_eq!(view.toasts[0].title, "Copied task id");
    assert_eq!(
        view.toasts[0].remaining_ms,
        Some(2_000),
        "the clock restarts"
    );
}

#[test]
fn a_copied_image_is_confirmed_only_once_the_platform_answers() {
    let mut h = Harness::new();
    let sent = h.send(Intent::CopyImage { png: vec![1, 2] });
    assert_eq!(sent, vec![Effect::CopyImage { png: vec![1, 2] }]);
    assert!(h.view().toasts.is_empty());

    h.send(Intent::ImageCopied { error: None });
    assert_eq!(h.view().toasts[0].title, "Copied table image");

    let mut h = Harness::new();
    h.send(Intent::ImageCopied {
        error: Some("macOS refused the picture".to_owned()),
    });
    let toast = &h.view().toasts[0];
    assert_eq!(toast.tone, ToastTone::Error);
    assert_eq!(toast.title, "Table image not copied");
    assert_eq!(toast.body.as_deref(), Some("macOS refused the picture"));
}

#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

impl Platform for Recorder {
    fn copy_text(&self, text: &str) {
        if let Ok(mut log) = self.0.lock() {
            log.push(format!("copy:{text}"));
        }
    }

    fn open_url(&self, url: &str) {
        if let Ok(mut log) = self.0.lock() {
            log.push(format!("open:{url}"));
        }
    }
}

fn start(platform: Arc<Recorder>) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let demo = Demo {
        tasks: 1,
        lines_per_second: 100,
        task_duration: Duration::from_millis(100),
        autostart: false,
        start_on_run: false,
        onboarding: Default::default(),
    };
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        ..AppConfig::default()
    };
    let options = Options {
        platform: Some(platform),
        ..Options::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    let controller = driver::spawn_with(MemoryDaemon::new(demo), config, options, sink, None);
    (controller, frames)
}

#[tokio::test]
async fn the_driver_copies_through_the_platform_and_expires_the_toast() -> anyhow::Result<()> {
    let platform = Arc::new(Recorder::default());
    let (controller, frames) = start(Arc::clone(&platform));
    frames.until("connected", |v| v.connection.online).await?;

    controller.intent(Intent::CopyText {
        text: "hello".to_owned(),
        label: "text".to_owned(),
    });
    frames
        .until("the confirmation", |v| {
            v.toasts.iter().any(|t| t.title == "Copied text")
        })
        .await?;
    assert_eq!(
        *platform.0.lock().map_err(|_| anyhow::anyhow!("poisoned"))?,
        ["copy:hello"]
    );

    // The real timer (two seconds) takes it down again.
    frames
        .until("the confirmation to expire", |v| v.toasts.is_empty())
        .await?;
    Ok(())
}

// Toasts for what the daemon does while the app is open (pull requests, plan runs).

const PR: &str = "https://github.com/OpenThrottle/apex/pull/35";

fn chat_item(id: ChatId, pr_url: Option<&str>) -> ChatListItem {
    ChatListItem {
        detail: Default::default(),
        chat: Chat {
            command_run_id: None,
            id,
            title: "Fix it".to_owned(),
            title_set_by_user: false,
            pinned: false,
            pin_order: None,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            resume_session_id: None,
            automation_id: None,
            deleted_at: None,
            archived_at: None,
            settled_at: None,
            settled_by: None,
            snoozed_at: None,
            snoozed_until: None,
            woke_at: None,
            resume_at: None,
            auto_settle: true,
            browser: false,
            browser_profile_id: None,
            devices: false,
            unread: false,
            forked_from_chat_id: None,
            parent_chat_id: None,
            native_subagent: false,
            imported: None,
            plan_id: None,
            pull_requests: pr_url
                .map(|url| ot_client::domain::ChatPullRequest {
                    repository_id: ot_client::domain::RepositoryId::new_v7(),
                    url: url.to_owned(),
                    number: None,
                    merged_at: None,
                })
                .into_iter()
                .collect(),
            pending_repository_ids: Vec::new(),
            thread_folder: None,
            group_id: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
        },
        running: false,
        attention: ChatAttention::Idle,
    }
}

impl Harness {
    fn chats_loaded(&mut self, items: Vec<ChatListItem>) {
        self.app.update(Event::ChatList(chat_list::Event::Loaded {
            generation: 1,
            more: false,
            page: Page { items, next: None },
        }));
    }

    fn chat_changed(&mut self, item: ChatListItem) -> Vec<Effect> {
        self.app.update(Event::ChatList(chat_list::Event::Changed {
            generation: 1,
            item,
        }))
    }

    fn titles(&self) -> Vec<String> {
        self.view().toasts.into_iter().map(|t| t.title).collect()
    }
}

#[test]
fn a_pull_request_appearing_on_a_known_chat_toasts_with_both_buttons() {
    let mut h = Harness::new();
    let id = ChatId::new_v7();
    h.chats_loaded(vec![chat_item(id, None)]);
    assert!(h.view().toasts.is_empty());
    h.chat_changed(chat_item(id, Some(PR)));
    let toasts = h.view().toasts;
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts[0].title, "Pull request opened");
    assert_eq!(toasts[0].body.as_deref(), Some("OpenThrottle/apex#35"));
    assert_eq!(toasts[0].tone, ToastTone::Success);
    let labels: Vec<&str> = toasts[0].actions.iter().map(|a| a.label.as_str()).collect();
    assert_eq!(labels, ["Open PR", "Open chat"]);

    // The same URL again is not news; another URL is.
    h.chat_changed(chat_item(id, Some(PR)));
    assert_eq!(h.view().toasts.len(), 1);
    h.chat_changed(chat_item(
        id,
        Some("https://github.com/OpenThrottle/apex/pull/36"),
    ));
    let toasts = h.view().toasts;
    assert_eq!(toasts.len(), 1, "keyed per chat: it replaces in place");
    assert_eq!(toasts[0].body.as_deref(), Some("OpenThrottle/apex#36"));

    // Open PR opens the link; Open chat navigates.
    let effects = h.send(Intent::ToastAction {
        toast_id: toasts[0].id,
        action_id: toasts[0].actions[0].id,
    });
    assert!(effects.contains(&Effect::OpenUrl {
        url: "https://github.com/OpenThrottle/apex/pull/36".to_owned()
    }));
}

#[test]
fn a_pull_request_already_recorded_when_the_list_loads_is_not_news() {
    let mut h = Harness::new();
    let id = ChatId::new_v7();
    h.chats_loaded(vec![chat_item(id, Some(PR))]);
    h.chat_changed(chat_item(id, Some(PR)));
    assert!(h.view().toasts.is_empty());
    // A chat first seen from the stream has nothing to compare with.
    h.chat_changed(chat_item(ChatId::new_v7(), Some(PR)));
    assert!(h.view().toasts.is_empty());
    // A reload after a reconnect takes in a link opened meanwhile silently.
    h.online();
    h.chats_loaded(vec![chat_item(id, Some("https://github.com/o/r/pull/9"))]);
    h.chat_changed(chat_item(id, Some("https://github.com/o/r/pull/9")));
    assert!(h.view().toasts.is_empty());
}

#[test]
fn no_pull_request_toast_for_the_chat_on_screen() {
    let mut h = Harness::new();
    let id = ChatId::new_v7();
    h.chats_loaded(vec![chat_item(id, None)]);
    h.send(Intent::OpenChat {
        chat_id: Some(id.to_string()),
    });
    h.chat_changed(chat_item(id, Some(PR)));
    assert!(h.view().toasts.is_empty(), "{:?}", h.titles());
}

fn plan_run(plan_id: PlanId, status: RunStatus, reason: Option<&str>) -> PlanRun {
    PlanRun {
        id: RunId::new_v7(),
        plan_id,
        driver: "claude".to_owned(),
        model: None,
        branch: None,
        checkout: None,
        checkout_id: None,
        status,
        attempts: 1,
        cancel_requested_at: None,
        last_heartbeat_at: None,
        created_at: UnixMillis(10),
        updated_at: UnixMillis(10),
        settled_at: status.is_settled().then_some(UnixMillis(20)),
        head_sha: None,
        pr_number: None,
        pr_url: None,
        pr_merged_at: None,
        settled_reason: reason.map(str::to_owned),
        base_branch: None,
        base_sha: None,
        recovered_at: None,
        loop_id: None,
        job_id: None,
        agent_account: None,
        session_models: Vec::new(),
        gate: None,
    }
}

impl Harness {
    fn online(&mut self) {
        self.app
            .update(Event::Connection(ot_app_core::ConnectionEvent::Connected));
    }

    fn runs_loaded(&mut self, plan_id: PlanId, runs: Vec<PlanRun>) -> Vec<Effect> {
        self.app.update(Event::Detail(detail::Event::Loaded {
            plan_id,
            plan: None,
            tasks: Vec::new(),
            runs,
        }))
    }

    fn polled(&mut self, run: PlanRun) -> Vec<Effect> {
        self.app.update(Event::Run(run_screen::Event::OutputPolled {
            generation: u64::MAX,
            run_id: run.id,
            chunks: Vec::new(),
            run: Some(run),
        }))
    }
}

#[test]
fn an_open_run_is_polled_and_its_failure_toasts_sticky_with_the_reason() {
    let mut h = Harness::new();
    h.online();
    let plan_id = PlanId::new_v7();
    let open = plan_run(plan_id, RunStatus::InProgress, None);
    let effects = h.runs_loaded(plan_id, vec![open.clone()]);
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::PollOutput { run_id, generation: u64::MAX, .. } if *run_id == open.id
        )),
        "{effects:?}"
    );
    let again = h.polled(open.clone());
    assert!(
        again.iter().any(|e| matches!(
            e,
            Effect::PollOutput { run_id, generation: u64::MAX, .. } if *run_id == open.id
        )),
        "an open run is polled again: {again:?}"
    );
    assert!(h.view().toasts.is_empty(), "still open: nothing yet");

    let mut failed = open.clone();
    failed.status = RunStatus::Failed;
    failed.settled_reason = Some("tests failed".to_owned());
    h.polled(failed.clone());
    let toasts = h.view().toasts;
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts[0].tone, ToastTone::Error);
    assert_eq!(
        toasts[0].remaining_ms, None,
        "an error stays until dismissed"
    );
    assert_eq!(toasts[0].copy_text.as_deref(), Some("tests failed"));
    assert!(toasts[0].actions.iter().any(|a| a.label == "Open run"));

    // A repeated settle does not stack another.
    h.polled(failed.clone());
    h.runs_loaded(plan_id, vec![failed]);
    assert_eq!(h.view().toasts.len(), 1);
}

#[test]
fn a_run_that_completes_toasts_success_and_one_seen_settled_or_cancelled_does_not() {
    let mut h = Harness::new();
    h.online();
    let plan_id = PlanId::new_v7();
    // Settled when first seen (a replay, or opened later): not news.
    h.runs_loaded(plan_id, vec![plan_run(plan_id, RunStatus::Completed, None)]);
    assert!(h.view().toasts.is_empty());

    let open = plan_run(plan_id, RunStatus::Queued, None);
    h.runs_loaded(plan_id, vec![open.clone()]);
    let mut done = open.clone();
    done.status = RunStatus::Completed;
    h.polled(done);
    let toasts = h.view().toasts;
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts[0].title, "Plan run completed");
    assert_eq!(toasts[0].tone, ToastTone::Success);
    assert!(toasts[0].remaining_ms.is_some());

    let mut h = Harness::new();
    h.online();
    let open = plan_run(plan_id, RunStatus::InProgress, None);
    h.runs_loaded(plan_id, vec![open.clone()]);
    let mut cancelled = open;
    cancelled.status = RunStatus::Cancelled;
    h.polled(cancelled);
    assert!(h.view().toasts.is_empty(), "the user cancelled it");
}

fn watch_polls(effects: &[Effect]) -> Vec<RunId> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::PollOutput {
                run_id,
                generation: u64::MAX,
                ..
            } => Some(*run_id),
            _ => None,
        })
        .collect()
}

fn started(plan_id: PlanId) -> Event {
    Event::StatusChanged(ot_api::TaskStatusChanged {
        event_id: 1,
        task_id: ot_app_core::domain::TaskId::new_v7(),
        plan_id,
        status: ot_app_core::domain::WorkStatus::InProgress,
        at: UnixMillis(1),
    })
}

#[test]
fn a_reconnect_polls_an_open_run_again() {
    let mut h = Harness::new();
    h.online();
    let plan_id = PlanId::new_v7();
    let open = plan_run(plan_id, RunStatus::InProgress, None);
    h.runs_loaded(plan_id, vec![open.clone()]);
    h.app
        .update(Event::Connection(ot_app_core::ConnectionEvent::Lost {
            reason: "asleep".to_owned(),
        }));
    let effects = h
        .app
        .update(Event::Connection(ot_app_core::ConnectionEvent::Connected));
    assert_eq!(watch_polls(&effects), vec![open.id], "{effects:?}");
}

#[test]
fn a_failed_poll_leaves_exactly_one_chain() {
    let mut h = Harness::new();
    h.online();
    let plan_id = PlanId::new_v7();
    let (a, b) = (
        plan_run(plan_id, RunStatus::InProgress, None),
        plan_run(PlanId::new_v7(), RunStatus::InProgress, None),
    );
    h.runs_loaded(plan_id, vec![a.clone()]);
    h.runs_loaded(b.plan_id, vec![b.clone()]);
    let failed = h.app.update(Event::Run(run_screen::Event::PollFailed {
        generation: u64::MAX,
        run_id: a.id,
        failure: ot_app_core::client::ClientFailure::new(
            ot_app_core::client::FailureKind::Other,
            "boom",
        ),
    }));
    assert_eq!(
        watch_polls(&failed),
        vec![a.id],
        "only the failed run re-arms"
    );
    // Another event does not start a second chain for either run.
    let more = h.runs_loaded(plan_id, vec![a]);
    assert!(watch_polls(&more).is_empty(), "{more:?}");
}

#[test]
fn replayed_task_starts_for_one_plan_load_the_run_once() {
    let mut h = Harness::new();
    h.online();
    let plan_id = PlanId::new_v7();
    let loads = (0..5)
        .flat_map(|_| h.app.update(started(plan_id)))
        .filter(|e| matches!(e, Effect::LoadRun { .. }))
        .count();
    assert_eq!(loads, 1);
}

#[test]
fn no_watch_poll_while_the_run_screen_polls_the_run() {
    let mut h = Harness::new();
    h.online();
    let plan_id = PlanId::new_v7();
    let open = plan_run(plan_id, RunStatus::InProgress, None);
    h.send(Intent::OpenRun {
        plan_id: plan_id.to_string(),
        run_id: Some(open.id.to_string()),
    });
    let effects = h.app.update(Event::Run(run_screen::Event::Loaded {
        plan_id,
        plan_title: "P".to_owned(),
        tasks: Vec::new(),
        runs: vec![open.clone()],
    }));
    assert!(watch_polls(&effects).is_empty(), "{effects:?}");
    // The run screen's own answers keep the watch quiet too.
    let answered = h.app.update(Event::Run(run_screen::Event::OutputPolled {
        generation: 1,
        run_id: open.id,
        chunks: Vec::new(),
        run: Some(open),
    }));
    assert!(watch_polls(&answered).is_empty(), "{answered:?}");
}

// "Pull request merged" (OT plan 700f39eb): a chat's from the list stream, a run's after
// `PlanRunsChanged`.

fn merged_chat(id: ChatId, url: &str, merged: bool) -> ChatListItem {
    let mut item = chat_item(id, Some(url));
    item.chat.pull_requests[0].merged_at = merged.then_some(UnixMillis(50));
    item
}

fn merged_run(plan_id: PlanId, merged: bool) -> PlanRun {
    let mut run = plan_run(plan_id, RunStatus::Completed, None);
    run.pr_number = Some(35);
    if merged {
        run.pr_url = Some(PR.to_owned());
        run.pr_merged_at = Some(UnixMillis(60));
    }
    run
}

impl Harness {
    fn dismiss_all(&mut self) {
        for toast in self.view().toasts {
            self.send(Intent::DismissToast { toast_id: toast.id });
        }
    }

    fn plan_runs_changed(&mut self, plan_id: PlanId) -> Vec<Effect> {
        self.app
            .update(Event::EntityChanged(ot_client::EntityChanged {
                event_id: 1,
                change: ot_client::Change::PlanRunsChanged(plan_id),
                at: UnixMillis(70),
            }))
    }

    fn run_screen_loaded(&mut self, plan_id: PlanId, runs: Vec<PlanRun>) -> Vec<Effect> {
        self.app.update(Event::Run(run_screen::Event::Loaded {
            plan_id,
            plan_title: "Ship it".to_owned(),
            tasks: Vec::new(),
            runs,
        }))
    }
}

fn loads_runs(effects: &[Effect], plan_id: PlanId) -> bool {
    effects
        .iter()
        .any(|e| matches!(e, Effect::LoadRun { plan_id: id } if *id == plan_id))
}

#[test]
fn a_known_chats_pull_request_merging_toasts_once_with_both_buttons() {
    let mut h = Harness::new();
    let id = ChatId::new_v7();
    h.chats_loaded(vec![merged_chat(id, PR, false)]);
    h.chat_changed(merged_chat(id, PR, true));
    let toasts = h.view().toasts;
    assert_eq!(toasts.len(), 1, "{:?}", h.titles());
    assert_eq!(toasts[0].title, "Pull request merged");
    assert_eq!(toasts[0].body.as_deref(), Some("OpenThrottle/apex#35"));
    assert_eq!(toasts[0].tone, ToastTone::Success);
    let labels: Vec<&str> = toasts[0].actions.iter().map(|a| a.label.as_str()).collect();
    assert_eq!(labels, ["Open PR", "Open chat"]);
    let effects = h.send(Intent::ToastAction {
        toast_id: toasts[0].id,
        action_id: toasts[0].actions[0].id,
    });
    assert!(effects.contains(&Effect::OpenUrl { url: PR.to_owned() }));

    // The same merged chat again, or after a reconnect's replay, is not news.
    h.dismiss_all();
    h.chat_changed(merged_chat(id, PR, true));
    h.online();
    h.chat_changed(merged_chat(id, PR, true));
    assert!(h.view().toasts.is_empty(), "{:?}", h.titles());
}

#[test]
fn a_chat_first_seen_merged_is_not_news() {
    let mut h = Harness::new();
    let loaded = ChatId::new_v7();
    h.chats_loaded(vec![merged_chat(loaded, PR, true)]);
    h.chat_changed(merged_chat(loaded, PR, true));
    // First seen from the stream, already merged.
    h.chat_changed(merged_chat(ChatId::new_v7(), PR, true));
    // A pull request the chat did not have, arriving merged.
    let other = ChatId::new_v7();
    h.chats_loaded(vec![chat_item(other, None)]);
    h.chat_changed(merged_chat(other, PR, true));
    assert!(
        !h.titles().iter().any(|t| t == "Pull request merged"),
        "{:?}",
        h.titles()
    );
}

#[test]
fn a_new_pull_request_after_a_merge_is_opened_not_merged() {
    let mut h = Harness::new();
    let id = ChatId::new_v7();
    h.chats_loaded(vec![merged_chat(id, PR, false)]);
    h.chat_changed(merged_chat(id, PR, true));
    h.dismiss_all();
    h.chat_changed(merged_chat(
        id,
        "https://github.com/OpenThrottle/apex/pull/36",
        false,
    ));
    assert_eq!(h.titles(), ["Pull request opened"]);
}

#[test]
fn the_chat_on_screen_still_hears_its_merge_without_open_chat() {
    let mut h = Harness::new();
    let id = ChatId::new_v7();
    h.chats_loaded(vec![merged_chat(id, PR, false)]);
    h.send(Intent::OpenChat {
        chat_id: Some(id.to_string()),
    });
    h.chat_changed(merged_chat(id, PR, true));
    let toasts = h.view().toasts;
    let merged: Vec<_> = toasts
        .iter()
        .filter(|t| t.title == "Pull request merged")
        .collect();
    assert_eq!(merged.len(), 1, "{:?}", h.titles());
    let labels: Vec<&str> = merged[0].actions.iter().map(|a| a.label.as_str()).collect();
    assert_eq!(labels, ["Open PR"]);
}

#[test]
fn a_runs_pull_request_merging_loads_the_runs_and_toasts_once() {
    let mut h = Harness::new();
    h.online();
    let plan_id = PlanId::new_v7();
    let unmerged = merged_run(plan_id, false);
    h.runs_loaded(plan_id, vec![unmerged.clone()]);
    assert!(h.view().toasts.is_empty());

    let effects = h.plan_runs_changed(plan_id);
    assert!(loads_runs(&effects, plan_id), "{effects:?}");
    // A replay while that read is in flight asks nothing more.
    assert!(!loads_runs(&h.plan_runs_changed(plan_id), plan_id));

    let mut merged = merged_run(plan_id, true);
    merged.id = unmerged.id;
    h.run_screen_loaded(plan_id, vec![merged.clone()]);
    let toasts = h.view().toasts;
    assert_eq!(toasts.len(), 1, "{:?}", h.titles());
    assert_eq!(toasts[0].title, "Pull request merged");
    assert_eq!(toasts[0].body.as_deref(), Some("OpenThrottle/apex#35"));
    let labels: Vec<&str> = toasts[0].actions.iter().map(|a| a.label.as_str()).collect();
    assert_eq!(labels, ["Open PR", "Open run"]);

    // Seen again, or replayed after a reconnect: nothing new, and nothing to load.
    h.dismiss_all();
    h.runs_loaded(plan_id, vec![merged]);
    h.online();
    assert!(!loads_runs(&h.plan_runs_changed(plan_id), plan_id));
    assert!(h.view().toasts.is_empty(), "{:?}", h.titles());
}

#[test]
fn a_run_first_loaded_merged_and_an_unwatched_plan_raise_nothing() {
    let mut h = Harness::new();
    h.online();
    let plan_id = PlanId::new_v7();
    h.runs_loaded(plan_id, vec![merged_run(plan_id, true)]);
    assert!(!loads_runs(&h.plan_runs_changed(plan_id), plan_id));
    assert!(!loads_runs(&h.plan_runs_changed(PlanId::new_v7()), plan_id));
    assert!(h.view().toasts.is_empty(), "{:?}", h.titles());
}

#[tokio::test]
async fn the_memory_daemon_tells_both_merges_on_its_streams() -> anyhow::Result<()> {
    use ot_app_core::client::AppClient as _;
    let daemon = MemoryDaemon::empty();
    let plan_id = PlanId::new_v7();
    let mut run = merged_run(plan_id, false);
    run.plan_id = plan_id;
    daemon.add_run(run.clone());
    let mut changes = daemon.subscribe_entities(None).await?;
    daemon.merge_run_pull_request(run.id, PR);
    let heard = tokio::time::timeout(Duration::from_secs(2), changes.recv()).await?;
    assert_eq!(
        heard.map(|event| event.change),
        Some(ot_client::Change::PlanRunsChanged(plan_id))
    );
    let runs = daemon.run_list(plan_id).await?;
    assert_eq!(runs[0].pr_url.as_deref(), Some(PR));
    Ok(())
}

#[tokio::test]
async fn the_memory_daemon_marks_only_a_failed_run_recovered() -> anyhow::Result<()> {
    use ot_app_core::client::AppClient as _;
    let daemon = MemoryDaemon::empty();
    let plan_id = PlanId::new_v7();
    let failed = plan_run(plan_id, RunStatus::Failed, Some("tests failed"));
    daemon.add_run(failed.clone());

    let settled = daemon.run_mark_recovered(failed.id, 42).await?;
    assert!(settled.changed);
    assert_eq!(settled.run.status, RunStatus::Completed);
    assert_eq!(settled.run.pr_number, Some(42));
    assert!(settled.run.recovered_at.is_some());
    assert_eq!(settled.run.settled_reason.as_deref(), Some("tests failed"));

    let again = daemon.run_mark_recovered(failed.id, 43).await?;
    assert!(!again.changed);
    assert_eq!(again.run.pr_number, Some(42));
    Ok(())
}

// ----- several windows (plan 01a2785b) -----

impl Harness {
    /// One window of several: its daemon news and toast links go to the window group.
    fn grouped() -> Self {
        let mut h = Self::new();
        h.app = App::new(
            AppConfig {
                clock: Clock::from_fn({
                    let ms = Arc::clone(&h.ms);
                    move || ms.load(Ordering::SeqCst)
                }),
                window_group: true,
                ..AppConfig::default()
            },
            None,
            1_000_000,
        );
        h
    }
}

#[test]
fn in_a_window_group_a_settled_run_is_news_for_the_group_not_a_toast_here() {
    let mut h = Harness::grouped();
    h.online();
    let plan_id = PlanId::new_v7();
    let open = plan_run(plan_id, RunStatus::InProgress, None);
    h.runs_loaded(plan_id, vec![open.clone()]);
    let mut done = open;
    done.status = RunStatus::Completed;
    let effects = h.polled(done);
    let news: Vec<&Toast> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::NewsToast(toast) => Some(toast),
            _ => None,
        })
        .collect();
    assert_eq!(news.len(), 1, "{effects:?}");
    assert!(
        h.view().toasts.is_empty(),
        "the group shows it, in the front window"
    );

    // The group hands it to the front window, which shows it.
    h.app
        .update(Event::Window(WindowEvent::ShowToast(news[0].clone())));
    let toasts = h.view().toasts;
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts[0].title, "Plan run completed");

    // Its link goes through the group too, to the window that shows the run.
    let open_run = toasts[0]
        .actions
        .iter()
        .find(|a| a.label == "Open run")
        .expect("Open run");
    let effects = h.send(Intent::ToastAction {
        toast_id: toasts[0].id,
        action_id: open_run.id,
    });
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::OpenLink(ToastLink::Run { plan_id: id, .. }) if *id == plan_id
        )),
        "{effects:?}"
    );
}

#[test]
fn a_toast_for_an_action_in_a_window_stays_in_it() {
    let mut h = Harness::grouped();
    h.raise(Toast::error("Could not save", "disk full"));
    assert_eq!(h.view().toasts.len(), 1);
}

#[test]
fn going_to_a_thread_open_in_a_background_tab_selects_that_tab() {
    let mut h = Harness::grouped();
    h.online();
    let chat_id = ChatId::new_v7();
    h.send(Intent::WindowTab {
        input: WindowTabInput::Open {
            target: TabTarget::Thread {
                chat_id: Some(chat_id.to_string()),
            },
            background: true,
        },
    });
    let tabs = h.view().open_tabs.tabs;
    assert_eq!(tabs.len(), 2);
    assert!(tabs[0].active, "the thread opened behind");

    h.app
        .update(Event::Window(WindowEvent::Show(ToastLink::Chat(chat_id))));
    let tabs = h.view().open_tabs.tabs;
    assert_eq!(tabs.len(), 2, "no new tab");
    assert!(tabs[1].active, "the thread's tab is selected");

    // A plan open nowhere opens in the active tab.
    let plan_id = PlanId::new_v7();
    h.app
        .update(Event::Window(WindowEvent::Show(ToastLink::Plan(plan_id))));
    let view = h.view();
    assert_eq!(view.open_tabs.tabs.len(), 2);
    assert!(matches!(view.screen, ScreenView::PlanDetail { .. }));
}
