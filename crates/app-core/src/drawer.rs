//! The session drawer's view (OT plan 180bae08): the daemon's `ChatSession` turned into sections of
//! text that are already formatted, so both UIs only draw them. A section is `None` when it has
//! nothing to show, and the UI draws only the sections that are there.

use ot_client::domain::{ChatAccess, ChatChild, CheckoutKind, ChildState, TokenUsage};
use ot_client::{ChatSession, SessionActivity, SessionContext, SessionCost, SessionTarget};

use crate::actions::ActionRunRowView;
use crate::common::Tone;
use crate::composer::{FULL_ACCESS_WARNING, access_text};

/// One checkout the chat works in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentRow {
    pub name: String,
    /// "Primary" or "Worktree".
    pub kind_label: String,
    /// The checkout's path, with the home folder as `~`.
    pub path: String,
    pub branch: Option<String>,
    pub is_working_directory: bool,
}

/// Driver, model, effort and access, as the next turn will run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionView {
    /// "Claude Code".
    pub driver: String,
    /// The model's display name, or "Default" when the chat has not picked one.
    pub model: String,
    pub effort: Option<String>,
    /// "Supervised", "Auto-accept edits" or "Full access".
    pub access: String,
    /// Full access on a primary checkout: the composer's one-line warning.
    pub warning: Option<String>,
}

/// One line of the token breakdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenRow {
    pub label: String,
    /// "12.3K".
    pub value: String,
}

/// How full the model's context is.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextView {
    /// "37% used"; none when the used size or the window is not known.
    pub percent_label: Option<String>,
    /// "365.9K / 1M"; "1M window" before the first turn; "365.9K used" without a window.
    pub amount_label: Option<String>,
    /// 0 to 1, for the bar; none when there is no bar to draw.
    pub fraction: Option<f64>,
    /// Input, Cache read, Cache write and Output, when the last call's usage is known.
    pub rows: Vec<TokenRow>,
}

/// What the chat has cost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CostView {
    /// "$0.25".
    pub last_turn: Option<String>,
    pub total: Option<String>,
}

/// A tool call that has not returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InFlightView {
    pub name: String,
    /// "2m 10s", as of when the view was built.
    pub elapsed_label: String,
}

/// What the chat is doing now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityView {
    pub running: bool,
    pub in_flight: Vec<InFlightView>,
    /// "3 tool calls finished"; none when no call has finished.
    pub finished_label: Option<String>,
    /// "2 follow-ups queued"; none when nothing is queued.
    pub queued_label: Option<String>,
}

/// The session drawer, ready to draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DrawerView {
    pub environment: Option<Vec<EnvironmentRow>>,
    pub session: Option<SessionView>,
    pub context: Option<ContextView>,
    pub cost: Option<CostView>,
    pub activity: Option<ActivityView>,
    /// The chats this chat's agent delegated (plan 01a2344c), oldest first; none when it has
    /// delegated nothing.
    pub agents: Option<Vec<ChildAgentRowView>>,
    /// The thread's repository's actions with where each stands in the thread's checkout (plan
    /// 69db36ec), each with a run button; the app fills it in. None when the thread's repository
    /// has no actions, or the thread has no repository the app knows.
    pub actions: Option<Vec<ActionRunRowView>>,
    /// The properties column's top (Status … Keys); the app fills it in with what only it knows
    /// (the project, the plan). None for a chat not started yet.
    pub properties: Option<crate::thread_chrome::ThreadPropertiesView>,
    /// The machine the thread's daemon runs on; the app fills it in once a reading has arrived.
    pub machine: Option<crate::host_stats::MachineStatsView>,
}

/// One chat this chat's agent delegated, as the drawer's Agents section lists it. Selecting it
/// opens the child (`Intent::OpenChat` / `SelectChat` with `chat_id`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildAgentRowView {
    pub chat_id: String,
    pub title: String,
    /// "codex · gpt-6-luna".
    pub detail: String,
    /// "Running", "Needs you", "Done", "Failed", "Stopped" or "Idle".
    pub state_label: String,
    pub tone: Tone,
    /// How its latest turn ended, when it failed with a reason.
    pub outcome: Option<String>,
}

/// The Agents section's rows; none when there are no children.
#[must_use]
pub fn agents(children: &[ChatChild]) -> Option<Vec<ChildAgentRowView>> {
    let rows: Vec<ChildAgentRowView> = children.iter().map(agent_row).collect();
    (!rows.is_empty()).then_some(rows)
}

