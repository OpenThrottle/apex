//! The `/` commands each agent CLI last reported per checkout (plan 01a29437), for the composer's
//! menu.

use ot_api::domain::{AgentCommand, ChatId, CheckoutId, UnixMillis};
use sqlx::SqliteConnection;

use crate::{Store, StoreError};

/// The list of `driver` in `checkout`, else the newest of its repository (a new worktree has none
/// of its own yet).
async fn commands_in(
    conn: &mut SqliteConnection,
    driver: &str,
    checkout: &str,
) -> Result<Vec<AgentCommand>, StoreError> {
    let commands = sqlx::query_scalar!(
        r#"SELECT commands AS "commands!: String" FROM agent_commands
         WHERE driver = ?1 AND (checkout_id = ?2
             OR repository_id = (SELECT repository_id FROM repository_checkouts WHERE id = ?2))
         ORDER BY checkout_id = ?2 DESC, updated_at DESC
         LIMIT 1"#,
        driver,
        checkout
    )
    .fetch_optional(conn)
    .await?;
    commands.map_or_else(
        || Ok(Vec::new()),
        |json| serde_json::from_str(&json).map_err(StoreError::corrupt),
    )
}

impl Store {
    /// Keep `commands` as the latest list of `chat`'s agent in `checkout`. A command reported
    /// with no description keeps the one already known: some runs learn only the names. A chat or
    /// checkout that is gone saves nothing.
    pub async fn save_agent_commands(
        &self,
        chat: ChatId,
        checkout: CheckoutId,
        commands: &[AgentCommand],
    ) -> Result<(), StoreError> {
        let now = UnixMillis::now().0;
        let chat = chat.to_string();
        let checkout = checkout.to_string();
        let mut tx = self.begin().await?;
        let Some(driver) = sqlx::query_scalar!("SELECT driver FROM chats WHERE id = ?1", chat)
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Ok(());
        };
        let known = commands_in(&mut tx, &driver, &checkout).await?;
        let mut commands = commands.to_vec();
        for command in commands.iter_mut().filter(|c| c.description.is_empty()) {
            if let Some(before) = known.iter().find(|before| before.name == command.name) {
                command.description.clone_from(&before.description);
            }
        }
        let json = serde_json::to_string(&commands).map_err(StoreError::corrupt)?;
        sqlx::query!(
            "INSERT INTO agent_commands (driver, checkout_id, repository_id, commands, updated_at)
             SELECT ?1, id, repository_id, ?3, ?4 FROM repository_checkouts WHERE id = ?2
             ON CONFLICT (driver, checkout_id)
             DO UPDATE SET commands = excluded.commands, updated_at = excluded.updated_at",
            driver,
            checkout,
            json,
            now
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The commands `driver` last reported in `checkout`, else in its repository; none when it
    /// never reported any.
    pub async fn agent_commands(
        &self,
        driver: &str,
        checkout: CheckoutId,
    ) -> Result<Vec<AgentCommand>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        commands_in(&mut conn, driver, &checkout.to_string()).await
    }
}
