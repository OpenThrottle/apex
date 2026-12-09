//! Per-task model routing: a task's category picks a tier, a tier picks a model.
//!
//! The policy is `skills/ot-loop-apex/references/model-routing.json`, the single source of truth shared
//! with the interactive loop; it is compiled in. A category the policy does not list (or none at
//! all) gets its `default` tier, deliberately the cheap one.
//!
//! The tiers name models per driver: a tier's own `agentModel`/`recordAs` are Claude's, and its
//! `drivers.<id>` block gives the same tier for another CLI (with an optional `effort`). A driver
//! with no block runs on its CLI's own model, and the model its session reports is recorded.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;

const POLICY: &str = include_str!("../../../skills/ot-loop-apex/references/model-routing.json");

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tier {
    /// The alias the agent CLI accepts.
    agent_model: String,
    /// The model id recorded on the work session.
    record_as: String,
    /// The same tier for the other drivers, by driver id.
    #[serde(default)]
    drivers: BTreeMap<String, DriverTier>,
}

/// A tier's model for one non-Claude driver.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriverTier {
    agent_model: String,
    record_as: String,
    /// The effort the tier asks for, in the driver's vocabulary; `None` leaves it to the CLI.
    #[serde(default)]
    effort: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Policy {
    tiers: BTreeMap<String, Tier>,
    categories: BTreeMap<String, String>,
}

/// The model a task is routed to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Route {
    /// What the driver is asked to run (`sonnet`, `opus`, `gpt-6-luna`).
    pub(crate) agent_model: String,
    /// What the work session records.
    pub(crate) record_as: String,
    /// The effort the tier asks for; a plan-pinned effort beats it.
    pub(crate) effort: Option<String>,
}

fn policy() -> Option<&'static Policy> {
    static PARSED: OnceLock<Option<Policy>> = OnceLock::new();
    PARSED
        .get_or_init(|| match serde_json::from_str(POLICY) {
            Ok(policy) => Some(policy),
            Err(err) => {
                tracing::error!(%err, "model-routing.json does not parse; tasks use the CLI's model");
                None
            }
        })
        .as_ref()
}

/// The tier a category lands on: its listed tier, else `default`.
fn tier_for<'a>(policy: &'a Policy, category: Option<&str>) -> Option<&'a Tier> {
    let name = category
        .map(|c| c.trim().to_ascii_lowercase())
        .and_then(|c| policy.categories.get(&c))
        .map_or("default", String::as_str);
    policy.tiers.get(name)
}