fn agent_row(child: &ChatChild) -> ChildAgentRowView {
    let chat = &child.item.chat;
    let detail = match chat.model.as_deref() {
        Some(model) => format!("{} · {model}", chat.driver),
        None => chat.driver.clone(),
    };
    ChildAgentRowView {
        chat_id: chat.id.to_string(),
        title: chat.title.clone(),
        detail,
        state_label: child.state.label().to_owned(),
        tone: match child.state {
            ChildState::Running => Tone::Active,
            ChildState::Waiting => Tone::Warning,
            ChildState::Completed => Tone::Success,
            ChildState::Failed => Tone::Danger,
            ChildState::Cancelled | ChildState::Idle => Tone::Neutral,
        },
        outcome: child
            .outcome
            .clone()
            .filter(|_| child.state == ChildState::Failed),
    }
}

/// The drawer for `session` as of `now_ms`. `home` is this machine's home folder, shown as `~`.
#[must_use]
pub fn build(session: &ChatSession, now_ms: i64, home: Option<&str>) -> DrawerView {
    let settings = &session.settings;
    DrawerView {
        environment: environment(
            session
                .targets
                .iter()
                .map(|target| environment_row(target, home)),
        ),
        session: Some(session_view(
            &settings.driver_name,
            settings
                .model_name
                .as_deref()
                .or(settings.model_id.as_deref()),
            settings.effort.as_deref(),
            settings.access,
            settings.full_access_on_primary,
        )),
        context: session.context.as_ref().and_then(context_view),
        cost: cost_view(&session.cost),
        activity: activity_view(&session.activity, now_ms),
        agents: None,
        actions: None,
        properties: None,
        machine: None,
    }
}

/// `Some(rows)` unless there are none.
pub(crate) fn environment(
    rows: impl Iterator<Item = EnvironmentRow>,
) -> Option<Vec<EnvironmentRow>> {
    let rows: Vec<EnvironmentRow> = rows.collect();
    (!rows.is_empty()).then_some(rows)
}

fn environment_row(target: &SessionTarget, home: Option<&str>) -> EnvironmentRow {
    environment_row_of(
        &target.display_name,
        target.kind,
        &target.path,
        target.branch.as_deref(),
        target.is_working_directory,
        home,
    )
}

pub(crate) fn environment_row_of(
    name: &str,
    kind: CheckoutKind,
    path: &str,
    branch: Option<&str>,
    is_working_directory: bool,
    home: Option<&str>,
) -> EnvironmentRow {
    EnvironmentRow {
        name: name.to_owned(),
        kind_label: crate::common::checkout_kind_label(kind).to_owned(),
        path: abbreviate_home(path, home),
        branch: branch.map(str::to_owned),
        is_working_directory,
    }
}

pub(crate) fn session_view(
    driver: &str,
    model: Option<&str>,
    effort: Option<&str>,
    access: ChatAccess,
    full_access_on_primary: bool,
) -> SessionView {
    SessionView {
        driver: driver.to_owned(),
        model: model.map_or_else(|| "Default".to_owned(), str::to_owned),
        effort: effort.map(str::to_owned),
        access: access_text(access).0.to_owned(),
        warning: full_access_on_primary.then(|| FULL_ACCESS_WARNING.to_owned()),
    }
}

/// `path` with the home folder as `~`. A path on another machine (a phone follows a Mac's
/// daemon) has no home of ours to match, so a `/Users/<name>` or `/home/<name>` prefix counts too.
#[must_use]
pub fn abbreviate_home(path: &str, home: Option<&str>) -> String {
    let (path, home) = (
        ot_api::domain::slashed(path),
        home.map(ot_api::domain::slashed),
    );
    let under = |prefix: &str| {
        let rest = path.strip_prefix(prefix)?;
        (rest.is_empty() || rest.starts_with('/')).then(|| format!("~{rest}"))
    };
    if let Some(home) = home
        .as_deref()
        .map(|h| h.trim_end_matches('/'))
        .filter(|h| !h.is_empty())
        && let Some(short) = under(home)
    {
        return short;
    }
    let local = path
        .get(2..)
        .filter(|_| ot_api::domain::has_drive(&path))
        .unwrap_or(&path);
    for root in ["/Users/", "/home/"] {
        if let Some(rest) = local.strip_prefix(root) {
            let (user, tail) = rest.split_once('/').map_or((rest, ""), |(u, t)| (u, t));
            if !user.is_empty() {
                return if tail.is_empty() {
                    "~".to_owned()
                } else {
                    format!("~/{tail}")
                };
            }
        }
    }
    path.into_owned()
}

