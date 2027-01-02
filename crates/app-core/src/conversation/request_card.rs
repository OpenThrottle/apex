//! The cards a running turn waits on (OT plan 5d8063eb): what a permission request and a question
//! say, how long they have waited, and which number key does what. A UI draws these and sends the
//! intent of the button a key stands for; it decides no wording and no key itself.
//!
//! A permission card is a choice list (plan threads-chat-ui-revamp, board 7): a heading that asks
//! the question ("Run this command?"), the command, diff or nothing as its body, then one row per
//! answer with a short label and its explanation as secondary text ([`AnswerRowView`]). "Always
//! allow" opens a choice of scope ([`RuleScopeView`], narrowest first); its key answers at once
//! with the default scope.
//!
//! On a turn an automation started, a fourth answer allows the command on every run of that automation
//! ([`AutomationChoiceView`], plan 01a2804e): its own scopes, only those the automation's agent can
//! take, with the wider grant spelled out when the agent widens one.
//!
//! Keys: `1` allows once, `2` always allows in this thread, `5` in this repository (drawn beside
//! it), `3` denies and `4` allows on every run of the automation, and a
//! question's options are numbered `1` to `9` in the order they are drawn, across all of the
//! card's questions. A UI acts on a number key only while no text field has the keyboard.

use ot_client::domain::{PermissionChoice, RuleKind, RuleSpec, git_pushes};
use ot_client::{AutomationGrantOffer, PushConfirmation, RepositoryGrantOffer};
use serde_json::Value;

use crate::common::clip;
use crate::tool_name::ToolName;

/// The key that allows a permission request once.
pub const ALLOW_KEY: &str = "1";
/// The key that always allows a permission request's command family in this thread. It has no
/// button, and so no key, when no safe rule can be formed ([`PermissionCardView::always_label`]).
pub const ALWAYS_ALLOW_KEY: &str = "2";
/// The key that denies a permission request.
pub const DENY_KEY: &str = "3";
/// The key that allows a permission request on every run of the automation that started the turn.
/// It has no key while the choice cannot be made ([`AutomationChoiceView::can_choose`]).
pub const AUTOMATION_KEY: &str = "4";
/// The key that always allows in the request's repository. It has a button only once otd has said
/// which rule that saves ([`PermissionCardView::repository`]).
pub const REPOSITORY_KEY: &str = "5";
/// A question's options are numbered up to this; later ones have no key.
const MAX_OPTION_KEYS: usize = 9;

/// Longest "why" line before it is cut.
const WHY_MAX: usize = 160;
/// An edit card shows at most this many diff lines; "Open in Changes" has the rest.
const DIFF_LINES_MAX: usize = 8;
/// Longest diff line before it is cut.
const DIFF_LINE_MAX: usize = 200;

/// One answer of a permission card, as a row of its choice list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnswerRowView {
    /// What choosing the row sends.
    pub choice: PermissionChoice,
    /// "Allow once", "Always allow", "Deny".
    pub label: String,
    /// The explanation under the label: "Just this run".
    pub detail: String,
    /// The number key that answers with it.
    pub key: String,
}

/// One scope "Always allow" can save, as the card offers it: a label and, for a pattern, the
/// pattern in code type ("Any" `pnpm run social:x-post *`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleScopeView {
    /// "This exact command", "Any", "Any file in", "Any page on".
    pub label: String,
    /// The pattern or place after the label; empty when the label says it all.
    pub pattern: String,
    /// The rule as the thread's rules list words it ([`RuleSpec::subject`]).
    pub subject: String,
}

/// "Allow on every run of <automation>" on an automation run's card (plan 01a2804e): adds the picked
/// scope to the automation's allowed commands, allows the request and saves the thread rule.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutomationChoiceView {
    /// The automation it adds to, for the answered line's link to its editor.
    pub automation_id: String,
    /// "Allow on every run of Daily poster".
    pub label: String,
    /// The explanation under the label: "Any git log *, on every run", or "On every run. Pick
    /// how much" when it opens [`Self::scopes`].
    pub detail: String,
    /// [`AUTOMATION_KEY`]; empty while it cannot be chosen.
    pub key: String,
    /// The scopes it can add, narrowest first; only those the automation's agent can take. The
    /// index of the picked one is `PermissionAnswerTapped::scope`.
    pub scopes: Vec<AutomationScopeView>,
    /// The scope its key and an unopened row add: the widest the agent can take (command family,
    /// then prefix, then the exact command).
    pub default_scope: u32,
    /// It can be chosen now. False when it is full (`disabled_reason`) or refused
    /// (`refused_reason`).
    pub can_choose: bool,
    /// Shown disabled with this: "This automation already allows 20 commands; remove one in the
    /// automation editor".
    pub disabled_reason: Option<String>,
    /// Why no scope can be added, drawn in place of the choice (a compound command, an entry the
    /// format refuses, an agent that cannot take it): "Can't allow this on every run: …".
    pub refused_reason: Option<String>,
}