/// The route for a task of `category` on the driver `driver_id`; `None` for a driver with no
/// entry in the tier (it runs on its CLI's own model), or if the compiled-in policy is unusable.
pub(crate) fn route(driver_id: &str, category: Option<&str>) -> Option<Route> {
    let tier = tier_for(policy()?, category)?;
    if driver_id == "claude" {
        return Some(Route {
            agent_model: tier.agent_model.clone(),
            record_as: tier.record_as.clone(),
            effort: None,
        });
    }
    let own = tier.drivers.get(driver_id)?;
    Some(Route {
        agent_model: own.agent_model.clone(),
        record_as: own.record_as.clone(),
        effort: own.effort.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (agent model, recorded id, effort) per tier, for one driver.
    type Expected = [(
        &'static str,
        &'static str,
        &'static str,
        Option<&'static str>,
    ); 3];

    const CLAUDE: Expected = [
        ("default", "sonnet", "claude-sonnet-5-5", None),
        ("escalate", "opus", "claude-opus-5-5", None),
        ("review", "fable", "claude-fable-5-2", None),
    ];
    const CODEX: Expected = [
        ("default", "gpt-6-luna", "gpt-6-luna", None),
        ("escalate", "gpt-6-luna", "gpt-6-luna", Some("high")),
        ("review", "gpt-6-luna", "gpt-6-luna", Some("xhigh")),
    ];
    const ANTIGRAVITY: Expected = [
        ("default", "gemini-4-hydrogen", "gemini-4-hydrogen", None),
        (
            "escalate",
            "gemini-4-hydrogen",
            "gemini-4-hydrogen",
            Some("high"),
        ),
        (
            "review",
            "gemini-4-hydrogen",
            "gemini-4-hydrogen",
            Some("xhigh"),
        ),
    ];

    const CURSOR: Expected = [
        (
            "default",
            "claude-sonnet-5-5-high",
            "claude-sonnet-5-5-high",
            None,
        ),
        (
            "escalate",
            "claude-opus-5-5-high",
            "claude-opus-5-5-high",
            None,
        ),
        (
            "review",
            "claude-fable-5-2-high",
            "claude-fable-5-2-high",
            None,
        ),
    ];

    const GROK: Expected = [
        ("default", "grok-4.7", "grok-4.7", None),
        ("escalate", "grok-4.7", "grok-4.7", Some("xhigh")),
        ("review", "grok-4.7", "grok-4.7", Some("xhigh")),
    ];

    fn policy_or_panic() -> &'static Policy {
        let Some(policy) = policy() else {
            panic!("the policy must parse");
        };
        policy
    }

    fn expect(table: &Expected, tier: &str) -> Route {
        let Some((_, agent, record, effort)) = table.iter().find(|row| row.0 == tier) else {
            panic!("no expectation for tier {tier}");
        };
        Route {
            agent_model: (*agent).to_owned(),
            record_as: (*record).to_owned(),
            effort: effort.map(str::to_owned),
        }
    }

    #[test]
    fn every_category_routes_its_tier_on_every_driver() {
        let policy = policy_or_panic();
        assert!(!policy.categories.is_empty());
        for (category, tier) in &policy.categories {
            for (driver, table) in [
                ("claude", &CLAUDE),
                ("codex", &CODEX),
                ("antigravity", &ANTIGRAVITY),
                ("cursor", &CURSOR),
                ("grok", &GROK),
            ] {
                assert_eq!(
                    route(driver, Some(category)),
                    Some(expect(table, tier)),
                    "{driver} / {category} -> {tier}"
                );
            }
        }
    }

    #[test]
    fn categories_route_by_tier() {
        let agent = |c| route("claude", c).map(|r| r.agent_model);
        assert_eq!(agent(Some("spike")).as_deref(), Some("opus"));
        assert_eq!(agent(Some(" Architecture ")).as_deref(), Some("opus"));
        assert_eq!(agent(Some("chore")).as_deref(), Some("sonnet"));
        let effort = |driver, c| route(driver, c).and_then(|r| r.effort);
        assert_eq!(effort("codex", Some("SPIKE")).as_deref(), Some("high"));
        assert_eq!(
            effort("antigravity", Some("audit")).as_deref(),
            Some("high")
        );
        assert_eq!(effort("codex", Some("chore")), None);
    }

    #[test]
    fn unknown_and_missing_categories_take_the_cheap_default_on_every_driver() {
        for (driver, table) in [
            ("claude", &CLAUDE),
            ("codex", &CODEX),
            ("antigravity", &ANTIGRAVITY),
            ("cursor", &CURSOR),
            ("grok", &GROK),
        ] {
            let want = Some(expect(table, "default"));
            assert_eq!(route(driver, Some("zzz")), want, "{driver}");
            assert_eq!(route(driver, Some("  ")), want, "{driver}");
            assert_eq!(route(driver, None), want, "{driver}");
        }
    }

    #[test]
    fn a_driver_without_an_entry_is_not_routed() {
        assert_eq!(route("stub", Some("spike")), None);
        assert_eq!(route("stub", None), None);
        assert_eq!(route("", None), None);
    }

    #[test]
    fn nothing_auto_routes_to_the_review_tier() {
        let policy = policy_or_panic();
        assert!(
            policy.categories.values().all(|tier| tier != "review"),
            "no category may reach the most expensive tier"
        );
        assert!(
            policy
                .categories
                .values()
                .all(|t| policy.tiers.contains_key(t))
        );
    }

    #[test]
    fn the_default_tier_asks_for_no_effort_of_its_own() {
        let policy = policy_or_panic();
        // The cheap tier asks for no effort of its own on any driver: escalation is the decision.
        let default = policy.tiers.get("default");
        assert!(default.is_some_and(|t| t.drivers.values().all(|d| d.effort.is_none())));
    }

    #[test]
    fn every_routed_model_and_effort_is_one_its_driver_lists() {
        let policy = policy_or_panic();
        let capabilities = ot_agents::Drivers::standard().capabilities();
        for (name, tier) in &policy.tiers {
            assert!(!tier.drivers.is_empty(), "tier {name} names no drivers");
            for (driver, own) in &tier.drivers {
                let Some(caps) = capabilities.iter().find(|c| &c.id == driver) else {
                    panic!("{name}: {driver} is not a registered driver");
                };
                assert!(
                    caps.models.iter().any(|m| m.id == own.agent_model),
                    "{name}/{driver}: {} is not a listed model",
                    own.agent_model
                );
                assert_eq!(own.agent_model, own.record_as, "{name}/{driver}");
                if let Some(effort) = &own.effort {
                    assert!(
                        caps.efforts.contains(effort),
                        "{name}/{driver}: {effort} is not a listed effort"
                    );
                }
            }
        }
    }
}
