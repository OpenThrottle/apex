//! `id.resolve`: plans and tasks found by a full or partial id (plan e563d222).

use std::collections::HashSet;

use ot_domain::{IdRange, PlanId, TaskId, WorkStatus};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ApiError;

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

/// The most distinct ids one `item.resolve` call takes.
pub const ITEM_RESOLVE_MAX: usize = 200;

/// The ids `item.resolve` looks up: `ids` with duplicates dropped (first occurrence wins, order
/// kept). More than [`ITEM_RESOLVE_MAX`] distinct ids is [`ApiError::Invalid`].
pub fn item_resolve_ids(ids: Vec<Uuid>) -> Result<Vec<Uuid>, ApiError> {
    let mut seen = HashSet::with_capacity(ids.len().min(ITEM_RESOLVE_MAX + 1));
    let distinct: Vec<Uuid> = ids.into_iter().filter(|id| seen.insert(*id)).collect();
    if distinct.len() > ITEM_RESOLVE_MAX {
        return Err(ApiError::Invalid(format!(
            "`ids` holds {} distinct ids; at most {ITEM_RESOLVE_MAX} per call",
            distinct.len()
        )));
    }
    Ok(distinct)
}

/// What an id given to `item.resolve` names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedItem {
    pub id: Uuid,
    #[serde(flatten)]
    pub kind: ResolvedKind,
}

/// A plan, or a task with the plan it belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ResolvedKind {
    #[serde(rename_all = "camelCase")]
    Plan { title: String, status: WorkStatus },
    #[serde(rename_all = "camelCase")]
    Task {
        plan_id: PlanId,
        title: String,
        status: WorkStatus,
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
    fn item_ids_dedupe_in_order_and_are_capped() {
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        assert_eq!(item_resolve_ids(vec![b, a, b, a]).ok(), Some(vec![b, a]));
        assert_eq!(item_resolve_ids(Vec::new()).ok(), Some(Vec::new()));
        // Duplicates do not count toward the cap.
        let full: Vec<Uuid> = (0..ITEM_RESOLVE_MAX).map(|_| Uuid::now_v7()).collect();
        let doubled = [full.clone(), full.clone()].concat();
        assert_eq!(
            item_resolve_ids(doubled).ok().map(|v| v.len()),
            Some(ITEM_RESOLVE_MAX)
        );
        let over: Vec<Uuid> = (0..=ITEM_RESOLVE_MAX).map(|_| Uuid::now_v7()).collect();
        assert!(matches!(item_resolve_ids(over), Err(ApiError::Invalid(_))));
    }

    #[test]
    fn a_resolved_item_serializes_flat_tagged_and_camel_cased() -> serde_json::Result<()> {
        let id: Uuid = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8"
            .parse()
            .map_err(|_| serde::de::Error::custom("bad id"))?;
        let item = ResolvedItem {
            id,
            kind: ResolvedKind::Task {
                plan_id: PlanId::from(id),
                title: "t".into(),
                status: WorkStatus::Pending,
            },
        };
        let value = serde_json::to_value(&item)?;
        assert_eq!(
            value,
            serde_json::json!({
                "id": id, "kind": "task", "planId": id, "title": "t", "status": "PENDING",
            })
        );
        assert_eq!(serde_json::from_value::<ResolvedItem>(value)?, item);
        Ok(())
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
