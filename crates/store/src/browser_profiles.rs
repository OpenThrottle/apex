//! Browser profiles (migration 0101, plan 01a27bad-f70c): a name, a folder override and which one
//! is the default. Nothing about what is inside a profile's folder is kept here.
//!
//! The migration made the folder that was already in use (`browser.location`) the **Default**
//! profile, marked `original`, so nothing moved. There is always exactly one default: setting one
//! clears the other in the same transaction, and the default cannot be deleted.

use ot_api::BrowserProfileRecord;
use ot_api::domain::{BrowserProfileId, ChatId, UnixMillis, check_location};

use crate::chats::finish_chat_update;
use crate::{Store, StoreError};

struct ProfileRow {
    id: String,
    name: String,
    folder: Option<String>,
    is_default: i64,
    original: i64,
}

impl TryFrom<ProfileRow> for BrowserProfileRecord {
    type Error = StoreError;

    fn try_from(row: ProfileRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            name: row.name,
            folder: row.folder,
            is_default: row.is_default != 0,
            original: row.original != 0,
        })
    }
}

/// The name trimmed; refused when empty.
fn check_name(name: &str) -> Result<String, StoreError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(StoreError::Invalid(
            "a browser profile needs a name".to_owned(),
        ));
    }
    Ok(name.to_owned())
}

async fn profile_in(
    conn: &mut sqlx::SqliteConnection,
    id: &str,
) -> Result<BrowserProfileRecord, StoreError> {
    sqlx::query_as!(
        ProfileRow,
        r#"SELECT id AS "id!", name AS "name!", folder, is_default AS "is_default!",
                  original AS "original!"
           FROM browser_profiles WHERE id = ?1"#,
        id,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(StoreError::NotFound("browser profile"))?
    .try_into()
}

/// Refuse a name another profile than `except` already has, ignoring case.
async fn name_free(
    conn: &mut sqlx::SqliteConnection,
    name: &str,
    except: &str,
) -> Result<(), StoreError> {
    let taken = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM browser_profiles
                          WHERE lower(name) = lower(?1) AND id <> ?2) AS "taken!: bool""#,
        name,
        except,
    )
    .fetch_one(conn)
    .await?;
    if taken {
        return Err(StoreError::Invalid(format!(
            "there is already a browser profile named {name:?}"
        )));
    }
    Ok(())
}

