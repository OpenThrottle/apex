//! The demo daemon's agent usage (plan ed3dae8b): 90 days of spiky, deterministic history for two
//! providers and several models, aggregated the way `usage.summary` does it. Buckets are UTC here
//! (the real daemon uses its local time zone); nothing else differs. With it go 30 days of skill
//! calls, about as far back as real transcripts (plan 01a256a6).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use super::usage_prices::ModelPrices;
use ot_client::domain::{
    DAY_MILLIS, HOUR_MILLIS, RepositoryId, SkillAgentUsage, SkillCallEntry, SkillCallPath,
    SkillCallRepository, SkillOutcome, SkillOutcomeCounts, SkillPathCounts, SkillRepositoryUsage,
    SkillUsageDay, SkillUsageRepository, SkillUsageStats, UnixMillis, UsageBucket, UsageBucketUnit,
    UsageConsent, UsageConsentAnswer, UsageEntry, UsageGroup, UsageModel, UsageRange, UsageTotals,
};
use ot_client::{
    Cursor, Page, SKILL_CALLS_DEFAULT, SKILL_USAGE_DEFAULT_DAYS, SkillUsageDetail,
    SkillUsageSummary, UsageCostByType, UsageSummary,
};

/// The demo history's length, the longest range.
const HISTORY_DAYS: i64 = 90;

/// A demo model: provider, id, list prices per million tokens (input, output, cache read, cache
/// write), or none for an unpriced one, and its share of the provider's calls in percent.
pub(super) struct DemoModel {
    pub(super) provider: &'static str,
    pub(super) id: &'static str,
    pub(super) rates: Option<[f64; 4]>,
    share: u64,
}

pub(super) const MODELS: [DemoModel; 5] = [
    DemoModel {
        provider: "claude",
        id: "claude-opus-5-5",
        rates: Some([4.0, 20.0, 0.2, 5.0]),
        share: 55,
    },
    DemoModel {
        provider: "claude",
        id: "claude-sonnet-5-5",
        rates: Some([2.0, 10.0, 0.1, 2.5]),
        share: 35,
    },
    DemoModel {
        provider: "claude",
        id: "claude-haiku-5-5",
        rates: Some([0.1, 0.5, 0.01, 0.125]),
        share: 10,
    },
    DemoModel {
        provider: "codex",
        id: "gpt-6-luna",
        rates: None,
        share: 80,
    },
    DemoModel {
        provider: "codex",
        id: "gpt-6-luna-mini",
        rates: None,
        share: 20,
    },
];

/// Both agents' switches: history allowed, or nobody asked yet.
pub(super) fn consents(allowed: bool) -> Vec<UsageConsent> {
    let history = if allowed {
        UsageConsentAnswer::Allowed
    } else {
        UsageConsentAnswer::Unanswered
    };
    ["claude", "codex"]
        .map(|agent| UsageConsent {
            agent: agent.to_owned(),
            history,
            ..UsageConsent::default()
        })
        .to_vec()
}

/// What is left of a made-up Claude Code and Codex subscription.
pub(super) fn demo_limits(now: UnixMillis) -> ot_client::UsageLimits {
    use ot_client::domain::{AccountLimits, LimitWindow, LimitWindowKind, ResetCredits};
    const HOUR: i64 = 3_600_000;
    let window = |id: &str, label: &str, kind, minutes: u32, used, resets_in: i64| LimitWindow {
        id: id.to_owned(),
        label: label.to_owned(),
        kind,
        duration_minutes: Some(minutes),
        used_percent: used,
        resets_at: Some(UnixMillis(now.0 + resets_in * HOUR)),
    };
    let account = |provider: &str, plan: &str| AccountLimits {
        provider: Some(provider.to_owned()),
        account: Some(format!("demo-{provider}")),
        email: Some("demo@example.com".to_owned()),
        plan: Some(plan.to_owned()),
        read_at: Some(now),
        ..AccountLimits::default()
    };
    ot_client::UsageLimits {
        accounts: vec![
            AccountLimits {
                windows: vec![
                    window(
                        "five_hour",
                        "5-hour",
                        LimitWindowKind::Session,
                        300,
                        86.0,
                        2,
                    ),
                    window(
                        "seven_day",
                        "Weekly",
                        LimitWindowKind::Weekly,
                        10_080,
                        41.0,
                        76,
                    ),
                ],
                ..account("claude", "max")
            },
            AccountLimits {
                windows: vec![window(
                    "codex:43200",
                    "30-day",
                    LimitWindowKind::Monthly,
                    43_200,
                    6.0,
                    500,
                )],
                reset_credits: Some(ResetCredits {
                    available: 2,
                    next_expires_at: Some(UnixMillis(now.0 + 240 * HOUR)),
                }),
                ..account("codex", "plus")
            },
        ],
        reading: Vec::new(),
    }
}