/// One scope [`AutomationChoiceView`] can add.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutomationScopeView {
    /// "This exact command" or "Any", as the "Always allow" scopes say it.
    pub label: String,
    /// The pattern after the label (`git log *`); empty when the label says it all.
    pub pattern: String,
    /// The entry the automation's list gets, in OT's format: `git log --oneline` or `git log *`.
    pub entry: String,
    /// When the automation's agent can only allow more than `entry`, what it allows: "On Copilot
    /// this allows every `npm run` command". Drawn beside the scope, never hidden.
    pub widened: Option<String>,
}

/// "Always allow in this repository" (plan 01a29438): every later request of any thread of the
/// repository that the picked rule covers is allowed. The user revokes it in Settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AlwaysInRepositoryView {
    /// "Always allow in this repository".
    pub label: String,
    /// The rule its key and an unopened row save, and the repository: "cargo test, in apex".
    pub detail: String,
    /// [`REPOSITORY_KEY`].
    pub key: String,
    /// The rules that can be saved, narrowest first. A file's path is relative to its checkout.
    /// The index of the picked one is `PermissionAnswerTapped::scope`.
    pub scopes: Vec<RuleScopeView>,
    pub default_scope: u32,
}

/// One line of an edit card's diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardDiffLine {
    /// `+`, `-` or a space.
    pub sign: String,
    pub text: String,
}

/// A permission request's card, ready to draw: its heading, the one line on why it is waiting, how
/// long it has waited, its answers as rows with their keys, and the scopes "Always allow" offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PermissionCardView {
    /// The question: "Run this command?", "Edit this file?", "Open this site?".
    pub title: String,
    /// What is asked, for the docked card's "Needs you" strip: "Run a command", "Edit a file".
    pub kind: String,
    /// The exact name the agent calls the tool by (`mcp__openthrottle__register_plan_run`), when the
    /// title says it in words: what the user is deciding on, so a UI always shows it. Empty for a tool
    /// the title describes ("Run this command?").
    pub tool_name: String,
    /// What the heading is about, beside it: the file of an edit, the host of a site; empty when
    /// the body shows it.
    pub target: String,
    /// The command as the card's body; empty when the heading or the diff says it all.
    pub body: String,
    /// An edit's change, at most [`DIFF_LINES_MAX`] lines, with `diff_stat` ("+1 −1") and
    /// `diff_more` when lines were left out.
    pub diff: Vec<CardDiffLine>,
    pub diff_stat: String,
    pub diff_more: bool,
    /// The choice list, in key order.
    pub answers: Vec<AnswerRowView>,
    /// The scopes the "Always allow" row opens, narrowest first; empty when it has no row.
    pub scopes: Vec<RuleScopeView>,
    /// The scope the "Always allow" key and an unopened row save (`RuleSpec::for_request`).
    pub default_scope: u32,
    /// One line on why the request is waiting.
    pub why: String,
    /// The local Git hooks a `git push` request would run (plan 01a29438): "This push runs local
    /// Git hooks: pre-push in apex". Empty for any other request, or with no hook.
    pub push_hooks: String,
    /// "Waiting 18 minutes"; empty when the request's time is not known.
    pub waiting_label: String,
    /// "Allow once", and the number key that presses it. (The `answers` rows say the same; these
    /// stay for the Needs-you panel and the frozen SwiftUI app.)
    pub allow_label: String,
    pub allow_key: String,
    /// "Always allow cargo test in this thread": the rule exactly as the daemon will match it
    /// (`RuleSpec::subject`, never wider than the request shown). Empty, with `always_key`, when
    /// no safe rule can be formed: draw no button.
    pub always_label: String,
    pub always_key: String,
    /// "Deny", and its key.
    pub deny_label: String,
    pub deny_key: String,
    /// "Allow on every run of <automation>": only on a turn an automation started, once its offer is
    /// read (plan 01a2804e). Its row is in `answers` (key `4`) only while it can be chosen.
    pub automation: Option<AutomationChoiceView>,
    /// "Always allow in this repository", once otd's offer is read (plan 01a29438). Its row is in
    /// `answers` (key `5`), after the thread's.
    pub repository: Option<AlwaysInRepositoryView>,
}

/// A question's card, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuestionCardView {
    /// "The agent asks" or "The agent asks 3 questions".
    pub title: String,
    /// "Waiting 2 minutes"; empty when the question's time is not known.
    pub waiting_label: String,
    /// What the number keys do: "Press a number to pick an option".
    pub key_hint: String,
}

/// The question a tool's request is headed with.
fn title(tool: &str) -> String {
    match tool {
        "Bash" => "Run this command?".to_owned(),
        "Write" => "Write this file?".to_owned(),
        "Edit" | "MultiEdit" | "NotebookEdit" => "Edit this file?".to_owned(),
        "Read" => "Read this file?".to_owned(),
        "Glob" | "Grep" => "Search the files?".to_owned(),
        "WebFetch" => "Open this site?".to_owned(),
        "WebSearch" => "Search the web?".to_owned(),
        other => {
            let tool = ToolName::of(other);
            match tool.server {
                Some(server) => format!("Use {} from {server}?", tool.name),
                None => format!("Use {}?", tool.name),
            }
        }
    }
}

