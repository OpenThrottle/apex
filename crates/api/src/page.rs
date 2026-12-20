//! Keyset paging: the opaque cursor a list hands back, and the page that carries it.

use std::fmt::Display;
use std::str::FromStr;

use ot_domain::{PlanListItem, UnixMillis, WorkStatus};
use serde::{Deserialize, Serialize};

use crate::ApiError;
use crate::pairing::to_hex;

/// How many plans `plan.page` returns when the caller names no limit.
pub const PLAN_PAGE_DEFAULT: u32 = 100;
/// The most plans one `plan.page` call returns.
pub const PLAN_PAGE_MAX: u32 = 500;

/// The page size `plan.page` uses for a requested `limit`: the default when none is named,
/// otherwise clamped to `1..=PLAN_PAGE_MAX`.
#[must_use]
pub fn plan_page_limit(limit: Option<u32>) -> u32 {
    limit.map_or(PLAN_PAGE_DEFAULT, |limit| limit.clamp(1, PLAN_PAGE_MAX))
}

/// How many decisions `worktrees.cleanupLog` returns when the caller names no limit.
pub const CLEANUP_LOG_DEFAULT: u32 = 50;
/// The most decisions one `worktrees.cleanupLog` call returns.
pub const CLEANUP_LOG_MAX: u32 = 200;

/// The page size `worktrees.cleanupLog` uses for a requested `limit`: the default when none is
/// named, otherwise clamped to `1..=CLEANUP_LOG_MAX`.
#[must_use]
pub fn cleanup_log_limit(limit: Option<u32>) -> u32 {
    limit.map_or(CLEANUP_LOG_DEFAULT, |limit| limit.clamp(1, CLEANUP_LOG_MAX))
}

/// Where the next page starts. Opaque to clients: they pass back exactly what a page gave them.
/// It holds the last row's sort key, `(created_at, id)`, hex-encoded.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Cursor(String);

impl Cursor {
    /// The cursor for the page after the row keyed `(at, id)`.
    #[must_use]
    pub fn new(at: UnixMillis, id: impl Display) -> Self {
        Self(to_hex(format!("{}:{id}", at.0).as_bytes()))
    }

    /// The row key this cursor holds. A cursor no page produced is [`ApiError::Invalid`].
    pub fn decode<Id: FromStr>(&self) -> Result<(UnixMillis, Id), ApiError> {
        let malformed = || {
            ApiError::Invalid(
                "that page cursor is malformed: pass back a page's `next` as it came".to_owned(),
            )
        };
        let text =
            String::from_utf8(from_hex(&self.0).ok_or_else(malformed)?).map_err(|_| malformed())?;
        let (at, id) = text.split_once(':').ok_or_else(malformed)?;
        let at = at.parse().map_err(|_| malformed())?;
        let id = id.parse().map_err(|_| malformed())?;
        Ok((UnixMillis(at), id))
    }
}

impl Cursor {
    /// The cursor for the plan page after the row keyed `(title, id)`, for a page sorted by title.
    #[must_use]
    pub fn for_title(title: &str, id: impl Display) -> Self {
        Self(to_hex(format!("{id}:{title}").as_bytes()))
    }

    /// The `(title, id)` this title cursor holds. A cursor no title-sorted page produced (a
    /// time-sorted one included) is [`ApiError::Invalid`].
    pub fn decode_title<Id: FromStr>(&self) -> Result<(String, Id), ApiError> {
        let malformed = || {
            ApiError::Invalid(
                "that page cursor is malformed: pass back a page's `next` as it came".to_owned(),
            )
        };
        let text =
            String::from_utf8(from_hex(&self.0).ok_or_else(malformed)?).map_err(|_| malformed())?;
        let (id, title) = text.split_once(':').ok_or_else(malformed)?;
        let id = id.parse().map_err(|_| malformed())?;
        Ok((title.to_owned(), id))
    }
}

impl Cursor {
    /// The cursor for the chat list page after the row keyed `(pinned, at, id)`. What `at` is
    /// depends on the list: the later of `updated_at` and `woke_at` in the active one, the wake
    /// time in the snoozed one, `settled_at` in the settled one.
    #[must_use]
    pub fn for_chat(pinned: bool, at: UnixMillis, id: impl Display) -> Self {
        Self(to_hex(
            format!("{}:{}:{id}", u8::from(pinned), at.0).as_bytes(),
        ))
    }

    /// The `(pinned, at, id)` this chat list cursor holds. A cursor no page produced is
    /// [`ApiError::Invalid`].
    pub fn decode_chat<Id: FromStr>(&self) -> Result<(bool, UnixMillis, Id), ApiError> {
        let malformed = || {
            ApiError::Invalid(
                "that page cursor is malformed: pass back a page's `next` as it came".to_owned(),
            )
        };
        let text =
            String::from_utf8(from_hex(&self.0).ok_or_else(malformed)?).map_err(|_| malformed())?;
        let mut parts = text.splitn(3, ':');
        let pinned = match parts.next() {
            Some("0") => false,
            Some("1") => true,
            _ => return Err(malformed()),
        };
        let at = parts
            .next()
            .and_then(|at| at.parse().ok())
            .ok_or_else(malformed)?;
        let id = parts
            .next()
            .and_then(|id| id.parse().ok())
            .ok_or_else(malformed)?;
        Ok((pinned, UnixMillis(at), id))
    }
}

