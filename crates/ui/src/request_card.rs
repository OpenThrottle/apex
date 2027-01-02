//! The cards a running turn waits on (plan threads-chat-ui-revamp, board 7): a permission request
//! and a question from the agent, drawn as one choice list. A heading says what is asked, the
//! command, diff or nothing is the body, then one row per answer: a number key, a short label and
//! its explanation as secondary text. A row is chosen by a click, its number key (the page's key
//! listener clicks the element whose `data-key` matches, while no text field has the keyboard),
//! or the arrow keys and Enter while the card has focus. "Always allow" with more than one scope
//! opens the scopes under it; its number key answers at once with the default scope.
//!
//! On a turn an automation started, a fourth row, "Allow on every run of <automation>" (key `4`, plan
//! 01a2804e), adds the command to the automation's allowed commands. It opens its own scopes the
//! same way, only those the automation's agent can take, each with the wider grant spelled out when
//! the agent widens it. A full list draws the row disabled with why, and a command no entry can be
//! made of draws only the quiet reason, in place of the row.
//!
//! The cards are the last thing in the thread's own scroll area, after the newest turn and behind a
//! "Needs you" line ([`PendingAsks`]), at their full height: one scroll moves through the conversation
//! and all of a card. The thread is `column-reverse`, so a card that arrives while the user is at the
//! bottom shows its end, the answers, and one that arrives while they read further up moves nothing.
//! A card that is scrolled out of view carries `data-away` ([`CARD_MOUNTED`]), which shows the status
//! strip's "Show request" ([`ShowRequest`]); its number keys and Enter answer nothing meanwhile
//! (`shortcuts.rs`). Once answered a card is a one-line record in the transcript
//! (`TurnItemView::PermissionResolved`).
//!
//! App-core words every label, explanation and key ([`PermissionCardView`]); this file draws them
//! and sends intents.

use dioxus::prelude::*;
use ot_app_core::domain::PermissionChoice;
use ot_app_core::secrets_settings::save_label;
use ot_app_core::{
    AttachmentState, AutomationChoiceView, FileInput, Intent, PermissionCardView, QuestionCardView,
    QuestionReply, QuestionView, RuleScopeView, SecretAnswer, SecretCardView, TurnItemView,
};

use crate::attachment::pasted_images;
use crate::common::{Icon, send};
use crate::composer::AttachmentChip;
use crate::credential::{
    CLEARED_NOTE, CredentialField, clear_when_hidden, field_state, use_credential_checks,
};
use crate::drop_zone::{read_files, use_drop_zone};
use crate::pasted_keys::{OPEN_SECRET_CARDS, OpenSecretCard};

const ICON_WARN: &str = "M12 3l10 18H2zM12 10v5M12 18h.01";
const ICON_ASK: &str =
    "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM9.5 9.5a2.5 2.5 0 1 1 3.5 2.3c-.6.3-1 .9-1 1.6M12 17h.01";
const ICON_KEY: &str =
    "M15 9a4 4 0 1 1-3.5-4A4 4 0 0 1 15 9zM10.5 12L4 18.5V21h3v-2h2v-2h2l1.5-1.5";
const ICON_TICK: &str = "M5 12l5 5 9-10";

/// Sends the images of a paste on the card `__CARD__`, with the question it landed on, as
/// `[question, [[name, type, base64], …]]`. A paste that carries text stays a text paste, as the
/// composer's does.
const PASTE_FILES: &str = "const card = document.getElementById('__CARD__');
     if (card) card.addEventListener('paste', (event) => {
       if (!event.clipboardData || card.dataset.attach !== 'true') return;
       const files = Array.from(event.clipboardData.files || []).filter((f) => f.type.startsWith('image/'));
       if (files.length === 0 || event.clipboardData.getData('text/plain') !== '') return;
       event.preventDefault();
       const question = event.target.closest ? event.target.closest('[data-question]') : null;
       const at = question ? Number(question.dataset.question) : 0;
       Promise.all(files.map((file) => new Promise((resolve) => {
         const reader = new FileReader();
         reader.onload = () => resolve([file.name || '', file.type, String(reader.result).replace(/^[^,]*,/, '')]);
         reader.onerror = () => resolve(null);
         reader.readAsDataURL(file);
       }))).then((images) => dioxus.send([at, images.filter((i) => i !== null)]));
     });
     await new Promise(() => {});";

const ICON_ATTACH: &str = "M21 11.5l-8.5 8.5a5.5 5.5 0 0 1-7.8-7.8l9-9a3.7 3.7 0 0 1 5.2 5.2l-9 9a1.8 1.8 0 0 1-2.6-2.6l8.3-8.3";

/// Moves focus to the newest card, unless the user is typing in a field, and never scrolls to it. Then
/// keeps `data-away` on each pending card that is out of the thread's view: less than 24px of it is
/// seen, as the number keys count it (`shortcuts.rs`).
const CARD_MOUNTED: &str = "const el = document.activeElement;
     if (!el || !el.closest || !el.closest('input, textarea, select, [contenteditable]:not([contenteditable=false])')) {
       const cards = document.querySelectorAll('.perm-card');
       if (cards.length) cards[cards.length - 1].focus({ preventScroll: true });
     }
     for (const card of document.querySelectorAll('.thread .asks .perm-card')) {
       if (card.otWatched) continue;
       card.otWatched = new IntersectionObserver(
         (seen) => card.toggleAttribute('data-away', !seen[seen.length - 1].isIntersecting),
         { root: card.closest('.thread'), rootMargin: '-24px 0px' });
       card.otWatched.observe(card);
     }";

/// Scrolls to the newest pending card that is out of view and gives it the keyboard, in the thread the
/// button `__BUTTON__` belongs to. A card taller than the thread shows its end, where the answers are.
const SHOW_REQUEST: &str = "const button = document.getElementById('__BUTTON__');
     let thread = null;
     for (let n = button; n && !thread; n = n.parentElement) thread = n.querySelector('.thread');
     const cards = thread ? [...thread.querySelectorAll('.asks .perm-card')] : [];
     const card = cards.filter((c) => c.hasAttribute('data-away')).pop();
     if (card) {
       // The very bottom keeps the thread at its newest line from here on.
       if (card === cards[cards.length - 1]) thread.scrollTop = 0;
       else card.scrollIntoView({ block: card.offsetHeight > thread.clientHeight ? 'end' : 'nearest' });
       card.focus({ preventScroll: true });
     }";