/// [`kind`] of a tool the card has no wording for.
const OTHER_KIND: &str = "Use a tool";

/// What a tool's request asks for, in the "Needs you" strip.
fn kind(tool: &str) -> &'static str {
    match tool {
        "Bash" => "Run a command",
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => "Edit a file",
        "Read" => "Read a file",
        "Glob" | "Grep" => "Search the files",
        "WebFetch" => "Open a site",
        "WebSearch" => "Search the web",
        _ => OTHER_KIND,
    }
}

/// What the "Allow once" and "Deny" rows say under their labels for `tool`.
fn details(tool: &str) -> (&'static str, &'static str) {
    match tool {
        "Bash" => ("Just this run", "The agent stops and waits for you"),
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
            ("Just this edit", "The agent keeps the file as it is")
        }
        "WebFetch" => ("This page load only", "The agent works without the page"),
        _ => ("Just this once", "The agent stops and waits for you"),
    }
}

/// How the card offers `rule`.
fn scope_view(rule: &RuleSpec) -> RuleScopeView {
    let (label, pattern) = match rule.kind {
        RuleKind::ExactCommand => ("This exact command", String::new()),
        RuleKind::Command | RuleKind::Prefix => ("Any", format!("{} *", rule.value)),
        RuleKind::Target if rule.tool == "WebFetch" => ("This exact page", String::new()),
        RuleKind::Target => ("This file", String::new()),
        RuleKind::Folder => ("Any file in", format!("{}/", rule.value)),
        RuleKind::Site => ("Any page on", rule.value.clone()),
        RuleKind::Input => ("This exact call", String::new()),
    };
    RuleScopeView {
        label: label.to_owned(),
        pattern,
        subject: rule.subject(),
    }
}

/// A string field of `input`.
fn field<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| input.get(*key).and_then(Value::as_str))
}

/// The removed and added text of an edit tool's input, in order.
fn edit_pairs(tool: &str, input: &Value) -> Vec<(String, String)> {
    let pair = |v: &Value| {
        (
            field(v, &["old_string"]).unwrap_or_default().to_owned(),
            field(v, &["new_string"]).unwrap_or_default().to_owned(),
        )
    };
    match tool {
        "Edit" => vec![pair(input)],
        "MultiEdit" => input
            .get("edits")
            .and_then(Value::as_array)
            .map(|edits| edits.iter().map(pair).collect())
            .unwrap_or_default(),
        "Write" => vec![(
            String::new(),
            field(input, &["content"]).unwrap_or_default().to_owned(),
        )],
        "NotebookEdit" => vec![(
            String::new(),
            field(input, &["new_source"]).unwrap_or_default().to_owned(),
        )],
        _ => Vec::new(),
    }
}

/// An edit's diff, capped, with its stat and whether lines were left out.
fn edit_diff(tool: &str, input: &Value) -> (Vec<CardDiffLine>, String, bool) {
    let mut lines = Vec::new();
    let (mut added, mut removed) = (0, 0);
    for (old, new) in edit_pairs(tool, input) {
        for text in old.lines() {
            removed += 1;
            lines.push(CardDiffLine {
                sign: "-".to_owned(),
                text: clip(text, DIFF_LINE_MAX),
            });
        }
        for text in new.lines() {
            added += 1;
            lines.push(CardDiffLine {
                sign: "+".to_owned(),
                text: clip(text, DIFF_LINE_MAX),
            });
        }
    }
    if lines.is_empty() {
        return (Vec::new(), String::new(), false);
    }
    let more = lines.len() > DIFF_LINES_MAX;
    lines.truncate(DIFF_LINES_MAX);
    (lines, format!("+{added} \u{2212}{removed}"), more)
}

/// The file name of a path, for the heading.
fn file_name(path: &str) -> &str {
    path.rsplit('/')
        .next()
        .filter(|n| !n.is_empty())
        .unwrap_or(path)
}

/// The host of a URL, for the heading.
fn url_host(url: &str) -> &str {
    url.split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
}

/// The choice list: allow once, always allow when a scope can be saved, deny.
fn answer_rows(tool: &str, scopes: &[RuleScopeView]) -> Vec<AnswerRowView> {
    let (once, deny) = details(tool);
    let row = |choice, label: &str, detail: String, key: &str| AnswerRowView {
        choice,
        label: label.to_owned(),
        detail,
        key: key.to_owned(),
    };
    let mut rows = vec![row(
        PermissionChoice::Allow,
        "Allow once",
        once.to_owned(),
        ALLOW_KEY,
    )];
    let always = match scopes {
        [] => None,
        [only] if only.pattern.is_empty() => Some(format!("{}, in this thread", only.label)),
        [only] => Some(format!("{} {}, in this thread", only.label, only.pattern)),
        _ => Some("In this thread. Pick how much".to_owned()),
    };
    if let Some(detail) = always {
        rows.push(row(
            PermissionChoice::AlwaysAllow,
            "Always allow",
            detail,
            ALWAYS_ALLOW_KEY,
        ));
    }
    rows.push(row(
        PermissionChoice::Deny,
        "Deny",
        deny.to_owned(),
        DENY_KEY,
    ));
    rows
}

