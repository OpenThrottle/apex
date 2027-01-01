//! The private files of threads' secrets (plan 01a2c5bb): when they are swept, and
//! `chat.secrets.add`, `chat.startWithSecrets`' part and `chat.secrets.remove`. The files themselves are `ot-chat`'s [`SecretFiles`].

use std::time::Duration;

use jsonrpsee::core::RpcResult;
use ot_agents::SecretValue;
use ot_api::domain::secret_reference::is_reference;
use ot_api::domain::{ChatId, ChatSecretFile, ChatSecretId};
use ot_api::{ApiError, NewChatSecret};
use ot_chat::secret_files::{GivenSecret, SecretFileError};
use tokio::sync::watch;

use crate::{Caller, Service};

/// The most secrets one call may give.
const MAX_GIVEN: usize = 50;

/// A secret the user gave, its reference resolved.
pub(crate) struct ReadSecret {
    name: String,
    value: SecretValue,
    replace: bool,
}

/// The folder beside the database that holds the files.
pub(crate) const FOLDER: &str = "thread-secrets";
/// How long to wait after a sweep that failed.
const RETRY: Duration = Duration::from_secs(60);

impl Service {
    /// One sweep: see [`ot_chat::secret_files::SecretFiles::sweep`]. Returns how long until the next.
    pub(crate) async fn sweep_secret_files(&self) -> Duration {
        match self.secret_files.sweep(self.now()).await {
            Ok(wait) => wait,
            Err(err) => {
                tracing::warn!(%err, "could not sweep the threads' secret files");
                RETRY
            }
        }
    }

    /// Sweep when a file's time is up, and when a thread that has one may have been archived or
    /// deleted, until `shutdown`.
    pub(crate) async fn secret_files_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let wake = self.store.secrets_wake();
        while !*shutdown.borrow() {
            let wait = self.sweep_secret_files().await;
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = wake.notified() => {}
                _ = shutdown.changed() => {}
            }
        }
    }

    /// The values of the secrets a caller gives a thread. Refused unless the caller is the user.
    /// Before anything is written: 1Password may wait for them.
    pub(crate) async fn read_given(
        &self,
        secrets: Vec<NewChatSecret>,
    ) -> RpcResult<Vec<ReadSecret>> {
        // Listed as denied to agents too: this holds even if a list let one through.
        if matches!(self.caller, Caller::Agent { .. } | Caller::Anonymous) {
            let why = "only the user gives a thread a secret";
            return Err(ApiError::Forbidden(why.to_owned()).into());
        }
        if secrets.is_empty() || secrets.len() > MAX_GIVEN {
            let why = format!("give 1 to {MAX_GIVEN} secrets");
            return Err(ApiError::Invalid(why).into());
        }
        let mut read = Vec::with_capacity(secrets.len());
        for NewChatSecret {
            name,
            value,
            replace,
        } in secrets
        {
            let value = value.into_exposed();
            let value = if is_reference(&value) {
                self.one_password.read(value).await?
            } else {
                SecretValue::new(value)
            };
            read.push(ReadSecret {
                name,
                value,
                replace,
            });
        }
        Ok(read)
    }

    /// Put them in files of `chat`.
    pub(crate) async fn add_secret_files(
        &self,
        chat: ChatId,
        secrets: &[ReadSecret],
    ) -> RpcResult<Vec<ChatSecretFile>> {
        let given: Vec<GivenSecret<'_>> = secrets
            .iter()
            .map(|secret| GivenSecret {
                name: &secret.name,
                value: secret.value.expose(),
                replace: secret.replace,
            })
            .collect();
        let made = self.secret_files.add(chat, &given, self.now()).await;
        made.map_err(file_error)
    }

    /// `chat.secrets.remove`.
    pub(crate) async fn remove_secret_file(&self, id: ChatSecretId) -> RpcResult<ChatSecretFile> {
        // Listed as denied to agents too: this holds even if a list let one through.
        if self.caller.is_agent() {
            return Err(ApiError::Invalid("only the user removes a secret".to_owned()).into());
        }
        self.secret_files
            .remove(id, self.now())
            .await
            .map_err(file_error)
    }
}

/// Why a file was not made or deleted, as the API says it.
pub(crate) fn file_error(err: SecretFileError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        SecretFileError::Store(err) => crate::rpc::store_error(err),
        err @ (SecretFileError::Name
        | SecretFileError::Value
        | SecretFileError::Twice(_)
        | SecretFileError::Taken(_)) => ApiError::Invalid(err.to_string()).into(),
        err @ SecretFileError::File(_) => ApiError::Internal(err.to_string()).into(),
    }
}