fn context_view(context: &SessionContext) -> Option<ContextView> {
    let rows = context.usage.map_or_else(Vec::new, token_rows);
    let (percent_label, amount_label, fraction) = match (context.used, context.window) {
        (Some(used), Some(window)) if window > 0 => {
            #[allow(clippy::cast_precision_loss)]
            let ratio = used as f64 / window as f64;
            (
                Some(format!("{}% used", percent(ratio))),
                Some(format!("{} / {}", tokens(used), tokens(window))),
                Some(ratio.clamp(0.0, 1.0)),
            )
        }
        (Some(used), _) => (None, Some(format!("{} used", tokens(used))), None),
        (None, Some(window)) => (None, Some(format!("{} window", tokens(window))), None),
        (None, None) => (None, None, None),
    };
    (amount_label.is_some() || !rows.is_empty()).then_some(ContextView {
        percent_label,
        amount_label,
        fraction,
        rows,
    })
}

fn percent(ratio: f64) -> u64 {
    // A ratio is never negative or huge: the saturating cast is the clamp.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let whole = (ratio * 100.0).round() as u64;
    whole
}

fn token_rows(usage: TokenUsage) -> Vec<TokenRow> {
    [
        ("Input", usage.input),
        ("Cache read", usage.cache_read),
        ("Cache write", usage.cache_creation),
        ("Output", usage.output),
    ]
    .into_iter()
    .map(|(label, n)| TokenRow {
        label: label.to_owned(),
        value: tokens(n),
    })
    .collect()
}

/// A token count: as is under 1000, then "12.3K", "1M", "1.2M" (a trailing ".0" is dropped).
#[must_use]
pub fn tokens(n: u64) -> String {
    let tenths = |unit: u64| n.saturating_add(unit / 20) / (unit / 10);
    let fixed = |tenths: u64, suffix: &str| {
        let (whole, frac) = (tenths / 10, tenths % 10);
        if frac == 0 {
            format!("{whole}{suffix}")
        } else {
            format!("{whole}.{frac}{suffix}")
        }
    };
    if n < 1_000 {
        n.to_string()
    } else if tenths(1_000) < 10_000 {
        fixed(tenths(1_000), "K")
    } else {
        fixed(tenths(1_000_000), "M")
    }
}

/// A cost in USD: "$0.25", or four decimals under a cent ("$0.0012").
#[must_use]
pub fn cost(usd: f64) -> String {
    if usd == 0.0 || usd >= 0.01 {
        format!("${usd:.2}")
    } else {
        format!("${usd:.4}")
    }
}

fn cost_view(cost_in: &SessionCost) -> Option<CostView> {
    (cost_in.last_turn_usd.is_some() || cost_in.total_usd.is_some()).then(|| CostView {
        last_turn: cost_in.last_turn_usd.map(cost),
        total: cost_in.total_usd.map(cost),
    })
}

/// How long something has run: "45s", "2m 10s", "1h 5m".
#[must_use]
pub fn elapsed(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
    }
}

fn count_label(n: u32, one: &str, many: &str) -> Option<String> {
    match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    }
}

fn activity_view(activity: &SessionActivity, now_ms: i64) -> Option<ActivityView> {
    let view = ActivityView {
        running: activity.running,
        in_flight: activity
            .in_flight
            .iter()
            .map(|call| InFlightView {
                name: call.name.clone(),
                elapsed_label: elapsed(now_ms.saturating_sub(call.started_at.0)),
            })
            .collect(),
        finished_label: count_label(
            activity.finished_tool_calls,
            "tool call finished",
            "tool calls finished",
        ),
        queued_label: count_label(
            activity.queued_turns,
            "follow-up queued",
            "follow-ups queued",
        ),
    };
    let empty = !view.running
        && view.in_flight.is_empty()
        && view.finished_label.is_none()
        && view.queued_label.is_none();
    (!empty).then_some(view)
}

#[cfg(test)]
pub(crate) mod tests {
    use ot_client::domain::{ChatId, CheckoutId, UnixMillis};
    use ot_client::{SessionSettings, SessionToolCall};

    use super::*;