/// How long a request has waited, in words a card shows: "Waiting 12 seconds", "Waiting 18
/// minutes", "Waiting 1 hour 5 minutes". Empty before the first second, so a request that has
/// just arrived does not flash "0 seconds".
#[must_use]
pub fn waiting_label(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    let unit = |n: i64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    match secs {
        0 => String::new(),
        1..=59 => format!("Waiting {}", unit(secs, "second", "seconds")),
        60..=3599 => format!("Waiting {}", unit(secs / 60, "minute", "minutes")),
        _ => {
            let (hours, minutes) = (secs / 3600, secs % 3600 / 60);
            if minutes == 0 {
                format!("Waiting {}", unit(hours, "hour", "hours"))
            } else {
                format!(
                    "Waiting {} {}",
                    unit(hours, "hour", "hours"),
                    unit(minutes, "minute", "minutes")
                )
            }
        }
    }
}

/// The permission card for `tool` called with `input`. `description` is the agent's own account of
/// why it asks and `blocked_path` the path outside the thread's folders the call needs;
/// `waited_ms` is how long the request has waited, when its time is known.
#[must_use]
pub fn permission_card(
    tool: &str,
    input: &Value,
    description: Option<&str>,
    blocked_path: Option<&str>,
    waited_ms: Option<i64>,
) -> PermissionCardView {
    let why = match (blocked_path, description.map(str::trim)) {
        (Some(path), _) => format!("Needs access to {path}, outside this thread's folders."),
        (None, Some(text)) if !text.is_empty() => {
            clip(text.lines().next().unwrap_or_default(), WHY_MAX)
        }
        _ => "It runs only if you allow it; the thread's access mode asks first.".to_owned(),
    };
    let default_rule = RuleSpec::for_request(tool, input, blocked_path);
    let (always_label, always_key) = default_rule
        .as_ref()
        .map(|rule| {
            (
                format!("Always allow {} in this thread", rule.subject()),
                ALWAYS_ALLOW_KEY.to_owned(),
            )
        })
        .unwrap_or_default();
    let rules = RuleSpec::scopes_for_request(tool, input, blocked_path);
    let default_scope = default_rule
        .and_then(|d| rules.iter().position(|r| *r == d))
        .and_then(|i| u32::try_from(i).ok())
        .unwrap_or_default();
    let scopes: Vec<RuleScopeView> = rules.iter().map(scope_view).collect();
    let (diff, diff_stat, diff_more) = edit_diff(tool, input);
    let path = || {
        field(input, &["file_path", "notebook_path", "path"])
            .map(file_name)
            .unwrap_or_default()
            .to_owned()
    };
    let (target, body) = match tool {
        "Bash" => (
            String::new(),
            field(input, &["command"]).unwrap_or_default().to_owned(),
        ),
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "Read" => (path(), String::new()),
        "WebFetch" => (
            url_host(field(input, &["url"]).unwrap_or_default()).to_owned(),
            String::new(),
        ),
        _ => (String::new(), String::new()),
    };
    PermissionCardView {
        title: title(tool),
        kind: kind(tool).to_owned(),
        tool_name: if kind(tool) == OTHER_KIND {
            tool.to_owned()
        } else {
            String::new()
        },
        target,
        body,
        diff,
        diff_stat,
        diff_more,
        answers: answer_rows(tool, &scopes),
        scopes,
        default_scope,
        why,
        push_hooks: String::new(),
        waiting_label: waited_ms.map(waiting_label).unwrap_or_default(),
        allow_label: "Allow once".to_owned(),
        allow_key: ALLOW_KEY.to_owned(),
        always_label,
        always_key,
        deny_label: "Deny".to_owned(),
        deny_key: DENY_KEY.to_owned(),
        automation: None,
        repository: None,
    }
}

/// Whether a request of `tool` with `input` is a shell line with a `git push` in it.
#[must_use]
pub fn asks_to_push(tool: &str, input: &Value) -> bool {
    tool == "Bash"
        && field(input, &["command"]).is_some_and(|command| !git_pushes(command).is_empty())
}

/// The line that names the hooks a push would run; empty with none.
#[must_use]
pub fn push_hooks_line(hooks: &[PushConfirmation]) -> String {
    if hooks.is_empty() {
        return String::new();
    }
    let each: Vec<String> = hooks
        .iter()
        .map(|found| format!("{} in {}", found.hooks.join(", "), found.repository_name))
        .collect();
    format!("This push runs local Git hooks: {}", each.join("; "))
}

