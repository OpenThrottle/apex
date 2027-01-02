//! `usage.sources.*` (plan 01a2d21c): the user's HTTP quota sources, asked beside the agents' CLIs in
//! [`crate::usage_limits`] and under the same rules. [`crate::usage_source_fetch`] does the asking.
//!
//! A token is in the secret store under a ref of its own, new for every token saved. The row that
//! names the ref also names the URL, so a token can never be read for an address it was not saved with.

use std::fmt::Write as _;

use ot_agents::SecretValue;
use ot_agents::secrets::{self, SecretError};
use ot_api::domain::secret_reference::{check_reference, credential_hint, is_reference};
use ot_api::domain::{
    AccountLimits, LimitsGap, SourceAccount, UnixMillis, UsageSource, UsageSourceId, UsageSourceRef,
};
use ot_api::{ApiError, UsageLimits, UsageSourceDraft, UsageSourceTest, Uuid};
use ot_store::{StoreError, UsageSourceRow};
use sha2::{Digest as _, Sha256};
use url::Url;

use crate::Service;
use crate::usage_limits::due;
use crate::usage_source_fetch::{Fetcher, SourceError, check_url};

/// Every source's token ref starts with it.
pub(crate) const REF_PREFIX: &str = "usage-source/";

const MAX_LABEL: usize = 100;
const MAX_TOKEN: usize = 16 * 1024;

/// What a source's reads are kept under, which no agent is called.
pub(crate) fn source_key(id: UsageSourceId) -> String {
    format!("source:{id}")
}

fn failed(err: StoreError) -> ApiError {
    match err {
        StoreError::NotFound(what) => ApiError::NotFound(what.to_owned()),
        err => {
            tracing::error!(%err, "a usage source could not be read or stored");
            ApiError::Internal(err.to_string())
        }
    }
}

fn secret_failed(err: SecretError) -> ApiError {
    match err {
        SecretError::Store(_) => ApiError::Internal(err.to_string()),
        _ => ApiError::Invalid(err.to_string()),
    }
}

/// What a draft says of the token.
enum TokenChange {
    Keep,
    Delete,
    Save(SecretValue),
}

/// A draft that can be used.
struct Checked {
    label: String,
    url: Url,
    token: TokenChange,
}

fn check_draft(draft: UsageSourceDraft) -> Result<Checked, ApiError> {
    let label = draft.label.trim().to_owned();
    if label.is_empty() {
        return Err(ApiError::Invalid("Give the source a name.".to_owned()));
    }
    if label.chars().count() > MAX_LABEL || label.chars().any(char::is_control) {
        return Err(ApiError::Invalid(format!(
            "The name must be one line of at most {MAX_LABEL} characters."
        )));
    }
    let url = check_url(&draft.url).map_err(|err| ApiError::Invalid(err.to_string()))?;
    let token = match draft.token {
        None => TokenChange::Keep,
        Some(token) => match token.token.as_deref().map(str::trim) {
            None | Some("") => TokenChange::Delete,
            Some(token) if is_reference(token) => {
                let token =
                    check_reference(token).map_err(|err| ApiError::Invalid(err.to_string()))?;
                TokenChange::Save(SecretValue::new(token))
            }
            Some(token)
                if token.len() > MAX_TOKEN || !token.chars().all(|c| c.is_ascii_graphic()) =>
            {
                return Err(ApiError::Invalid(
                    "A token is one word of letters, digits and signs.".to_owned(),
                ));
            }
            Some(token) => TokenChange::Save(SecretValue::new(token)),
        },
    };
    Ok(Checked { label, url, token })
}

/// Refuse to send `row`'s saved token to another host.
fn check_same_host(row: &UsageSourceRow, url: &Url) -> Result<(), ApiError> {
    let saved = Url::parse(&row.source.url).ok();
    if row.token_ref.is_some() && saved.is_none_or(|saved| saved.origin() != url.origin()) {
        return Err(ApiError::Invalid(
            "The saved token is for another host. Enter the token for this one, or remove it."
                .to_owned(),
        ));
    }
    Ok(())
}

/// An answer's accounts, each skipped one with the windows an earlier answer had for it.
fn with_last_good(
    mut accounts: Vec<SourceAccount>,
    before: &[SourceAccount],
) -> Vec<SourceAccount> {
    for account in accounts
        .iter_mut()
        .filter(|account| account.problem.is_some() && account.id.is_some())
    {
        if let Some(good) = before.iter().find(|good| good.id == account.id) {
            account.read_at = good.read_at;
            account.windows.clone_from(&good.windows);
        }
    }
    accounts
}