/// Brings the choice with this id into view, once it is drawn: the scopes a row opens are not yet.
fn show_choice(id: &str) {
    document::eval(&format!(
        "let tries = 0;
         const show = () => {{
           const row = document.getElementById('{id}');
           if (row) row.scrollIntoView({{ block: 'nearest' }});
           else if (tries++ < 30) requestAnimationFrame(show);
         }};
         show();"
    ));
}

/// The status strip's way back to a pending card. Always there while a turn is open, and displayed only
/// while a card of its thread is out of view (`app.css`, by the card's `data-away`).
#[component]
pub(crate) fn ShowRequest() -> Element {
    let id = use_hook(|| format!("show-request-{}", uuid_like()));
    let script = SHOW_REQUEST.replace("__BUTTON__", &id);
    rsx! {
        button {
            r#type: "button",
            class: "status-strip-btn status-strip-show",
            id: "{id}",
            "data-tip": "Scroll to the request that waits for you",
            onclick: move |_| {
                document::eval(&script);
            },
            "Show request"
        }
    }
}

/// The pending cards of the newest turn, at the end of the thread behind a "Needs you" line.
/// Draws nothing when nothing waits.
#[component]
pub(crate) fn PendingAsks(turn_id: String, items: Vec<TurnItemView>) -> Element {
    let waiting: Vec<TurnItemView> = items
        .into_iter()
        .filter(|item| {
            matches!(
                item,
                TurnItemView::PermissionPrompt { .. }
                    | TurnItemView::QuestionPrompt { .. }
                    | TurnItemView::SecretPrompt { .. }
            )
        })
        .collect();
    let Some(first) = waiting.first() else {
        return rsx! {};
    };
    let what = match first {
        TurnItemView::PermissionPrompt { card, .. } => card.kind.clone(),
        TurnItemView::SecretPrompt { .. } => "A secret for the agent".to_owned(),
        _ => "A question from the agent".to_owned(),
    };
    let more = match waiting.len() {
        1 => String::new(),
        n => format!(" \u{b7} {n} waiting"),
    };
    rsx! {
        section { class: "asks", aria_label: "Needs you",
            div { class: "asks-strip", role: "status",
                span { class: "asks-strip-label", "Needs you" }
                span { class: "asks-strip-what", "{what}{more}" }
            }
            for item in waiting {
                // Keyed by request: what is typed on one card never shows on the next, here or in
                // another thread.
                AskItem { key: "{turn_id}/{ask_id(&item)}", turn_id: turn_id.clone(), item }
            }
        }
    }
}

/// The request a waiting item is for.
fn ask_id(item: &TurnItemView) -> &str {
    match item {
        TurnItemView::PermissionPrompt { request_id, .. }
        | TurnItemView::QuestionPrompt { request_id, .. }
        | TurnItemView::SecretPrompt { request_id, .. } => request_id,
        _ => "",
    }
}

/// One pending prompt as its card.
#[component]
fn AskItem(turn_id: String, item: TurnItemView) -> Element {
    match item {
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
                key: "{request_id}",
                tool,
                summary,
                input,
                card,
                in_flight,
                can_respond,
                deny_reason: true,
                on_answer: move |(choice, message, scope)| send(Intent::AnswerPermission {
                    turn_id: turn_id.clone(),
                    request_id: request_id.clone(),
                    choice,
                    message,
                    scope,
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
        TurnItemView::SecretPrompt {
            request_id,
            in_flight,
            can_respond,
            card,
        } => rsx! {
            SecretCard { turn_id, request_id, card, in_flight, can_respond }
        },
        _ => rsx! {},
    }
}

/// The answers that open a choice of scope under their row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Picker {
    /// "Always allow" in this thread.
    Always,
    /// "Always allow in this repository".
    Repository,
    /// "Allow on every run of <automation>".
    Automation,
}

impl Picker {
    /// The picker `choice`'s row opens, if any.
    const fn of(choice: PermissionChoice) -> Option<Self> {
        match choice {
            PermissionChoice::AlwaysAllow => Some(Self::Always),
            PermissionChoice::AlwaysAllowInRepository => Some(Self::Repository),
            PermissionChoice::AllowOnAutomation => Some(Self::Automation),
            _ => None,
        }
    }

    const fn choice(self) -> PermissionChoice {
        match self {
            Self::Always => PermissionChoice::AlwaysAllow,
            Self::Repository => PermissionChoice::AlwaysAllowInRepository,
            Self::Automation => PermissionChoice::AllowOnAutomation,
        }
    }
}

/// How many scopes each picker offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ScopeCounts {
    always: usize,
    repository: usize,
    automation: usize,
}

impl ScopeCounts {
    const fn of(self, picker: Picker) -> usize {
        match picker {
            Picker::Always => self.always,
            Picker::Repository => self.repository,
            Picker::Automation => self.automation,
        }
    }
}

/// A place in a permission card's choice list: an answer row, or a scope under "Always allow" or
/// "Allow on every run".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    Row(usize),
    Scope(Picker, usize),
}

impl Spot {
    /// The id of this place's element on the card `card`.
    fn element_id(self, card: &str) -> String {
        match self {
            Self::Row(i) => format!("{card}-row-{i}"),
            Self::Scope(Picker::Always, i) => format!("{card}-scope-{i}"),
            Self::Scope(Picker::Repository, i) => format!("{card}-repo-{i}"),
            Self::Scope(Picker::Automation, i) => format!("{card}-every-{i}"),
        }
    }
}

/// What choosing a spot does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Answer(PermissionChoice),
    /// Open or close the scopes under a picker's row.
    Toggle(Picker),
    /// Answer the picker's choice with the scope at this index.
    Scope(Picker, usize),
}

/// The spots in drawing order: the rows, with the open picker's scopes after its row. One picker
/// is open at a time.
fn spots(choices: &[PermissionChoice], scopes: ScopeCounts, open: Option<Picker>) -> Vec<Spot> {
    let mut out = Vec::new();
    for (index, choice) in choices.iter().enumerate() {
        out.push(Spot::Row(index));
        if let Some(picker) = Picker::of(*choice)
            && open == Some(picker)
        {
            out.extend((0..scopes.of(picker)).map(|i| Spot::Scope(picker, i)));
        }
    }
    out
}