/// `card` naming the hooks its push would run.
#[must_use]
pub fn with_push_hooks(
    mut card: PermissionCardView,
    hooks: &[PushConfirmation],
) -> PermissionCardView {
    card.push_hooks = push_hooks_line(hooks);
    card
}

/// The repository choice for `offer`; none when it offers no rule.
#[must_use]
pub fn repository_choice(offer: &RepositoryGrantOffer) -> Option<AlwaysInRepositoryView> {
    let default = usize::try_from(offer.default_scope)
        .unwrap_or_default()
        .min(offer.scopes.len().saturating_sub(1));
    let subject = offer.scopes.get(default)?.subject();
    let name = offer.repository_name.trim();
    let name = if name.is_empty() {
        "this repository"
    } else {
        name
    };
    let pick = if offer.scopes.len() > 1 {
        ". Pick how much"
    } else {
        ""
    };
    Some(AlwaysInRepositoryView {
        label: "Always allow in this repository".to_owned(),
        detail: format!("{subject}, in {name}{pick}"),
        key: REPOSITORY_KEY.to_owned(),
        scopes: offer.scopes.iter().map(scope_view).collect(),
        default_scope: u32::try_from(default).unwrap_or_default(),
    })
}

/// `card` with the repository choice `offer` makes, its row beside the thread's.
#[must_use]
pub fn with_repository(
    mut card: PermissionCardView,
    offer: &RepositoryGrantOffer,
) -> PermissionCardView {
    let Some(choice) = repository_choice(offer) else {
        return card;
    };
    let after = card
        .answers
        .iter()
        .position(|row| row.choice == PermissionChoice::Deny)
        .unwrap_or(card.answers.len());
    card.answers.insert(
        after,
        AnswerRowView {
            choice: PermissionChoice::AlwaysAllowInRepository,
            label: choice.label.clone(),
            detail: choice.detail.clone(),
            key: choice.key.clone(),
        },
    );
    card.repository = Some(choice);
    card
}

/// How wide a scope is, for the automation choice's default: the family, then the prefix, then the
/// exact command (decision Q8).
const fn breadth(kind: RuleKind) -> u8 {
    match kind {
        RuleKind::Command => 2,
        RuleKind::Prefix => 1,
        _ => 0,
    }
}

/// The index, in `offer.scopes`, of the scope the automation choice adds by default: the widest the
/// agent can take. None when it offers none.
#[must_use]
pub fn automation_default_scope(offer: &AutomationGrantOffer) -> Option<usize> {
    offer
        .scopes
        .iter()
        .enumerate()
        .rev()
        .max_by_key(|(_, scope)| breadth(scope.rule.kind))
        .map(|(index, _)| index)
}

/// What a widened entry allows on the automation's agent, in words.
#[must_use]
pub fn widened_note(driver: &str, effective: &str) -> String {
    match effective.strip_suffix(" *") {
        Some(words) => format!("On {driver} this allows every `{words}` command"),
        None => format!("On {driver} this allows `{effective}`"),
    }
}

/// The automation's name as a sentence says it.
fn automation_name(offer: &AutomationGrantOffer) -> &str {
    let name = offer.automation_name.trim();
    if name.is_empty() {
        "this automation"
    } else {
        name
    }
}

/// The automation choice for `offer`.
#[must_use]
pub fn automation_choice(offer: &AutomationGrantOffer) -> AutomationChoiceView {
    let scopes: Vec<AutomationScopeView> = offer
        .scopes
        .iter()
        .map(|scope| {
            let shown = scope_view(&scope.rule);
            AutomationScopeView {
                label: shown.label,
                pattern: shown.pattern,
                entry: scope.entry.clone(),
                widened: scope
                    .effective
                    .as_deref()
                    .map(|effective| widened_note(&offer.driver_name, effective)),
            }
        })
        .collect();
    let refused_reason = offer
        .refused
        .as_deref()
        .filter(|_| scopes.is_empty())
        .map(|reason| format!("Can't allow this on every run: {reason}"));
    let disabled_reason = (offer.full && refused_reason.is_none()).then(|| {
        format!(
            "This automation already allows {} commands; remove one in the automation editor",
            offer.max
        )
    });
    let can_choose = !scopes.is_empty() && disabled_reason.is_none();
    let detail = match scopes.as_slice() {
        [] => String::new(),
        [only] if only.pattern.is_empty() => format!("{}, on every run", only.label),
        [only] => format!("{} {}, on every run", only.label, only.pattern),
        _ => "On every run. Pick how much".to_owned(),
    };
    AutomationChoiceView {
        automation_id: offer.automation_id.to_string(),
        label: format!("Allow on every run of {}", automation_name(offer)),
        detail,
        key: if can_choose {
            AUTOMATION_KEY.to_owned()
        } else {
            String::new()
        },
        default_scope: automation_default_scope(offer)
            .and_then(|i| u32::try_from(i).ok())
            .unwrap_or_default(),
        scopes,
        can_choose,
        disabled_reason,
        refused_reason,
    }
}

