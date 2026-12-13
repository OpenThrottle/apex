//! The cards a running turn waits on (plan threads-chat-ui-revamp, board 7): a permission request
//! and a question from the agent, drawn as one choice list. A heading says what is asked, the
//! command, diff or nothing is the body, then one row per answer: a number key, a short label and
//! its explanation as secondary text. A row is chosen by a click, its number key (the page's key
//! listener clicks the element whose `data-key` matches, while no text field has the keyboard),
//! or the arrow keys and Enter while the card has focus. "Always allow" with more than one scope
//! opens the scopes under it; its number key answers at once with the default scope.
//!
//! The cards dock under the status strip, where the composer is, behind a "Needs you" strip
//! ([`DockedAsks`]), so they never scroll away and the transcript does not jump. Once answered a
//! card is a one-line record in the transcript (`TurnItemView::PermissionResolved`).
//!
//! App-core words every label, explanation and key ([`PermissionCardView`]); this file draws them
//! and sends intents.

use dioxus::prelude::*;
use ot_app_core::domain::PermissionChoice;
use ot_app_core::{
    Intent, PermissionCardView, QuestionCardView, QuestionReply, QuestionView, TurnItemView,
};

use crate::common::{Icon, send};

const ICON_WARN: &str = "M12 3l10 18H2zM12 10v5M12 18h.01";
const ICON_ASK: &str =
    "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM9.5 9.5a2.5 2.5 0 1 1 3.5 2.3c-.6.3-1 .9-1 1.6M12 17h.01";
const ICON_TICK: &str = "M5 12l5 5 9-10";

/// Moves focus to the newest card, unless the user is typing in a field.
const FOCUS_NEWEST: &str = "const el = document.activeElement;
     if (!el || !el.closest || !el.closest('input, textarea, select, [contenteditable]:not([contenteditable=false])')) {
       const cards = document.querySelectorAll('.perm-card');
       if (cards.length) cards[cards.length - 1].focus({ preventScroll: true });
     }";

/// The pending cards of the newest turn, docked above the composer behind a "Needs you" strip.
/// Draws nothing when nothing waits.
#[component]
pub(crate) fn DockedAsks(turn_id: String, items: Vec<TurnItemView>) -> Element {
    let waiting: Vec<TurnItemView> = items
        .into_iter()
        .filter(|item| {
            matches!(
                item,
                TurnItemView::PermissionPrompt { .. } | TurnItemView::QuestionPrompt { .. }
            )
        })
        .collect();
    let Some(first) = waiting.first() else {
        return rsx! {};
    };
    let what = match first {
        TurnItemView::PermissionPrompt { card, .. } => card.kind.clone(),
        _ => "A question from the agent".to_owned(),
    };
    let more = match waiting.len() {
        1 => String::new(),
        n => format!(" \u{b7} {n} waiting"),
    };
    rsx! {
        section { class: "asks-dock", aria_label: "Needs you",
            div { class: "asks-strip", role: "status",
                span { class: "asks-strip-label", "Needs you" }
                span { class: "asks-strip-what", "{what}{more}" }
            }
            for item in waiting {
                AskItem { turn_id: turn_id.clone(), item }
            }
        }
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
        _ => rsx! {},
    }
}

/// A place in a permission card's choice list: an answer row, or a scope under "Always allow".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    Row(usize),
    Scope(usize),
}

/// What choosing a spot does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Answer(PermissionChoice),
    /// Open or close the scopes under "Always allow".
    ToggleScopes,
    /// Always allow with the scope at this index.
    Scope(usize),
}

/// The spots in drawing order: the rows, with the scopes after "Always allow" while open.
fn spots(choices: &[PermissionChoice], scopes: usize, open: bool) -> Vec<Spot> {
    let mut out = Vec::new();
    for (index, choice) in choices.iter().enumerate() {
        out.push(Spot::Row(index));
        if open && *choice == PermissionChoice::AlwaysAllow {
            out.extend((0..scopes).map(Spot::Scope));
        }
    }
    out
}

