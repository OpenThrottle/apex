//! One conversation (ADR-24): the thread of turns, the run-phase strip with Stop, the queue
//! strip and the composer. Which buttons work, what they say and why one is disabled all come
//! from the `ChatView`; this file draws it and sends intents.

use dioxus::prelude::*;
use ot_app_core::domain::PermissionChoice;
use ot_app_core::{
    ActivityDetailView, ActivityGroupView, ActivityKind, ActivityStepView, AppSurfaceView,
    ArchivedBarView, ChatPhase, ChatView, ComposerStyle, Intent, LinkedIssueChipView,
    PermissionCardView, PermissionOutcome, QuestionCardView, QuestionOutcome, QuestionReply,
    QuestionView, QueuedTurnView, SessionDividerView, Tone, TurnItemView, TurnView,
};
use ot_app_core::{PromptSegment, TurnAttachmentView, composer_editor::mention_text};

use crate::changes::{ChangesPanel, Review};
use crate::chat_list::open_chat;
use crate::common::{Banner, Dot, Empty, Icon, Pill, send, tone as tone_class};
use crate::composer::{AttachmentThumb, Composer};
use crate::file_icon::FileIcon;
use crate::markdown::Markdown;
use crate::rewind::{MessageFooter, RewindDialog, RewindMarker};
use crate::sandbox::{FrameMessage, SandboxFrame};
use crate::worktree_picker::{RepositoryChips, RepositoryPickerDialog, WorktreePrompts};

const ICON_STOP: &str = "M7 7h10v10H7z";
const ICON_RETRY: &str = "M3 12a9 9 0 1 0 3-6.7L3 8M3 3v5h5";
const ICON_WARN: &str = "M12 3l10 18H2zM12 10v5M12 18h.01";
const ICON_CHECK: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM8 12l3 3 5-6";
const ICON_CLOCK: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM12 7v5l3 2";
const ICON_REMOVE: &str = "M6 6l12 12M18 6L6 18";
const ICON_FULLSCREEN: &str = "M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5";
const ICON_ASK: &str =
    "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM9.5 9.5a2.5 2.5 0 1 1 3.5 2.3c-.6.3-1 .9-1 1.6M12 17h.01";
/// A delegated agent: a person with a smaller one beside them.
const ICON_AGENT: &str = "M9 11a4 4 0 1 0 0-8a4 4 0 0 0 0 8zM2 21v-1a6 6 0 0 1 12 0v1M17 11a3 3 0 1 0 0-6M22 21v-1a5 5 0 0 0-4-4.9";

/// How a settled permission request or app ask reads: its verb and its icon.
const fn outcome_mark(outcome: PermissionOutcome) -> (&'static str, &'static str) {
    match outcome {
        PermissionOutcome::Allowed => ("Allowed", ICON_CHECK),
        PermissionOutcome::AllowedByRule => ("Allowed by rule", ICON_CHECK),
        PermissionOutcome::Denied => ("Denied", ICON_REMOVE),
        PermissionOutcome::Cancelled => ("Cancelled", ICON_STOP),
        PermissionOutcome::Interrupted => ("Interrupted", ICON_CLOCK),
    }
}

#[component]
pub fn ChatScreen(view: ChatView, online: bool) -> Element {
    let key = view.chat_id.clone().unwrap_or_else(|| "new".to_owned());
    // A link a sandboxed surface asked to open (app-core checked it is http, https or mailto),
    // once per token: one asked for before this screen appeared is not opened again.
    let open_link = view.open_link.clone();
    let mut opened = use_signal(|| open_link.as_ref().map(|link| link.token));
    use_effect(use_reactive!(|open_link| {
        if let Some(link) = open_link
            && *opened.peek() != Some(link.token)
            && let Ok(url) = serde_json::to_string(&link.url)
        {
            opened.set(Some(link.token));
            document::eval(&format!("window.open({url}, '_blank', 'noopener');"));
        }
    }));
    // On a wide window the open changes review narrows the conversation to a column beside the
    // file list and the diff; app-core sends the review only then.
    let reviewing = view.changes.review.is_some();
    // A thread not started is the new thread page, not an empty conversation.
    if let Some(page) = view.new_thread.clone() {
        return rsx! {
            div { class: "chat new",
                crate::new_thread::NewThreadPage { view: view.clone(), page, online }
            }
        };
    }
    // Only the thread draws the turns, and a long one's take milliseconds to copy: everything else
    // gets the view with just the newest, which is all the phase strip reads.
    let mut view = view;
    let turns = std::mem::take(&mut view.turns);
    view.turns = turns.last().cloned().into_iter().collect();
    let thread = ChatView {
        turns,
        ..view.clone()
    };
    rsx! {
        div { class: if reviewing { "chat reviewing" } else { "chat" },
            if view.strip_visible {
                ThreadStrip { view: view.clone() }
            }
            RepositoryPickerDialog { view: view.thread_repositories.clone() }
            if reviewing {
                div { class: "review",
                    section { class: "review-convo", aria_label: "Conversation",
                        Thread { view: thread }
                        ThreadFoot { view: view.clone(), online, key_: key.clone(), style: ComposerStyle::ThreadRow }
                    }
                    Review { view: view.changes.clone() }
                }
            } else {
                Thread { view: thread }
                if view.changes.visible {
                    ChangesPanel { view: view.changes.clone() }
                }
                ThreadFoot { view: view.clone(), online, key_: key.clone(), style: ComposerStyle::Thread }
            }
            if let Some(rewind) = &view.rewind {
                RewindDialog { view: rewind.clone() }
            }
        }
    }
}

/// What sits under the thread: the offline note, the run phase and queue strips, the worktree
/// prompts and the composer (one compact row beside the review).
#[component]
fn ThreadFoot(view: ChatView, online: bool, key_: String, style: ComposerStyle) -> Element {
    rsx! {
        if !online {
            div { class: "chat-offline", "You are offline. Threads are read-only until the daemon is back." }
        }
        // Stop is on the toolbar here; the plan dock draws its own in this strip.
        if view.phase != ChatPhase::Idle {
            PhaseStrip { view: view.clone(), stop: false }
        }
        if !view.queued.is_empty() {
            QueueStrip { view: view.clone() }
        }
        WorktreePrompts { prompts: view.worktree_prompts.clone() }
        // Keyed by chat, so switching chats starts the composer's typing state afresh.
        if let Some(bar) = &view.archived {
            ArchivedBar { chat_id: view.chat_id.clone(), bar: bar.clone() }
        } else {
            Composer { key: "{key_}", composer: view.composer.clone(), online, focus: view.focus_composer, style }
        }
    }
}

