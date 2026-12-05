//! Skills hidden from agents, globally or per repository (OT plan 01a23a7f).
//!
//! A run hides what is hidden globally and not shown by its repository, plus what its repository
//! hides ([`ot_api::domain::hidden_skills`]). A skill with no row is shown.

use ot_api::domain::{
    HiddenSkill, RepositoryId, SkillName, SkillRepositoryOverride, SkillScope, SkillVisibility,
    UnixMillis, hidden_skills,
};
use sqlx::SqliteConnection;

use crate::events::{Change, record_change};
use crate::{Store, StoreError};

async fn visibility_in(conn: &mut SqliteConnection) -> Result<Vec<SkillVisibility>, StoreError> {
    let rows = sqlx::query!(
        r#"SELECT skill_name, repository_id, hidden AS "hidden: bool"
           FROM skill_visibility ORDER BY skill_name, repository_id IS NOT NULL, id"#
    )
    .fetch_all(conn)
    .await?;
    let mut skills: Vec<SkillVisibility> = Vec::new();
    for row in rows {
        let name: SkillName = row.skill_name.parse().map_err(StoreError::corrupt)?;
        if skills.last().is_none_or(|last| last.name != name) {
            skills.push(SkillVisibility {
                name,
                hidden_globally: false,
                repository_overrides: Vec::new(),
            });
        }
        let Some(skill) = skills.last_mut() else {
            continue;
        };
        match row.repository_id {
            None => skill.hidden_globally = row.hidden,
            Some(id) => skill.repository_overrides.push(SkillRepositoryOverride {
                repository_id: id.parse().map_err(StoreError::corrupt)?,
                hidden: row.hidden,
            }),
        }
    }
    Ok(skills)
}

impl Store {
    /// Every skill someone set the visibility of, by name, each with its repository overrides.
    pub async fn list_skill_visibility(&self) -> Result<Vec<SkillVisibility>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        visibility_in(&mut conn).await
    }

    /// Hide or show `name` for a scope, record a change event, and return every skill's
    /// visibility. Globally, `Some(true)` hides it and `Some(false)` or `None` shows it again. For
    /// a repository, `Some(hidden)` overrides the global setting there and `None` clears the
    /// override. A repository that does not exist is [`StoreError::NotFound`].
    pub async fn set_skill_hidden(
        &self,
        name: &SkillName,
        scope: SkillScope,
        hidden: Option<bool>,
    ) -> Result<Vec<SkillVisibility>, StoreError> {
        let now = UnixMillis::now();
        let skill = name.as_str();
        let repository = match scope {
            SkillScope::Global => None,
            SkillScope::Repository(id) => Some(id.to_string()),
        };
        let mut tx = self.begin().await?;
        if let Some(id) = &repository {
            let found = sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!: i64" FROM repositories WHERE id = ?1"#,
                id
            )
            .fetch_one(&mut *tx)
            .await?;
            if found == 0 {
                return Err(StoreError::NotFound("repository"));
            }
        }
        // A global row only ever says "hidden": shown is the absence of one.
        let hidden = match scope {
            SkillScope::Global => hidden.filter(|hidden| *hidden),
            SkillScope::Repository(_) => hidden,
        };
        match hidden {
            None => {
                sqlx::query!(
                    "DELETE FROM skill_visibility WHERE skill_name = ?1 AND repository_id IS ?2",
                    skill,
                    repository,
                )
                .execute(&mut *tx)
                .await?;
            }
            Some(hidden) => {
                let updated = sqlx::query!(
                    "UPDATE skill_visibility SET hidden = ?3, updated_at = ?4
                     WHERE skill_name = ?1 AND repository_id IS ?2",
                    skill,
                    repository,
                    hidden,
                    now.0,
                )
                .execute(&mut *tx)
                .await?;
                if updated.rows_affected() == 0 {
                    sqlx::query!(
                        "INSERT INTO skill_visibility (skill_name, repository_id, hidden, updated_at)
                         VALUES (?1, ?2, ?3, ?4)",
                        skill,
                        repository,
                        hidden,
                        now.0,
                    )
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }
        let event = record_change(&mut tx, Change::SkillsChanged, now).await?;
        let skills = visibility_in(&mut tx).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(skills)
    }

    /// The skills a run in `repository_id` hides, by name. `None` (a checkout no repository is
    /// registered for) gets the global list only.
    pub async fn resolve_hidden_skills(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> Result<Vec<HiddenSkill>, StoreError> {
        Ok(hidden_skills(
            &self.list_skill_visibility().await?,
            repository_id,
        ))
    }
}
