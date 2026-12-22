//! What a chat is found by besides its title (OT plan 01a29ab9, decision 4): the branches of its
//! targets, its pull requests and its projects' names (`chat_find_terms`, migration 0130).

use std::collections::HashMap;

use ot_api::domain::ChatFindFields;

use crate::{Store, StoreError};

impl Store {
    /// The branches, pull requests and project names of each of `chat_ids`, keyed by chat id. A
    /// chat with none of them is left out.
    pub async fn chat_find_fields(
        &self,
        chat_ids: &[String],
    ) -> Result<HashMap<String, ChatFindFields>, StoreError> {
        let mut fields: HashMap<String, ChatFindFields> = HashMap::new();
        if chat_ids.is_empty() {
            return Ok(fields);
        }
        let ids = serde_json::to_string(chat_ids).map_err(StoreError::corrupt)?;
        let mut conn = self.pool.acquire().await?;
        let rows = sqlx::query!(
            r#"SELECT chat_id AS "chat_id!: String", field AS "field!: String",
                      term AS "term!: String"
               FROM chat_find_terms
               WHERE chat_id IN (SELECT value FROM json_each(?1))
                 AND field IN ('branch', 'project')
               ORDER BY chat_id, field, term COLLATE NOCASE"#,
            ids,
        )
        .fetch_all(&mut *conn)
        .await?;
        for row in rows {
            let entry = fields.entry(row.chat_id).or_default();
            let list = if row.field == "branch" {
                &mut entry.branches
            } else {
                &mut entry.projects
            };
            if !list.contains(&row.term) {
                list.push(row.term);
            }
        }
        for (chat_id, pull_request) in
            crate::chat_pull_requests::pull_requests_of(&mut conn, &ids).await?
        {
            fields
                .entry(chat_id)
                .or_default()
                .pull_requests
                .push(pull_request);
        }
        Ok(fields)
    }
}