/// An archived chat's composer, replaced: why it cannot send, and a way back.
#[component]
fn ArchivedBar(chat_id: Option<String>, bar: ArchivedBarView) -> Element {
    rsx! {
        div { class: "archived-bar", role: "status",
            span { class: "archived-bar-text", "{bar.message}" }
            button {
                class: "btn primary",
                disabled: chat_id.is_none(),
                onclick: move |_| {
                    if let Some(chat_id) = chat_id.clone() {
                        send(Intent::UnarchiveChat { chat_id });
                    }
                },
                "{bar.action_label}"
            }
        }
    }
}

/// The strip under the toolbar: a chip for each repository and its branch, Add a repository, and
/// the linked issues. app-core says when it shows (`strip_visible`).
#[component]
fn ThreadStrip(view: ChatView) -> Element {
    rsx! {
        div { class: "thread-strip", role: "group", aria_label: "Repositories and linked issues",
            RepositoryChips { view: view.thread_repositories.clone() }
            if !view.linked_issues.is_empty() {
                span { class: "strip-label", "Linked" }
                LinkedIssues { chips: view.linked_issues.clone(), hint: view.linked_issues_hint.clone() }
            }
        }
    }
}

/// The issues linked to the chat, in the strip: a muted chip once a turn has carried it
/// to the agent, an accent one while it waits for the next send.
#[component]
fn LinkedIssues(chips: Vec<LinkedIssueChipView>, hint: Option<String>) -> Element {
    rsx! {
        div { class: "issue-chips",
            for chip in chips.iter().cloned() {
                {
                    let (open_repo, open_key) = (chip.repository_id.clone(), chip.key.clone());
                    let (drop_repo, drop_key) = (chip.repository_id.clone(), chip.key.clone());
                    let tip = format!("{}\n{}", chip.title, chip.url);
                    rsx! {
                        span {
                            key: "{chip.repository_id}/{chip.key}",
                            class: if chip.sent { "issue-chip sent" } else { "issue-chip" },
                            button {
                                r#type: "button",
                                class: "issue-chip-open",
                                title: "{tip}",
                                onclick: move |_| send(Intent::OpenLinkedIssue {
                                    repository_id: open_repo.clone(),
                                    key: open_key.clone(),
                                }),
                                span { class: "mono", "{chip.display_key}" }
                                span { class: "issue-chip-title", "{chip.title}" }
                            }
                            button {
                                r#type: "button",
                                class: "issue-chip-remove",
                                title: "{chip.remove_label}",
                                aria_label: "{chip.remove_label}",
                                onclick: move |_| send(Intent::UnlinkChatIssue {
                                    repository_id: drop_repo.clone(),
                                    key: drop_key.clone(),
                                }),
                                Icon { d: ICON_REMOVE }
                            }
                        }
                    }
                }
            }
            if let Some(hint) = hint {
                span { class: "issue-chips-hint", "{hint}" }
            }
        }
    }
}

/// How many turns a thread opens with: enough to fill the view in nearly every thread. The rest
/// follow once these are painted, since drawing a whole page of long turns takes several times as
/// long as drawing the ones in view (plan 01a25c16).
const FIRST_TURNS: usize = 2;

/// Answers once the page has painted what it was last sent. A page that draws no frames (a hidden
/// window) answers a moment later instead.
const AFTER_PAINT: &str = r"
let told = false;
const tell = () => { if (!told) { told = true; dioxus.send(true); } };
requestAnimationFrame(() => setTimeout(tell, 0));
setTimeout(tell, 250);
";

/// How many of a thread's oldest turns wait until its newest are painted: none once `drawn`.
fn held_back(turns: usize, drawn: bool) -> usize {
    if drawn {
        0
    } else {
        turns.saturating_sub(FIRST_TURNS)
    }
}

#[component]
pub(crate) fn Thread(view: ChatView) -> Element {
    // The chat whose turns are all drawn, and the wait for the first paint of one that is not.
    let mut drawn = use_signal(|| None::<String>);
    let mut waiting = use_signal(|| None::<dioxus::core::Task>);
    let chat_id = view.chat_id.clone();
    let held = held_back(view.turns.len(), *drawn.read() == chat_id);
    let holding = held > 0;
    let has_turns = !view.turns.is_empty();
    use_effect(use_reactive!(|(chat_id, has_turns, holding)| {
        if let Some(wait) = waiting.take() {
            wait.cancel();
        }
        if !has_turns || *drawn.peek() == chat_id {
            return;
        }
        if !holding {
            drawn.set(chat_id);
            return;
        }
        waiting.set(Some(spawn(async move {
            let mut painted = document::eval(AFTER_PAINT);
            // Whatever it says: a page that cannot tell still gets its turns.
            let _ = painted.recv::<bool>().await;
            drawn.set(chat_id);
        })));
    }));
    rsx! {
        // column-reverse keeps the newest content in view without any scrolling code.
        div { class: "thread",
            div { class: "thread-inner",
                if let Some(banner) = &view.banner {
                    Banner { text: banner.clone(), tone: view.banner_tone }
                }
                if view.loading_earlier {
                    div { class: "list-footer", span { class: "spinner", "Loading earlier…" } }
                } else if view.can_load_earlier && !holding {
                    div { class: "list-footer",
                        button { class: "btn", onclick: move |_| send(Intent::LoadEarlierTurns), "Load earlier" }
                    }
                }
                if view.turns.is_empty() {
                    if view.loading {
                        div { class: "empty", "Loading…" }
                    } else {
                        Empty {
                            text: view.empty_message.clone().unwrap_or_else(|| {
                                "Ask the agent anything. It runs in the targets you pick below.".to_owned()
                            }),
                        }
                    }
                }
                for turn in view.turns.iter().skip(held) {
                    Fragment { key: "{turn.id}",
                        if let Some(divider) = &turn.divider {
                            SessionDivider { divider: divider.clone() }
                        }
                        Turn { turn: turn.clone() }
                    }
                }
                if let Some(divider) = &view.trailing_divider {
                    SessionDivider { divider: divider.clone() }
                }
            }
        }
    }
}