/// What choosing `spot` does: a picker's row with more than one scope opens them.
fn act_for(spot: Spot, choices: &[PermissionChoice], scopes: ScopeCounts) -> Option<Act> {
    match spot {
        Spot::Row(index) => choices.get(index).map(|choice| match Picker::of(*choice) {
            Some(picker) if scopes.of(picker) > 1 => Act::Toggle(picker),
            _ => Act::Answer(*choice),
        }),
        Spot::Scope(picker, index) => Some(Act::Scope(picker, index)),
    }
}

/// The spot after (`step` 1) or before (`step` -1) `at`, stopping at the ends.
fn step_spot(all: &[Spot], at: Spot, step: isize) -> Spot {
    let here = all.iter().position(|s| *s == at).unwrap_or(0);
    let next = here
        .saturating_add_signed(step)
        .min(all.len().saturating_sub(1));
    all.get(next).copied().unwrap_or(at)
}

/// A tool call the agent is waiting on (see the module docs). With `deny_reason`, an optional
/// one-line reason sits under the list and goes to the agent with a deny (blank sends none):
/// Enter in it denies, and Esc in it does nothing, so typing never denies or stops the turn by
/// accident. Esc on the card closes the open scopes, else denies; the shell's stop key leaves a
/// `.perm-card` alone.
#[component]
pub(crate) fn PermissionCard(
    tool: String,
    summary: String,
    input: String,
    card: PermissionCardView,
    in_flight: bool,
    can_respond: bool,
    deny_reason: bool,
    on_answer: EventHandler<(PermissionChoice, Option<String>, Option<u32>)>,
) -> Element {
    let mut expanded = use_signal(|| false);
    let mut message = use_signal(String::new);
    let mut open = use_signal(|| None::<Picker>);
    let mut active = use_signal(|| Spot::Row(0));
    let automation = card.automation.clone();
    let scopes = ScopeCounts {
        always: card.scopes.len(),
        repository: card.repository.as_ref().map_or(0, |r| r.scopes.len()),
        automation: automation
            .as_ref()
            .filter(|s| s.can_choose)
            .map_or(0, |s| s.scopes.len()),
    };
    let default_of = {
        let always = usize::try_from(card.default_scope).unwrap_or_default();
        let on_automation = automation
            .as_ref()
            .and_then(|s| usize::try_from(s.default_scope).ok())
            .unwrap_or_default();
        let in_repository = card
            .repository
            .as_ref()
            .and_then(|r| usize::try_from(r.default_scope).ok())
            .unwrap_or_default();
        move |picker: Picker| match picker {
            Picker::Always => always,
            Picker::Repository => in_repository,
            Picker::Automation => on_automation,
        }
    };
    let choices: Vec<PermissionChoice> = card.answers.iter().map(|a| a.choice).collect();
    let id = use_hook(|| CopyValue::new(format!("perm-{}", uuid_like())));
    let mut go_to = move |spot: Spot| {
        active.set(spot);
        show_choice(&spot.element_id(&id.peek()));
    };
    // Copy: every handler below takes its own. Only a deny carries the reason.
    let mut run = move |act: Act| {
        if !can_respond {
            return;
        }
        let reason = || Some(message.peek().trim().to_owned()).filter(|t| !t.is_empty());
        match act {
            Act::Answer(PermissionChoice::Deny) => {
                on_answer.call((PermissionChoice::Deny, reason(), None));
            }
            Act::Answer(choice) => on_answer.call((choice, None, None)),
            Act::Toggle(picker) => {
                let now = (*open.peek() != Some(picker)).then_some(picker);
                open.set(now);
                if now.is_some() {
                    go_to(Spot::Scope(picker, default_of(picker)));
                }
            }
            Act::Scope(picker, index) => {
                on_answer.call((picker.choice(), None, u32::try_from(index).ok()));
            }
        }
    };
    let keys_choices = choices.clone();
    let active_id = active().element_id(&id.peek());
    rsx! {
        div {
            class: "perm-card",
            "data-slot": "permission-card",
            role: "group",
            aria_label: "{card.title}",
            tabindex: "0",
            onmounted: move |_| {
                document::eval(CARD_MOUNTED);
            },
            onkeydown: move |event| {
                if !can_respond {
                    return;
                }
                let all = spots(&keys_choices, scopes, open());
                match event.key() {
                    Key::ArrowDown => {
                        event.prevent_default();
                        go_to(step_spot(&all, active(), 1));
                    }
                    Key::ArrowUp => {
                        event.prevent_default();
                        go_to(step_spot(&all, active(), -1));
                    }
                    Key::Enter => {
                        event.prevent_default();
                        if let Some(act) = act_for(active(), &keys_choices, scopes) {
                            run(act);
                        }
                    }
                    Key::Escape => {
                        event.prevent_default();
                        if let Some(picker) = open() {
                            open.set(None);
                            let row = keys_choices
                                .iter()
                                .position(|c| *c == picker.choice())
                                .unwrap_or(0);
                            go_to(Spot::Row(row));
                        } else {
                            run(Act::Answer(PermissionChoice::Deny));
                        }
                    }
                    _ => {}
                }
            },
            div { class: "perm-title",
                Icon { d: ICON_WARN }
                span { class: "perm-heading", "{card.title}" }
                if !card.target.is_empty() {
                    code { class: "perm-target", "{card.target}" }
                }
                if !card.diff_stat.is_empty() {
                    span { class: "caption perm-stat", "{card.diff_stat}" }
                }
                span { class: "spacer" }
                if !card.waiting_label.is_empty() {
                    span { class: "caption perm-waiting", role: "timer", "{card.waiting_label}" }
                }
            }
            if !card.tool_name.is_empty() {
                crate::chat::RawToolName { name: card.tool_name.clone() }
            }
            if !card.diff.is_empty() {
                div { class: "perm-diff mono",
                    for (n , line) in card.diff.iter().enumerate() {
                        div {
                            key: "{n}",
                            class: if line.sign == "+" { "perm-diff-line add" } else if line.sign == "-" { "perm-diff-line del" } else { "perm-diff-line" },
                            span { class: "perm-diff-sign", "{line.sign}" }
                            span { "{line.text}" }
                        }
                    }
                }
            } else if !card.body.is_empty() {
                pre { class: "perm-summary mono", "{card.body}" }
            } else if card.target.is_empty() && !summary.is_empty() {
                pre { class: "perm-summary mono", "{summary}" }
            }
            if !card.push_hooks.is_empty() {
                div { class: "caption warn perm-note", "{card.push_hooks}" }
            }
            div { class: "perm-why caption",
                if !card.why.is_empty() {
                    span { "{card.why}" }
                }
                if card.diff_more {
                    span { "More lines in the full input." }
                }
                if !input.is_empty() {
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
                }
            }
            if expanded() {
                pre { class: "code", "{input}" }
            }
            div {
                class: "choice-list",
                role: "listbox",
                aria_label: "Answers to {tool}",
                aria_activedescendant: "{active_id}",
                aria_disabled: "{!can_respond}",
                for (index , row) in card.answers.iter().enumerate() {
                    {
                        let opens = Picker::of(row.choice).filter(|p| scopes.of(*p) > 1);
                        let picker = opens.is_some();
                        let act = opens.map_or(Act::Answer(row.choice), Act::Toggle);
                        let is_open = opens.is_some() && open() == opens;
                        let default_scope = opens.map_or(0, default_of);
                        let here = active() == Spot::Row(index);
                        let class = match (here, can_respond) {
                            (_, false) => "choice-row off",
                            (true, true) => "choice-row active",
                            (false, true) => "choice-row",
                        };
                        // A picker row opens its scopes on a click; its number key answers at once.
                        let row_key = if can_respond && !picker { row.key.clone() } else { String::new() };
                        rsx! {
                            div {
                                key: "row-{index}",
                                id: "{id}-row-{index}",
                                class,
                                role: "option",
                                aria_selected: "{here}",
                                aria_expanded: if picker { Some(is_open.to_string()) } else { None },
                                "data-key": "{row_key}",
                                onclick: move |_| {
                                    active.set(Spot::Row(index));
                                    run(act);
                                },
                                kbd { class: "choice-key", "{row.key}" }
                                div { class: "choice-text",
                                    span { class: "choice-label", "{row.label}" }
                                    span { class: "choice-detail", "{row.detail}" }
                                    if let Some(widened) = row_widened(&row.choice, opens, automation.as_ref()) {
                                        span { class: "choice-detail", Ticked { text: widened } }
                                    }
                                }
                            }
                            if let (Some(picker), true) = (opens, can_respond) {
                                span {
                                    key: "proxy-{index}",
                                    class: "choice-proxy",
                                    hidden: true,
                                    "data-key": "{row.key}",
                                    onclick: move |_| run(Act::Scope(picker, default_scope)),
                                }
                            }
                            if let Some((picker, scopes, prefix, place)) = rule_list(&card, opens.filter(|_| is_open)) {
                                div {
                                    key: "scopes-{index}",
                                    class: "choice-scopes",
                                    role: "group",
                                    aria_label: "How much to allow in this {place}",
                                    for (scope_index , scope) in scopes.iter().enumerate() {
                                        {
                                            let on = active() == Spot::Scope(picker, scope_index);
                                            rsx! {
                                                div {
                                                    key: "{scope_index}",
                                                    id: "{id}-{prefix}-{scope_index}",
                                                    class: if on { "scope-row active" } else { "scope-row" },
                                                    role: "option",
                                                    aria_selected: "{on}",
                                                    "data-tip": "Always allow {scope.subject} in this {place}",
                                                    onclick: move |_| {
                                                        active.set(Spot::Scope(picker, scope_index));
                                                        run(Act::Scope(picker, scope_index));
                                                    },
                                                    span { class: "scope-mark" }
                                                    span { class: "scope-label", "{scope.label}" }
                                                    if !scope.pattern.is_empty() {
                                                        code { class: "scope-pattern", "{scope.pattern}" }
                                                    }
                                                    if scope_index == default_scope {
                                                        span { class: "caption scope-default", "default" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            if let (true, Some(choice)) = (is_open && opens == Some(Picker::Automation), automation.as_ref()) {
                                div {
                                    key: "every-{index}",
                                    class: "choice-scopes",
                                    role: "group",
                                    aria_label: "How much to allow on every run",
                                    for (scope_index , scope) in choice.scopes.iter().enumerate() {
                                        {
                                            let on = active() == Spot::Scope(Picker::Automation, scope_index);
                                            rsx! {
                                                div {
                                                    key: "{scope_index}",
                                                    id: "{id}-every-{scope_index}",
                                                    class: if on { "scope-row scope-row-stacked active" } else { "scope-row scope-row-stacked" },
                                                    role: "option",
                                                    aria_selected: "{on}",
                                                    "data-tip": "Add {scope.entry} to the automation's allowed commands",
                                                    onclick: move |_| {
                                                        active.set(Spot::Scope(Picker::Automation, scope_index));
                                                        run(Act::Scope(Picker::Automation, scope_index));
                                                    },
                                                    span { class: "scope-line",
                                                        span { class: "scope-mark" }
                                                        span { class: "scope-label", "{scope.label}" }
                                                        if !scope.pattern.is_empty() {
                                                            code { class: "scope-pattern", "{scope.pattern}" }
                                                        }
                                                        if scope_index == default_scope {
                                                            span { class: "caption scope-default", "default" }
                                                        }
                                                    }
                                                    if let Some(widened) = &scope.widened {
                                                        span { class: "caption scope-widened", Ticked { text: widened.clone() } }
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
                if let Some(choice) = automation.as_ref().filter(|c| !c.can_choose) {
                    AutomationUnavailable { choice: choice.clone() }
                }
            }
            if deny_reason {
                input {
                    class: "field perm-reason",
                    r#type: "text",
                    placeholder: "Or tell the agent what to do instead (denies)",
                    aria_label: "Reason for denying {tool}, optional",
                    disabled: !can_respond,
                    value: "{message}",
                    oninput: move |event| message.set(event.value()),
                    onkeydown: move |event| {
                        match event.key() {
                            Key::Enter => {
                                event.prevent_default();
                                event.stop_propagation();
                                run(Act::Answer(PermissionChoice::Deny));
                            }
                            Key::Escape | Key::ArrowUp | Key::ArrowDown => event.stop_propagation(),
                            _ => {}
                        }
                    },
                }
            }
            div { class: "perm-foot caption",
                span { class: "perm-keys", "\u{2191} \u{2193} to move \u{b7} \u{21a9} to choose \u{b7} a number answers at once" }
                if in_flight {
                    span { class: "perm-sending", "Sending\u{2026}" }
                }
            }
        }
    }
}

/// The rules an open "Always allow" row lists: its picker, the scopes, the id part of their
/// elements and where the rule holds.
fn rule_list(
    card: &PermissionCardView,
    open: Option<Picker>,
) -> Option<(Picker, Vec<RuleScopeView>, &'static str, &'static str)> {
    match open? {
        Picker::Always => Some((Picker::Always, card.scopes.clone(), "scope", "thread")),
        Picker::Repository => card
            .repository
            .as_ref()
            .map(|r| (Picker::Repository, r.scopes.clone(), "repo", "repository")),
        Picker::Automation => None,
    }
}

/// The automation row's wider grant, under the row itself when it has one scope and so opens no
/// picker (with a picker, each scope carries its own).
fn row_widened(
    choice: &PermissionChoice,
    opens: Option<Picker>,
    automation: Option<&AutomationChoiceView>,
) -> Option<String> {
    if *choice != PermissionChoice::AllowOnAutomation || opens.is_some() {
        return None;
    }
    automation?.scopes.first()?.widened.clone()
}

/// The automation choice when it cannot be made: the row disabled with why (a full list), or only
/// the quiet reason no entry can be made (a compound command, an agent that cannot take it).
#[component]
fn AutomationUnavailable(choice: AutomationChoiceView) -> Element {
    if let Some(reason) = &choice.disabled_reason {
        let key = ot_app_core::AUTOMATION_KEY;
        return rsx! {
            div {
                class: "choice-row off",
                role: "option",
                aria_disabled: "true",
                aria_selected: "false",
                "data-tip": "{reason}",
                kbd { class: "choice-key", "{key}" }
                div { class: "choice-text",
                    span { class: "choice-label", "{choice.label}" }
                    span { class: "choice-detail", "{reason}" }
                }
            }
        };
    }
    match &choice.refused_reason {
        Some(reason) => rsx! {
            div { class: "caption perm-automation-refused", role: "note", "{reason}" }
        },
        None => rsx! {},
    }
}

/// App-core's words with each `` `quoted` `` part drawn as inline code ("On Copilot this allows
/// every `npm run` command").
#[component]
pub(crate) fn Ticked(text: String) -> Element {
    rsx! {
        for (n , part) in text.split('`').enumerate() {
            if n % 2 == 1 {
                code { key: "{n}", class: "inline-code", "{part}" }
            } else {
                span { key: "{n}", "{part}" }
            }
        }
    }
}

/// A short id unique on the page, for `aria-activedescendant`.
fn uuid_like() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed).to_string()
}

#[derive(Clone, Default, PartialEq)]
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

/// Every file picked for `questions` has uploaded.
fn files_ready(questions: &[QuestionView]) -> bool {
    questions
        .iter()
        .flat_map(|question| &question.files)
        .all(|file| file.state == AttachmentState::Ready)
}

/// The replies for `questions`, or `None` while one has no answer yet, in words or files, or a
/// file has not uploaded.
fn replies(questions: &[QuestionView], picked: &[Picked]) -> Option<Vec<QuestionReply>> {
    if !files_ready(questions) {
        return None;
    }
    questions
        .iter()
        .zip(picked)
        .map(|(question, picked)| {
            let answer = picked.answer();
            (!answer.is_empty() || !question.files.is_empty()).then(|| QuestionReply {
                question: question.question.clone(),
                answer,
                files: Vec::new(),
            })
        })
        .collect()
}

/// A question the agent is waiting on, under any access mode: the same card as a permission
/// request, with the agent's options as its rows (label, then the option's description). One
/// single-choice question is answered by choosing a row; otherwise rows are picked (several for a
/// multi-select question, Space toggles the highlighted one) and Enter or Answer sends once every
/// question has an answer. A field takes the user's own words. Esc skips (the agent is told no
/// answer came).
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
    let mut active = use_signal(|| (0usize, 0usize));
    let ready = replies(&questions, &picked()).is_some();
    // One single-choice question: choosing a row answers.
    let at_once = count == 1
        && questions
            .first()
            .is_some_and(|q| !q.multi_select && !q.options.is_empty());
    let flat: Vec<(usize, usize)> = questions
        .iter()
        .enumerate()
        .flat_map(|(qi, q)| (0..q.options.len()).map(move |oi| (qi, oi)))
        .collect();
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
    // Choose option `oi` of question `qi`: answer at once, or toggle the pick.
    let choose = {
        let (submit, questions) = (submit.clone(), questions.clone());
        move |qi: usize, oi: usize| {
            if !can_respond {
                return;
            }
            let Some(question) = questions.get(qi) else {
                return;
            };
            let Some(option) = question.options.get(oi) else {
                return;
            };
            if at_once && files_ready(&questions) {
                submit(Some(vec![QuestionReply {
                    question: question.question.clone(),
                    answer: option.label.clone(),
                    files: Vec::new(),
                }]));
                return;
            }
            let label = option.label.clone();
            let mut all = picked.write();
            let Some(entry) = all.get_mut(qi) else {
                return;
            };
            if question.multi_select {
                if let Some(at) = entry.labels.iter().position(|l| *l == label) {
                    entry.labels.remove(at);
                } else {
                    entry.labels.push(label);
                }
            } else {
                entry.labels = vec![label];
                entry.other.clear();
            }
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
    let zone = use_drop_zone();
    let texts: Vec<String> = questions.iter().map(|q| q.question.clone()).collect();
    // The question's text by its place, as the card now stands.
    let mut asked = use_signal(|| texts.clone());
    if *asked.peek() != texts {
        asked.set(texts);
    }
    let target = use_signal(|| (turn_id.clone(), request_id.clone()));
    let attach = use_callback(move |(qi, files): (usize, Vec<FileInput>)| {
        let (turn_id, request_id) = target.peek().clone();
        if let Some(question) = asked.peek().get(qi).cloned()
            && !files.is_empty()
        {
            send(Intent::AttachAnswerFiles {
                turn_id,
                request_id,
                question,
                files,
            });
        }
    });
    let drop_on = move |qi: usize, event: dioxus::prelude::Event<DragData>| {
        event.stop_propagation();
        if let Some(files) = zone.dropped(&event, can_respond) {
            spawn(async move {
                attach.call((qi, read_files(files).await));
            });
        }
    };
    let (answer_key, answer_btn) = (answer_now.clone(), answer_now);
    let (skip_key, skip_btn) = (submit.clone(), submit);
    let mut choose_key = choose.clone();
    let keys_flat = flat.clone();
    let id = use_hook(|| format!("ask-{}", uuid_like()));
    let keys_id = id.clone();
    let (aq, ao) = active();
    let heading = match questions.as_slice() {
        [only] => only.question.clone(),
        _ => card.title.clone(),
    };
    rsx! {
        div {
            class: zone.class("perm-card question-card"),
            id: "{id}",
            "data-attach": "{can_respond}",
            ondragover: move |event| zone.over(&event, can_respond),
            ondragleave: move |_| zone.leave(),
            // A drop outside every question goes to the first.
            ondrop: move |event| drop_on(0, event),
            role: "group",
            aria_label: "Question from the agent",
            tabindex: "0",
            onmounted: {
                let script = PASTE_FILES.replace("__CARD__", &id);
                move |_| {
                    document::eval(CARD_MOUNTED);
                    let mut paste = document::eval(&script);
                    spawn(async move {
                        while let Ok(message) = paste.recv::<serde_json::Value>().await {
                            let at = message.get(0).and_then(serde_json::Value::as_u64);
                            let at = at.and_then(|at| usize::try_from(at).ok()).unwrap_or_default();
                            attach.call((at, pasted_images(message.get(1))));
                        }
                    });
                }
            },
            onkeydown: move |event| {
                if !can_respond {
                    return;
                }
                let here = keys_flat.iter().position(|s| *s == active()).unwrap_or(0);
                match event.key() {
                    Key::ArrowDown | Key::ArrowUp => {
                        event.prevent_default();
                        let next = if event.key() == Key::ArrowDown {
                            (here + 1).min(keys_flat.len().saturating_sub(1))
                        } else {
                            here.saturating_sub(1)
                        };
                        if let Some(spot) = keys_flat.get(next) {
                            active.set(*spot);
                            show_choice(&format!("{keys_id}-{}-{}", spot.0, spot.1));
                        }
                    }
                    Key::Enter => {
                        event.prevent_default();
                        if at_once && !keys_flat.is_empty() {
                            let (qi, oi) = active();
                            choose_key(qi, oi);
                        } else {
                            answer_key();
                        }
                    }
                    Key::Character(ref c) if c == " " && !at_once => {
                        event.prevent_default();
                        let (qi, oi) = active();
                        choose_key(qi, oi);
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
                span { class: "perm-heading", "{heading}" }
                span { class: "spacer" }
                if !card.waiting_label.is_empty() {
                    span { class: "caption perm-waiting", role: "timer", "{card.waiting_label}" }
                }
            }
            for (qi , question) in questions.iter().enumerate() {
                div {
                    key: "{qi}",
                    class: "question",
                    "data-question": "{qi}",
                    ondrop: move |event| drop_on(qi, event),
                    if let Some(header) = &question.header {
                        span { class: "caption question-header", "{header}" }
                    }
                    if count > 1 {
                        div { class: "question-text", "{question.question}" }
                    }
                    if !question.options.is_empty() {
                        div {
                            class: "choice-list",
                            role: "listbox",
                            aria_label: "{question.question}",
                            aria_multiselectable: "{question.multi_select}",
                            aria_activedescendant: if aq == qi { format!("{id}-{qi}-{ao}") } else { String::new() },
                            for (oi , option) in question.options.iter().enumerate() {
                                {
                                    let on = picked().get(qi).is_some_and(|p| p.labels.contains(&option.label));
                                    let here = (aq, ao) == (qi, oi);
                                    let class = match (here, on, can_respond) {
                                        (_, _, false) => "choice-row off",
                                        (true, true, true) => "choice-row active picked",
                                        (true, false, true) => "choice-row active",
                                        (false, true, true) => "choice-row picked",
                                        (false, false, true) => "choice-row",
                                    };
                                    let mut choose = choose.clone();
                                    let key = if can_respond { option.key_hint.clone().unwrap_or_default() } else { String::new() };
                                    rsx! {
                                        div {
                                            key: "{oi}",
                                            id: "{id}-{qi}-{oi}",
                                            class,
                                            role: "option",
                                            aria_selected: "{on}",
                                            "data-key": "{key}",
                                            onclick: move |_| {
                                                active.set((qi, oi));
                                                choose(qi, oi);
                                            },
                                            kbd { class: "choice-key", "{option.key_hint.clone().unwrap_or_default()}" }
                                            div { class: "choice-text",
                                                span { class: "choice-label", "{option.label}" }
                                                if let Some(detail) = &option.description {
                                                    span { class: "choice-detail", "{detail}" }
                                                }
                                            }
                                            if on {
                                                Icon { d: ICON_TICK, class: "choice-tick" }
                                            }
                                        }
                                    }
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
                                value: "{picked().get(qi).map(|p| p.other.clone()).unwrap_or_default()}",
                                onkeydown: move |event| {
                                    if matches!(event.key(), Key::ArrowUp | Key::ArrowDown) {
                                        event.stop_propagation();
                                    }
                                    if let Key::Character(c) = event.key() && c == " " {
                                        event.stop_propagation();
                                    }
                                },
                                oninput: move |event| {
                                    let mut all = picked.write();
                                    if let Some(entry) = all.get_mut(qi) {
                                        entry.other = event.value();
                                        // One pick: your own words replace it.
                                        if !multi && !entry.other.trim().is_empty() {
                                            entry.labels.clear();
                                        }
                                    }
                                },
                            }
                        }
                    }
                    div { class: "question-files",
                        for file in question.files.iter().cloned() {
                            AttachmentChip {
                                key: "{file.id}",
                                attachment: file,
                                on_remove: {
                                    let (turn_id, request_id) = target.peek().clone();
                                    move |attachment_id| send(Intent::RemoveAnswerFile {
                                        turn_id: turn_id.clone(),
                                        request_id: request_id.clone(),
                                        attachment_id,
                                    })
                                },
                            }
                        }
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            disabled: !can_respond,
                            "data-tip": "Attach files to this answer, or drop or paste them here",
                            aria_label: "Attach files to the answer to: {question.question}",
                            onkeydown: move |event| {
                                if event.key() == Key::Enter || event.code() == Code::Space {
                                    event.stop_propagation();
                                }
                            },
                            onclick: {
                                let input = format!("document.getElementById('{id}-file-{qi}').click()");
                                move |_| {
                                    document::eval(&input);
                                }
                            },
                            Icon { d: ICON_ATTACH }
                            "Attach files"
                        }
                        input {
                            id: "{id}-file-{qi}",
                            hidden: true,
                            r#type: "file",
                            multiple: true,
                            tabindex: "-1",
                            aria_hidden: "true",
                            disabled: !can_respond,
                            onchange: move |event| {
                                let files = event.files();
                                spawn(async move {
                                    attach.call((qi, read_files(files).await));
                                });
                            },
                        }
                    }
                    if let Some(error) = &question.file_error {
                        div { class: "composer-error", role: "alert", "{error}" }
                    }
                }
            }
            div { class: "perm-actions",
                span { class: "caption perm-keys",
                    if at_once { "\u{2191} \u{2193} to move \u{b7} \u{21a9} or a number to answer" } else { "{card.key_hint}" }
                }
                if in_flight {
                    span { class: "caption perm-sending", "Sending\u{2026}" }
                }
                button {
                    class: "btn",
                    "data-slot": "button",
                    disabled: !can_respond,
                    "data-tip": "Continue without an answer (Esc)",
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
                    "data-slot": "button",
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

/// Puts the keyboard in the field of the card `__CARD__`.
const FOCUS_FIELD: &str = "const field = document.querySelector('#__CARD__ .credential input');
     if (field) field.focus({ preventScroll: true });";

/// A secret the agent waits for (plan 01a2c5bb), under any access mode. What is typed is in this
/// component's `draft` alone: it goes out in one intent, and is gone with the card, which goes when the
/// request is answered or the thread is left ([`PendingAsks`] keys it by request), and when the page
/// is hidden. A failed answer keeps it, so it can be sent again by hand.
///
/// Enter on the card goes to the field and Enter there saves. Esc on the card declines; in the
/// field it does nothing, so typing never declines by accident.
#[component]
fn SecretCard(
    turn_id: String,
    request_id: String,
    card: SecretCardView,
    in_flight: bool,
    can_respond: bool,
) -> Element {
    use_credential_checks(card.checks.clone());
    let mut draft = use_signal(String::new);
    let mut cleared = use_signal(|| false);
    let id = use_hook(|| format!("secret-{}", uuid_like()));
    let field = field_state(&draft.read());
    let ready = can_respond && !field.blocks_save && !draft.read().trim().is_empty();
    let save_label = if card.can_save_unchecked {
        save_label(&card.save_label, std::slice::from_ref(&field))
    } else {
        card.save_label.clone()
    };
    let answer = use_callback({
        let target = (turn_id.clone(), request_id.clone());
        move |answer: SecretAnswer| {
            send(Intent::AnswerSecret {
                turn_id: target.0.clone(),
                request_id: target.1.clone(),
                answer,
            });
        }
    });
    let save = move |()| {
        if ready {
            let typed = draft.peek().clone();
            let value = if field_state(&typed).reference {
                typed.trim().to_owned()
            } else {
                typed
            };
            answer.call(SecretAnswer::Save { value });
        }
    };
    let decline = move || {
        if can_respond {
            answer.call(SecretAnswer::Decline { note: None });
        }
    };
    let focus_field = FOCUS_FIELD.replace("__CARD__", &id);
    // A key pasted into the composer goes here while nothing is typed.
    let fill = use_callback({
        let focus_field = focus_field.clone();
        move |value: String| {
            if in_flight || !draft.peek().is_empty() {
                return false;
            }
            draft.set(value);
            cleared.set(false);
            document::eval(&focus_field);
            true
        }
    });
    use_hook({
        let id = id.clone();
        move || OPEN_SECRET_CARDS.write().push(OpenSecretCard { id, fill })
    });
    use_drop({
        let id = id.clone();
        move || OPEN_SECRET_CARDS.write().retain(|card| card.id != id)
    });
    let name = card.name.clone();
    rsx! {
        div {
            class: "perm-card question-card secret-card",
            id: "{id}",
            "data-slot": "secret-card",
            role: "group",
            aria_label: "{card.title}: {name}",
            aria_describedby: "{id}-why {id}-where",
            tabindex: "0",
            onmounted: {
                let id = id.clone();
                move |_| {
                    document::eval(CARD_MOUNTED);
                    clear_when_hidden(&id, draft, cleared);
                }
            },
            onkeydown: move |event| match event.key() {
                Key::Enter => {
                    event.prevent_default();
                    document::eval(&focus_field);
                }
                Key::Escape => {
                    event.prevent_default();
                    decline();
                }
                _ => {}
            },
            div { class: "perm-title",
                Icon { d: ICON_KEY }
                span { class: "perm-heading", "{card.title}" }
                code { class: "perm-target", "{name}" }
                span { class: "spacer" }
                if !card.waiting_label.is_empty() {
                    span { class: "caption perm-waiting", role: "timer", "{card.waiting_label}" }
                }
            }
            div { class: "secret-reason", id: "{id}-why",
                span { class: "caption question-header", "{card.reason_label}" }
                // The agent's words as they are: never Markdown, a link or a control.
                blockquote { class: "secret-words", "{card.reason}" }
            }
            div { class: "secret-where", id: "{id}-where",
                div { "{card.destination}" }
                div { class: "caption secret-limit", "{card.limit}" }
            }
            div {
                class: "secret-form",
                // Keys pressed in the field and on the buttons are theirs, not the card's.
                onkeydown: move |event| {
                    if matches!(event.key(), Key::Enter | Key::Escape) {
                        event.stop_propagation();
                    }
                },
                CredentialField {
                    id: "{id}-value",
                    value: "{draft}",
                    label: card.field_label.clone(),
                    placeholder: card.placeholder.clone(),
                    disabled: in_flight,
                    revealable: true,
                    checkable: card.can_check,
                    oninput: move |text| {
                        draft.set(text);
                        cleared.set(false);
                    },
                    onsubmit: save,
                }
                if cleared() {
                    div { class: "caption secret-limit", role: "status",
                        "{CLEARED_NOTE}"
                    }
                }
                if let Some(problem) = &card.problem {
                    div { class: "composer-error secret-problem", role: "alert", "{problem}" }
                }
                div { class: "perm-actions",
                    span { class: "caption perm-keys", "{card.key_hint}" }
                    if in_flight {
                        span { class: "caption perm-sending", "Sending\u{2026}" }
                    }
                    button {
                        r#type: "button",
                        class: "btn secret-decline",
                        "data-slot": "button",
                        disabled: !can_respond,
                        "data-tip": "The agent goes on without it",
                        onclick: move |_| decline(),
                        "{card.decline_label}"
                    }
                    button {
                        r#type: "button",
                        class: "btn primary secret-save",
                        "data-slot": "button",
                        disabled: !ready,
                        onclick: move |_| save(()),
                        "{save_label}"
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: [PermissionChoice; 3] = [
        PermissionChoice::Allow,
        PermissionChoice::AlwaysAllow,
        PermissionChoice::Deny,
    ];

    /// The rows of an automation run's card, in key order (`1` to `4`).
    const AUTOMATED: [PermissionChoice; 4] = [
        PermissionChoice::Allow,
        PermissionChoice::AlwaysAllow,
        PermissionChoice::Deny,
        PermissionChoice::AllowOnAutomation,
    ];

    const fn counts(always: usize, automation: usize) -> ScopeCounts {
        ScopeCounts {
            always,
            repository: 0,
            automation,
        }
    }

    #[test]
    fn open_scopes_sit_after_always_allow_and_arrows_stop_at_the_ends() {
        let closed = spots(&ROWS, counts(3, 0), None);
        assert_eq!(closed, [Spot::Row(0), Spot::Row(1), Spot::Row(2)]);
        let open = spots(&ROWS, counts(3, 0), Some(Picker::Always));
        let always = |i| Spot::Scope(Picker::Always, i);
        assert_eq!(
            open,
            [
                Spot::Row(0),
                Spot::Row(1),
                always(0),
                always(1),
                always(2),
                Spot::Row(2)
            ]
        );
        assert_eq!(step_spot(&open, Spot::Row(1), 1), always(0));
        assert_eq!(step_spot(&open, Spot::Row(0), -1), Spot::Row(0));
        assert_eq!(step_spot(&open, Spot::Row(2), 1), Spot::Row(2));
    }

    #[test]
    fn open_scopes_of_the_automation_sit_after_its_row_the_last_one() {
        let every = |i| Spot::Scope(Picker::Automation, i);
        let closed = spots(&AUTOMATED, counts(3, 2), None);
        assert_eq!(
            closed,
            [Spot::Row(0), Spot::Row(1), Spot::Row(2), Spot::Row(3)]
        );
        let open = spots(&AUTOMATED, counts(3, 2), Some(Picker::Automation));
        assert_eq!(
            open,
            [
                Spot::Row(0),
                Spot::Row(1),
                Spot::Row(2),
                Spot::Row(3),
                every(0),
                every(1)
            ]
        );
        // Deny's down arrow reaches the automation's row, then its scopes, and stops at the last.
        assert_eq!(step_spot(&open, Spot::Row(2), 1), Spot::Row(3));
        assert_eq!(step_spot(&open, Spot::Row(3), 1), every(0));
        assert_eq!(step_spot(&open, every(1), 1), every(1));
        assert_eq!(step_spot(&open, every(0), -1), Spot::Row(3));
    }

    #[test]
    fn open_scopes_of_one_picker_leave_the_other_closed() {
        let open = spots(&AUTOMATED, counts(2, 2), Some(Picker::Always));
        assert!(open.contains(&Spot::Scope(Picker::Always, 1)));
        assert!(
            !open
                .iter()
                .any(|s| matches!(s, Spot::Scope(Picker::Automation, _)))
        );
    }

    #[test]
    fn always_allow_opens_scopes_only_when_there_is_a_choice() {
        assert_eq!(
            act_for(Spot::Row(1), &ROWS, counts(2, 0)),
            Some(Act::Toggle(Picker::Always))
        );
        assert_eq!(
            act_for(Spot::Row(1), &ROWS, counts(1, 0)),
            Some(Act::Answer(PermissionChoice::AlwaysAllow))
        );
        assert_eq!(
            act_for(Spot::Scope(Picker::Always, 1), &ROWS, counts(2, 0)),
            Some(Act::Scope(Picker::Always, 1))
        );
        assert_eq!(
            act_for(Spot::Row(2), &ROWS, counts(2, 0)),
            Some(Act::Answer(PermissionChoice::Deny))
        );
    }

    #[test]
    fn the_automation_row_opens_its_scopes_only_when_there_is_a_choice() {
        assert_eq!(
            act_for(Spot::Row(3), &AUTOMATED, counts(1, 3)),
            Some(Act::Toggle(Picker::Automation))
        );
        assert_eq!(
            act_for(Spot::Row(3), &AUTOMATED, counts(3, 1)),
            Some(Act::Answer(PermissionChoice::AllowOnAutomation))
        );
        assert_eq!(
            act_for(Spot::Scope(Picker::Automation, 2), &AUTOMATED, counts(1, 3)),
            Some(Act::Scope(Picker::Automation, 2))
        );
        assert_eq!(
            Picker::Automation.choice(),
            PermissionChoice::AllowOnAutomation
        );
    }

    #[test]
    fn a_secret_card_builds_with_a_masked_field_and_is_keyed_by_its_request() {
        fn item(request: &str) -> TurnItemView {
            TurnItemView::SecretPrompt {
                request_id: request.to_owned(),
                in_flight: false,
                can_respond: true,
                card: SecretCardView {
                    name: "STRIPE_KEY".to_owned(),
                    problem: Some("Not sent".to_owned()),
                    ..SecretCardView::default()
                },
            }
        }
        fn root() -> Element {
            rsx! { PendingAsks { turn_id: "t", items: vec![item("a"), item("b")] } }
        }
        assert_ne!(ask_id(&item("a")), ask_id(&item("b")));
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
    }
}
