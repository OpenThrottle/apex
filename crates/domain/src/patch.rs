//! A three-state field for partial updates.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// What a partial update does to one nullable field.
///
/// On the wire an absent field is [`Keep`](Self::Keep), JSON `null` is [`Clear`](Self::Clear) and
/// any other value is [`Set`](Self::Set). A struct field of this type needs
/// `#[serde(default, skip_serializing_if = "Patch::is_keep")]`: `default` makes an absent field
/// `Keep`, and `skip_serializing_if` leaves `Keep` out again (serialising it as `null` would
/// turn it into `Clear` on the way back).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Patch<T> {
    /// Leave the field as it is.
    Keep,
    /// Set the field to NULL.
    Clear,
    /// Set the field to this value.
    Set(T),
}

// Not derived: a derive would demand `T: Default`, which `Keep` does not need.
#[allow(clippy::derivable_impls)]
impl<T> Default for Patch<T> {
    fn default() -> Self {
        Self::Keep
    }
}

impl<T> Patch<T> {
    /// Whether the field is left alone; the `skip_serializing_if` predicate.
    #[must_use]
    pub const fn is_keep(&self) -> bool {
        matches!(self, Self::Keep)
    }

    /// Split into "write this column?" and the value to write (`None` writes NULL), the shape of
    /// a `CASE WHEN ?flag THEN ?value ELSE col END` update.
    #[must_use]
    pub fn into_parts(self) -> (bool, Option<T>) {
        match self {
            Self::Keep => (false, None),
            Self::Clear => (true, None),
            Self::Set(value) => (true, Some(value)),
        }
    }
}

impl<T> From<T> for Patch<T> {
    fn from(value: T) -> Self {
        Self::Set(value)
    }
}

impl<T: Serialize> Serialize for Patch<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            // Only reached when the field was not skipped; `null` is the closest honest answer.
            Self::Keep | Self::Clear => serializer.serialize_none(),
            Self::Set(value) => serializer.serialize_some(value),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Option::<T>::deserialize(deserializer)?.map_or(Self::Clear, Self::Set))
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};

    use super::Patch;

    #[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    struct Probe {
        #[serde(default, skip_serializing_if = "Patch::is_keep")]
        note: Patch<String>,
    }

    #[test]
    fn absent_is_keep_null_is_clear_a_value_is_set() -> Result<(), serde_json::Error> {
        assert_eq!(serde_json::from_str::<Probe>("{}")?.note, Patch::Keep);
        assert_eq!(
            serde_json::from_str::<Probe>(r#"{"note":null}"#)?.note,
            Patch::Clear
        );
        assert_eq!(
            serde_json::from_str::<Probe>(r#"{"note":"hi"}"#)?.note,
            Patch::Set("hi".to_owned())
        );
        Ok(())
    }

    #[test]
    fn every_state_round_trips() -> Result<(), serde_json::Error> {
        for note in [Patch::Keep, Patch::Clear, Patch::Set("x".to_owned())] {
            let probe = Probe { note };
            let json = serde_json::to_string(&probe)?;
            assert_eq!(serde_json::from_str::<Probe>(&json)?, probe, "{json}");
        }
        Ok(())
    }

    #[test]
    fn keep_is_omitted_on_the_wire() -> Result<(), serde_json::Error> {
        assert_eq!(serde_json::to_string(&Probe::default())?, "{}");
        assert_eq!(
            serde_json::to_string(&Probe { note: Patch::Clear })?,
            r#"{"note":null}"#
        );
        Ok(())
    }

    #[test]
    fn into_parts_matches_the_sql_flag_and_value() {
        assert_eq!(Patch::<i32>::Keep.into_parts(), (false, None));
        assert_eq!(Patch::<i32>::Clear.into_parts(), (true, None));
        assert_eq!(Patch::Set(3).into_parts(), (true, Some(3)));
    }
}