/// A line across the thread where a new agent session begins; a compaction's summary folds away
/// beneath it.
#[component]
fn SessionDivider(divider: SessionDividerView) -> Element {
    rsx! {
        div { class: "session-divider", role: "separator", aria_label: "{divider.label}",
            div { class: "session-divider-line",
                span { class: "session-divider-label", "{divider.label}" }
            }
            if let Some(summary) = &divider.summary {
                details { class: "thinking session-summary",
                    summary { "Summary" }
                    div { class: "thinking-text", "{summary}" }
                }
            }
        }
    }
}

/// The sent prompt in its bubble ([`PromptText`]).
#[component]
fn PromptBubble(segments: Vec<PromptSegment>) -> Element {
    rsx! {
        div { class: "bubble",
            PromptText { segments }
        }
    }
}

/// A prompt's text, with each `@path` mention drawn as a pill showing the type icon and the
/// filename, the full path as its tooltip. Copying a selection yields the prompt as written: the
/// pill's label is not selectable and a visually hidden `@path` stands in for it. Shared by the
/// thread's bubbles and a schedule's Prompt tab.
#[component]
pub(crate) fn PromptText(segments: Vec<PromptSegment>) -> Element {
    rsx! {
        for (n , segment) in segments.into_iter().enumerate() {
            match segment {
                PromptSegment::Text { text } => rsx! {
                    span { key: "{n}", "{text}" }
                },
                PromptSegment::FileMention { path, label, icon } => {
                    let written = mention_text(&path);
                    let written = written.trim_end().to_owned();
                    rsx! {
                        span {
                            key: "{n}",
                            class: "file-pill",
                            role: "img",
                            title: "{path}",
                            aria_label: "File {path}",
                            FileIcon { kind: icon }
                            span { class: "file-pill-label", aria_hidden: "true", "{label}" }
                            span { class: "file-pill-copy", aria_hidden: "true", "{written}" }
                        }
                    }
                }
            }
        }
    }
}

/// The images a sent turn carried, as thumbnails under its prompt: a blank tile until one has
/// loaded, its name alone when it could not be fetched.
#[component]
fn TurnImages(images: Vec<TurnAttachmentView>) -> Element {
    rsx! {
        div { class: "turn-images", role: "list", aria_label: "Attached images",
            for image in images {
                div { key: "{image.id}", class: "turn-image", role: "listitem", title: "{image.file_name}",
                    if image.failed {
                        span { class: "turn-image-missing", "{image.file_name}" }
                    } else {
                        AttachmentThumb { image_key: image.id.clone(), name: image.file_name.clone() }
                    }
                }
            }
        }
    }
}

#[component]
fn Turn(turn: TurnView) -> Element {
    if turn.is_rewind_marker {
        return rsx! { RewindMarker { turn } };
    }
    let show_status = turn.is_running || matches!(turn.tone, Tone::Danger | Tone::Warning);
    let id = turn.id.clone();
    // The surface of this turn shown full screen, if one is: its asks are drawn over it.
    let fullscreen_call = turn.items.iter().find_map(|item| match item {
        TurnItemView::App {
            id,
            fullscreen: true,
            ..
        }
        | TurnItemView::Visual {
            id,
            fullscreen: true,
            ..
        } => Some(id.clone()),
        _ => None,
    });
    rsx! {
        article { class: "turn",
            div { class: "msg",
                div { class: "bubble-row",
                    PromptBubble { segments: turn.prompt_segments.clone() }
                }
                if !turn.attachments.is_empty() {
                    TurnImages { images: turn.attachments.clone() }
                }
                MessageFooter { turn: turn.clone() }
            }
            for (n, item) in turn.items.iter().enumerate() {
                Item {
                    key: "{n}",
                    turn_id: id.clone(),
                    item: item.clone(),
                    fullscreen_call: fullscreen_call.clone(),
                }
            }
            if let Some(doc) = &turn.streaming {
                Markdown { doc: doc.clone() }
            }
            if let Some(failure) = &turn.failure {
                div { class: "failure",
                    Banner { text: failure.clone(), tone: Tone::Danger }
                    if turn.can_retry || turn.retry_disabled_reason.is_some() {
                        div { class: "failure-actions",
                            button {
                                class: "btn",
                                disabled: !turn.can_retry,
                                onclick: move |_| send(Intent::RetryTurn { turn_id: id.clone() }),
                                Icon { d: ICON_RETRY }
                                "Retry"
                            }
                            if !turn.can_retry && let Some(reason) = &turn.retry_disabled_reason {
                                span { class: "caption", "{reason}" }
                            }
                        }
                    }
                }
            }
            if show_status || turn.usage.is_some() || turn.billed_account.is_some() {
                div { class: "turn-footer",
                    if show_status {
                        Pill { label: turn.status_label.clone(), tone: turn.tone }
                    }
                    if let Some(usage) = &turn.usage {
                        span { class: "caption", "{usage.label}" }
                    }
                    if let Some(account) = &turn.billed_account {
                        span { class: "caption", title: "Billed to {account}", "{account}" }
                    }
                }
            }
        }
    }
}

/// A sandboxed surface in the transcript, an MCP App or a visual reply (`call_id`'s), under a header
/// naming it with a button to show it full screen. Full screen, it fills the chat (the screen on a
/// phone) and the button closes it, as Escape does, pressed on the surface or in its frame. Both
/// ways the frame stays the same element, so the content's state survives the switch.
#[component]
fn Surface(
    call_id: String,
    label: String,
    html: String,
    #[props(default)] outbox: Vec<String>,
    #[props(default)] border: bool,
    fullscreen: bool,
) -> Element {
    let toggle_id = format!("surface-toggle-{call_id}");
    // The keyboard follows the switch: to the close button on entering, back to the expand button
    // on leaving, so Escape and Tab act on the surface the user is looking at.
    let mut seen = use_signal(|| fullscreen);
    let focus_id = toggle_id.clone();
    use_effect(use_reactive!(|fullscreen| {
        if *seen.peek() != fullscreen {
            seen.set(fullscreen);
            if let Ok(id) = serde_json::to_string(&focus_id) {
                document::eval(&format!(
                    "requestAnimationFrame(() => document.getElementById({id})?.focus());"
                ));
            }
        }
    }));
    let class = match (fullscreen, border) {
        (true, _) => "app-surface app-fullscreen",
        (false, true) => "app-surface app-bordered",
        (false, false) => "app-surface",
    };
    let (action, icon, intent) = if fullscreen {
        ("Exit full screen", ICON_REMOVE, Intent::LeaveAppFullscreen)
    } else {
        (
            "Full screen",
            ICON_FULLSCREEN,
            Intent::EnterAppFullscreen {
                call_id: call_id.clone(),
            },
        )
    };
    let frame_call = call_id.clone();
    rsx! {
        div {
            class,
            role: if fullscreen { "dialog" } else { "group" },
            aria_label: "{label}",
            onkeydown: move |event| {
                if fullscreen && event.key() == Key::Escape {
                    event.prevent_default();
                    send(Intent::LeaveAppFullscreen);
                }
            },
            div { class: "surface-bar",
                span { class: "surface-title", "{label}" }
                button {
                    id: "{toggle_id}",
                    class: "icon-btn",
                    aria_label: action,
                    title: action,
                    onclick: move |_| send(intent.clone()),
                    Icon { d: icon }
                }
            }
            SandboxFrame {
                content: html,
                label: label.clone(),
                outbox,
                on_message: move |message: FrameMessage| send(Intent::SurfaceMessage {
                    call_id: frame_call.clone(),
                    json: message.json,
                    dark: message.dark,
                }),
                on_escape: move |()| {
                    if fullscreen {
                        send(Intent::LeaveAppFullscreen);
                    }
                },
            }
        }
    }
}