/// What choosing `spot` does on a card with `scopes` scopes.
fn act_for(spot: Spot, choices: &[PermissionChoice], scopes: usize) -> Option<Act> {
    match spot {
        Spot::Row(index) => choices.get(index).map(|choice| match choice {
            PermissionChoice::AlwaysAllow if scopes > 1 => Act::ToggleScopes,
            other => Act::Answer(*other),
        }),
        Spot::Scope(index) => Some(Act::Scope(index)),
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
    let mut open = use_signal(|| false);
    let mut active = use_signal(|| Spot::Row(0));
    let scopes = card.scopes.len();
    let default_scope = usize::try_from(card.default_scope).unwrap_or_default();
    let choices: Vec<PermissionChoice> = card.answers.iter().map(|a| a.choice).collect();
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
            Act::ToggleScopes => {
                let now = !*open.peek();
                open.set(now);
                if now {
                    active.set(Spot::Scope(default_scope));
                }
            }
            Act::Scope(index) => on_answer.call((
                PermissionChoice::AlwaysAllow,
                None,
                u32::try_from(index).ok(),
            )),
        }
    };
    let keys_choices = choices.clone();
    let id = use_hook(|| format!("perm-{}", uuid_like()));
    let active_id = match active() {
        Spot::Row(i) => format!("{id}-row-{i}"),
        Spot::Scope(i) => format!("{id}-scope-{i}"),
    };
    rsx! {
        div {
            class: "perm-card",
            role: "group",
            aria_label: "{card.title}",
            tabindex: "0",
            onmounted: move |_| {
                document::eval(FOCUS_NEWEST);
            },
            onkeydown: move |event| {
                if !can_respond {
                    return;
                }
                let all = spots(&keys_choices, scopes, open());
                match event.key() {
                    Key::ArrowDown => {
                        event.prevent_default();
                        active.set(step_spot(&all, active(), 1));
                    }
                    Key::ArrowUp => {
                        event.prevent_default();
                        active.set(step_spot(&all, active(), -1));
                    }
                    Key::Enter => {
                        event.prevent_default();
                        if let Some(act) = act_for(active(), &keys_choices, scopes) {
                            run(act);
                        }
                    }
                    Key::Escape => {
                        event.prevent_default();
                        if open() {
                            open.set(false);
                            let always = keys_choices
                                .iter()
                                .position(|c| *c == PermissionChoice::AlwaysAllow)
                                .unwrap_or(0);
                            active.set(Spot::Row(always));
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
                        let picker = row.choice == PermissionChoice::AlwaysAllow && scopes > 1;
                        let act = if picker { Act::ToggleScopes } else { Act::Answer(row.choice) };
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
                                aria_expanded: if picker { Some(open().to_string()) } else { None },
                                "data-key": "{row_key}",
                                onclick: move |_| {
                                    active.set(Spot::Row(index));
                                    run(act);
                                },
                                kbd { class: "choice-key", "{row.key}" }
                                div { class: "choice-text",
                                    span { class: "choice-label", "{row.label}" }
                                    span { class: "choice-detail", "{row.detail}" }
                                }
                            }
                            if picker && can_respond {
                                span {
                                    key: "proxy-{index}",
                                    class: "choice-proxy",
                                    hidden: true,
                                    "data-key": "{row.key}",
                                    onclick: move |_| run(Act::Scope(default_scope)),
                                }
                            }
                            if picker && open() {
                                div {
                                    key: "scopes-{index}",
                                    class: "choice-scopes",
                                    role: "group",
                                    aria_label: "How much to allow",
                                    for (scope_index , scope) in card.scopes.iter().enumerate() {
                                        {
                                            let on = active() == Spot::Scope(scope_index);
                                            rsx! {
                                                div {
                                                    key: "{scope_index}",
                                                    id: "{id}-scope-{scope_index}",
                                                    class: if on { "scope-row active" } else { "scope-row" },
                                                    role: "option",
                                                    aria_selected: "{on}",
                                                    "data-tip": "Always allow {scope.subject} in this thread",
                                                    onclick: move |_| {
                                                        active.set(Spot::Scope(scope_index));
                                                        run(Act::Scope(scope_index));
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
                        }
                    }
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
            if at_once {
                submit(Some(vec![QuestionReply {
                    question: question.question.clone(),
                    answer: option.label.clone(),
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
    let (answer_key, answer_btn) = (answer_now.clone(), answer_now);
    let (skip_key, skip_btn) = (submit.clone(), submit);
    let mut choose_key = choose.clone();
    let keys_flat = flat.clone();
    let id = use_hook(|| format!("ask-{}", uuid_like()));
    let (aq, ao) = active();
    let heading = match questions.as_slice() {
        [only] => only.question.clone(),
        _ => card.title.clone(),
    };
    rsx! {
        div {
            class: "perm-card question-card",
            role: "group",
            aria_label: "Question from the agent",
            tabindex: "0",
            onmounted: move |_| {
                document::eval(FOCUS_NEWEST);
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
                div { key: "{qi}", class: "question",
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

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: [PermissionChoice; 3] = [
        PermissionChoice::Allow,
        PermissionChoice::AlwaysAllow,
        PermissionChoice::Deny,
    ];

    #[test]
    fn open_scopes_sit_after_always_allow_and_arrows_stop_at_the_ends() {
        let closed = spots(&ROWS, 3, false);
        assert_eq!(closed, [Spot::Row(0), Spot::Row(1), Spot::Row(2)]);
        let open = spots(&ROWS, 3, true);
        assert_eq!(
            open,
            [
                Spot::Row(0),
                Spot::Row(1),
                Spot::Scope(0),
                Spot::Scope(1),
                Spot::Scope(2),
                Spot::Row(2)
            ]
        );
        assert_eq!(step_spot(&open, Spot::Row(1), 1), Spot::Scope(0));
        assert_eq!(step_spot(&open, Spot::Row(0), -1), Spot::Row(0));
        assert_eq!(step_spot(&open, Spot::Row(2), 1), Spot::Row(2));
    }

    #[test]
    fn always_allow_opens_scopes_only_when_there_is_a_choice() {
        assert_eq!(act_for(Spot::Row(1), &ROWS, 2), Some(Act::ToggleScopes));
        assert_eq!(
            act_for(Spot::Row(1), &ROWS, 1),
            Some(Act::Answer(PermissionChoice::AlwaysAllow))
        );
        assert_eq!(act_for(Spot::Scope(1), &ROWS, 2), Some(Act::Scope(1)));
        assert_eq!(
            act_for(Spot::Row(2), &ROWS, 2),
            Some(Act::Answer(PermissionChoice::Deny))
        );
    }
}
