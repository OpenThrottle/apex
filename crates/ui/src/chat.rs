//! One conversation (ADR-24): the thread of turns, the status strip with Stop and the
//! composer, with the queued messages at its top. Which buttons work, what they say and why one is disabled all come
//! from the `ChatView`; this file draws it and sends intents.

use dioxus::prelude::*;
use ot_app_core::agent_preview::AgentTabsSlot;
use ot_app_core::domain::PermissionChoice;
use ot_app_core::{
    ActionRunNoteView, AttachVisualInput, AttachmentKind, PromptSegment, SteeredView,
    TurnAttachmentView, composer_editor::mention_text,
};
use ot_app_core::{
    ActivityDetailView, ActivityGroupView, ActivityKind, ActivityState, ActivityStepView,
    AddToChatView, AppSurfaceView, ArchivedBarView, AutomationGrantedView, ChangesInput, ChatView,
    ComposerStyle, HiddenView, Intent, LinkedIssueChipView, NativeSubagentBarView,
    PermissionOutcome, QuestionOutcome, SecretCardOutcome, SessionDividerView, SideChatOfView,
    SidePane, SnoozeInput, SnoozedBarView, StatusStripView, StepFileView, StripState, ThreadPane,
    Tone, TurnItemView, TurnView, UsageLimitAction, UsageLimitView,
};

use crate::agent_feedback::ThreadFeedback;
use crate::agent_preview::{AgentTabsWatch, FloatingPreview};
use crate::attach_visual::AttachVisualDialog;
use crate::browser_pane::BrowserPane;
use crate::changes::ChangesScreen;
use crate::chat_list::open_chat;
use crate::cite::CiteLayer;
use crate::common::{Banner, Dot, Empty, Icon, Pill, send, tone as tone_class};
use crate::composer::ICON_DOCUMENT;
use crate::composer::{AttachmentThumb, Composer};
use crate::continue_on::ContinueOnDialog;
use crate::devices_pane::{DeviceButton, DevicesPane, DevicesWatch, FloatingDevice};
use crate::file_icon::FileIcon;
use crate::front::InFront;
use crate::goal::GoalStrip;
use crate::markdown::Markdown;
use crate::open_in_tab::tab_attr;
use crate::request_card::{PendingAsks, PermissionCard, ShowRequest};
use crate::rewind::{EditUndo, MessageFooter, RewindDialog, RewindMarker};
use crate::sandbox::{FrameMessage, SandboxFrame};
use crate::terminal::ICON_TERMINAL;
use crate::thread_find::{ThreadFindBar, ThreadFindMarks};
use crate::worktree_picker::{RepositoryChips, RepositoryPickerDialog, WorktreePrompts};

const ICON_STOP: &str = "M7 7h10v10H7z";
const ICON_RETRY: &str = "M3 12a9 9 0 1 0 3-6.7L3 8M3 3v5h5";
const ICON_WARN: &str = "M12 3l10 18H2zM12 10v5M12 18h.01";
const ICON_CHECK: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM8 12l3 3 5-6";
const ICON_CLOCK: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM12 7v5l3 2";
const ICON_COPY: &str = "M9 9h11v11H9zM5 15H4V4h11v1";
const ICON_REMOVE: &str = "M6 6l12 12M18 6L6 18";
const ICON_ATTACH: &str = "M21 11.5l-8.5 8.5a5.5 5.5 0 0 1-7.8-7.8l9-9a3.7 3.7 0 0 1 5.2 5.2l-9 9a1.8 1.8 0 0 1-2.6-2.6l8.3-8.3";
const ICON_FULLSCREEN: &str = "M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5";
/// A delegated agent: a person with a smaller one beside them.
const ICON_AGENT: &str = "M9 11a4 4 0 1 0 0-8a4 4 0 0 0 0 8zM2 21v-1a6 6 0 0 1 12 0v1M17 11a3 3 0 1 0 0-6M22 21v-1a5 5 0 0 0-4-4.9";

/// How a settled permission request or app ask reads: its verb and its icon.
const fn outcome_mark(outcome: PermissionOutcome) -> (&'static str, &'static str) {
    match outcome {
        PermissionOutcome::Allowed => ("Allowed", ICON_CHECK),
        PermissionOutcome::AllowedByRule => ("Allowed by rule", ICON_CHECK),
        PermissionOutcome::AllowedByAutomation => ("Allowed by the automation", ICON_CHECK),
        PermissionOutcome::AllowedByRepositoryRule => {
            ("Allowed by a rule for this repository", ICON_CHECK)
        }
        PermissionOutcome::Denied => ("Denied", ICON_REMOVE),
        PermissionOutcome::Cancelled => ("Cancelled", ICON_STOP),
        PermissionOutcome::Interrupted => ("Interrupted", ICON_CLOCK),
        PermissionOutcome::Unanswered => ("Refused", ICON_CLOCK),
    }
}