/// One item of a turn. `fullscreen_call` is the tool call whose surface is full screen, if one of
/// this turn's is: that surface's asks are drawn over it, where the user can see them.
#[component]
fn Item(turn_id: String, item: TurnItemView, fullscreen_call: Option<String>) -> Element {
    match item {
        TurnItemView::Text { doc } => rsx! { Markdown { doc } },
        TurnItemView::Activity { group } => rsx! {
            ActivityGroup { key: "{group.id}", group }
        },
        TurnItemView::PermissionDenied { tool, message } => rsx! {
            div { class: "denied", role: "note",
                Icon { d: ICON_WARN }
                span { "{tool}: {message}" }
            }
        },
        TurnItemView::Warning { message } => rsx! {
            div { class: "denied", role: "note",
                Icon { d: ICON_WARN }
                span { "{message}" }
            }
        },
        TurnItemView::Visual {
            id,
            label,
            html,
            fullscreen,
            ..
        } => rsx! {
            Surface {
                key: "{id}",
                call_id: id,
                label,
                html,
                fullscreen,
            }
        },
        TurnItemView::App {
            id,
            label,
            state,
            outbox,
            fullscreen,
        } => match state {
            AppSurfaceView::Loading => rsx! {
                div { class: "app-surface app-note caption", role: "status",
                    span { class: "spinner", "Loading the app…" }
                }
            },
            AppSurfaceView::Unavailable { message } => rsx! {
                div { class: "app-surface app-note caption", role: "note",
                    Icon { d: ICON_WARN }
                    span { "{message}" }
                }
            },
            AppSurfaceView::Ready { html, border } => rsx! {
                Surface {
                    key: "{id}",
                    call_id: id,
                    label,
                    html,
                    outbox,
                    border,
                    fullscreen,
                }
            },
        },
        TurnItemView::PermissionPrompt {
            request_id,
            tool,
            summary,
            input,
            in_flight,
            can_respond,
            card,
            ..
        } => rsx! {
            PermissionCard {
                tool,
                summary,
                input,
                card,
                in_flight,
                can_respond,
                deny_reason: true,
                on_answer: move |(choice, message)| send(Intent::AnswerPermission {
                    turn_id: turn_id.clone(),
                    request_id: request_id.clone(),
                    choice,
                    message,
                }),
            }
        },
        TurnItemView::QuestionPrompt {
            request_id,
            questions,
            in_flight,
            can_respond,
            card,
        } => rsx! {
            QuestionCard {
                key: "{request_id}",
                turn_id,
                request_id: request_id.clone(),
                questions,
                card,
                in_flight,
                can_respond,
            }
        },
        TurnItemView::Child {
            chat_id,
            title,
            detail,
        } => rsx! {
            ChildCard { chat_id, title, detail }
        },
        TurnItemView::ChildAsk {
            child_chat_id,
            child_turn_id,
            request_id,
            label,
            summary,
            is_question,
            outcome,
            in_flight,
            can_respond,
            ..
        } => match outcome {
            Some(outcome) => rsx! {
                div { class: "perm-done", role: "note",
                    Icon { d: if outcome == "Allowed" || outcome == "Answered" { ICON_CHECK } else { ICON_REMOVE } }
                    span { class: "perm-done-text", "{outcome}: {label} \u{2014} {summary}" }
                }
            },
            None => rsx! {
                ChildAskCard {
                    child_chat_id,
                    child_turn_id,
                    request_id,
                    label,
                    summary,
                    is_question,
                    in_flight,
                    can_respond,
                }
            },
        },
        TurnItemView::QuestionResolved {
            id,
            replies,
            outcome,
            line,
            open,
        } => {
            let (_, icon) = match outcome {
                QuestionOutcome::Answered => ("Answered", ICON_CHECK),
                QuestionOutcome::Declined => ("Skipped", ICON_REMOVE),
                QuestionOutcome::Cancelled => ("Cancelled", ICON_STOP),
                QuestionOutcome::Interrupted => ("Interrupted", ICON_CLOCK),
            };
            rsx! {
                ResolvedCard { key: "{id}", id, icon, line, open,
                    for (n , reply) in replies.iter().enumerate() {
                        div { key: "{n}", class: "resolved-reply",
                            div { class: "question-text", "{reply.question}" }
                            if !reply.answer.is_empty() {
                                div { "{reply.answer}" }
                            }
                        }
                    }
                }
            }
        }
        TurnItemView::AppAsk {
            call_id,
            ask,
            can_respond,
        } => {
            let ask_id = ask.ask_id;
            let over = fullscreen_call.as_deref() == Some(call_id.as_str());
            rsx! {
                div { class: if over { "app-ask app-ask-over" } else { "app-ask" },
                    PermissionCard {
                        card: ot_app_core::app_ask_card(&ask.action, &ask.asker),
                        tool: ask.action,
                        summary: ask.summary,
                        input: ask.input,
                        in_flight: false,
                        can_respond,
                        deny_reason: false,
                        on_answer: move |(choice, _)| send(Intent::AnswerAppAsk {
                            call_id: call_id.clone(),
                            ask_id,
                            choice,
                        }),
                    }
                }
            }
        }
        TurnItemView::AppAskDecided { decided } => {
            let (verb, icon) = outcome_mark(decided.outcome);
            let first_line = decided
                .summary
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned();
            rsx! {
                div { class: "perm-done", role: "note",
                    Icon { d: icon }
                    span { class: "perm-done-text", "{verb} {decided.action}: {first_line}" }
                }
            }
        }
        TurnItemView::PermissionResolved {
            id,
            tool,
            summary,
            outcome,
            message,
            line,
            open,
        } => {
            let (verb, icon) = outcome_mark(outcome);
            rsx! {
                ResolvedCard { key: "{id}", id, icon, line, open,
                    div { class: "resolved-reply",
                        div { class: "question-text", "{verb} {tool}" }
                        pre { class: "code", "{summary}" }
                        if let Some(message) = &message {
                            div { "{message}" }
                        }
                    }
                }
            }
        }
    }
}

