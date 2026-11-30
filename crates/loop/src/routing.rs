//! Per-task model routing: a task's category picks a tier, a tier picks a model.
//!
//! The policy is `skills/ot-loop/references/model-routing.json`, the single source of truth shared
//! with the interactive loop; it is compiled in. A category the policy does not list (or none at
//! all) gets its `default` tier, deliberately the cheap one.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;

const POLICY: &str = include_str!("../../../skills/ot-loop/references/model-routing.json");

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tier {
    /// The alias the agent CLI accepts.
    agent_model: String,
    /// The model id recorded on the work session.
    record_as: String,
}

#[derive(Debug, Deserialize)]
struct Policy {
    tiers: BTreeMap<String, Tier>,
    categories: BTreeMap<String, String>,
}

/// The model a task is routed to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Route {
    /// What the driver is asked to run (`sonnet`, `opus`).
    pub(crate) agent_model: String,
    /// What the work session records.
    pub(crate) record_as: String,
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

/// The route for a task of `category`; `None` only if the compiled-in policy is unusable.
pub(crate) fn route(category: Option<&str>) -> Option<Route> {
    let policy = policy()?;
    let tier_name = category
        .map(|c| c.trim().to_ascii_lowercase())
        .and_then(|c| policy.categories.get(&c))
        .map_or("default", String::as_str);
    let tier = policy.tiers.get(tier_name)?;
    Some(Route {
        agent_model: tier.agent_model.clone(),
        record_as: tier.record_as.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(category: Option<&str>) -> Option<String> {
        route(category).map(|r| r.agent_model)
    }

    #[test]
    fn categories_route_by_tier() {
        assert_eq!(agent(Some("spike")).as_deref(), Some("opus"));
        assert_eq!(agent(Some(" Architecture ")).as_deref(), Some("opus"));
        assert_eq!(agent(Some("chore")).as_deref(), Some("sonnet"));
        assert_eq!(
            route(Some("spike")).map(|r| r.record_as).as_deref(),
            Some("claude-opus-5-5")
        );
    }

    #[test]
    fn unknown_and_missing_categories_take_the_cheap_default() {
        assert_eq!(agent(Some("zzz")).as_deref(), Some("sonnet"));
        assert_eq!(agent(None).as_deref(), Some("sonnet"));
    }

    #[test]
    fn nothing_auto_routes_to_the_review_tier() {
        let Some(policy) = policy() else {
            panic!("the policy must parse");
        };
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
}