impl Store {
    /// Every profile, oldest first (the original one first).
    pub async fn browser_profiles(&self) -> Result<Vec<BrowserProfileRecord>, StoreError> {
        sqlx::query_as!(
            ProfileRow,
            r#"SELECT id AS "id!", name AS "name!", folder, is_default AS "is_default!",
                      original AS "original!"
               FROM browser_profiles ORDER BY original DESC, created_at, id"#,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(BrowserProfileRecord::try_from)
        .collect()
    }

    /// One profile. `NotFound("browser profile")` when there is none with that id.
    pub async fn browser_profile(
        &self,
        id: BrowserProfileId,
    ) -> Result<BrowserProfileRecord, StoreError> {
        let mut conn = self.pool.acquire().await?;
        profile_in(&mut conn, &id.to_string()).await
    }

    /// The default profile. Corrupt when there is none, which the migration and every write here
    /// rule out.
    pub async fn default_browser_profile(&self) -> Result<BrowserProfileRecord, StoreError> {
        sqlx::query_as!(
            ProfileRow,
            r#"SELECT id AS "id!", name AS "name!", folder, is_default AS "is_default!",
                      original AS "original!"
               FROM browser_profiles WHERE is_default = 1"#,
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::Corrupt("no default browser profile".to_owned()))?
        .try_into()
    }

    /// Add a profile, not the default. `folder` is an override, absolute or under `~`; `None` uses
    /// the profile's default folder. `Invalid` for an empty or taken name or a bad folder.
    pub async fn create_browser_profile(
        &self,
        name: &str,
        folder: Option<&str>,
    ) -> Result<BrowserProfileRecord, StoreError> {
        let name = check_name(name)?;
        let folder = folder
            .map(str::trim)
            .filter(|folder| !folder.is_empty())
            .map(|folder| {
                check_location(folder).map_err(|_| {
                    StoreError::Invalid(format!(
                        "a browser profile's folder must be absolute or under ~: {folder:?}"
                    ))
                })
            })
            .transpose()?;
        let id = BrowserProfileId::new_v7().to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        name_free(&mut tx, &name, &id).await?;
        sqlx::query!(
            "INSERT INTO browser_profiles (id, name, folder, is_default, original, created_at, updated_at)
             VALUES (?1, ?2, ?3, 0, 0, ?4, ?4)",
            id,
            name,
            folder,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let profile = profile_in(&mut tx, &id).await?;
        tx.commit().await?;
        Ok(profile)
    }

    /// Rename a profile. `Invalid` for an empty name or one another profile has.
    pub async fn rename_browser_profile(
        &self,
        id: BrowserProfileId,
        name: &str,
    ) -> Result<BrowserProfileRecord, StoreError> {
        let name = check_name(name)?;
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        profile_in(&mut tx, &id).await?;
        name_free(&mut tx, &name, &id).await?;
        sqlx::query!(
            "UPDATE browser_profiles SET name = ?2, updated_at = ?3 WHERE id = ?1",
            id,
            name,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let profile = profile_in(&mut tx, &id).await?;
        tx.commit().await?;
        Ok(profile)
    }

    /// Make a profile the default, and the previous default an ordinary one.
    pub async fn set_default_browser_profile(
        &self,
        id: BrowserProfileId,
    ) -> Result<BrowserProfileRecord, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let profile = profile_in(&mut tx, &id).await?;
        if profile.is_default {
            return Ok(profile);
        }
        // Clear first: the partial unique index allows one default at any moment.
        sqlx::query!(
            "UPDATE browser_profiles SET is_default = 0, updated_at = ?1 WHERE is_default = 1",
            now,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE browser_profiles SET is_default = 1, updated_at = ?2 WHERE id = ?1",
            id,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let profile = profile_in(&mut tx, &id).await?;
        tx.commit().await?;
        Ok(profile)
    }

    /// Forget a profile; threads that picked it go back to the default. `Invalid` for the default
    /// profile. Removing its folder is the caller's, before this.
    pub async fn delete_browser_profile(&self, id: BrowserProfileId) -> Result<(), StoreError> {
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let profile = profile_in(&mut tx, &id).await?;
        if profile.is_default {
            return Err(StoreError::Invalid(
                "the default browser profile cannot be deleted: make another one the default first"
                    .to_owned(),
            ));
        }
        // `ON DELETE SET NULL` puts its threads back on the default; `updated_at` stays.
        sqlx::query!("DELETE FROM browser_profiles WHERE id = ?1", id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Pick the profile a thread's browser uses; `None` uses the default. Leaves `updated_at`
    /// alone. `NotFound("browser profile")` for a profile that does not exist.
    pub async fn set_chat_browser_profile(
        &self,
        id: ChatId,
        profile: Option<BrowserProfileId>,
    ) -> Result<ot_api::domain::Chat, StoreError> {
        let id = id.to_string();
        let profile = profile.map(|profile| profile.to_string());
        let mut conn = self.pool.acquire().await?;
        if let Some(profile) = &profile {
            profile_in(&mut conn, profile).await?;
        }
        let changed = sqlx::query!(
            "UPDATE chats SET browser_profile_id = ?2 WHERE id = ?1",
            id,
            profile,
        )
        .execute(&mut *conn)
        .await
        .map_err(|err| StoreError::or_missing(err, "browser profile"))?
        .rows_affected();
        let chat = finish_chat_update(&mut conn, &id, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }
}