/// A settled permission request or question: one summary line that opens to the full card.
/// Closed, it renders no body.
#[component]
fn ResolvedCard(
    id: String,
    icon: &'static str,
    line: String,
    open: bool,
    children: Element,
) -> Element {
    rsx! {
        div { class: "resolved",
            button {
                r#type: "button",
                class: "perm-done resolved-toggle",
                aria_expanded: "{open}",
                onclick: move |_| send(Intent::ToggleResolvedCard { card_id: id.clone() }),
                Icon { d: icon }
                span { class: "perm-done-text", "{line}" }
            }
            if open {
                div { class: "resolved-body", {children} }
            }
        }
    }
}

/// A run of thinking and tool calls, folded. Closed it is one quiet line (verb, elapsed, counts,
/// and the failure note at the right) and draws no step rows; open it lists a row per step, and
/// a clicked row shows its detail under it, one at a time (app-core closes the others).
#[component]
fn ActivityGroup(group: ActivityGroupView) -> Element {
    let group_id = group.id.clone();
    let counts = group
        .counts
        .iter()
        .map(|c| c.label.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    rsx! {
        div { class: "act-group", "data-open": "{group.open}",
            button {
                r#type: "button",
                class: "act-head",
                aria_expanded: "{group.open}",
                title: "{group.summary}",
                onclick: move |_| send(Intent::ToggleActivityGroup { group_id: group_id.clone() }),
                if group.running {
                    Dot { tone: Tone::Active, active: true }
                }
                span { class: "act-verb", "{group.verb}" }
                if let Some(elapsed) = &group.elapsed_label {
                    span { class: "act-meta", "\u{b7} {elapsed}" }
                }
                if !counts.is_empty() {
                    span { class: "act-meta act-counts", "\u{b7} {counts}" }
                }
                span { class: "spacer" }
                if let Some(failure) = &group.failure {
                    span { class: "act-failure", "{failure.note}" }
                }
            }
            if group.open {
                div { class: "act-steps",
                    for step in group.steps.iter() {
                        ActivityStep { key: "{step.id}", group_id: group.id.clone(), step: step.clone() }
                    }
                }
            }
        }
    }
}

/// One step row of an open group, and its detail when the user opened it.
#[component]
fn ActivityStep(group_id: String, step: ActivityStepView) -> Element {
    let step_id = step.id.clone();
    let mono = step.kind != ActivityKind::Thought;
    rsx! {
        div { class: "act-step",
            button {
                r#type: "button",
                class: "act-row",
                aria_expanded: "{step.open}",
                onclick: move |_| send(Intent::ToggleActivityStep {
                    group_id: group_id.clone(),
                    step_id: step_id.clone(),
                }),
                span { class: "act-kind", "{step.kind_label}" }
                span { class: if mono { "act-target mono" } else { "act-target" }, "{step.target}" }
                if let Some(note) = &step.result_note {
                    span { class: "act-note {tone_class(step.tone)}", "{note}" }
                }
                if let Some(duration) = &step.duration_label {
                    span { class: "act-dur", "{duration}" }
                }
            }
            if step.open {
                div { class: "act-detail",
                    match &step.detail {
                        ActivityDetailView::Thought { text } => rsx! {
                            pre { class: "code", "{text}" }
                        },
                        ActivityDetailView::Tool { call } => rsx! {
                            // A command's input is the target the row already shows; an edit's
                            // input is the diff excerpt.
                            if call.output.is_none() || matches!(step.kind, ActivityKind::Edit | ActivityKind::Other) {
                                pre { class: "code", "{call.input}" }
                            }
                            if let Some(output) = &call.output {
                                pre { class: if call.is_error { "code error" } else { "code" }, "{output}" }
                            }
                        },
                    }
                }
            }
        }
    }
}

/// One question's state on its card: the picked labels and the user's own words.
#[derive(Clone, Debug, Default, PartialEq)]
struct Picked {
    labels: Vec<String>,
    other: String,
}

impl Picked {
    /// The answer to send: the picked labels joined with ", ", then the user's own words.
    fn answer(&self) -> String {
        let other = self.other.trim();
        let mut parts: Vec<&str> = self.labels.iter().map(String::as_str).collect();
        if !other.is_empty() {
            parts.push(other);
        }
        parts.join(", ")
    }
}

/// The replies for `questions`, or `None` while one has no answer yet.
fn replies(questions: &[QuestionView], picked: &[Picked]) -> Option<Vec<QuestionReply>> {
    questions
        .iter()
        .zip(picked)
        .map(|(question, picked)| {
            let answer = picked.answer();
            (!answer.is_empty()).then(|| QuestionReply {
                question: question.question.clone(),
                answer,
            })
        })
        .collect()
}

/// A clarifying question the agent is waiting on, under any access mode. Options are chips (one
/// pick, or several for a multi-select question), with a field for the user's own words. Like the
/// permission card it is focusable: Enter answers once every question has an answer, and Esc
/// skips the question (the agent is told no answer came). It shares the permission card's class,
/// so Esc never stops the turn from here.
#[component]
fn QuestionCard(
    turn_id: String,
    request_id: String,
    questions: Vec<QuestionView>,
    card: QuestionCardView,
    in_flight: bool,
    can_respond: bool,
) -> Element {
    let count = questions.len();
    let mut picked = use_signal(move || vec![Picked::default(); count]);
    let ready = replies(&questions, &picked()).is_some();
    let submit = {
        let (turn_id, request_id) = (turn_id.clone(), request_id.clone());
        move |answers: Option<Vec<QuestionReply>>| {
            send(Intent::AnswerQuestion {
                turn_id: turn_id.clone(),
                request_id: request_id.clone(),
                answers,
            });
        }
    };
    let answer_now = {
        let (submit, questions) = (submit.clone(), questions.clone());
        move || {
            if let Some(answers) = replies(&questions, &picked()) {
                submit(Some(answers));
            }
        }
    };
    let (answer_key, answer_btn) = (answer_now.clone(), answer_now);
    let (skip_key, skip_btn) = (submit.clone(), submit);
    let numbered = questions
        .iter()
        .any(|q| q.options.iter().any(|o| o.key_hint.is_some()));
    rsx! {
        div {
            class: "perm-card question-card",
            role: "group",
            aria_label: "Question from the agent",
            tabindex: "0",
            onmounted: move |_| {
                document::eval(
                    "const el = document.activeElement;
                     if (!el || !el.closest || !el.closest('input, textarea, select, [contenteditable]:not([contenteditable=false])')) {
                       const cards = document.querySelectorAll('.perm-card');
                       if (cards.length) cards[cards.length - 1].focus({ preventScroll: true });
                     }",
                );
            },
            onkeydown: move |event| {
                if !can_respond {
                    return;
                }
                match event.key() {
                    Key::Enter => {
                        event.prevent_default();
                        answer_key();
                    }
                    Key::Escape => {
                        event.prevent_default();
                        skip_key(None);
                    }
                    _ => {}
                }
            },
            div { class: "perm-title",
                Icon { d: ICON_ASK }
                span { "{card.title}" }
                span { class: "spacer" }
                if !card.waiting_label.is_empty() {
                    span { class: "caption perm-waiting", role: "timer", "{card.waiting_label}" }
                }
            }
            for (index, question) in questions.iter().enumerate() {
                div { key: "{index}", class: "question",
                    if let Some(header) = &question.header {
                        Pill { label: header.clone(), tone: Tone::Active }
                    }
                    div { class: "question-text", "{question.question}" }
                    if !question.options.is_empty() {
                        div {
                            class: "chips",
                            role: if question.multi_select { "group" } else { "radiogroup" },
                            for (choice, option) in question.options.iter().enumerate() {
                                {
                                    let label = option.label.clone();
                                    let multi = question.multi_select;
                                    let on = picked()[index].labels.contains(&label);
                                    rsx! {
                                        button {
                                            key: "{choice}",
                                            class: if on { "chip selected" } else { "chip" },
                                            role: if multi { "checkbox" } else { "radio" },
                                            aria_checked: "{on}",
                                            title: option.description.clone().unwrap_or_default(),
                                            "data-key": option.key_hint.clone().unwrap_or_default(),
                                            disabled: !can_respond,
                                            onkeydown: move |event| {
                                                if event.key() == Key::Enter {
                                                    event.stop_propagation();
                                                }
                                            },
                                            onclick: move |_| {
                                                let mut all = picked.write();
                                                let entry = &mut all[index];
                                                if multi {
                                                    if let Some(at) = entry.labels.iter().position(|l| *l == label) {
                                                        entry.labels.remove(at);
                                                    } else {
                                                        entry.labels.push(label.clone());
                                                    }
                                                } else {
                                                    entry.labels = vec![label.clone()];
                                                    entry.other.clear();
                                                }
                                            },
                                            if let Some(key) = &option.key_hint {
                                                kbd { class: "key-hint", "{key}" }
                                            }
                                            "{option.label}"
                                        }
                                    }
                                }
                            }
                        }
                        for option in question.options.iter().filter(|o| o.description.is_some()) {
                            if picked()[index].labels.contains(&option.label) {
                                div { class: "caption perm-note",
                                    "{option.label}: {option.description.clone().unwrap_or_default()}"
                                }
                            }
                        }
                    }
                    {
                        let multi = question.multi_select;
                        rsx! {
                            input {
                                class: "field question-other",
                                r#type: "text",
                                placeholder: if question.options.is_empty() { "Your answer" } else { "Or answer in your own words" },
                                aria_label: "Answer to: {question.question}",
                                disabled: !can_respond,
                                value: "{picked()[index].other}",
                                oninput: move |event| {
                                    let mut all = picked.write();
                                    let entry = &mut all[index];
                                    entry.other = event.value();
                                    // One pick: your own words replace it.
                                    if !multi && !entry.other.trim().is_empty() {
                                        entry.labels.clear();
                                    }
                                },
                            }
                        }
                    }
                }
            }
            div { class: "perm-actions",
                if numbered {
                    span { class: "caption perm-keys", "{card.key_hint}" }
                }
                if in_flight {
                    span { class: "caption perm-sending", "Sending\u{2026}" }
                }
                button {
                    class: "btn",
                    disabled: !can_respond,
                    title: "Continue without an answer",
                    onkeydown: move |event| {
                        if event.key() == Key::Enter {
                            event.stop_propagation();
                        }
                    },
                    onclick: move |_| skip_btn(None),
                    "Skip"
                }
                button {
                    class: "btn primary",
                    disabled: !can_respond || !ready,
                    onkeydown: move |event| {
                        if event.key() == Key::Enter {
                            event.stop_propagation();
                        }
                    },
                    onclick: move |_| answer_btn(),
                    "Answer"
                }
            }
        }
    }
}

/// A tool call the agent is waiting on: a warning-tinted card saying what it wants to do, the
/// command or path in a code block, one line on why it waits and for how long, and Allow once and
/// Deny with their number keys (`card` says them: the page's key listener presses the button whose
/// `data-key` matches, while no text field has the keyboard). The card is focusable: Enter allows
/// and Esc denies while focus is inside it. Esc is also excluded from the shell's global stop key
/// (`KEY_LISTENER`), so it never stops the turn from here. Enter on a button or the disclosure
/// inside keeps its own meaning (the keydown stops there). Focus moves to a new card unless the
/// user is typing.
///
/// With `deny_reason`, an optional one-line reason sits above the buttons and goes to the agent
/// with a deny (blank sends none). Enter in it denies; Esc in it does nothing, so typing a reason
/// never denies or stops the turn by accident.
#[component]
fn PermissionCard(
    tool: String,
    summary: String,
    input: String,
    card: PermissionCardView,
    in_flight: bool,
    can_respond: bool,
    deny_reason: bool,
    on_answer: EventHandler<(PermissionChoice, Option<String>)>,
) -> Element {
    let mut expanded = use_signal(|| false);
    let mut message = use_signal(String::new);
    // Copy: each handler below takes its own. Only a deny carries the reason.
    let answer = move |choice: PermissionChoice| {
        let text = match choice {
            PermissionChoice::Deny => {
                Some(message.peek().trim().to_owned()).filter(|t| !t.is_empty())
            }
            PermissionChoice::Allow | PermissionChoice::AlwaysAllow => None,
        };
        on_answer.call((choice, text));
    };
    let deny_field = answer;
    let (allow, deny, allow_btn, always_btn, deny_btn) = (answer, answer, answer, answer, answer);
    rsx! {
        div {
            class: "perm-card",
            role: "group",
            aria_label: "Permission request for {tool}",
            tabindex: "0",
            onmounted: move |_| {
                // Take focus for the keys, but never from a field the user is typing in.
                document::eval(
                    "const el = document.activeElement;
                     if (!el || !el.closest || !el.closest('input, textarea, select, [contenteditable]:not([contenteditable=false])')) {
                       const cards = document.querySelectorAll('.perm-card');
                       if (cards.length) cards[cards.length - 1].focus({ preventScroll: true });
                     }",
                );
            },
            onkeydown: move |event| {
                if !can_respond {
                    return;
                }
                match event.key() {
                    Key::Enter => {
                        event.prevent_default();
                        allow(PermissionChoice::Allow);
                    }
                    Key::Escape => {
                        event.prevent_default();
                        deny(PermissionChoice::Deny);
                    }
                    _ => {}
                }
            },
            div { class: "perm-title",
                Icon { d: ICON_WARN }
                span { "{card.title}" }
                span { class: "spacer" }
                if !card.waiting_label.is_empty() {
                    span { class: "caption perm-waiting", role: "timer", "{card.waiting_label}" }
                }
            }
            if !summary.is_empty() {
                pre { class: "perm-summary mono", "{summary}" }
            }
            if !card.why.is_empty() {
                div { class: "caption perm-note", "{card.why}" }
            }
            button {
                class: "link perm-toggle",
                aria_expanded: "{expanded()}",
                onkeydown: move |event| {
                    if event.key() == Key::Enter {
                        event.stop_propagation();
                    }
                },
                onclick: move |_| expanded.set(!expanded()),
                if expanded() { "Hide full input" } else { "Show full input" }
            }
            if expanded() {
                pre { class: "code", "{input}" }
            }
            if deny_reason {
                input {
                    class: "field perm-reason",
                    r#type: "text",
                    placeholder: "Reason, if you deny (optional)",
                    aria_label: "Reason for denying {tool}, optional",
                    disabled: !can_respond,
                    value: "{message}",
                    oninput: move |event| message.set(event.value()),
                    onkeydown: move |event| {
                        match event.key() {
                            Key::Enter => {
                                event.prevent_default();
                                event.stop_propagation();
                                if can_respond {
                                    deny_field(PermissionChoice::Deny);
                                }
                            }
                            Key::Escape => event.stop_propagation(),
                            _ => {}
                        }
                    },
                }
            }
            div { class: "perm-actions",
                button {
                    class: "btn primary",
                    disabled: !can_respond,
                    "data-key": "{card.allow_key}",
                    onkeydown: move |event| {
                        if event.key() == Key::Enter {
                            event.stop_propagation();
                        }
                    },
                    onclick: move |_| allow_btn(PermissionChoice::Allow),
                    "{card.allow_label}"
                    kbd { class: "key-hint", "{card.allow_key}" }
                }
                if !card.always_label.is_empty() {
                    button {
                        class: "btn",
                        disabled: !can_respond,
                        "data-key": "{card.always_key}",
                        onkeydown: move |event| {
                            if event.key() == Key::Enter {
                                event.stop_propagation();
                            }
                        },
                        onclick: move |_| always_btn(PermissionChoice::AlwaysAllow),
                        "{card.always_label}"
                        kbd { class: "key-hint", "{card.always_key}" }
                    }
                }
                button {
                    class: "btn",
                    disabled: !can_respond,
                    "data-key": "{card.deny_key}",
                    onkeydown: move |event| {
                        if event.key() == Key::Enter {
                            event.stop_propagation();
                        }
                    },
                    onclick: move |_| deny_btn(PermissionChoice::Deny),
                    "{card.deny_label}"
                    kbd { class: "key-hint", "{card.deny_key}" }
                }
                if in_flight {
                    span { class: "caption perm-sending", "Sending\u{2026}" }
                }
            }
        }
    }
}

/// A chat the agent delegated (plan 01a2344c): a card that opens it.
#[component]
fn ChildCard(chat_id: String, title: String, detail: String) -> Element {
    rsx! {
        button {
            class: "child-card",
            aria_label: "Open delegated thread {title}",
            onclick: move |_| open_chat(Some(chat_id.clone())),
            Icon { d: ICON_AGENT, class: "tool-icon" }
            span { class: "child-card-text",
                span { class: "child-card-title", "{title}" }
                span { class: "caption", "{detail}" }
            }
            span { class: "caption", "Open" }
        }
    }
}

/// A delegated chat's open prompt or question, bubbled up into this thread (plan 01a2344c): a tool
/// prompt is answered here; a question opens the child, where it is answered.
#[component]
fn ChildAskCard(
    child_chat_id: String,
    child_turn_id: String,
    request_id: String,
    label: String,
    summary: String,
    is_question: bool,
    in_flight: bool,
    can_respond: bool,
) -> Element {
    let open_id = child_chat_id.clone();
    let answer = move |choice: PermissionChoice| {
        send(Intent::AnswerChildPermission {
            child_chat_id: child_chat_id.clone(),
            child_turn_id: child_turn_id.clone(),
            request_id: request_id.clone(),
            choice,
        });
    };
    let (allow, deny) = (answer.clone(), answer);
    rsx! {
        div { class: "perm-card", role: "group", aria_label: "{label}",
            div { class: "perm-title",
                Icon { d: ICON_WARN }
                span { "{label}" }
            }
            if !summary.is_empty() {
                pre { class: if is_question { "perm-summary" } else { "perm-summary mono" }, "{summary}" }
            }
            div { class: "perm-actions",
                if in_flight {
                    span { class: "caption perm-sending", "Sending\u{2026}" }
                }
                button {
                    class: if is_question { "btn primary" } else { "btn" },
                    onclick: move |_| open_chat(Some(open_id.clone())),
                    if is_question { "Open to answer" } else { "Open" }
                }
                if !is_question {
                    button {
                        class: "btn",
                        disabled: !can_respond,
                        onclick: move |_| deny(PermissionChoice::Deny),
                        "Deny"
                    }
                    button {
                        class: "btn primary",
                        disabled: !can_respond,
                        onclick: move |_| allow(PermissionChoice::Allow),
                        "Allow"
                    }
                }
            }
        }
    }
}

#[component]
fn Code(title: &'static str, text: String, error: bool) -> Element {
    let class = if error { "code error" } else { "code" };
    rsx! {
        div { class: "code-block",
            div { class: "caption code-title", "{title}" }
            pre { class: "{class}", "{text}" }
        }
    }
}

/// The group in flight, if the newest turn has one: its live line replaces the phase text.
fn live_group(view: &ChatView) -> Option<&ActivityGroupView> {
    view.turns
        .last()?
        .items
        .iter()
        .rev()
        .find_map(|item| match item {
            TurnItemView::Activity { group } if group.live.is_some() => Some(group),
            _ => None,
        })
}

#[component]
pub(crate) fn PhaseStrip(view: ChatView, #[props(default = true)] stop: bool) -> Element {
    let live = live_group(&view).cloned();
    rsx! {
        div { class: "phase",
            if let Some(group) = live
                && let Some(live) = group.live.clone()
            {
                {
                    let id = group.id.clone();
                    rsx! {
                        div { class: "act-live", role: "status",
                            Dot { tone: Tone::Active, active: true }
                            span { class: "act-verb", "{live.verb}" }
                            span { class: "act-target mono", "{live.target}" }
                            span { class: "act-meta", "step {live.step_number} \u{b7} {live.elapsed_label}" }
                            button {
                                r#type: "button",
                                class: "act-show",
                                aria_expanded: "{group.open}",
                                onclick: move |_| send(Intent::ToggleActivityGroup { group_id: id.clone() }),
                                if group.open { "Hide steps" } else { "Show steps" }
                            }
                        }
                    }
                }
            } else if view.phase != ChatPhase::Idle {
                Dot { tone: Tone::Active, active: true }
                span { class: "muted", "{view.phase_label}" }
            }
            span { class: "spacer" }
            if stop {
                button {
                    class: "btn",
                    disabled: !view.can_stop,
                    title: view.stop_disabled_reason.clone().unwrap_or_else(|| "Stop the running turn (Esc)".to_owned()),
                    onclick: move |_| send(Intent::StopChat),
                    Icon { d: ICON_STOP, filled: true }
                    "Stop"
                }
            }
        }
    }
}

/// The messages queued behind the running turn, above the composer: "Queued", how many and when
/// they go, then a row each with Edit, Remove and Send now. app-core words it all.
#[component]
fn QueueStrip(view: ChatView) -> Element {
    rsx! {
        section { class: "queue", aria_label: "Queued messages",
            if let Some(header) = &view.queue_header {
                div { class: "queue-head",
                    span { class: "queue-title", "{header.title}" }
                    span { class: "caption queue-summary", "{header.count} \u{b7} {header.summary}" }
                }
            }
            for turn in view.queued.iter() {
                QueuedRow { key: "{turn.id}", turn: turn.clone() }
            }
            if let Some(note) = &view.queue_note {
                div { class: "caption", "{note}" }
            }
        }
    }
}

#[component]
fn QueuedRow(turn: QueuedTurnView) -> Element {
    let mut editing = use_signal(|| false);
    let mut draft = use_signal(String::new);
    let (id, prompt) = (turn.id.clone(), turn.prompt.clone());
    let mut save = {
        let (id, prompt) = (id.clone(), prompt.clone());
        move || {
            editing.set(false);
            let new = draft.peek().trim().to_owned();
            if !new.is_empty() && new != prompt {
                send(Intent::EditQueuedTurn {
                    turn_id: id.clone(),
                    prompt: new,
                });
            }
        }
    };
    let mut save_on_click = save.clone();
    rsx! {
        div { class: "queued-turn",
            span { class: "queued-number", "{turn.number}" }
            if editing() {
                input {
                    class: "field",
                    aria_label: "Queued message",
                    value: "{draft}",
                    onmounted: move |event| async move {
                        let _ = event.set_focus(true).await;
                    },
                    oninput: move |event| draft.set(event.value()),
                    onkeydown: move |event| match event.key() {
                        Key::Enter => save(),
                        Key::Escape => editing.set(false),
                        _ => {}
                    },
                }
                button { class: "link", onclick: move |_| save_on_click(), "Save" }
                button { class: "link", onclick: move |_| editing.set(false), "Cancel" }
            } else {
                span { class: "queued-text", title: "{turn.prompt}", "{turn.prompt}" }
                button {
                    class: "queued-btn",
                    disabled: !turn.can_edit,
                    onclick: move |_| {
                        draft.set(prompt.clone());
                        editing.set(true);
                    },
                    "{turn.edit_label}"
                }
                button {
                    class: "queued-btn",
                    disabled: !turn.can_remove,
                    onclick: {
                        let id = id.clone();
                        move |_| send(Intent::RemoveQueuedTurn { turn_id: id.clone() })
                    },
                    "{turn.remove_label}"
                }
                button {
                    class: "queued-btn",
                    title: turn.disabled_reason.clone().unwrap_or_else(|| turn.send_now_hint.clone()),
                    disabled: !turn.can_send_now,
                    onclick: move |_| send(Intent::SendQueuedTurnNow { turn_id: id.clone() }),
                    "{turn.send_now_label}"
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chip(key: &str, sent: bool) -> LinkedIssueChipView {
        LinkedIssueChipView {
            repository_id: "r1".to_owned(),
            key: key.to_owned(),
            display_key: format!("#{key}"),
            title: "Crash on start".to_owned(),
            url: format!("https://example.com/{key}"),
            sent,
            remove_label: format!("Unlink #{key}"),
        }
    }

    #[test]
    fn linked_issue_chips_build_sent_and_unsent() {
        fn root() -> Element {
            rsx! { LinkedIssues { chips: vec![chip("1", true), chip("2", false)], hint: Some("Will be sent with your next message".to_owned()) } }
        }
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
    }

    #[test]
    fn a_thread_opens_with_its_newest_turns_and_then_shows_them_all() {
        assert_eq!(held_back(20, false), 20 - FIRST_TURNS);
        assert_eq!(held_back(FIRST_TURNS, false), 0);
        assert_eq!(held_back(0, false), 0);
        assert_eq!(held_back(20, true), 0);
    }
}