    pub(crate) fn session() -> ChatSession {
        ChatSession {
            takes_secrets: true,
            chat_id: ChatId::new_v7(),
            allowed: Vec::new(),
            secrets: Vec::new(),
            targets: vec![
                SessionTarget {
                    checkout_id: CheckoutId::new_v7(),
                    display_name: "apex".to_owned(),
                    kind: CheckoutKind::Primary,
                    path: "/Users/matt/Development/apex".to_owned(),
                    branch: Some("main".to_owned()),
                    is_working_directory: true,
                },
                SessionTarget {
                    checkout_id: CheckoutId::new_v7(),
                    display_name: "apex-chat".to_owned(),
                    kind: CheckoutKind::Worktree,
                    path: "/Users/matt/.openthrottle/worktrees/apex/chat".to_owned(),
                    branch: None,
                    is_working_directory: false,
                },
            ],
            settings: SessionSettings {
                driver_id: "claude".to_owned(),
                driver_name: "Claude Code".to_owned(),
                model_id: Some("opus".to_owned()),
                model_name: Some("Opus".to_owned()),
                effort: Some("high".to_owned()),
                access: ChatAccess::FullAccess,
                full_access_on_primary: true,
            },
            context: Some(SessionContext {
                window: Some(1_000_000),
                used: Some(365_900),
                usage: Some(TokenUsage {
                    input: 900,
                    output: 12_345,
                    cache_read: 350_000,
                    cache_creation: 15_000,
                }),
            }),
            cost: SessionCost {
                last_turn_usd: Some(0.25),
                total_usd: Some(0.75),
            },
            activity: SessionActivity {
                running: true,
                in_flight: vec![SessionToolCall {
                    id: "t1".to_owned(),
                    name: "Bash".to_owned(),
                    started_at: UnixMillis(1_000),
                }],
                finished_tool_calls: 3,
                queued_turns: 2,
            },
        }
    }

    #[test]
    fn tokens_read_as_k_and_m() {
        let cases = [
            (0, "0"),
            (999, "999"),
            (1_000, "1K"),
            (12_345, "12.3K"),
            (365_900, "365.9K"),
            (999_949, "999.9K"),
            (999_950, "1M"),
            (1_000_000, "1M"),
            (1_200_000, "1.2M"),
            (1_249_999, "1.2M"),
        ];
        for (n, want) in cases {
            assert_eq!(tokens(n), want, "{n}");
        }
    }

    #[test]
    fn costs_and_elapsed_times_are_short() {
        assert_eq!(cost(0.25), "$0.25");
        assert_eq!(cost(0.75), "$0.75");
        assert_eq!(cost(0.0), "$0.00");
        assert_eq!(cost(0.0012), "$0.0012");
        assert_eq!(elapsed(-5), "0s");
        assert_eq!(elapsed(45_999), "45s");
        assert_eq!(elapsed(130_000), "2m 10s");
        assert_eq!(elapsed(3_900_000), "1h 5m");
    }

