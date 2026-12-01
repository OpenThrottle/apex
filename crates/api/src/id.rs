//! `id.resolve`: plans and tasks found by a full or partial id (plan e563d222).

use ot_domain::{IdRange, PlanId, TaskId, WorkStatus};
use serde::{Deserialize, Serialize};

/// How many matches `id.resolve` returns when the caller names no limit.
pub const ID_RESOLVE_DEFAULT: u32 = 8;
/// The most matches one `id.resolve` call returns.
pub const ID_RESOLVE_MAX: u32 = 50;

/// The match count `id.resolve` uses for a requested `limit`: the default when none is named,
/// otherwise clamped to `1..=ID_RESOLVE_MAX`.
#[must_use]
pub fn id_resolve_limit(limit: Option<u32>) -> u32 {
    limit.map_or(ID_RESOLVE_DEFAULT, |limit| limit.clamp(1, ID_RESOLVE_MAX))
}

/// A plan or task whose id matched, with the characters that matched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum IdMatch {
    #[serde(rename_all = "camelCase")]
    Plan {
        id: PlanId,
        title: String,
        status: WorkStatus,
        /// The matched chars of the lower-case hyphenated id.
        matched: IdRange,
    },
    #[serde(rename_all = "camelCase")]
    Task {
        id: TaskId,
        plan_id: PlanId,
        plan_title: String,
        title: String,
        status: WorkStatus,
        /// The matched chars of the lower-case hyphenated id.
        matched: IdRange,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_defaults_and_clamps() {
        assert_eq!(id_resolve_limit(None), 8);
        assert_eq!(id_resolve_limit(Some(0)), 1);
        assert_eq!(id_resolve_limit(Some(20)), 20);
        assert_eq!(id_resolve_limit(Some(500)), 50);
    }

    #[test]
    fn a_match_serializes_tagged_and_camel_cased() -> serde_json::Result<()> {
        let plan_id: PlanId = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8"
            .parse()
            .map_err(|_| serde::de::Error::custom("bad id"))?;
        let value = serde_json::to_value(IdMatch::Plan {
            id: plan_id,
            title: "t".into(),
            status: WorkStatus::Pending,
            matched: IdRange { start: 0, end: 4 },
        })?;
        assert_eq!(value["kind"], "plan");
        assert_eq!(value["matched"]["end"], 4);
        assert_eq!(value["status"], "PENDING");
        Ok(())
    }
}