/// [`UsageSourceRef::endpoint`] of `url`. Two spellings of one address are the same endpoint.
fn endpoint_hash(url: &str) -> String {
    let url = Url::parse(url).map_or_else(|_| url.to_owned(), String::from);
    let hash = Sha256::digest(url.as_bytes());
    hash.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

impl Service {
    async fn usage_source_row(&self, id: UsageSourceId) -> Result<UsageSourceRow, ApiError> {
        let row = self.store.usage_source(id).await.map_err(failed)?;
        row.ok_or_else(|| ApiError::NotFound("usage source".to_owned()))
    }

    pub(crate) async fn usage_source_list(&self) -> Result<Vec<UsageSource>, ApiError> {
        let rows = self.store.usage_sources().await.map_err(failed)?;
        Ok(rows.into_iter().map(|row| row.source).collect())
    }

    /// Delete a token nothing names any more. One that stays behind is only out of reach.
    async fn drop_source_token(&self, token_ref: Option<String>) {
        let Some(token_ref) = token_ref else { return };
        let dropped =
            secrets::blocking(&self.mcp.secrets, move |store| store.delete(&token_ref)).await;
        if let Err(err) = dropped {
            tracing::warn!(%err, "an unused usage source token was not deleted");
        }
    }

    /// Add a source, or change the one `id` names.
    pub(crate) async fn set_usage_source(
        &self,
        id: Option<UsageSourceId>,
        draft: UsageSourceDraft,
    ) -> Result<(), ApiError> {
        let Checked { label, url, token } = check_draft(draft)?;
        let row = match id {
            Some(id) => Some(self.usage_source_row(id).await?),
            None => None,
        };
        let id = id.unwrap_or_else(UsageSourceId::new_v7);
        let old_ref = row.as_ref().and_then(|row| row.token_ref.clone());
        let (token_ref, token_hint) = match token {
            TokenChange::Keep => {
                if let Some(row) = &row {
                    check_same_host(row, &url)?;
                }
                let hint = row.as_ref().and_then(|row| row.source.token_hint.clone());
                (old_ref.clone(), hint)
            }
            TokenChange::Delete => (None, None),
            TokenChange::Save(token) => {
                let token_ref = format!("{REF_PREFIX}{id}/{}", Uuid::now_v7());
                let hint = credential_hint(token.expose());
                let at = token_ref.clone();
                secrets::blocking(&self.mcp.secrets, move |store| store.put(&at, &token))
                    .await
                    .map_err(secret_failed)?;
                (Some(token_ref), Some(hint))
            }
        };
        let source = UsageSource {
            id,
            label,
            url: url.into(),
            token_hint,
        };
        let stored = match &row {
            Some(row) => {
                self.store
                    .edit_usage_source(&source, token_ref.as_deref(), row.revision)
                    .await
            }
            None => self
                .store
                .add_usage_source(&source, token_ref.as_deref())
                .await
                .map(|()| true),
        };
        let replaced = token_ref != old_ref;
        match stored {
            Ok(true) => {
                if replaced {
                    self.drop_source_token(old_ref).await;
                }
                Ok(())
            }
            refused => {
                if replaced {
                    self.drop_source_token(token_ref).await;
                }
                refused.map_err(failed)?;
                Err(ApiError::Invalid(
                    "The source was changed elsewhere meanwhile. Open it again.".to_owned(),
                ))
            }
        }
    }

    /// Forget a source. Its token goes first: while that fails the source stays, to be tried again.
    pub(crate) async fn remove_usage_source(&self, id: UsageSourceId) -> Result<(), ApiError> {
        let row = self.usage_source_row(id).await?;
        if let Some(token_ref) = row.token_ref {
            secrets::blocking(&self.mcp.secrets, move |store| store.delete(&token_ref))
                .await
                .map_err(secret_failed)?;
        }
        self.store.remove_usage_source(id).await.map_err(failed)?;
        Ok(())
    }

    /// Ask `draft` now and keep nothing of it.
    pub(crate) async fn test_usage_source(
        &self,
        id: Option<UsageSourceId>,
        draft: UsageSourceDraft,
    ) -> Result<UsageSourceTest, ApiError> {
        let Checked { url, token, .. } = check_draft(draft)?;
        let token = match token {
            TokenChange::Delete => Ok(None),
            TokenChange::Save(token) => self.typed_token(token).await.map(Some),
            TokenChange::Keep => match id {
                Some(id) => {
                    let row = self.usage_source_row(id).await?;
                    check_same_host(&row, &url)?;
                    self.source_token(row.token_ref).await
                }
                None => Ok(None),
            },
        };
        let answer = match token {
            Ok(token) => {
                Fetcher::default()
                    .accounts(url.as_str(), token.as_ref())
                    .await
            }
            Err(err) => Err(err),
        };
        Ok(match answer {
            Ok(accounts) => UsageSourceTest {
                accounts,
                error: None,
            },
            Err(err) => UsageSourceTest {
                accounts: Vec::new(),
                error: Some(err.to_string()),
            },
        })
    }

    /// The value of a token that is not saved yet.
    async fn typed_token(&self, token: SecretValue) -> Result<SecretValue, SourceError> {
        if !is_reference(token.expose()) {
            return Ok(token);
        }
        self.one_password
            .read(token.expose().to_owned())
            .await
            .map_err(|err| SourceError::Token(err.to_string()))
    }

    async fn source_token(
        &self,
        token_ref: Option<String>,
    ) -> Result<Option<SecretValue>, SourceError> {
        let Some(token_ref) = token_ref else {
            return Ok(None);
        };
        match secrets::get(&self.mcp.secrets, token_ref).await {
            Ok(Some(token)) => Ok(Some(token)),
            Ok(None) => Err(SourceError::Token(
                "it is no longer saved. Enter it again.".to_owned(),
            )),
            Err(err) => Err(SourceError::Token(err.to_string())),
        }
    }

    /// Ask a source if it is due, once whoever is asking it already is done.
    pub(crate) async fn read_usage_source(&self, id: UsageSourceId) -> Result<(), StoreError> {
        let reads = self.limit_reads.of(&source_key(id));
        let _turn = reads.turn.lock().await;
        let Some(row) = self.store.usage_source(id).await? else {
            return Ok(());
        };
        if !due(row.asked_at, UnixMillis::now()) {
            return Ok(());
        }
        let answer = match self.source_token(row.token_ref).await {
            Ok(token) => {
                Fetcher::default()
                    .accounts(&row.source.url, token.as_ref())
                    .await
            }
            Err(err) => Err(err),
        };
        let at = UnixMillis::now();
        match answer {
            Ok(accounts) => {
                let accounts = with_last_good(accounts, &row.accounts);
                self.store
                    .record_usage_source(id, row.revision, &accounts, at)
                    .await
            }
            Err(err) => {
                let message = err.to_string();
                self.store
                    .record_usage_source_failure(id, row.revision, &message, at)
                    .await
            }
        }
    }

    /// Add what every source last answered to `limits`.
    pub(crate) async fn stored_source_limits(
        &self,
        limits: &mut UsageLimits,
    ) -> Result<(), StoreError> {
        for row in self.store.usage_sources().await? {
            let id = row.source.id;
            if self
                .limit_reads
                .of(&source_key(id))
                .turn
                .try_lock()
                .is_err()
            {
                limits.reading.push(id.to_string());
            }
            let source = UsageSourceRef {
                id,
                endpoint: endpoint_hash(&row.source.url),
                label: row.source.label,
            };
            let asked_at = row.asked_at.unwrap_or(UnixMillis(0));
            let failure = row.failure.map(|message| LimitsGap::Failed {
                at: asked_at,
                message,
            });
            if row.accounts.is_empty() {
                limits.accounts.push(AccountLimits {
                    source: Some(source),
                    read_at: row.read_at,
                    gap: failure,
                    ..AccountLimits::default()
                });
                continue;
            }
            for account in row.accounts {
                let skipped = account.problem.map(|message| LimitsGap::Failed {
                    at: row.read_at.unwrap_or(asked_at),
                    message,
                });
                limits.accounts.push(AccountLimits {
                    provider: account
                        .agent
                        .filter(|agent| self.drivers.get(agent).is_some()),
                    source: Some(source.clone()),
                    account: account.id,
                    label: Some(account.label),
                    read_at: account.read_at,
                    windows: account.windows,
                    gap: failure.clone().or(skipped),
                    ..AccountLimits::default()
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::endpoint_hash;

    #[test]
    fn one_endpoint_has_one_hash_however_it_is_spelled() {
        let hash = endpoint_hash("https://quota.example.com/limits?key=made-up");
        assert_eq!(
            hash,
            endpoint_hash("HTTPS://Quota.Example.com:443/limits?key=made-up")
        );
        assert_ne!(hash, endpoint_hash("https://quota.example.com/other"));
        assert!(!hash.contains("made-up"));
    }
}