/// `card` with the automation choice `offer` makes, and its row when it can be chosen.
#[must_use]
pub fn with_automation(
    mut card: PermissionCardView,
    offer: &AutomationGrantOffer,
) -> PermissionCardView {
    let choice = automation_choice(offer);
    if choice.can_choose {
        card.answers.push(AnswerRowView {
            choice: PermissionChoice::AllowOnAutomation,
            label: choice.label.clone(),
            detail: choice.detail.clone(),
            key: AUTOMATION_KEY.to_owned(),
        });
    }
    card.automation = Some(choice);
    card
}

/// The card of a request a sandboxed surface (an app or a visual) makes: "Allow {action}?", and who
/// asks as the one line on why it waits. It has no known start, so it shows no waiting time.
#[must_use]
pub fn app_ask_card(action: &str, asker: &str) -> PermissionCardView {
    PermissionCardView {
        title: format!("Allow {action}?"),
        why: asker.to_owned(),
        ..permission_card("", &Value::Null, None, None, None)
    }
}

/// The question card for `count` questions.
#[must_use]
pub fn question_card(count: usize, waited_ms: Option<i64>) -> QuestionCardView {
    QuestionCardView {
        title: if count == 1 {
            "The agent asks".to_owned()
        } else {
            format!("The agent asks {count} questions")
        },
        waiting_label: waited_ms.map(waiting_label).unwrap_or_default(),
        key_hint: "Press a number to pick an option".to_owned(),
    }
}

