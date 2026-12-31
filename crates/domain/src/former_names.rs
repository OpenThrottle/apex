//! Wire fields renamed from schedule to automation (plan 73054dd5) in answers a client from before
//! the rename still reads, because the method that gives them kept its name (`commandRuns.*`,
//! `webhookRelay.get`). They are sent under both names and read under either:
//!
//! ```ignore
//! #[serde(flatten, with = "ot_domain::former_names::automation_id")]
//! pub automation_id: AutomationId,
//! ```

/// `automationId`, also sent as `scheduleId`.
pub mod automation_id {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

    use crate::AutomationId;

    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Both {
        automation_id: Option<AutomationId>,
        schedule_id: Option<AutomationId>,
    }

    /// # Errors
    /// What the serializer fails with.
    pub fn serialize<S: Serializer>(id: &AutomationId, to: S) -> Result<S::Ok, S::Error> {
        Both {
            automation_id: Some(*id),
            schedule_id: Some(*id),
        }
        .serialize(to)
    }

    /// # Errors
    /// Neither name is there, or it holds no id.
    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<AutomationId, D::Error> {
        let both = Both::deserialize(from)?;
        both.automation_id
            .or(both.schedule_id)
            .ok_or_else(|| D::Error::missing_field("automationId"))
    }
}

/// `automationName`, also sent as `scheduleName`.
pub mod automation_name {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Sent<'a> {
        automation_name: &'a str,
        schedule_name: &'a str,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Read {
        automation_name: Option<String>,
        schedule_name: Option<String>,
    }

    /// # Errors
    /// What the serializer fails with.
    pub fn serialize<S: Serializer>(name: &str, to: S) -> Result<S::Ok, S::Error> {
        Sent {
            automation_name: name,
            schedule_name: name,
        }
        .serialize(to)
    }

    /// # Errors
    /// Neither name is there.
    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<String, D::Error> {
        let read = Read::deserialize(from)?;
        read.automation_name
            .or(read.schedule_name)
            .ok_or_else(|| D::Error::missing_field("automationName"))
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};
    use serde_json::json;

    use crate::AutomationId;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Row {
        at: i64,
        #[serde(flatten, with = "super::automation_id")]
        automation_id: AutomationId,
        #[serde(flatten, with = "super::automation_name")]
        automation_name: String,
    }

    #[test]
    fn both_names_are_sent_and_either_is_read() -> Result<(), serde_json::Error> {
        let id = AutomationId::new_v7();
        let row = Row {
            at: 5,
            automation_id: id,
            automation_name: "Nightly".to_owned(),
        };
        let sent = serde_json::to_value(&row)?;
        assert_eq!(
            sent,
            json!({
                "at": 5, "automationId": id, "scheduleId": id,
                "automationName": "Nightly", "scheduleName": "Nightly",
            })
        );
        assert_eq!(serde_json::from_value::<Row>(sent)?, row);
        for (id_key, name_key) in [
            ("automationId", "automationName"),
            ("scheduleId", "scheduleName"),
        ] {
            let one = json!({ "at": 5, id_key: id, name_key: "Nightly" });
            assert_eq!(serde_json::from_value::<Row>(one)?, row);
        }
        assert!(serde_json::from_value::<Row>(json!({ "at": 5 })).is_err());
        Ok(())
    }
}