#[component]
pub fn ChatScreen(view: ChatView, online: bool) -> Element {
    // Paths in replies open in the Files view.
    use_context_provider(|| crate::markdown::FileLinks);
    let removed_captures = view.removed_captures.clone();
    let mut removed = use_context_provider(|| {
        crate::markdown::RemovedCaptures(Signal::new(removed_captures.clone()))
    });
    use_effect(use_reactive!(|removed_captures| {
        if *removed.0.peek() != removed_captures {
            removed.0.set(removed_captures);
        }
    }));
    let key = view.chat_id.clone().unwrap_or_else(|| "new".to_owned());
    // A link a sandboxed surface asked to open (app-core checked it is http, https or mailto),
    // once per token: one asked for before this screen appeared is not opened again.
    let open_link = view.open_link.clone();
    let mut opened = use_signal(|| open_link.as_ref().map(|link| link.token));
    use_effect(use_reactive!(|open_link| {
        if let Some(link) = open_link
            && *opened.peek() != Some(link.token)
        {
            opened.set(Some(link.token));
            crate::common::open_url(&link.url);
        }
    }));
    // The header's switch: the chat, the changes on their own, or the changes beside the chat
    // (app-core sends the review only while the changes show, and a split only on a wide window).
    let pane = if view.changes.pane.shows_changes() && view.changes.review.is_none() {
        ThreadPane::Chat
    } else {
        view.changes.pane
    };
    // A thread this app cannot show (gone, or a link to a linked machine's): say so, in place of
    // an empty conversation.
    if let Some(missing) = view.missing.clone() {
        let actions = missing
            .copy
            .map(|copy| {
                ot_app_core::ToolbarActionView::new(
                    copy.label,
                    Intent::CopyText {
                        text: copy.text,
                        label: copy.toast_label,
                    },
                )
            })
            .into_iter()
            .collect::<Vec<_>>();
        return rsx! {
            div { class: "chat missing",
                crate::automations::EmptyState {
                    icon: None,
                    title: missing.title,
                    message: missing.message,
                    actions,
                    heading_level: 2,
                }
            }
        };
    }
    // A thread not started is the new thread page, not an empty conversation.
    if let Some(page) = view.new_thread.clone() {
        return rsx! {
            div { class: "chat new",
                crate::new_thread::NewThreadPage { view: view.clone(), page, online }
            }
        };
    }
    // Only the thread draws the turns, and a long one's take milliseconds to copy: everything else
    // gets the view with just the newest.
    let mut view = view;
    let turns = std::mem::take(&mut view.turns);
    view.turns = turns.last().cloned().into_iter().collect();
    let thread = ChatView {
        turns,
        ..view.clone()
    };
    rsx! {
        div { class: if pane == ThreadPane::Chat { "chat" } else { "chat reviewing" },
            if let Some(of) = view.side_chat_of.clone() {
                SideChatOf { view: of }
            }
            if view.strip_visible {
                ThreadStrip { view: view.clone() }
            }
            RepositoryPickerDialog { view: view.thread_repositories.clone() }
            if let Some(chat_id) = view.chat_id.clone() {
                AgentTabsWatch {
                    key: "{chat_id}",
                    slot: AgentTabsSlot::Thread,
                    owner_id: chat_id.clone(),
                    pane_shown: matches!(pane, ThreadPane::Browser | ThreadPane::Split { side: SidePane::Browser }),
                }
            }
            if let Some(chat_id) = view.chat_id.clone() {
                DevicesWatch { key: "{chat_id}", chat_id: chat_id.clone() }
            }
            match pane {
                ThreadPane::Split { side: SidePane::Changes } => rsx! {
                    div { class: "review",
                        section { class: "review-convo", aria_label: "Conversation",
                            ThreadArea { view: thread.clone() }
                            ThreadFoot { view: view.clone(), online, key_: key.clone(), style: ComposerStyle::ThreadRow }
                        }
                        ChangesScreen { view: view.changes.clone() }
                    }
                },
                ThreadPane::Changes => rsx! {
                    div { class: "review",
                        ChangesScreen { view: view.changes.clone() }
                    }
                },
                ThreadPane::Split { side: SidePane::Files } => rsx! {
                    div { class: "review",
                        section { class: "review-convo", aria_label: "Conversation",
                            ThreadArea { view: thread.clone() }
                            ThreadFoot { view: view.clone(), online, key_: key.clone(), style: ComposerStyle::ThreadRow }
                        }
                        crate::files::FilesScreen { view: view.changes.files.clone() }
                    }
                },
                ThreadPane::Files => rsx! {
                    div { class: "review",
                        crate::files::FilesScreen { view: view.changes.files.clone() }
                    }
                },
                ThreadPane::Split { side: SidePane::Browser } => rsx! {
                    div { class: "review",
                        section { class: "review-convo", aria_label: "Conversation",
                            ThreadArea { view: thread.clone() }
                            ThreadFoot { view: view.clone(), online, key_: key.clone(), style: ComposerStyle::ThreadRow }
                        }
                        BrowserPane { key: "{key}", view: view.browser.clone(), chat_id: key.clone(), agent: view.agent_tabs.docked.clone() }
                    }
                },
                ThreadPane::Browser => rsx! {
                    div { class: "review",
                        BrowserPane { key: "{key}", view: view.browser.clone(), chat_id: key.clone(), agent: view.agent_tabs.docked.clone() }
                    }
                },
                ThreadPane::Split { side: SidePane::Devices } => rsx! {
                    div { class: "review",
                        section { class: "review-convo", aria_label: "Conversation",
                            ThreadArea { view: thread.clone() }
                            ThreadFoot { view: view.clone(), online, key_: key.clone(), style: ComposerStyle::ThreadRow }
                        }
                        DevicesPane { key: "{key}", view: view.devices.clone(), chat_id: key.clone() }
                    }
                },
                ThreadPane::Devices => rsx! {
                    div { class: "review",
                        DevicesPane { key: "{key}", view: view.devices.clone(), chat_id: key.clone() }
                    }
                },
                ThreadPane::Chat => rsx! {
                    ThreadArea { view: thread }
                    ThreadFoot { view: view.clone(), online, key_: key.clone(), style: ComposerStyle::Thread }
                },
            }
            if let Some(rewind) = &view.rewind {
                RewindDialog { view: rewind.clone() }
            }
            if let Some(attach) = &view.attach_visual {
                AttachVisualDialog { view: attach.clone() }
            }
            if let Some(picker) = &view.continue_on {
                ContinueOnDialog { view: picker.clone() }
            }
        }
    }
}

/// The conversation's area above the composer, with the agent's floating browser preview (plan
/// 01a27bad) and the floating device (plan 01a2a1bd) over it: placed inside this area, they never
/// cover the composer and move up as it grows.
#[component]
fn ThreadArea(view: ChatView) -> Element {
    let floating = view.agent_tabs.floating.clone();
    let device = view
        .devices
        .floating
        .is_some()
        .then(|| view.devices.clone());
    let chat_id = view.chat_id.clone();
    let can_cite = view.can_cite;
    rsx! {
        div { class: "thread-area",
            Thread { view }
            if can_cite {
                CiteLayer {}
            }
            if let (Some(device), Some(chat_id)) = (device, chat_id.clone()) {
                FloatingDevice { key: "device-{chat_id}", view: device, chat_id: chat_id.clone() }
            }
            if let (Some(preview), Some(chat_id)) = (floating, chat_id) {
                FloatingPreview { key: "{chat_id}", view: preview, chat_id: chat_id.clone() }
            }
        }
    }
}