/// `limits` as `otd` gives them: nothing of an agent nobody allowed.
pub(super) fn allowed_limits(
    limits: &ot_client::UsageLimits,
    consents: &[UsageConsent],
) -> ot_client::UsageLimits {
    use ot_client::domain::{AccountLimits, LimitsGap};
    let accounts = consents.iter().flat_map(|consent| {
        if !consent.limits.is_allowed() {
            let gap = Some(LimitsGap::NotAllowed);
            return vec![AccountLimits::of_agent(&consent.agent, gap)];
        }
        let of_agent = |one: &&AccountLimits| one.provider.as_ref() == Some(&consent.agent);
        limits.accounts.iter().filter(of_agent).cloned().collect()
    });
    ot_client::UsageLimits {
        accounts: accounts.collect(),
        reading: Vec::new(),
    }
}

/// A small deterministic generator, so the demo looks the same on every launch.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    /// In `0..bound`.
    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound.max(1)
    }
}

/// The model a provider's call uses, by share.
fn pick<'m>(models: &[&'m DemoModel], roll: u64) -> Option<&'m DemoModel> {
    let mut left = roll % 100;
    for model in models {
        if left < model.share {
            return Some(model);
        }
        left -= model.share;
    }
    models.last().copied()
}

/// 90 days of calls up to `now`: Claude busy most days with a spike every week or so, Codex
/// lighter and burstier, quiet weekends, a few hours a day.
pub(super) fn demo_entries(now: UnixMillis) -> Vec<UsageEntry> {
    let mut rng = Lcg(0x5eed_u64);
    let today = now.0.div_euclid(DAY_MILLIS) * DAY_MILLIS;
    let mut entries = Vec::new();
    for provider in ["claude", "codex"] {
        let models: Vec<&DemoModel> = MODELS.iter().filter(|m| m.provider == provider).collect();
        for back in 0..HISTORY_DAYS {
            let day = today - back * DAY_MILLIS;
            // Unix day 0 was a Thursday: 2 and 3 are Saturday and Sunday.
            let weekend = matches!((day / DAY_MILLIS).rem_euclid(7), 2 | 3);
            let spike = back % 9 == 4 || back % 23 == 11;
            let mut calls = if provider == "claude" { 30 } else { 8 };
            calls += rng.below(20);
            if spike {
                calls *= 4;
            }
            if weekend {
                calls /= 4;
            }
            if provider == "codex" && back % 5 == 0 {
                calls = 0;
            }
            for call in 0..calls {
                let hour = 9 + rng.below(14);
                let at = day
                    + i64::try_from(hour).unwrap_or(0) * HOUR_MILLIS
                    + i64::try_from(rng.below(3_600_000)).unwrap_or(0);
                if at > now.0 {
                    continue;
                }
                let Some(model) = pick(&models, rng.next()) else {
                    continue;
                };
                let input = 5 + rng.below(400);
                let output = 200 + rng.below(4_000);
                let cache_read = 20_000 + rng.below(180_000);
                let cache_write = rng.below(30_000);
                let cost_usd = model.rates.map(|[i, o, r, w]| {
                    #[allow(clippy::cast_precision_loss)] // Demo token counts are small.
                    let usd = (input as f64 * i
                        + output as f64 * o
                        + cache_read as f64 * r
                        + cache_write as f64 * w)
                        / 1_000_000.0;
                    usd
                });
                entries.push(UsageEntry {
                    provider: provider.to_owned(),
                    session_id: format!("{provider}-{back}-{}", call / 6),
                    message_id: format!("{provider}-{back}-{call}"),
                    model: model.id.to_owned(),
                    at: UnixMillis(at),
                    input,
                    output,
                    cache_read,
                    cache_write,
                    reasoning: output / 10,
                    cost_usd,
                    cost_estimated: cost_usd.is_some(),
                    cost_approximate: false,
                    billing: None,
                });
            }
        }
    }
    entries
}