impl Cursor {
    /// The cursor for the chat list page after the row keyed `(pinned, title, id)`, for a page
    /// sorted by title.
    #[must_use]
    pub fn for_chat_title(pinned: bool, title: &str, id: impl Display) -> Self {
        Self(to_hex(
            format!("{}:{id}:{title}", u8::from(pinned)).as_bytes(),
        ))
    }

    /// The `(pinned, title, id)` this title cursor holds. A cursor no title-sorted chat page
    /// produced is [`ApiError::Invalid`].
    pub fn decode_chat_title<Id: FromStr>(&self) -> Result<(bool, String, Id), ApiError> {
        let malformed = || {
            ApiError::Invalid(
                "that page cursor is malformed: pass back a page's `next` as it came".to_owned(),
            )
        };
        let text =
            String::from_utf8(from_hex(&self.0).ok_or_else(malformed)?).map_err(|_| malformed())?;
        let mut parts = text.splitn(3, ':');
        let pinned = match parts.next() {
            Some("0") => false,
            Some("1") => true,
            _ => return Err(malformed()),
        };
        let id = parts
            .next()
            .and_then(|id| id.parse().ok())
            .ok_or_else(malformed)?;
        let title = parts.next().ok_or_else(malformed)?.to_owned();
        Ok((pinned, title, id))
    }
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// One page of a list, and the cursor of the page after it (`None` on the last page).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next: Option<Cursor>,
}

/// What `plan.page` returns: a page of plans, each with its tasks' statuses, and how many plans
/// match the project and title filter in each status (whatever the status filter), for the filter
/// chips.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanPage {
    pub page: Page<PlanListItem>,
    pub counts: Vec<(WorkStatus, u32)>,
}

#[cfg(test)]
mod tests {
    use ot_domain::PlanId;

    use super::*;

    #[test]
    fn a_cursor_round_trips_its_key() -> Result<(), ApiError> {
        let id = PlanId::new_v7();
        let cursor = Cursor::new(UnixMillis(1_764_000_000_123), id);
        assert_eq!(
            cursor.decode::<PlanId>()?,
            (UnixMillis(1_764_000_000_123), id)
        );
        Ok(())
    }

    #[test]
    fn a_chat_cursor_round_trips_and_is_not_a_plan_cursor() -> Result<(), ApiError> {
        let id = ot_domain::ChatId::new_v7();
        let cursor = Cursor::for_chat(true, UnixMillis(42), id);
        assert_eq!(
            cursor.decode_chat::<ot_domain::ChatId>()?,
            (true, UnixMillis(42), id)
        );
        let plan = Cursor::new(UnixMillis(42), PlanId::new_v7());
        assert!(plan.decode_chat::<ot_domain::ChatId>().is_err());
        Ok(())
    }

    #[test]
    fn a_title_cursor_keeps_colons_and_is_not_a_time_cursor() -> Result<(), ApiError> {
        let id = PlanId::new_v7();
        let cursor = Cursor::for_title("fix: a:b", id);
        assert_eq!(
            cursor.decode_title::<PlanId>()?,
            ("fix: a:b".to_owned(), id)
        );
        assert!(cursor.decode::<PlanId>().is_err());
        assert!(
            Cursor::new(UnixMillis(7), id)
                .decode_title::<PlanId>()
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn a_malformed_cursor_is_invalid() {
        for text in [
            "",
            "zz",
            "abc",
            &to_hex(b"no-colon"),
            &to_hex(b"12:not-a-uuid"),
        ] {
            let cursor = Cursor(text.to_owned());
            assert!(
                matches!(cursor.decode::<PlanId>(), Err(ApiError::Invalid(_))),
                "{text:?}"
            );
        }
    }

    #[test]
    fn the_limit_defaults_and_clamps() {
        assert_eq!(plan_page_limit(None), PLAN_PAGE_DEFAULT);
        assert_eq!(plan_page_limit(Some(0)), 1);
        assert_eq!(plan_page_limit(Some(10_000)), PLAN_PAGE_MAX);
        assert_eq!(plan_page_limit(Some(42)), 42);
    }

    #[test]
    fn the_cleanup_log_limit_defaults_and_clamps() {
        assert_eq!(cleanup_log_limit(None), CLEANUP_LOG_DEFAULT);
        assert_eq!(cleanup_log_limit(Some(0)), 1);
        assert_eq!(cleanup_log_limit(Some(10_000)), CLEANUP_LOG_MAX);
        assert_eq!(cleanup_log_limit(Some(7)), 7);
    }
}