/// The key of the `index`th option (from 0) counted across the card's questions, when it has one.
#[must_use]
pub fn option_key(index: usize) -> Option<String> {
    (index < MAX_OPTION_KEYS).then(|| (index + 1).to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn keys_allow_once_and_deny_are_one_and_three() {
        let card = permission_card("Bash", &json!({"command": "ls"}), None, None, None);
        assert_eq!(
            (card.allow_key.as_str(), card.deny_key.as_str()),
            ("1", "3")
        );
        assert_eq!(
            (card.allow_label.as_str(), card.deny_label.as_str()),
            ("Allow once", "Deny")
        );
    }

    #[test]
    fn always_allow_is_key_two_and_says_the_rule_it_makes() {
        let card = permission_card(
            "Bash",
            &json!({"command": "cargo test -p ot-chat"}),
            None,
            None,
            None,
        );
        assert_eq!(card.always_label, "Always allow cargo test in this thread");
        assert_eq!(card.always_key, "2");
        let edit = permission_card("Edit", &json!({"file_path": "/w/a.rs"}), None, None, None);
        assert_eq!(
            edit.always_label,
            "Always allow Edit on /w/a.rs in this thread"
        );
        let exact = permission_card(
            "Bash",
            &json!({"command": "git push origin x"}),
            None,
            None,
            None,
        );
        assert_eq!(
            exact.always_label,
            "Always allow git push origin x (this exact command) in this thread"
        );
    }

    #[test]
    fn no_always_allow_when_no_safe_rule_can_be_formed() {
        for (tool, input, blocked) in [
            ("Bash", json!({"command": "rm -rf target"}), None),
            ("Bash", json!({"command": "cargo test"}), Some("/etc")),
            (
                "Bash",
                json!({"command": "cargo test", "dangerouslyDisableSandbox": true}),
                None,
            ),
            ("Bash", json!({}), None),
            ("ExitPlanMode", json!({"plan": "x"}), None),
        ] {
            let card = permission_card(tool, &input, None, blocked, None);
            assert_eq!(
                (card.always_label.as_str(), card.always_key.as_str()),
                ("", ""),
                "{input}"
            );
        }
        assert_eq!(
            app_ask_card("opening a link", "The visual asks").always_label,
            ""
        );
    }

    #[test]
    fn option_keys_run_one_to_nine_and_stop() {
        assert_eq!(option_key(0).as_deref(), Some("1"));
        assert_eq!(option_key(8).as_deref(), Some("9"));
        assert_eq!(option_key(9), None);
    }

    #[test]
    fn waiting_reads_in_seconds_minutes_and_hours() {
        assert_eq!(waiting_label(0), "");
        assert_eq!(waiting_label(999), "");
        assert_eq!(waiting_label(1_000), "Waiting 1 second");
        assert_eq!(waiting_label(12_000), "Waiting 12 seconds");
        assert_eq!(waiting_label(60_000), "Waiting 1 minute");
        assert_eq!(waiting_label(18 * 60_000 + 59_000), "Waiting 18 minutes");
        assert_eq!(waiting_label(3_600_000), "Waiting 1 hour");
        assert_eq!(
            waiting_label(3_600_000 + 5 * 60_000),
            "Waiting 1 hour 5 minutes"
        );
        assert_eq!(waiting_label(-5), "");
    }

    #[test]
    fn the_title_names_what_the_tool_wants() {
        assert_eq!(title("Bash"), "Run this command?");
        assert_eq!(title("Edit"), "Edit this file?");
        assert_eq!(title("WebFetch"), "Open this site?");
        assert_eq!(title("mcp__x__y_z"), "Use Y z from x?");
        assert_eq!(title("spawn_agent"), "Use Spawn agent?");
    }

    #[test]
    fn a_tool_named_in_words_keeps_its_exact_name_on_the_card_and_in_the_rule() {
        let raw = "mcp__openthrottle__register_plan_run";
        let card = permission_card(raw, &json!({"planId": "p"}), None, None, None);
        assert_eq!(card.title, "Use Register plan run from openthrottle?");
        assert_eq!(card.tool_name, raw);
        assert!(card.always_label.contains(raw), "{}", card.always_label);
        let bash = permission_card("Bash", &json!({"command": "ls"}), None, None, None);
        assert_eq!(bash.tool_name, "");
        assert_eq!(app_ask_card("send", "The app").tool_name, "");
    }

    #[test]
    fn the_why_line_prefers_a_blocked_path_then_the_agents_own_words() {
        let blocked = permission_card(
            "Read",
            &json!({"file_path": "/etc/hosts"}),
            Some("Look"),
            Some("/etc/hosts"),
            None,
        );
        assert!(blocked.why.contains("/etc/hosts"));
        let said = permission_card(
            "Bash",
            &json!({}),
            Some("Run the tests\nsecond line"),
            None,
            None,
        );
        assert_eq!(said.why, "Run the tests");
        let none = permission_card("Bash", &json!({}), Some("  "), None, None);
        assert!(none.why.contains("asks first"));
    }

    #[test]
    fn a_waiting_request_carries_its_time_and_a_new_one_none() {
        assert_eq!(
            permission_card("Bash", &json!({}), None, None, Some(120_000)).waiting_label,
            "Waiting 2 minutes"
        );
        assert_eq!(
            permission_card("Bash", &json!({"command": "ls"}), None, None, None).waiting_label,
            ""
        );
        assert_eq!(
            question_card(1, Some(5_000)).waiting_label,
            "Waiting 5 seconds"
        );
    }

    #[test]
    fn a_surfaces_ask_names_the_action_and_who_asks() {
        let card = app_ask_card("opening a link", "The visual asks");
        assert_eq!(card.title, "Allow opening a link?");
        assert_eq!(card.why, "The visual asks");
        assert_eq!(card.allow_key, "1");
        assert_eq!(card.waiting_label, "");
    }

    fn rows(card: &PermissionCardView) -> Vec<(&str, &str, &str)> {
        card.answers
            .iter()
            .map(|a| (a.key.as_str(), a.label.as_str(), a.detail.as_str()))
            .collect()
    }

    #[test]
    fn every_answer_is_a_row_with_a_short_label_its_explanation_and_a_key() {
        let card = permission_card(
            "Bash",
            &json!({"command": "pnpm run social:x-post --dry"}),
            None,
            None,
            None,
        );
        assert_eq!(
            rows(&card),
            [
                ("1", "Allow once", "Just this run"),
                ("2", "Always allow", "In this thread. Pick how much"),
                ("3", "Deny", "The agent stops and waits for you"),
            ]
        );
        // The label never carries the command.
        assert!(card.answers.iter().all(|a| !a.label.contains("pnpm")));
        assert_eq!(card.body, "pnpm run social:x-post --dry");
        let scopes: Vec<(&str, &str)> = card
            .scopes
            .iter()
            .map(|s| (s.label.as_str(), s.pattern.as_str()))
            .collect();
        assert_eq!(
            scopes,
            [
                ("This exact command", ""),
                ("Any", "pnpm run social:x-post *"),
            ]
        );
        // The default is the rule the daemon forms without a pick: here the exact command.
        assert_eq!(card.default_scope, 0);
        let family = permission_card(
            "Bash",
            &json!({"command": "cargo test -p x"}),
            None,
            None,
            None,
        );
        assert_eq!(family.default_scope, 1);
        assert_eq!(family.scopes[1].pattern, "cargo test *");
    }

    #[test]
    fn one_scope_says_itself_and_none_drops_the_row() {
        let one = permission_card("Bash", &json!({"command": "ls -la"}), None, None, None);
        assert_eq!(
            rows(&one)[1],
            ("2", "Always allow", "This exact command, in this thread")
        );
        let none = permission_card("Bash", &json!({"command": "rm -rf x"}), None, None, None);
        let keys: Vec<&str> = none.answers.iter().map(|a| a.key.as_str()).collect();
        assert_eq!(keys, ["1", "3"]);
        assert!(none.scopes.is_empty());
    }

    #[test]
    fn an_edit_shows_its_diff_and_a_site_only_its_host() {
        let edit = permission_card(
            "Edit",
            &json!({"file_path": "/w/repo/.npmrc", "old_string": "a=1", "new_string": "a=2"}),
            None,
            None,
            None,
        );
        assert_eq!(
            (edit.title.as_str(), edit.target.as_str()),
            ("Edit this file?", ".npmrc")
        );
        assert_eq!(edit.diff_stat, "+1 \u{2212}1");
        let signs: Vec<&str> = edit.diff.iter().map(|l| l.sign.as_str()).collect();
        assert_eq!(signs, ["-", "+"]);
        assert_eq!(rows(&edit)[0].2, "Just this edit");
        let long = permission_card(
            "Write",
            &json!({"file_path": "/w/a", "content": "1\n2\n3\n4\n5\n6\n7\n8\n9"}),
            None,
            None,
            None,
        );
        assert_eq!((long.diff.len(), long.diff_more), (8, true));
        let site = permission_card(
            "WebFetch",
            &json!({"url": "https://x.com/home"}),
            None,
            None,
            None,
        );
        assert_eq!((site.target.as_str(), site.body.as_str()), ("x.com", ""));
        assert_eq!(
            (
                site.scopes[1].label.as_str(),
                site.scopes[1].pattern.as_str()
            ),
            ("Any page on", "x.com")
        );
    }

    fn grant(kind: RuleKind, value: &str, entry: &str) -> ot_client::AutomationGrantScope {
        ot_client::AutomationGrantScope {
            rule: RuleSpec {
                tool: "Bash".to_owned(),
                kind,
                value: value.to_owned(),
            },
            entry: entry.to_owned(),
            effective: None,
        }
    }

    fn offer(scopes: Vec<ot_client::AutomationGrantScope>) -> AutomationGrantOffer {
        AutomationGrantOffer {
            automation_id: ot_client::domain::AutomationId::new_v7(),
            automation_name: "  ".to_owned(),
            driver_name: "Copilot".to_owned(),
            scopes,
            refused: None,
            full: false,
            max: 20,
        }
    }

    #[test]
    fn the_automation_default_is_the_family_then_the_prefix_then_the_exact_command() {
        let exact = grant(
            RuleKind::ExactCommand,
            "npm run build --x",
            "npm run build --x",
        );
        let prefix = grant(RuleKind::Prefix, "npm run build", "npm run build *");
        let family = grant(RuleKind::Command, "npm run", "npm run *");
        let all = offer(vec![exact.clone(), prefix.clone(), family]);
        assert_eq!(automation_default_scope(&all), Some(2));
        assert_eq!(
            automation_default_scope(&offer(vec![exact.clone(), prefix])),
            Some(1)
        );
        assert_eq!(automation_default_scope(&offer(vec![exact])), Some(0));
        assert_eq!(automation_default_scope(&offer(Vec::new())), None);
    }

    #[test]
    fn one_automation_scope_says_itself_and_an_unnamed_automation_reads_this_automation() {
        let mut one = offer(vec![grant(
            RuleKind::Prefix,
            "npm run build",
            "npm run build *",
        )]);
        one.scopes[0].effective = Some("npm run *".to_owned());
        let choice = automation_choice(&one);
        assert_eq!(choice.label, "Allow on every run of this automation");
        assert_eq!(choice.detail, "Any npm run build *, on every run");
        assert_eq!(
            choice.scopes[0].widened.as_deref(),
            Some("On Copilot this allows every `npm run` command")
        );
        assert_eq!(
            widened_note("Copilot", "make"),
            "On Copilot this allows `make`"
        );
        let card = with_automation(
            permission_card(
                "Bash",
                &json!({"command": "npm run build"}),
                None,
                None,
                None,
            ),
            &one,
        );
        assert_eq!(
            card.answers.last().map(|a| (a.key.as_str(), a.choice)),
            Some(("4", PermissionChoice::AllowOnAutomation))
        );
    }

    #[test]
    fn the_question_title_counts_the_questions() {
        assert_eq!(question_card(1, None).title, "The agent asks");
        assert_eq!(question_card(3, None).title, "The agent asks 3 questions");
    }

    #[test]
    fn a_push_request_is_recognised_and_its_hooks_are_named() {
        let push = serde_json::json!({ "command": "cd a && git push" });
        assert!(asks_to_push("Bash", &push));
        assert!(!asks_to_push("Edit", &push));
        let status = serde_json::json!({ "command": "git status" });
        assert!(!asks_to_push("Bash", &status));

        let card = permission_card("Bash", &push, None, None, None);
        assert_eq!(card.push_hooks, "");
        let found = |name: &str| PushConfirmation {
            repository_name: name.to_owned(),
            hooks: vec!["pre-push".to_owned()],
        };
        assert_eq!(
            with_push_hooks(card, &[found("apex"), found("lib")]).push_hooks,
            "This push runs local Git hooks: pre-push in apex; pre-push in lib"
        );
    }
}
