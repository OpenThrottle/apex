//! What counts as a pasted plan or task id, and where a fragment sits inside the full id.
//!
//! The client and the daemon both ask [`IdQuery::parse`], so they agree on what is an id (plan e563d222).

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The fewest hex characters that count as an id fragment.
pub const ID_FRAGMENT_MIN: usize = 4;

/// A query that reads as an id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdQuery {
    /// All 32 hex characters: an exact lookup.
    Full(Uuid),
    /// 4 to 31 hex characters, lower-case, no dashes: matched anywhere in the id.
    Fragment(String),
}

/// A half-open range of characters (`start..end`, counted in chars) of a hyphenated id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdRange {
    pub start: u32,
    pub end: u32,
}

/// Strip a leading `label:` (any case), and the whitespace after the colon.
fn strip_label<'a>(text: &'a str, label: &str) -> Option<&'a str> {
    let head = text.get(..label.len())?;
    head.eq_ignore_ascii_case(label)
        .then(|| text[label.len()..].trim_start())
}

impl IdQuery {
    /// Read `text` as an id, or `None` when it is not one: not hex once a leading `Plan-Id:` or
    /// `Task-Id:` and the dashes are dropped, or under 4 characters, or over 32.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut text = text.trim();
        for label in ["Plan-Id:", "Task-Id:"] {
            if let Some(rest) = strip_label(text, label) {
                text = rest;
                break;
            }
        }
        let hex: String = text
            .chars()
            .filter(|c| *c != '-')
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if hex.len() < ID_FRAGMENT_MIN
            || hex.len() > 32
            || !hex.chars().all(|c| c.is_ascii_hexdigit())
        {
            return None;
        }
        if hex.len() == 32 {
            return Uuid::parse_str(&hex).ok().map(Self::Full);
        }
        Some(Self::Fragment(hex))
    }

    /// Where this query matches in `id`: the whole id for [`IdQuery::Full`], the first
    /// occurrence of the fragment otherwise. `None` when it does not match.
    #[must_use]
    pub fn range_in(&self, id: &Uuid) -> Option<IdRange> {
        match self {
            Self::Full(full) => (full == id).then_some(IdRange { start: 0, end: 36 }),
            Self::Fragment(fragment) => fragment_range(fragment, id),
        }
    }
}

/// The hyphenated position of the `hex`th hex digit: hyphens follow digits 8, 12, 16 and 20.
fn dashed_position(hex: usize) -> usize {
    hex + [8, 12, 16, 20].iter().filter(|dash| hex >= **dash).count()
}

/// The char range of the first occurrence of the lower-case hex `fragment` in the hyphenated
/// `id`. A fragment that spans a hyphen covers it.
#[must_use]
pub fn fragment_range(fragment: &str, id: &Uuid) -> Option<IdRange> {
    if fragment.is_empty() {
        return None;
    }
    let hex = id.simple().to_string();
    let start = hex.find(fragment)?;
    let end = start + fragment.len();
    Some(IdRange {
        start: u32::try_from(dashed_position(start)).ok()?,
        end: u32::try_from(dashed_position(end - 1) + 1).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8";

    fn fragment(text: &str) -> Option<String> {
        match IdQuery::parse(text)? {
            IdQuery::Fragment(hex) => Some(hex),
            IdQuery::Full(_) => None,
        }
    }

    #[test]
    fn a_dashed_full_id_is_full() {
        assert_eq!(
            IdQuery::parse(ID),
            Some(IdQuery::Full(Uuid::parse_str(ID).unwrap()))
        );
    }

    #[test]
    fn exactly_32_hex_chars_is_full_with_or_without_dashes() {
        let expected = IdQuery::Full(Uuid::parse_str(ID).unwrap());
        assert_eq!(
            IdQuery::parse("9be2c04627d74ba8bf99cb7f1dcb16d8"),
            Some(expected)
        );
    }

    #[test]
    fn whitespace_is_trimmed() {
        assert_eq!(fragment("  16d8 \n"), Some("16d8".to_owned()));
    }

    #[test]
    fn a_leading_label_is_dropped_in_any_case() {
        assert_eq!(fragment("Plan-Id: 9be2c046"), Some("9be2c046".to_owned()));
        assert_eq!(fragment("task-id:9be2c046"), Some("9be2c046".to_owned()));
        assert_eq!(fragment("TASK-ID:   9BE2"), Some("9be2".to_owned()));
        assert!(matches!(
            IdQuery::parse(&format!("Plan-Id: {ID}")),
            Some(IdQuery::Full(_))
        ));
    }

    #[test]
    fn dashes_and_case_are_ignored() {
        assert_eq!(fragment("9BE2-C046-27"), Some("9be2c04627".to_owned()));
    }

    #[test]
    fn non_hex_is_rejected() {
        assert_eq!(IdQuery::parse("9be2c04g"), None);
        assert_eq!(IdQuery::parse("hello world"), None);
        assert_eq!(IdQuery::parse("9be2 c046"), None);
        assert_eq!(IdQuery::parse("Plan-Id: nope"), None);
    }

    #[test]
    fn under_four_chars_is_rejected() {
        assert_eq!(IdQuery::parse("9be"), None);
        assert_eq!(IdQuery::parse(""), None);
        assert_eq!(IdQuery::parse("Plan-Id:"), None);
        assert_eq!(IdQuery::parse("9-b-e"), None);
        assert_eq!(fragment("9be2"), Some("9be2".to_owned()));
    }

    #[test]
    fn over_32_chars_is_rejected() {
        assert_eq!(IdQuery::parse(&format!("{ID}0")), None);
    }

    #[test]
    fn thirty_one_chars_is_a_fragment() {
        assert_eq!(
            fragment("9be2c04627d74ba8bf99cb7f1dcb16d"),
            Some("9be2c04627d74ba8bf99cb7f1dcb16d".to_owned())
        );
    }

    fn id() -> Uuid {
        Uuid::parse_str(ID).unwrap()
    }

    #[test]
    fn a_prefix_fragment_maps_to_the_start() {
        assert_eq!(
            fragment_range("9be2c0", &id()),
            Some(IdRange { start: 0, end: 6 })
        );
    }

    #[test]
    fn a_fragment_after_a_dash_skips_it() {
        // "27d7" is hex 8..12, dashed 9..13.
        assert_eq!(
            fragment_range("27d7", &id()),
            Some(IdRange { start: 9, end: 13 })
        );
    }

    #[test]
    fn a_fragment_across_a_dash_covers_it() {
        // "c04627" is hex 4..10: dashed 4..11 (the dash at 8 is inside).
        assert_eq!(
            fragment_range("c04627", &id()),
            Some(IdRange { start: 4, end: 11 })
        );
    }

    #[test]
    fn a_suffix_fragment_maps_to_the_end() {
        assert_eq!(
            fragment_range("16d8", &id()),
            Some(IdRange { start: 32, end: 36 })
        );
    }

    #[test]
    fn a_missing_fragment_has_no_range() {
        assert_eq!(fragment_range("ffff", &id()), None);
    }

    #[test]
    fn range_in_covers_full_ids() {
        let query = IdQuery::parse(ID).unwrap();
        assert_eq!(query.range_in(&id()), Some(IdRange { start: 0, end: 36 }));
        assert_eq!(query.range_in(&Uuid::nil()), None);
    }

    #[test]
    fn the_range_slices_the_dashed_id() {
        let text = id().hyphenated().to_string();
        let range = fragment_range("bf99cb7f", &id()).unwrap();
        assert_eq!(&text[range.start as usize..range.end as usize], "bf99-cb7f");
    }
}