/// Totals over `entries`, counting distinct `(provider, session)` pairs.
fn totals<'e>(entries: impl IntoIterator<Item = &'e UsageEntry>) -> UsageTotals {
    let mut sessions = BTreeSet::new();
    let mut sum = UsageTotals::default();
    let mut priced = false;
    for entry in entries {
        sessions.insert((entry.provider.as_str(), entry.session_id.as_str()));
        sum.calls += 1;
        sum.input += entry.input;
        sum.output += entry.output;
        sum.cache_read += entry.cache_read;
        sum.cache_write += entry.cache_write;
        sum.reasoning += entry.reasoning;
        match entry.cost_usd {
            Some(cost) => {
                priced = true;
                sum.cost_usd = Some(sum.cost_usd.unwrap_or(0.0) + cost);
                sum.has_estimated_cost |= entry.cost_estimated;
                sum.approximate_calls += u64::from(entry.cost_approximate);
            }
            None => sum.unpriced_calls += 1,
        }
    }
    if !priced {
        sum.cost_usd = None;
    }
    sum.sessions = u64::try_from(sessions.len()).unwrap_or(u64::MAX);
    sum
}

/// Groups by `key`, highest cost first, then tokens, then key.
fn groups<'e>(
    entries: &[&'e UsageEntry],
    key: impl Fn(&'e UsageEntry) -> &'e str,
) -> Vec<UsageGroup> {
    let mut by_key: BTreeMap<&str, Vec<&UsageEntry>> = BTreeMap::new();
    for entry in entries {
        by_key.entry(key(entry)).or_default().push(entry);
    }
    let mut groups: Vec<UsageGroup> = by_key
        .into_iter()
        .map(|(key, entries)| UsageGroup {
            key: key.to_owned(),
            totals: totals(entries),
        })
        .collect();
    groups.sort_by(|a, b| {
        b.totals
            .cost_or_zero()
            .total_cmp(&a.totals.cost_or_zero())
            .then_with(|| {
                b.totals
                    .processed_tokens()
                    .cmp(&a.totals.processed_tokens())
            })
            .then_with(|| a.key.cmp(&b.key))
    });
    groups
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `Nov 30` for the UTC day starting at `millis` (Howard Hinnant's civil-from-days).
fn day_label(millis: i64) -> String {
    let z = millis.div_euclid(DAY_MILLIS) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let name = usize::try_from(month - 1)
        .ok()
        .and_then(|index| MONTHS.get(index))
        .unwrap_or(&"");
    format!("{name} {day}")
}

/// `14:00` for the UTC hour starting at `millis`.
fn hour_label(millis: i64) -> String {
    format!("{:02}:00", millis.rem_euclid(DAY_MILLIS) / HOUR_MILLIS)
}

/// The demo's `usage.summary`.
pub(super) fn summarize(
    entries: &[UsageEntry],
    range: UsageRange,
    provider: Option<String>,
    now: UnixMillis,
    last_scanned_at: Option<UnixMillis>,
    user: &ModelPrices,
) -> UsageSummary {
    let entries = user.apply(entries);
    let unit = range.bucket_unit();
    let (end, step, count) = match unit {
        UsageBucketUnit::Hour => (
            now.0.div_euclid(HOUR_MILLIS) * HOUR_MILLIS + HOUR_MILLIS,
            HOUR_MILLIS,
            24,
        ),
        UsageBucketUnit::Day => (
            now.0.div_euclid(DAY_MILLIS) * DAY_MILLIS + DAY_MILLIS,
            DAY_MILLIS,
            i64::from(range.days()),
        ),
    };
    let start = end - step * count;
    let in_window: Vec<&UsageEntry> = entries
        .iter()
        .filter(|entry| entry.at.0 >= start && entry.at.0 < end)
        .collect();
    let providers = groups(&in_window, |entry| entry.provider.as_str());
    let filtered: Vec<&UsageEntry> = in_window
        .iter()
        .copied()
        .filter(|entry| provider.as_deref().is_none_or(|p| entry.provider == p))
        .collect();
    let models = groups(&filtered, |entry| entry.model.as_str());
    let mut buckets = Vec::new();
    let mut labels = Vec::new();
    for index in 0..count {
        let bucket_start = start + index * step;
        let bucket_end = bucket_start + step;
        let inside: Vec<&UsageEntry> = filtered
            .iter()
            .copied()
            .filter(|entry| entry.at.0 >= bucket_start && entry.at.0 < bucket_end)
            .collect();
        buckets.push(UsageBucket {
            start: UnixMillis(bucket_start),
            end: UnixMillis(bucket_end),
            totals: totals(inside.iter().copied()),
            providers: groups(&inside, |entry| entry.provider.as_str()),
        });
        labels.push(match unit {
            UsageBucketUnit::Hour => hour_label(bucket_start),
            UsageBucketUnit::Day => day_label(bucket_start),
        });
    }
    let rates = |model: &str| {
        user.custom(model)
            .map(|price| {
                [
                    price.input,
                    price.output,
                    price.cache_read,
                    price.cache_write,
                ]
            })
            .or_else(|| MODELS.iter().find(|m| m.id == model).and_then(|m| m.rates))
    };
    #[allow(clippy::cast_precision_loss)] // Demo token counts are small.
    let at = |tokens: u64, rate: f64| tokens as f64 * rate / 1_000_000.0;
    let priced: Vec<(&UsageGroup, [f64; 4])> = models
        .iter()
        .filter_map(|model| rates(&model.key).map(|rates| (model, rates)))
        .collect();
    let cache_savings_usd = (!priced.is_empty()).then(|| {
        priced
            .iter()
            .map(|(model, [input, _, read, _])| at(model.totals.cache_read, input - read))
            .sum()
    });
    let cost_by_type = (!priced.is_empty()).then(|| {
        let mut cost = UsageCostByType::default();
        for (model, [input, output, read, write]) in &priced {
            cost.input += at(model.totals.input, *input);
            cost.output += at(model.totals.output, *output);
            cost.cache_read += at(model.totals.cache_read, *read);
            cost.cache_write += at(model.totals.cache_write, *write);
        }
        cost
    });
    // Each demo model is one provider's.
    let models = models
        .into_iter()
        .map(|group| UsageModel {
            provider: MODELS
                .iter()
                .find(|model| model.id == group.key)
                .map(|model| model.provider.to_owned())
                .unwrap_or_default(),
            custom_price: user.custom(&group.key).is_some(),
            merged: user.merged(&group.key),
            key: group.key,
            totals: group.totals,
        })
        .collect();
    UsageSummary {
        range,
        provider,
        start: UnixMillis(start),
        end: UnixMillis(end),
        bucket_unit: unit,
        totals: totals(filtered.iter().copied()),
        cache_savings_usd,
        cost_by_type,
        providers,
        models,
        buckets,
        bucket_labels: labels,
        last_scanned_at,
    }
}

/// How a demo skill's calls end.
#[derive(Clone, Copy)]
enum Ends {
    /// Mostly in success.
    Well,
    /// Often in an error, so it is worth a look.
    Badly,
    /// Never reported: a third-party skill.
    Silently,
}

/// A demo skill: its name, calls by Claude and by Codex over the history, and how they end. The
/// demo catalog (`super::skills`) lists each of them, and some that were never called.
struct DemoSkill {
    name: &'static str,
    calls: [(&'static str, u64); 2],
    ends: Ends,
}

const fn demo_skill(name: &'static str, claude: u64, codex: u64, ends: Ends) -> DemoSkill {
    DemoSkill {
        name,
        calls: [("claude", claude), ("codex", codex)],
        ends,
    }
}

const SKILLS: [DemoSkill; 7] = [
    demo_skill("github-commit", 64, 22, Ends::Well),
    demo_skill("ot-plans", 41, 9, Ends::Well),
    demo_skill("github-pull-request", 18, 12, Ends::Badly),
    demo_skill("ot-loop-apex", 14, 0, Ends::Well),
    demo_skill("dataviz", 9, 3, Ends::Silently),
    demo_skill("github-squash", 0, 4, Ends::Well),
    demo_skill("anthropic-skills:docx", 6, 0, Ends::Silently),
];

/// One demo skill call.
#[derive(Clone, Debug)]
pub(super) struct DemoSkillCall {
    agent: &'static str,
    skill: &'static str,
    session: u64,
    path: SkillCallPath,
    outcome: Option<SkillOutcome>,
    at: UnixMillis,
    /// Its repository, as an index into [`REPOSITORIES`]; `None` outside one.
    repository: Option<usize>,
}

/// The demo repositories skills are called in: id, name and remote.
const REPOSITORIES: [(u128, &str, &str); 2] = [
    (
        super::skills::APEX,
        "apex",
        "https://github.com/OpenThrottle/apex",
    ),
    (
        super::skills::MONOREPO,
        "monorepo",
        "https://github.com/OpenThrottle/monorepo",
    ),
];

fn repository_id(index: usize) -> Option<RepositoryId> {
    let (id, ..) = REPOSITORIES.get(index)?;
    Some(RepositoryId::from(super::id(*id)))
}

/// The last `days` UTC days up to just after `now`, as the daemon's `days` window.
pub(super) fn last_days(days: u32, now: UnixMillis) -> (UnixMillis, UnixMillis) {
    let today = now.0.div_euclid(DAY_MILLIS) * DAY_MILLIS;
    let start = today - (i64::from(days) - 1) * DAY_MILLIS;
    (UnixMillis(start), UnixMillis(now.0 + 1))
}

/// Skill calls by both agents, spread over the last 30 days up to `now`. Most that report an
/// outcome succeeded.
pub(super) fn demo_skill_calls(now: UnixMillis) -> Vec<DemoSkillCall> {
    let mut rng = Lcg(0x5c1_u64);
    let mut calls = Vec::new();
    for skill in &SKILLS {
        for (agent, count) in skill.calls {
            for call in 0..count {
                let hours_back = rng.below(u64::from(SKILL_USAGE_DEFAULT_DAYS) * 24);
                let at = now.0 - i64::try_from(hours_back).unwrap_or(0) * HOUR_MILLIS;
                calls.push(DemoSkillCall {
                    agent,
                    skill: skill.name,
                    session: call / 2,
                    path: match rng.below(10) {
                        0..6 => SkillCallPath::Tool,
                        6..9 => SkillCallPath::Command,
                        _ => SkillCallPath::Subagent,
                    },
                    outcome: match (skill.ends, rng.below(20)) {
                        (Ends::Silently, _) => None,
                        (Ends::Badly, 5..14) => Some(SkillOutcome::Error),
                        (_, 0..14) => Some(SkillOutcome::Success),
                        (_, 14) => Some(SkillOutcome::Error),
                        (_, 15..17) => Some(SkillOutcome::Abandoned),
                        _ => None,
                    },
                    at: UnixMillis(at),
                    // By session, and without a roll, which would reshuffle the rest.
                    repository: match (call / 2) % 5 {
                        0..3 => Some(0),
                        3 => Some(1),
                        _ => None,
                    },
                });
            }
        }
    }
    calls
}

fn outcome_counts(calls: &[&DemoSkillCall]) -> SkillOutcomeCounts {
    let mut counts = SkillOutcomeCounts::default();
    for call in calls {
        *match call.outcome {
            Some(SkillOutcome::Success) => &mut counts.success,
            Some(SkillOutcome::Error) => &mut counts.error,
            Some(SkillOutcome::Abandoned) => &mut counts.abandoned,
            None => &mut counts.none,
        } += 1;
    }
    counts
}

fn path_counts(calls: &[&DemoSkillCall]) -> SkillPathCounts {
    let mut counts = SkillPathCounts::default();
    for call in calls {
        *match call.path {
            SkillCallPath::Tool => &mut counts.tool,
            SkillCallPath::Command => &mut counts.command,
            SkillCallPath::Subagent => &mut counts.subagent,
        } += 1;
    }
    counts
}

fn count(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// The demo's `usage.skills`.
pub(super) fn summarize_skills(
    calls: &[DemoSkillCall],
    start: UnixMillis,
    end: UnixMillis,
    agent: Option<String>,
    repository: Option<RepositoryId>,
    path: Option<SkillCallPath>,
    last_scanned_at: Option<UnixMillis>,
) -> SkillUsageSummary {
    let mut all_sessions = BTreeSet::new();
    let mut by_skill: BTreeMap<&str, Vec<&DemoSkillCall>> = BTreeMap::new();
    for call in calls {
        let in_window = call.at.0 >= start.0 && call.at.0 < end.0;
        let kept = agent.as_deref().is_none_or(|agent| call.agent == agent)
            && repository.is_none_or(|id| call.repository.and_then(repository_id) == Some(id))
            && path.is_none_or(|path| call.path == path);
        if in_window && kept {
            all_sessions.insert((call.agent, call.session));
            by_skill.entry(call.skill).or_default().push(call);
        }
    }
    let mut skills: Vec<SkillUsageStats> = by_skill
        .into_iter()
        .map(|(skill, calls)| {
            let mut by_agent: BTreeMap<&str, Vec<&DemoSkillCall>> = BTreeMap::new();
            for call in &calls {
                by_agent.entry(call.agent).or_default().push(call);
            }
            let mut agents: Vec<SkillAgentUsage> = by_agent
                .into_iter()
                .map(|(agent, calls)| SkillAgentUsage {
                    agent: agent.to_owned(),
                    calls: count(calls.len()),
                    outcomes: outcome_counts(&calls),
                })
                .collect();
            // Stable sorts: ties stay in name order, as the maps left them.
            agents.sort_by_key(|usage| Reverse(usage.calls));
            let sessions: BTreeSet<(&str, u64)> = calls
                .iter()
                .map(|call| (call.agent, call.session))
                .collect();
            SkillUsageStats {
                skill: skill.to_owned(),
                calls: count(calls.len()),
                outcomes: outcome_counts(&calls),
                paths: path_counts(&calls),
                sessions: count(sessions.len()),
                last_called_at: UnixMillis(calls.iter().map(|call| call.at.0).max().unwrap_or(0)),
                agents,
            }
        })
        .collect();
    skills.sort_by_key(|skill| Reverse(skill.calls));
    SkillUsageSummary {
        start,
        end,
        agent,
        repository,
        path,
        sessions: count(all_sessions.len()),
        calls: skills.iter().map(|skill| skill.calls).sum(),
        skills,
        last_scanned_at,
    }
}

/// The demo's `usage.skill`.
pub(super) fn skill_detail(
    calls: &[DemoSkillCall],
    skill: String,
    start: UnixMillis,
    end: UnixMillis,
    last_scanned_at: Option<UnixMillis>,
) -> SkillUsageDetail {
    let stats = summarize_skills(calls, start, end, None, None, None, None)
        .skills
        .into_iter()
        .find(|stats| stats.skill == skill);
    let mut daily = Vec::new();
    let mut from = start.0;
    while from < end.0 {
        let next = ((from.div_euclid(DAY_MILLIS) + 1) * DAY_MILLIS).min(end.0);
        let inside: Vec<&DemoSkillCall> = calls
            .iter()
            .filter(|call| call.skill == skill && call.at.0 >= from && call.at.0 < next)
            .collect();
        daily.push(SkillUsageDay {
            start: UnixMillis(from),
            label: day_label(from),
            calls: count(inside.len()),
            outcomes: outcome_counts(&inside),
        });
        from = next;
    }
    let of_skill = || calls.iter().filter(|call| call.skill == skill);
    let mut by_repository: BTreeMap<Option<usize>, Vec<&DemoSkillCall>> = BTreeMap::new();
    for call in of_skill().filter(|call| call.at.0 >= start.0 && call.at.0 < end.0) {
        by_repository.entry(call.repository).or_default().push(call);
    }
    let mut repositories: Vec<SkillRepositoryUsage> = by_repository
        .into_iter()
        .map(|(index, calls)| SkillRepositoryUsage {
            repository: index.and_then(|index| {
                Some(SkillUsageRepository {
                    id: repository_id(index)?,
                    name: REPOSITORIES.get(index)?.1.to_owned(),
                })
            }),
            calls: count(calls.len()),
            outcomes: outcome_counts(&calls),
        })
        .collect();
    repositories.sort_by_key(|usage| (usage.repository.is_none(), Reverse(usage.calls)));
    let before = start.0 - (end.0 - start.0);
    let previous_calls = calls.iter().any(|call| call.at.0 <= before).then(|| {
        count(
            of_skill()
                .filter(|call| call.at.0 >= before && call.at < start)
                .count(),
        )
    });
    SkillUsageDetail {
        skill,
        start,
        end,
        agent: None,
        stats,
        previous_calls,
        repositories,
        daily,
        last_scanned_at,
    }
}

/// The demo's `usage.skillCalls`: the first page, or the one after `after`.
pub(super) fn calls_page(
    calls: &[DemoSkillCall],
    skill: &str,
    start: UnixMillis,
    end: UnixMillis,
    after: Option<&Cursor>,
) -> Page<SkillCallEntry> {
    let mut inside: Vec<(usize, &DemoSkillCall)> = calls
        .iter()
        .enumerate()
        .filter(|(_, call)| call.skill == skill && call.at.0 >= start.0 && call.at.0 < end.0)
        .collect();
    inside.sort_by_key(|(_, call)| Reverse(call.at));
    let last = after.and_then(|after| after.decode::<usize>().ok());
    let from = last
        .and_then(|(_, last)| inside.iter().position(|(index, _)| *index == last))
        .map_or(0, |at| at + 1);
    let rest = inside.get(from..).unwrap_or_default();
    let size = SKILL_CALLS_DEFAULT as usize;
    let next = (rest.len() > size)
        .then(|| rest.get(size - 1))
        .flatten()
        .map(|(index, call)| Cursor::new(call.at, index));
    let items = rest
        .iter()
        .take(size)
        .copied()
        .map(|(index, call)| SkillCallEntry {
            id: i64::try_from(index).unwrap_or(0),
            called_at: call.at,
            agent: call.agent.to_owned(),
            path: call.path,
            outcome: call.outcome,
            session_id: format!("{}-{}", call.agent, call.session),
            repository: call.repository.and_then(|index| {
                let (_, name, remote) = REPOSITORIES.get(index)?;
                Some(SkillCallRepository {
                    remote: (*remote).to_owned(),
                    id: repository_id(index),
                    name: Some((*name).to_owned()),
                })
            }),
            branch: call.repository.map(|_| "main".to_owned()),
            chat: None,
            run: None,
            note: (call.outcome == Some(SkillOutcome::Abandoned)).then(|| "Run stopped".to_owned()),
        })
        .collect();
    Page { items, next }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-01T12:30:00Z.
    const NOW: UnixMillis = UnixMillis(1_796_128_200_000);

    #[test]
    fn labels_are_utc_days_and_hours() {
        assert_eq!(day_label(0), "Jan 1");
        assert_eq!(day_label(NOW.0), "Dec 1");
        assert_eq!(hour_label(NOW.0), "12:00");
    }

    #[test]
    fn the_demo_covers_every_range_with_two_providers() {
        let entries = demo_entries(NOW);
        for range in UsageRange::ALL {
            let summary = summarize(
                &entries,
                range,
                None,
                NOW,
                Some(NOW),
                &ModelPrices::default(),
            );
            assert_eq!(summary.providers.len(), 2, "{range:?}");
            assert!(summary.totals.calls > 0, "{range:?}");
            assert!(summary.totals.unpriced_calls > 0, "codex is unpriced");
            assert!(summary.totals.has_estimated_cost);
            let expected = if range == UsageRange::Day {
                24
            } else {
                range.days()
            };
            assert_eq!(
                summary.buckets.len(),
                usize::try_from(expected).unwrap_or(0)
            );
            assert_eq!(summary.bucket_labels.len(), summary.buckets.len());
            let bucket_calls: u64 = summary.buckets.iter().map(|b| b.totals.calls).sum();
            assert_eq!(bucket_calls, summary.totals.calls);
        }
    }

    #[test]
    fn approximate_calls_are_counted_in_the_range_and_for_the_provider() {
        let count = |entries: &[UsageEntry], range, provider: Option<&str>| {
            summarize(
                entries,
                range,
                provider.map(str::to_owned),
                NOW,
                None,
                &ModelPrices::default(),
            )
            .totals
            .approximate_calls
        };
        let mut entries = demo_entries(NOW);
        assert_eq!(count(&entries, UsageRange::NinetyDays, None), 0);

        // One call in the last week, and three from before it.
        let week = NOW.0 - 7 * DAY_MILLIS;
        let mut mark = |newer: bool, calls: usize| {
            let marked = entries
                .iter_mut()
                .filter(|e| e.provider == "claude" && (e.at.0 > week) == newer)
                .take(calls)
                .map(|e| e.cost_approximate = true)
                .count();
            assert_eq!(marked, calls);
        };
        mark(true, 1);
        mark(false, 3);
        assert_eq!(count(&entries, UsageRange::Week, None), 1);
        assert_eq!(count(&entries, UsageRange::NinetyDays, None), 4);
        assert_eq!(count(&entries, UsageRange::NinetyDays, Some("claude")), 4);
        assert_eq!(count(&entries, UsageRange::NinetyDays, Some("codex")), 0);
    }

    #[test]
    fn a_provider_filter_narrows_all_but_the_provider_list() {
        let entries = demo_entries(NOW);
        let all = summarize(
            &entries,
            UsageRange::Month,
            None,
            NOW,
            None,
            &ModelPrices::default(),
        );
        let codex = summarize(
            &entries,
            UsageRange::Month,
            Some("codex".to_owned()),
            NOW,
            None,
            &ModelPrices::default(),
        );
        assert_eq!(codex.providers, all.providers);
        assert!(codex.models.iter().all(|m| m.key.starts_with("gpt-")));
        assert_eq!(codex.totals.cost_usd, None);
        assert_eq!(codex.cost_by_type, None);
        assert!(codex.totals.calls < all.totals.calls);
    }

    #[test]
    fn the_demo_skills_have_both_agents_and_one_with_no_outcomes() {
        let calls = demo_skill_calls(NOW);
        let start = UnixMillis(NOW.0 - 30 * DAY_MILLIS);
        let end = UnixMillis(NOW.0 + 1);
        let all = summarize_skills(&calls, start, end, None, None, None, Some(NOW));
        assert_eq!(all.calls, count(calls.len()));
        let find = |name: &str| all.skills.iter().find(|s| s.skill == name);
        let commit = find("github-commit").expect("github-commit");
        let agents: Vec<_> = commit.agents.iter().map(|a| a.agent.as_str()).collect();
        assert_eq!(agents, ["claude", "codex"]);
        assert!(commit.outcomes.success > 0 && commit.outcomes.none > 0);
        let third_party = find("dataviz").expect("dataviz");
        assert_eq!(third_party.outcomes.none, third_party.calls);

        let codex = summarize_skills(
            &calls,
            start,
            end,
            Some("codex".to_owned()),
            None,
            None,
            None,
        );
        assert!(codex.calls > 0 && codex.calls < all.calls);
        assert!(codex.skills.iter().all(|s| s.agents.len() == 1));
        let before = summarize_skills(&calls, UnixMillis(0), start, None, None, None, None);
        assert!(before.skills.is_empty());
    }

    #[test]
    fn a_demo_skill_has_a_bar_per_day_repositories_and_an_earlier_week() {
        let calls = demo_skill_calls(NOW);
        for days in [7, 30, 90] {
            let (start, end) = last_days(days, NOW);
            let detail = skill_detail(&calls, "ot-plans".to_owned(), start, end, None);
            assert_eq!(detail.daily.len(), usize::try_from(days).unwrap_or(0));
            let stats = detail.stats.expect("calls");
            let per_repository: u64 = detail.repositories.iter().map(|r| r.calls).sum();
            assert_eq!(per_repository, stats.calls);
            assert_eq!(detail.previous_calls.is_some(), days == 7);
        }
        let (start, end) = last_days(30, NOW);
        let apex = repository_id(0);
        let all = summarize_skills(&calls, start, end, None, None, None, None);
        let some = summarize_skills(&calls, start, end, None, apex, None, None);
        assert!(some.calls > 0 && some.calls < all.calls);
        assert!(some.sessions > 0 && some.sessions < all.sessions);
    }
}