    #[test]
    fn home_becomes_a_tilde() {
        let home = Some("/Users/matt");
        assert_eq!(abbreviate_home("/Users/matt/dev/apex", home), "~/dev/apex");
        assert_eq!(abbreviate_home("/Users/matt", home), "~");
        // Not under this home, but the /Users/<name> shape still reads as one.
        assert_eq!(abbreviate_home("/Users/mattx/dev", home), "~/dev");
        assert_eq!(abbreviate_home("/srv/apex", home), "/srv/apex");
        assert_eq!(abbreviate_home(r"C:\Users\ann\dev", home), "~/dev");
        assert_eq!(abbreviate_home("D:/dev", Some(r"D:\")), "~/dev");
        // A path from another machine.
        assert_eq!(
            abbreviate_home("/Users/ann/dev", Some("/home/phone")),
            "~/dev"
        );
        assert_eq!(abbreviate_home("/home/ann/dev", None), "~/dev");
    }

    #[test]
    fn a_full_session_fills_every_section() {
        let drawer = build(&session(), 131_000, Some("/Users/matt"));
        let env = drawer.environment.expect("environment");
        assert_eq!(env.len(), 2);
        assert_eq!(env[0].kind_label, "Primary");
        assert_eq!(env[0].path, "~/Development/apex");
        assert_eq!(env[0].branch.as_deref(), Some("main"));
        assert!(env[0].is_working_directory);
        assert_eq!(env[1].kind_label, "Worktree");
        assert_eq!(env[1].branch, None);
        let session = drawer.session.expect("session");
        assert_eq!(session.driver, "Claude Code");
        assert_eq!(session.model, "Opus");
        assert_eq!(session.effort.as_deref(), Some("high"));
        assert_eq!(session.access, "Full access");
        assert_eq!(session.warning.as_deref(), Some(FULL_ACCESS_WARNING));
        let context = drawer.context.expect("context");
        assert_eq!(context.percent_label.as_deref(), Some("37% used"));
        assert_eq!(context.amount_label.as_deref(), Some("365.9K / 1M"));
        assert!((context.fraction.expect("bar") - 0.3659).abs() < 1e-9);
        let rows: Vec<_> = context
            .rows
            .iter()
            .map(|r| (r.label.as_str(), r.value.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("Input", "900"),
                ("Cache read", "350K"),
                ("Cache write", "15K"),
                ("Output", "12.3K"),
            ]
        );
        assert_eq!(
            drawer.cost,
            Some(CostView {
                last_turn: Some("$0.25".to_owned()),
                total: Some("$0.75".to_owned()),
            })
        );
        let activity = drawer.activity.expect("activity");
        assert!(activity.running);
        assert_eq!(activity.in_flight[0].name, "Bash");
        assert_eq!(activity.in_flight[0].elapsed_label, "2m 10s");
        assert_eq!(
            activity.finished_label.as_deref(),
            Some("3 tool calls finished")
        );
        assert_eq!(
            activity.queued_label.as_deref(),
            Some("2 follow-ups queued")
        );
    }

    #[test]
    fn sections_without_data_are_left_out() {
        let mut bare = session();
        bare.targets.clear();
        bare.settings.model_name = None;
        bare.settings.model_id = None;
        bare.settings.effort = None;
        bare.settings.access = ChatAccess::Supervised;
        bare.settings.full_access_on_primary = false;
        bare.context = None;
        bare.cost = SessionCost::default();
        bare.activity = SessionActivity::default();
        let drawer = build(&bare, 0, None);
        assert_eq!(drawer.environment, None);
        assert_eq!(drawer.context, None);
        assert_eq!(drawer.cost, None);
        assert_eq!(drawer.activity, None);
        let session = drawer.session.expect("session");
        assert_eq!(session.model, "Default");
        assert_eq!(session.effort, None);
        assert_eq!(session.access, "Supervised");
        assert_eq!(session.warning, None);
    }

    #[test]
    fn a_window_alone_shows_no_bar_and_singular_labels() {
        let mut fresh = session();
        fresh.context = Some(SessionContext {
            window: Some(1_000_000),
            used: None,
            usage: None,
        });
        fresh.cost = SessionCost {
            last_turn_usd: None,
            total_usd: Some(0.75),
        };
        fresh.activity = SessionActivity {
            running: false,
            in_flight: Vec::new(),
            finished_tool_calls: 1,
            queued_turns: 1,
        };
        let drawer = build(&fresh, 0, None);
        let context = drawer.context.expect("context");
        assert_eq!(context.amount_label.as_deref(), Some("1M window"));
        assert_eq!((context.percent_label, context.fraction), (None, None));
        assert!(context.rows.is_empty());
        let cost = drawer.cost.expect("cost");
        assert_eq!(
            (cost.last_turn, cost.total.as_deref()),
            (None, Some("$0.75"))
        );
        let activity = drawer.activity.expect("activity");
        assert_eq!(
            activity.finished_label.as_deref(),
            Some("1 tool call finished")
        );
        assert_eq!(activity.queued_label.as_deref(), Some("1 follow-up queued"));
    }

    #[test]
    fn an_idle_chat_with_nothing_finished_or_queued_has_no_activity() {
        let mut idle = session();
        idle.activity = SessionActivity::default();
        assert_eq!(build(&idle, 0, None).activity, None);
        // Running alone is activity.
        idle.activity.running = true;
        assert!(build(&idle, 0, None).activity.is_some());
    }

    #[test]
    fn a_full_window_clamps_the_bar() {
        let mut over = session();
        over.context = Some(SessionContext {
            window: Some(200_000),
            used: Some(210_000),
            usage: None,
        });
        let context = build(&over, 0, None).context.expect("context");
        assert_eq!(context.percent_label.as_deref(), Some("105% used"));
        assert_eq!(context.fraction, Some(1.0));
    }
}