/// What sits under the thread: the offline note, the status strip, the worktree prompts and
/// the composer with the queue at its top (one compact row beside the review).
#[component]
pub(crate) fn ThreadFoot(
    view: ChatView,
    online: bool,
    key_: String,
    style: ComposerStyle,
) -> Element {
    rsx! {
        if !online {
            div { class: "chat-offline", "You are offline. You can still settle and snooze threads; everything else waits for the daemon." }
        }
        // The thread's one status, always drawn: its height never changes.
        LiveStatus { text: view.status_strip.announcement.clone() }
        StatusStrip { strip: view.status_strip.clone() }
        WorktreePrompts { prompts: view.worktree_prompts.clone() }
        if let Some(bar) = &view.snoozed {
            SnoozedBar { chat_id: view.chat_id.clone(), bar: bar.clone() }
        }
        if let Some(goal) = &view.goal && view.native_subagent.is_none() && view.archived.is_none() && view.history_only.is_none() {
            GoalStrip { goal: goal.clone() }
        }
        if let (Some(button), Some(chat_id)) = (view.devices.button.clone(), view.chat_id.clone()) {
            DeviceButton { key: "device-{chat_id}", view: button, chat_id: chat_id.clone() }
        }
        // Keyed by chat, so switching chats starts the composer's typing state afresh.
        if let Some(bar) = &view.native_subagent {
            NativeSubagentBar { bar: bar.clone() }
        } else if let Some(bar) = &view.continued {
            // Moved to another machine: read-only here, with a way to the new thread.
            div { class: "archived-bar continued-bar", role: "status",
                span { class: "archived-bar-text", "{bar.message}" }
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    onclick: {
                        let url = bar.url.clone();
                        move |_| send(Intent::OpenLink { url: url.clone() })
                    },
                    "{bar.link_label}"
                }
            }
        } else if let Some(bar) = &view.history_only {
            div { class: "archived-bar history-only-bar", role: "status",
                span { class: "archived-bar-text", "{bar.message}" }
            }
        } else if let Some(bar) = &view.archived {
            ArchivedBar { chat_id: view.chat_id.clone(), bar: bar.clone() }
        } else {
            Composer {
                key: "{key_}",
                composer: view.composer.clone(),
                online,
                focus: view.focus_composer,
                style,
                queued: view.queued.clone(),
                queue_note: view.queue_note.clone(),
            }
        }
    }
}

/// A subagent's thread has no composer (OT plan 95d8cd91): why, and a way to the thread that
/// started it.
#[component]
fn NativeSubagentBar(bar: NativeSubagentBarView) -> Element {
    let parent = bar.parent_chat_id.clone();
    rsx! {
        div { class: "archived-bar", role: "status",
            span { class: "archived-bar-text", "{bar.message}" }
            button {
                class: "btn primary",
                "data-slot": "button",
                disabled: parent.is_none(),
                onclick: move |_| open_chat(parent.clone()),
                "{bar.action_label}"
            }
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
                "data-slot": "button",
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

/// A snoozed chat's note above its composer, which works: sending wakes the chat, and so does Wake.
#[component]
fn SnoozedBar(chat_id: Option<String>, bar: SnoozedBarView) -> Element {
    rsx! {
        div { class: "snoozed-bar", role: "status",
            span { class: "archived-bar-text", "{bar.message}" }
            button {
                class: "btn",
                "data-slot": "button",
                disabled: chat_id.is_none(),
                onclick: move |_| {
                    if let Some(chat_id) = chat_id.clone() {
                        send(Intent::Snooze { input: SnoozeInput::Wake { chat_id } });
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

/// A fork's "Side chat of <parent>" (plan 01a29ab9): the parent's title takes you back to it, in the
/// split's other pane when it is there.
#[component]
fn SideChatOf(view: SideChatOfView) -> Element {
    let chat_id = view.parent_chat_id.clone();
    rsx! {
        div { class: "side-chat-of", role: "group", aria_label: "Side chat",
            span { class: "strip-label", "{view.label}" }
            button {
                r#type: "button",
                class: "link side-chat-parent",
                "data-tip": "Open {view.parent_title}",
                onclick: move |_| send(Intent::OpenParentChat { chat_id: chat_id.clone() }),
                "{view.parent_title}"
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
                                "data-tip": "{tip}",
                                "data-tab": tab_attr(&Intent::OpenLinkedIssue { repository_id: open_repo.clone(), key: open_key.clone() }),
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
                                "data-tip": "{chip.remove_label}",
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
    let find_chat = view.chat_id.clone().unwrap_or_default();
    // Another thread in the same place starts at its newest line, where a request that waits is, not as
    // far up as the last one was left.
    use_effect(use_reactive!(|find_chat| {
        let chat = serde_json::to_string(&find_chat).unwrap_or_default();
        document::eval(&format!(
            "for (const scope of document.querySelectorAll('[data-thread-find]')) {{
               const thread = scope.dataset.threadFind === {chat} && scope.querySelector('.thread');
               if (thread && thread.otChat !== {chat}) {{ thread.otChat = {chat}; thread.scrollTop = 0; }}
             }}"
        ));
    }));
    rsx! {
        // The scope of the find bar (⌘F) and its marks; it takes no box of its own.
        div { class: "thread-find-scope", "data-thread-find": "{find_chat}",
        if let Some(find) = view.find.clone() {
            ThreadFindBar { find, chat_id: find_chat.clone() }
        }
        ThreadFindMarks { find: view.find.clone(), chat_id: find_chat.clone() }
        // column-reverse keeps the newest content in view without any scrolling code.
        div { class: "thread", "data-slot": "conversation",
            div { class: "thread-inner", "data-text-menu": "true",
                if let Some(banner) = &view.banner {
                    Banner { text: banner.clone(), tone: view.banner_tone }
                }
                if view.loading_earlier {
                    div { class: "list-footer", span { class: "spinner", "Loading earlier…" } }
                } else if view.can_load_earlier && !holding {
                    div { class: "list-footer",
                        button { class: "btn", "data-slot": "button", onclick: move |_| send(Intent::LoadEarlierTurns), "Load earlier" }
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
                for run in view.action_runs.iter().filter(|r| r.after_turn_id.is_none()) {
                    ActionRunNote { run: run.clone() }
                }
                for turn in view.turns.iter().skip(held) {
                    Fragment { key: "{turn.id}",
                        if let Some(divider) = &turn.divider {
                            SessionDivider { divider: divider.clone() }
                        }
                        Turn {
                            turn: turn.clone(),
                            add_to_chat: view.add_to_chat.clone().filter(|add| add.turn_ids.contains(&turn.id)),
                        }
                        for run in view.action_runs.iter().filter(|r| r.after_turn_id.as_deref() == Some(turn.id.as_str())) {
                            ActionRunNote { run: run.clone() }
                        }
                        ThreadFeedback { cards: view.agent_feedback.clone(), after: Some(turn.id.clone()) }
                    }
                }
                ThreadFeedback { cards: view.agent_feedback.clone(), after: None }
                if let Some(divider) = &view.trailing_divider {
                    SessionDivider { divider: divider.clone() }
                }
                if let Some(undo) = &view.edit_undo {
                    EditUndo { undo: undo.clone() }
                }
                // Last, so what waits for the user is at the bottom, where the thread rests.
                if let Some(turn) = view.turns.last().filter(|t| t.is_running) {
                    PendingAsks { turn_id: turn.id.clone(), items: turn.items.clone() }
                }
            }
        }
        }
    }
}

/// A project action run from the composer's `/` menu: one quiet line in the transcript, its output
/// in the terminal panel.
#[component]
fn ActionRunNote(run: ActionRunNoteView) -> Element {
    rsx! {
        div { class: "action-run-note", role: "note",
            Icon { d: crate::terminal::ICON_TERMINAL }
            span { class: "action-run-label", "{run.label}" }
            code { class: "action-run-command", "{run.command}" }
            span { class: "action-run-time", "{run.time_label}" }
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
            PromptText { segments, openable: true }
        }
    }
}

/// A prompt's text, with each `@path` mention drawn as a pill showing the type icon and the
/// filename, the full path as its tooltip. Copying a selection yields the prompt as written: the
/// pill's label is not selectable and a visually hidden `@path` stands in for it. Shared by the
/// thread's bubbles and an automation's Prompt tab.
#[component]
pub(crate) fn PromptText(
    segments: Vec<PromptSegment>,
    #[props(default)] openable: bool,
) -> Element {
    rsx! {
        for (n , segment) in segments.into_iter().enumerate() {
            match segment {
                PromptSegment::Text { text } => rsx! {
                    span { key: "{n}", "{text}" }
                },
                PromptSegment::Link { url } => {
                    if ot_app_core::markdown::is_safe_link(&url) {
                        let open = Intent::OpenLink { url: url.clone() };
                        rsx! {
                            a {
                                key: "{n}",
                                class: "prompt-link",
                                href: "{url}",
                                "data-tip": "{url}",
                                target: "_blank",
                                rel: "noopener noreferrer",
                                onclick: move |event| {
                                    event.prevent_default();
                                    send(open.clone());
                                },
                                "{url}"
                            }
                        }
                    } else {
                        rsx! {
                            span { key: "{n}", "{url}" }
                        }
                    }
                }
                PromptSegment::FileMention { path, .. }
                    if openable && crate::markdown::capture_removed(&path) =>
                {
                    let written = mention_text(&path);
                    crate::markdown::removed_capture(&path, written.trim_end())
                }
                PromptSegment::FileMention { path, label, icon } => {
                    let written = mention_text(&path);
                    let written = written.trim_end().to_owned();
                    let open = Intent::OpenFilePath { path: path.clone() };
                    let open_key = open.clone();
                    rsx! {
                        span {
                            key: "{n}",
                            class: if openable { "file-pill file-pill-open" } else { "file-pill" },
                            role: if openable { "button" } else { "img" },
                            tabindex: if openable { "0" },
                            "data-tip": "{path}",
                            aria_label: "File {path}",
                            onclick: move |_| {
                                if openable {
                                    send(open.clone());
                                }
                            },
                            onkeydown: move |event| {
                                if openable && matches!(event.key(), Key::Enter) {
                                    send(open_key.clone());
                                }
                            },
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
        div { class: "turn-images", role: "list", aria_label: "Attachments",
            for image in images {
                div { key: "{image.id}", class: "turn-image", role: "listitem", title: "{image.file_name}",
                    {turn_attachment(image.clone())}
                }
            }
        }
    }
}

/// The steered messages drawn before the item at `index`.
fn steered_at(steered: &[SteeredView], index: usize) -> impl Iterator<Item = SteeredView> + '_ {
    steered
        .iter()
        .filter(move |message| message.before as usize == index)
        .cloned()
}

/// A message sent into the running turn, drawn as the user's own where the agent took it.
#[component]
fn Steered(message: SteeredView) -> Element {
    rsx! {
        div { class: "msg", "data-slot": "message", "data-from": "user",
            div { class: "bubble-row",
                PromptBubble { segments: message.prompt_segments.clone() }
            }
            if !message.attachments.is_empty() {
                TurnImages { images: message.attachments.clone() }
            }
        }
    }
}

/// One of a sent turn's attachments, a button that previews it.
fn turn_attachment(image: TurnAttachmentView) -> Element {
    let attachment_id = image.id.clone();
    rsx! {
        button {
            r#type: "button",
            class: "attachment-open",
            aria_label: "Preview {image.file_name}",
            onclick: move |_| send(Intent::PreviewAttachment { attachment_id: attachment_id.clone() }),
            if image.kind == AttachmentKind::Text {
                span { class: "turn-text-file",
                    span { class: "turn-text-icon", aria_hidden: "true", Icon { d: ICON_DOCUMENT } }
                    span { class: "turn-text-name", "{image.file_name}" }
                    span { class: "turn-text-size", "{image.size_label}" }
                }
            } else if image.failed {
                span { class: "turn-image-missing", "{image.file_name}" }
            } else {
                AttachmentThumb { image_key: image.id.clone(), name: image.file_name.clone() }
            }
        }
    }
}

/// The buttons under a turn a usage limit stopped (plan 01a29ab9): the pending resume with Cancel,
/// or Resume now, Resume at the reset and Snooze.
#[component]
fn UsageLimitActions(limit: UsageLimitView) -> Element {
    let act = |action: UsageLimitAction| move |_| send(Intent::UsageLimit { action });
    let disabled = !limit.enabled;
    rsx! {
        div { class: "failure-actions usage-limit-actions",
            if let Some(pending) = &limit.pending_label {
                span { class: "caption", role: "status", "{pending}" }
                button {
                    class: "btn ul-cancel",
                    "data-slot": "button",
                    disabled,
                    onclick: act(UsageLimitAction::CancelResume),
                    "{limit.cancel_label}"
                }
            } else {
                button {
                    class: "btn primary ul-resume-now",
                    "data-slot": "button",
                    disabled,
                    onclick: act(UsageLimitAction::ResumeNow),
                    Icon { d: ICON_RETRY }
                    "{limit.resume_now_label}"
                }
                if let Some(label) = &limit.resume_at_label {
                    button {
                        class: "btn ul-resume-at",
                        "data-slot": "button",
                        disabled,
                        onclick: act(UsageLimitAction::ResumeAtReset),
                        "{label}"
                    }
                }
            }
            if limit.snooze_opens_presets {
                button {
                    class: "btn ul-snooze",
                    "data-slot": "button",
                    disabled,
                    onclick: {
                        let chat_id = limit.chat_id.clone();
                        move |_| send(Intent::Snooze {
                            input: SnoozeInput::OpenDialog { chat_id: chat_id.clone() },
                        })
                    },
                    "{limit.snooze_label}"
                }
            } else {
                button {
                    class: "btn ul-snooze",
                    "data-slot": "button",
                    disabled,
                    onclick: act(UsageLimitAction::SnoozeUntilReset),
                    "{limit.snooze_label}"
                }
            }
            if let Some(reason) = &limit.disabled_reason {
                span { class: "caption", "{reason}" }
            }
        }
    }
}

/// Reads what is selected inside the reply of the turn `TURN` (Cite's own reading, so the text
/// keeps its line breaks), or null.
const REPLY_SELECTION: &str = r"
const found = window.__otCiteGrab?.();
return found && found.turn === TURN ? found.text : null;
";

/// Add to chat under a side chat's or subagent's finished reply (plan 01a29ab9): the reply, or
/// the part of it selected, goes to the parent's draft. Quiet until the turn is hovered.
#[component]
fn AddToChatFooter(turn_id: String, add: AddToChatView) -> Element {
    let disabled = add.disabled_reason.is_some();
    rsx! {
        div { class: "msg-footer reply-footer",
            button {
                class: "msg-action add-to-chat",
                "data-add-turn": "{turn_id}",
                disabled,
                "data-tip": "{add.tooltip}",
                // Pressing it must not drop the selection it adds.
                onmousedown: move |event| event.prevent_default(),
                onclick: move |_| {
                    let turn_id = turn_id.clone();
                    async move {
                        let script = serde_json::to_string(&turn_id)
                            .map(|turn| format!("const TURN = {turn};{REPLY_SELECTION}"))
                            .unwrap_or_default();
                        let text = document::eval(&script)
                            .await
                            .ok()
                            .and_then(|value| value.as_str().map(str::to_owned));
                        send(Intent::AddToParentChat { turn_id: Some(turn_id), text });
                        document::eval("getSelection()?.removeAllRanges();");
                    }
                },
                "{add.label}"
            }
        }
    }
}

#[component]
fn Turn(turn: TurnView, add_to_chat: Option<AddToChatView>) -> Element {
    if turn.is_rewind_marker {
        return rsx! { RewindMarker { turn } };
    }
    // A running turn's status is the strip above the composer's; the footer marks only a bad end.
    let show_status = !turn.is_running && matches!(turn.tone, Tone::Danger | Tone::Warning);
    let line_has_cost = turn
        .items
        .iter()
        .any(|item| matches!(item, TurnItemView::Activity { group } if group.cost_label.is_some()));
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
        article { class: "turn", "data-turn-id": "{turn.id}",
            div { class: "msg", "data-slot": "message", "data-from": "user",
                if let Some(label) = &turn.goal_label {
                    div { class: "goal-mark", "{label}" }
                }
                div { class: "bubble-row",
                    PromptBubble { segments: turn.prompt_segments.clone() }
                }
                if !turn.attachments.is_empty() {
                    TurnImages { images: turn.attachments.clone() }
                }
                MessageFooter { turn: turn.clone() }
            }
            for (n, item) in turn.items.iter().enumerate() {
                Fragment {
                    key: "{n}",
                    if let Some(hidden) = turn.hidden.clone().filter(|h| h.at as usize == n) {
                        HiddenLine { turn_id: id.clone(), hidden }
                    }
                    for (s, message) in steered_at(&turn.steered, n).enumerate() {
                        Steered { key: "{s}", message }
                    }
                    Item {
                        turn_id: id.clone(),
                        item: item.clone(),
                        fullscreen_call: fullscreen_call.clone(),
                    }
                }
            }
            if let Some(hidden) = turn.hidden.clone().filter(|h| h.at as usize >= turn.items.len()) {
                HiddenLine { turn_id: id.clone(), hidden }
            }
            for (s, message) in steered_at(&turn.steered, turn.items.len()).enumerate() {
                Steered { key: "{s}", message }
            }
            if let Some(doc) = &turn.streaming {
                div { "data-reply": "{id}", "data-slot": "message", "data-from": "agent",
                    Markdown { doc: doc.clone() }
                }
            }
            if let Some(add) = add_to_chat {
                AddToChatFooter { turn_id: id.clone(), add }
            }
            if let Some(link) = turn.changes_link.clone() {
                div { class: "turn-changes",
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        onclick: move |_| {
                            send(Intent::Changes { input: ChangesInput::SetBase { base: link.base.clone() } });
                            send(Intent::Changes { input: ChangesInput::SetPane { pane: SidePane::Changes.split() } });
                        },
                        "{link.label}"
                    }
                }
            }
            if let Some(failure) = &turn.failure {
                div { class: "failure",
                    Banner { text: failure.clone(), tone: Tone::Danger }
                    if let Some(limit) = turn.usage_limit.clone() {
                        UsageLimitActions { limit }
                    } else if turn.can_retry || turn.retry_disabled_reason.is_some() {
                        div { class: "failure-actions",
                            button {
                                class: "btn",
                                "data-slot": "button",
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
            if show_status || (turn.usage.is_some() && !line_has_cost) || turn.billed_account.is_some() {
                div { class: "turn-footer",
                    if show_status {
                        Pill { label: turn.status_label.clone(), tone: turn.tone }
                    }
                    // The cost moved to the activity line when there is one.
                    if let Some(usage) = turn.usage.as_ref().filter(|_| !line_has_cost) {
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
    /// Offer Attach to plan…: a visual the agent drew, not an MCP App.
    #[props(default)]
    attach: bool,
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
    let attach_id = call_id.clone();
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
                if attach {
                    button {
                        class: "icon-btn surface-attach",
                        aria_label: "Attach to plan…",
                        "data-tip": "Attach to plan…",
                        onclick: move |_| send(Intent::AttachVisual {
                            input: AttachVisualInput::Open { call_id: attach_id.clone() },
                        }),
                        Icon { d: ICON_ATTACH }
                    }
                }
                button {
                    id: "{toggle_id}",
                    class: "icon-btn",
                    aria_label: action,
                    "data-tip": action,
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

/// The quiet line of a turn that hid something: it opens that turn, or closes it again.
#[component]
fn HiddenLine(turn_id: String, hidden: HiddenView) -> Element {
    rsx! {
        button {
            r#type: "button",
            class: "turn-hidden",
            aria_expanded: "{hidden.open}",
            onclick: move |_| send(Intent::ToggleHiddenSteps { turn_id: turn_id.clone() }),
            "{hidden.label}"
        }
    }
}

/// One item of a turn. `fullscreen_call` is the tool call whose surface is full screen, if one of
/// this turn's is: that surface's asks are drawn over it, where the user can see them.
#[component]
fn Item(turn_id: String, item: TurnItemView, fullscreen_call: Option<String>) -> Element {
    match item {
        // Marked as the turn's reply: what Cite quotes from.
        TurnItemView::Text { doc } => rsx! {
            div { "data-reply": "{turn_id}", "data-slot": "message", "data-from": "agent",
                Markdown { doc }
            }
        },
        TurnItemView::Activity { group } => rsx! {
            ActivityGroup { key: "{group.id}", group }
        },
        TurnItemView::PermissionDenied {
            tool,
            tool_label,
            message,
        } => rsx! {
            div { class: "denied", role: "note",
                Icon { d: ICON_WARN }
                span { class: "denied-text",
                    "{tool_label}: {message}"
                    if tool != tool_label {
                        RawToolName { name: tool }
                    }
                }
            }
        },
        TurnItemView::Warning { message } => rsx! {
            div { class: "denied", role: "note",
                Icon { d: ICON_WARN }
                span { "{message}" }
            }
        },
        TurnItemView::McpSkipped { summary, lines } => rsx! {
            details { class: "denied mcp-skipped", role: "note",
                summary {
                    Icon { d: ICON_WARN }
                    span { "{summary}" }
                }
                for line in lines {
                    div { class: "mcp-skipped-line",
                        span { "{line.text}" }
                        for server in line.servers.iter().cloned() {
                            if server.repository_id.is_empty() {
                                span { class: "mcp-skipped-server", "{server.name}" }
                            } else {
                                button {
                                    class: "link mcp-skipped-server",
                                    aria_label: "Open the settings of {server.name}",
                                    onclick: {
                                        let repository_id = server.repository_id.clone();
                                        move |_| send(Intent::OpenRepositoryAgentSetup { repository_id: repository_id.clone() })
                                    },
                                    "{server.name}"
                                }
                            }
                        }
                    }
                }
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
                attach: true,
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
        // A pending prompt is a card after the newest turn (`PendingAsks`), not a line among its items.
        TurnItemView::PermissionPrompt { .. }
        | TurnItemView::QuestionPrompt { .. }
        | TurnItemView::SecretPrompt { .. } => rsx! {},
        TurnItemView::SecretResolved {
            id,
            line,
            outcome,
            file_note,
            secret_id,
            can_remove,
        } => {
            let icon = match outcome {
                SecretCardOutcome::Saved => ICON_CHECK,
                SecretCardOutcome::Declined => ICON_REMOVE,
                SecretCardOutcome::Expired => ICON_CLOCK,
            };
            rsx! {
                div { key: "{id}", class: "perm-done secret-done", role: "note",
                    Icon { d: icon }
                    span { class: "perm-done-text", "{line}" }
                    if !file_note.is_empty() {
                        span { class: "secret-file-note", "\u{b7} {file_note}" }
                    }
                    if let Some(secret_id) = secret_id {
                        button {
                            r#type: "button",
                            class: "link",
                            disabled: !can_remove,
                            aria_label: "Remove: {line}",
                            "data-tip": "Delete its file now",
                            onclick: move |_| send(Intent::RemoveSecret { secret_id: secret_id.clone() }),
                            "Remove"
                        }
                    }
                }
            }
        }
        TurnItemView::Child {
            chat_id,
            title,
            detail,
        } => rsx! {
            ChildCard { chat_id, title, detail }
        },
        TurnItemView::Subagent {
            chat_id,
            title,
            detail,
        } => rsx! {
            SubagentCard { chat_id, title, detail }
        },
        TurnItemView::ChildAsk {
            child_chat_id,
            child_turn_id,
            request_id,
            label,
            tool_name,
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
                    tool_name,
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
                QuestionOutcome::Unanswered => ("Nobody answered", ICON_CLOCK),
            };
            rsx! {
                ResolvedCard { key: "{id}", id, icon, line, open,
                    for (n , reply) in replies.iter().enumerate() {
                        div { key: "{n}", class: "resolved-reply",
                            div { class: "question-text", "{reply.question}" }
                            if !reply.answer.is_empty() {
                                div { "{reply.answer}" }
                            }
                            if !reply.files.is_empty() {
                                TurnImages { images: reply.files.clone() }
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
                        on_answer: move |(choice, _, _)| send(Intent::AnswerAppAsk {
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
            tool_label,
            summary,
            outcome,
            message,
            line,
            open,
            automation,
        } => {
            let (verb, icon) = outcome_mark(outcome);
            rsx! {
                ResolvedCard { key: "{id}", id, icon, line, open, automation,
                    div { class: "resolved-reply",
                        div { class: "question-text", "{verb} {tool_label}" }
                        if tool != tool_label {
                            RawToolName { name: tool }
                        }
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
    /// Allowed on every run of an automation: a link beside the line opens its editor, where the
    /// entry is removed (plan 01a2804e, Q18).
    #[props(default)]
    automation: Option<AutomationGrantedView>,
    children: Element,
) -> Element {
    rsx! {
        div { class: "resolved",
            div { class: "resolved-head",
                button {
                    r#type: "button",
                    class: "perm-done resolved-toggle",
                    aria_expanded: "{open}",
                    onclick: move |_| send(Intent::ToggleResolvedCard { card_id: id.clone() }),
                    Icon { d: icon }
                    span { class: "perm-done-text", "{line}" }
                }
                if let Some(granted) = automation {
                    button {
                        r#type: "button",
                        class: "link caption resolved-link",
                        "data-tip": "Remove allowed commands in the automation editor",
                        onclick: move |_| send(Intent::OpenAutomationEditor {
                            automation_id: Some(granted.automation_id.clone()),
                        }),
                        "{granted.link_label}"
                    }
                }
            }
            if open {
                div { class: "resolved-body", {children} }
            }
        }
    }
}

/// A turn's activity line (board 5): every thought and tool call of the turn, folded. Folded it
/// is one quiet line (step count, time, counts) with a failure badge, a "needs you" note or the
/// cost at its right, and draws no step rows. Its height never changes while the turn runs, so
/// the text below it stays put. Open, it lists a row per step under the filter row, and a
/// clicked row shows its output under it, one at a time (app-core closes the others).
#[component]
fn ActivityGroup(group: ActivityGroupView) -> Element {
    let group_id = group.id.clone();
    let failures_id = group.id.clone();
    let state = match group.state {
        ActivityState::Done => "done",
        ActivityState::Failed => "failed",
        ActivityState::Running => "running",
        ActivityState::Waiting => "waiting",
    };
    rsx! {
        div { class: "act-group", "data-open": "{group.open}", "data-state": state,
            div { class: "act-line",
                button {
                    r#type: "button",
                    class: "act-head",
                    aria_expanded: "{group.open}",
                    aria_label: "{group.summary}",
                    "data-tip": "{group.summary}",
                    onclick: move |_| send(Intent::ToggleActivityGroup { group_id: group_id.clone() }),
                    span { class: "act-meta act-counts", "{group.line}" }
                }
                if let Some(failure) = &group.failure {
                    button {
                        r#type: "button",
                        class: "act-failure {tone_class(group.tone)}",
                        "data-tip": "{failure.note}: show the failed steps",
                        onclick: move |_| send(Intent::ShowActivityFailures { group_id: failures_id.clone() }),
                        Icon { d: ICON_WARN }
                        "{failure.badge}"
                    }
                }
                if let Some(waiting) = &group.waiting_label {
                    span { class: "act-waiting", Icon { d: ICON_CLOCK } "{waiting}" }
                }
                if let Some(cost) = &group.cost_label {
                    span { class: "act-meta act-cost", "{cost}" }
                }
            }
            if group.open {
                if !group.filters.is_empty() {
                    div { class: "act-filters", role: "toolbar", aria_label: "Show steps",
                        for f in group.filters.iter() {
                            {
                                let (id, filter) = (group.id.clone(), f.filter);
                                rsx! {
                                    button {
                                        key: "{f.label}",
                                        r#type: "button",
                                        class: "act-filter",
                                        aria_pressed: "{f.selected}",
                                        onclick: move |_| send(Intent::SetActivityFilter { group_id: id.clone(), filter }),
                                        "{f.label}"
                                        span { class: "act-filter-count", "{f.count}" }
                                    }
                                }
                            }
                        }
                    }
                }
                div { class: "act-steps",
                    for step in group.steps.iter() {
                        ActivityStep { key: "{step.id}", group_id: group.id.clone(), step: step.clone() }
                    }
                }
            }
        }
    }
}

/// One step row of an open line, and its output when the user opened it: capped in height, with
/// the exit code, Copy command and Open in Terminal for a command.
#[component]
fn ActivityStep(group_id: String, step: ActivityStepView) -> Element {
    let step_id = step.id.clone();
    let thought = step.kind == ActivityKind::Thought;
    rsx! {
        div { class: "act-step", "data-kind": if thought { "thought" } else { "tool" },
            div { class: "act-line",
            button {
                r#type: "button",
                class: "act-row",
                aria_expanded: "{step.open}",
                onclick: move |_| send(Intent::ToggleActivityStep {
                    group_id: group_id.clone(),
                    step_id: step_id.clone(),
                }),
                span { class: "act-kind", "{step.kind_label}" }
                span { class: "act-what",
                    if let Some(name) = &step.tool_name {
                        span { class: "act-tool",
                            span { class: "act-tool-name", "{name}" }
                            if let Some(server) = &step.tool_server {
                                span { class: "act-tool-server", "{server}" }
                            }
                        }
                    }
                    span { class: if thought { "act-target act-thought" } else { "act-target mono" }, "{step.target}" }
                }
                if let Some(note) = &step.result_note {
                    span { class: "act-note {tone_class(step.tone)}", "{note}" }
                }
                if let Some(duration) = &step.duration_label {
                    span { class: "act-dur", "{duration}" }
                }
            }
            if let [file] = step.files.as_slice() {
                StepDiff { file: file.clone(), text: "Open diff" }
            }
            }
            if step.files.len() > 1 {
                div { class: "act-files",
                    for file in step.files.iter() {
                        StepDiff { key: "{file.path}", file: file.clone(), text: file.label.clone() }
                    }
                }
            }
            if step.open {
                div { class: "act-detail",
                    match &step.detail {
                        ActivityDetailView::Thought { text } => rsx! {
                            pre { class: "code act-output", "{text}" }
                        },
                        ActivityDetailView::Tool { call } => rsx! {
                            if step.tool_name.is_some() {
                                RawToolName { name: call.name.clone() }
                            }
                            // A command's input is the target the row already shows; an edit's
                            // input is the diff excerpt.
                            if call.output.is_none() || matches!(step.kind, ActivityKind::Edit | ActivityKind::Other) {
                                pre { class: "code act-output", "{call.input}" }
                            }
                            if let Some(output) = &call.output {
                                if call.pending {
                                    // The inner span keeps the box at its newest line.
                                    pre { class: "code act-output act-live", span { "{output}" } }
                                } else {
                                    pre { class: if call.is_error { "code act-output error" } else { "code act-output" }, "{output}" }
                                }
                            }
                        },
                    }
                    if step.output_note.is_some() || step.command.is_some() {
                        div { class: "act-detail-bar",
                            if let Some(note) = &step.output_note {
                                span { class: "act-meta", "{note}" }
                            }
                            span { class: "spacer" }
                            if let Some(command) = step.command.clone() {
                                {
                                    let typed = command.clone();
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "btn act-action",
                                            "data-slot": "button",
                                            onclick: move |_| crate::common::copy(&command, "Command"),
                                            Icon { d: ICON_COPY }
                                            "Copy command"
                                        }
                                        button {
                                            r#type: "button",
                                            class: "btn act-action",
                                            "data-slot": "button",
                                            "data-tip": "Open a terminal in this thread's folder with the command typed, not run",
                                            onclick: move |_| send(Intent::OpenCommandInTerminal { command: typed.clone() }),
                                            Icon { d: ICON_TERMINAL }
                                            "Open in Terminal"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The exact name an agent calls a tool by, where the line above says it in words: selectable, and
/// wrapped rather than cut.
#[component]
pub(crate) fn RawToolName(name: String) -> Element {
    rsx! {
        code { class: "tool-raw", "{name}" }
    }
}

/// Opens the thread's changes at a file an edit step wrote.
#[component]
fn StepDiff(file: StepFileView, text: String) -> Element {
    let path = file.path.clone();
    let turn_id = file.turn_id.clone();
    rsx! {
        button {
            r#type: "button",
            class: "btn act-action act-diff",
            "data-slot": "button",
            aria_label: "{file.accessible_label}",
            "data-tip": "{file.accessible_label}",
            onclick: move |_| send(Intent::Changes { input: ChangesInput::RevealPath { path: path.clone(), turn_id: turn_id.clone() } }),
            "{text}"
        }
    }
}

/// What a subagent's card sends (plan 01a29ab9): the chat beside this thread.
pub(crate) fn beside_intent(chat_id: &str) -> Intent {
    Intent::OpenChatBeside {
        chat_id: chat_id.to_owned(),
        parent_chat_id: None,
    }
}

/// A chat the agent delegated (plan 01a2344c): a card that shows it beside this thread.
#[component]
fn ChildCard(chat_id: String, title: String, detail: String) -> Element {
    rsx! {
        button {
            class: "child-card",
            aria_label: "Open delegated thread {title}",
            "data-tip": "Show beside this thread (\u{2318}-click: a new tab)",
            "data-tab": tab_attr(&beside_intent(&chat_id)),
            onclick: move |_| send(beside_intent(&chat_id)),
            Icon { d: ICON_AGENT, class: "tool-icon" }
            span { class: "child-card-text",
                span { class: "child-card-title", "{title}" }
                span { class: "caption", "{detail}" }
            }
            span { class: "caption", "Open" }
        }
    }
}

/// A subagent the agent started itself (OT plan 95d8cd91): a card that shows its read-only thread beside this one.
#[component]
fn SubagentCard(chat_id: String, title: String, detail: String) -> Element {
    rsx! {
        button {
            class: "child-card",
            aria_label: "Open subagent thread {title}",
            "data-tip": "Show beside this thread (\u{2318}-click: a new tab)",
            "data-tab": tab_attr(&beside_intent(&chat_id)),
            onclick: move |_| send(beside_intent(&chat_id)),
            Icon { d: ICON_AGENT, class: "tool-icon" }
            span { class: "child-card-text",
                span { class: "child-card-title", "{title}" }
                span { class: "caption", "Subagent \u{b7} {detail}" }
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
    tool_name: String,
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
                span { class: "perm-heading", "{label}" }
            }
            if !tool_name.is_empty() {
                RawToolName { name: tool_name }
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
                    "data-slot": "button",
                    onclick: move |_| open_chat(Some(open_id.clone())),
                    if is_question { "Open to answer" } else { "Open" }
                }
                if !is_question {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        disabled: !can_respond,
                        onclick: move |_| deny(PermissionChoice::Deny),
                        "Deny"
                    }
                    button {
                        class: "btn primary",
                        "data-slot": "button",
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

/// The thread's one polite live region. It holds app-core's `announcement`, which says what is
/// worth hearing and when. It is always drawn, so a screen reader is watching it before it
/// changes. A window that is not in front ([`InFront`]) keeps what it last said.
#[component]
pub(crate) fn LiveStatus(text: String) -> Element {
    let front = try_use_context::<InFront>();
    let mut said = use_signal(String::new);
    use_effect(use_reactive!(|text| {
        if front.as_ref().is_none_or(InFront::get) {
            said.set(text);
        }
    }));
    rsx! {
        span { class: "visually-hidden", role: "status", aria_live: "polite", "{said}" }
    }
}

/// The thread's one live status (board 2), above the composer: a dot, the state, what the agent
/// is doing now, the elapsed time, the way back to a request that is scrolled out of view
/// ([`ShowRequest`]), and Stop with its Esc hint. It keeps one height in every state,
/// idle too, so nothing below it moves. It is not itself live: [`LiveStatus`] speaks.
#[component]
pub(crate) fn StatusStrip(strip: StatusStripView) -> Element {
    let state = match strip.state {
        StripState::Connecting => "connecting",
        StripState::Working => "working",
        StripState::Waiting => "waiting",
        StripState::Stopping => "stopping",
        StripState::Idle => "idle",
    };
    rsx! {
        div { class: "status-strip", "data-state": state,
            div { class: "status-strip-text",
                Dot { tone: strip.tone, active: strip.active }
                span { class: "status-strip-state {tone_class(strip.tone)}", "{strip.label}" }
                if let Some(doing) = &strip.doing {
                    span { class: "status-strip-doing", title: "{doing}", "{doing}" }
                }
            }
            span { class: "spacer" }
            if let Some(elapsed) = &strip.elapsed_label {
                span { class: "status-strip-time", title: "Time this turn has run", "{elapsed}" }
            }
            if strip.stop_visible {
                ShowRequest {}
                button {
                    r#type: "button",
                    class: "status-strip-btn status-strip-stop",
                    disabled: !strip.can_stop,
                    "data-tip": "{strip.stop_title}",
                    aria_keyshortcuts: "Escape",
                    onclick: move |_| send(Intent::StopChat),
                    Icon { d: ICON_STOP, filled: true }
                    "Stop"
                    kbd { class: "status-strip-key", "{strip.stop_key}" }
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
