//! OAuth sign-in for MCP servers, owned by `otd` (OT plan c95247a4): starting a sign-in, finishing
//! it on the loopback redirect, and refreshing tokens just before a run.
//!
//! Tokens and client secrets go only to the secret store (the Keychain), under
//! [`oauth_secret_ref`]; the database keeps the non-secret [`McpOAuth`] state (status, expiry,
//! the endpoints and client id the sign-in used). Nothing here logs a token, a code or a secret:
//! errors carry only the server's OAuth error code and description.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ot_agents::mcp::{BoxFuture, McpAuthRefresher};
use ot_agents::{SecretError, SecretStore, SecretValue};
use ot_api::McpOAuthStarted;
use ot_api::domain::{
    McpAuth, McpInstance, McpInstanceId, McpOAuth, McpOAuthSecret, McpOAuthSession, McpOAuthStatus,
    McpTokenAuth, McpTransport, UnixMillis, oauth_needs_refresh, oauth_secret_ref,
};
use ot_oauth::{
    AuthorizeRequest, CLIENT_METADATA_URL, ClientAuth, Loopback, OAuthClient, OAuthError, Pkce,
    Secret, Tokens, authorize_url, random_state, secret_auth_method,
};
use ot_store::{McpLookup, Store, StoreError};
use tokio::task::AbortHandle;

/// Why a sign-in could not start.
#[derive(Debug, thiserror::Error)]
pub(crate) enum StartError {
    /// The user can fix it (no own client, a server without OAuth metadata, a refusal).
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    OAuth(#[from] OAuthError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("secret store: {0}")]
    Secrets(String),
}

fn secrets_error(err: impl std::fmt::Display) -> StartError {
    StartError::Secrets(err.to_string())
}

/// OAuth flows and refreshes for every MCP instance of the daemon. Cheap to share.
#[derive(Debug)]
pub(crate) struct McpOAuthFlows {
    store: Store,
    secrets: Arc<dyn SecretStore>,
    /// `Err` when TLS could not be set up: every sign-in and refresh then fails with it.
    http: Result<OAuthClient, String>,
    /// How long a started sign-in waits for the browser.
    sign_in_timeout: Duration,
    /// The pending sign-in of each instance; a new one aborts the old.
    pending: Mutex<HashMap<McpInstanceId, AbortHandle>>,
    /// One refresh at a time, so two runs starting together never spend one refresh token twice.
    refreshing: tokio::sync::Mutex<()>,
}

impl McpOAuthFlows {
    pub(crate) fn new(store: Store, secrets: Arc<dyn SecretStore>, timeout: Duration) -> Self {
        let http = OAuthClient::new().map_err(|err| {
            tracing::error!(%err, "the OAuth HTTP client could not be set up");
            err.to_string()
        });
        Self {
            store,
            secrets,
            http,
            sign_in_timeout: timeout,
            pending: Mutex::new(HashMap::new()),
            refreshing: tokio::sync::Mutex::new(()),
        }
    }

    fn http(&self) -> Result<&OAuthClient, OAuthError> {
        self.http
            .as_ref()
            .map_err(|err| OAuthError::Setup(err.clone()))
    }

    async fn secret(
        &self,
        id: McpInstanceId,
        which: McpOAuthSecret,
    ) -> Result<Option<Secret>, SecretError> {
        let value = ot_agents::secrets::get(&self.secrets, oauth_secret_ref(id, which)).await?;
        Ok(value.map(|value| Secret::new(value.expose())))
    }

    /// Save a secret the server gave.
    fn put(
        &self,
        id: McpInstanceId,
        which: McpOAuthSecret,
        value: &Secret,
    ) -> Result<(), StartError> {
        // Saved as a reference, it would send the server the user's own secret.
        if ot_agents::secrets::is_reference(value.expose()) {
            return Err(StartError::Invalid(
                "the server gave a token that is not one".to_owned(),
            ));
        }
        self.secrets
            .put(
                &oauth_secret_ref(id, which),
                &SecretValue::new(value.expose()),
            )
            .map_err(secrets_error)
    }

    /// Delete OAuth secrets of an instance; a failure is logged.
    pub(crate) fn forget(&self, id: McpInstanceId, which: &[McpOAuthSecret]) {
        for which in which {
            if let Err(err) = self.secrets.delete(&oauth_secret_ref(id, *which)) {
                tracing::warn!(%err, instance = %id, "could not delete an OAuth secret");
            }
        }
    }

    /// Stop waiting for an instance's pending sign-in, if any.
    pub(crate) fn cancel(&self, id: McpInstanceId) {
        if let Some(handle) = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id)
        {
            handle.abort();
        }
    }

    /// Start a sign-in: discover, pick the client (the user's own, else our client ID metadata
    /// document when the server takes one, else a dynamic registration), bind the loopback
    /// listener, and spawn the wait for the browser. Returns the URL to open.
    pub(crate) async fn start(
        self: &Arc<Self>,
        instance: &McpInstance,
    ) -> Result<McpOAuthStarted, StartError> {
        let Some(oauth) = instance.auth.oauth() else {
            return Err(StartError::Invalid(format!(
                "{} uses a static secret, not OAuth sign-in",
                instance.name
            )));
        };
        let McpTransport::Http { url, .. } = &instance.transport else {
            return Err(StartError::Invalid(
                "OAuth sign-in works only for an HTTP MCP server".to_owned(),
            ));
        };
        if !oauth.can_sign_in() {
            return Err(StartError::Invalid(format!(
                "{} has no dynamic client registration: register an OAuth client with the \
                 provider (redirect URL http://127.0.0.1/callback) and save its client ID first",
                instance.name
            )));
        }
        let http = self.http()?;
        let discovery = http.discover(url).await?;
        let loopback = Loopback::bind().await?;
        let redirect_uri = loopback.redirect_uri().to_owned();
        let (client_id, client_secret, token_auth) = match &oauth.own_client {
            Some(own) => {
                let secret = self
                    .secret(instance.id, McpOAuthSecret::ClientSecret)
                    .await
                    .map_err(secrets_error)?;
                let token_auth = match (&secret, secret_auth_method(&discovery.metadata)) {
                    (None, _) => McpTokenAuth::None,
                    (Some(_), "client_secret_post") => McpTokenAuth::Post,
                    (Some(_), _) => McpTokenAuth::Basic,
                };
                (own.client_id.clone(), secret, token_auth)
            }
            // The server takes our metadata document's URL as the client id: nothing to
            // register, a public client.
            None if discovery.metadata.client_id_metadata_document_supported => {
                self.forget(instance.id, &[McpOAuthSecret::ClientSecret]);
                (CLIENT_METADATA_URL.to_owned(), None, McpTokenAuth::None)
            }
            None => {
                let Some(endpoint) = &discovery.metadata.registration_endpoint else {
                    return Err(StartError::Invalid(format!(
                        "{} offers neither client ID metadata documents nor dynamic client \
                         registration: register an OAuth client with the provider (redirect URL \
                         http://127.0.0.1/callback) and save its client ID first",
                        instance.name
                    )));
                };
                let registered = http.register(endpoint, &redirect_uri).await?;
                match &registered.client_secret {
                    Some(secret) => self.put(instance.id, McpOAuthSecret::ClientSecret, secret)?,
                    None => self.forget(instance.id, &[McpOAuthSecret::ClientSecret]),
                }
                let token_auth = match registered.token_endpoint_auth_method.as_str() {
                    "client_secret_post" => McpTokenAuth::Post,
                    "client_secret_basic" => McpTokenAuth::Basic,
                    _ => McpTokenAuth::None,
                };
                (registered.client_id, registered.client_secret, token_auth)
            }
        };
        let pkce = Pkce::new()?;
        let state = random_state()?;
        let scope = oauth.scope.clone().or_else(|| discovery.scope.clone());
        let extra: Vec<(String, String)> = oauth
            .authorize_params
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let authorize = authorize_url(
            &discovery.metadata.authorization_endpoint,
            &AuthorizeRequest {
                client_id: &client_id,
                redirect_uri: &redirect_uri,
                code_challenge: &pkce.challenge,
                state: &state,
                resource: &discovery.resource,
                scope: scope.as_deref(),
                extra: &extra,
            },
        )?;
        let session = McpOAuthSession {
            issuer: discovery.issuer.clone(),
            token_endpoint: discovery.metadata.token_endpoint.clone(),
            client_id,
            token_auth,
            resource: discovery.resource.clone(),
        };
        let timeout = self.sign_in_timeout;
        let expires_at = UnixMillis(
            UnixMillis::now().0 + i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX),
        );
        let returned_redirect = redirect_uri.clone();
        let flows = Arc::clone(self);
        let id = instance.id;
        let name = instance.name.clone();
        let task = tokio::spawn(async move {
            let finished = async {
                let code = loopback.wait(&state, timeout).await?;
                let http = flows.http()?;
                let tokens = http
                    .exchange_code(
                        &session.token_endpoint,
                        client_auth(&session, client_secret.as_ref()),
                        &code,
                        &pkce,
                        &redirect_uri,
                        &session.resource,
                    )
                    .await?;
                flows.connected(id, &tokens, Some(session)).await
            }
            .await;
            match finished {
                Ok(()) => tracing::info!(server = %name, "signed in to an MCP server"),
                Err(err) => {
                    tracing::warn!(server = %name, %err, "an MCP server sign-in did not finish");
                    flows.sign_in_failed(id, &err).await;
                }
            }
            flows
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
        });
        if let Some(old) = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, task.abort_handle())
        {
            old.abort();
        }
        Ok(McpOAuthStarted {
            authorize_url: authorize,
            redirect_uri: returned_redirect,
            expires_at,
        })
    }

    /// Save fresh tokens and mark the instance connected. `session` is set after a sign-in and
    /// left as it is after a refresh.
    async fn connected(
        &self,
        id: McpInstanceId,
        tokens: &Tokens,
        session: Option<McpOAuthSession>,
    ) -> Result<(), StartError> {
        self.put(id, McpOAuthSecret::AccessToken, &tokens.access_token)?;
        match (&tokens.refresh_token, session.is_some()) {
            (Some(refresh), _) => self.put(id, McpOAuthSecret::RefreshToken, refresh)?,
            // A new sign-in without a refresh token must not keep an old one.
            (None, true) => self.forget(id, &[McpOAuthSecret::RefreshToken]),
            // A refresh may leave the refresh token as it was (RFC 6749 § 6).
            (None, false) => {}
        }
        let expires_at = tokens.expires_in.map(|seconds| {
            UnixMillis(
                UnixMillis::now()
                    .0
                    .saturating_add(i64::try_from(seconds).unwrap_or(i64::MAX / 2_000) * 1000),
            )
        });
        self.store
            .update_mcp_auth(&McpLookup::Id(id), move |auth| {
                let Some(oauth) = auth.oauth_mut() else {
                    return Err(StoreError::Invalid(
                        "the server no longer signs in with OAuth".to_owned(),
                    ));
                };
                oauth.status = McpOAuthStatus::Connected { expires_at };
                if let Some(session) = session {
                    oauth.session = Some(session);
                }
                Ok(true)
            })
            .await?;
        Ok(())
    }

    /// A sign-in that did not finish leaves a connected instance connected (its old tokens still
    /// work) and marks any other as needing sign-in, with why.
    async fn sign_in_failed(&self, id: McpInstanceId, err: &StartError) {
        let reason = format!("The last sign-in did not finish: {err}");
        let result = self
            .store
            .update_mcp_auth(&McpLookup::Id(id), move |auth| {
                Ok(match auth.oauth_mut() {
                    Some(oauth) if !matches!(oauth.status, McpOAuthStatus::Connected { .. }) => {
                        oauth.status = McpOAuthStatus::NeedsSignIn { reason };
                        true
                    }
                    _ => false,
                })
            })
            .await;
        if let Err(err) = result {
            tracing::debug!(%err, "could not record a failed sign-in");
        }
    }

    /// Mark an instance as needing sign-in and drop its tokens. Returns it as it now stands.
    async fn needs_sign_in(&self, instance: McpInstance, reason: String) -> McpInstance {
        tracing::warn!(server = %instance.name, %reason, "an MCP server needs signing in again");
        self.forget(
            instance.id,
            &[McpOAuthSecret::AccessToken, McpOAuthSecret::RefreshToken],
        );
        let id = instance.id;
        match self
            .store
            .update_mcp_auth(&McpLookup::Id(id), move |auth| {
                Ok(match auth.oauth_mut() {
                    Some(oauth) => {
                        oauth.status = McpOAuthStatus::NeedsSignIn { reason };
                        true
                    }
                    None => false,
                })
            })
            .await
        {
            Ok(updated) => updated,
            Err(err) => {
                tracing::warn!(%err, "could not mark an MCP server as needing sign-in");
                let mut instance = instance;
                if let Some(oauth) = instance.auth.oauth_mut() {
                    oauth.status = McpOAuthStatus::NeedsSignIn {
                        reason: "Sign in again.".to_owned(),
                    };
                }
                instance
            }
        }
    }

    /// Refresh one connected instance's tokens when they expire soon.
    async fn refresh_one(&self, instance: McpInstance) -> McpInstance {
        let _one_at_a_time = self.refreshing.lock().await;
        // Another run may have refreshed it while this one waited.
        let instance = match self
            .store
            .get_mcp_instance(&McpLookup::Id(instance.id))
            .await
        {
            Ok(Some(current)) => current,
            Ok(None) => return instance,
            Err(err) => {
                tracing::warn!(%err, "could not re-read an MCP server before refreshing");
                instance
            }
        };
        let Some(oauth) = instance.auth.oauth() else {
            return instance;
        };
        let now = UnixMillis::now();
        if !oauth_needs_refresh(&oauth.status, now) {
            return instance;
        }
        let expired = matches!(
            oauth.status,
            McpOAuthStatus::Connected { expires_at: Some(at) } if at.0 <= now.0
        );
        let read = async {
            let refresh = self
                .secret(instance.id, McpOAuthSecret::RefreshToken)
                .await?;
            let client = self
                .secret(instance.id, McpOAuthSecret::ClientSecret)
                .await?;
            Ok::<_, SecretError>((refresh, client))
        };
        let (refresh_token, client_secret) = match read.await {
            Ok(read) => read,
            // 1Password or the Keychain is locked: the sign-in is still good, so keep it.
            Err(err) => {
                tracing::warn!(server = %instance.name, %err, "could not read an MCP server's OAuth secrets");
                return instance;
            }
        };
        let (Some(session), Some(refresh_token)) = (oauth.session.clone(), refresh_token) else {
            if expired {
                return self
                    .needs_sign_in(
                        instance,
                        "The access token expired and the server gave no refresh token.".to_owned(),
                    )
                    .await;
            }
            return instance;
        };
        let refreshed = match self.http() {
            Ok(http) => {
                http.refresh(
                    &session.token_endpoint,
                    client_auth(&session, client_secret.as_ref()),
                    &refresh_token,
                    &session.resource,
                )
                .await
            }
            Err(err) => Err(err),
        };
        match refreshed {
            Ok(tokens) => match self.connected(instance.id, &tokens, None).await {
                Ok(()) => {
                    tracing::info!(server = %instance.name, "refreshed an MCP server's token");
                    self.store
                        .get_mcp_instance(&McpLookup::Id(instance.id))
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or(instance)
                }
                Err(err) => {
                    self.needs_sign_in(
                        instance,
                        format!("Refreshed tokens could not be saved: {err}"),
                    )
                    .await
                }
            },
            // Unreachable but still valid: use the token as it is; the next run tries again.
            Err(err) if !err.is_rejected() && !expired => {
                tracing::warn!(server = %instance.name, %err, "could not refresh an MCP server's token");
                instance
            }
            Err(err) => {
                self.needs_sign_in(instance, format!("The token could not be refreshed: {err}"))
                    .await
            }
        }
    }
}

/// The client a token request authenticates as, from what the sign-in recorded.
fn client_auth<'a>(session: &'a McpOAuthSession, secret: Option<&'a Secret>) -> ClientAuth<'a> {
    ClientAuth {
        client_id: &session.client_id,
        client_secret: match session.token_auth {
            McpTokenAuth::None => None,
            McpTokenAuth::Basic | McpTokenAuth::Post => secret,
        },
        secret_in_body: session.token_auth == McpTokenAuth::Post,
    }
}

impl McpAuthRefresher for McpOAuthFlows {
    fn refresh(&self, instances: Vec<McpInstance>) -> BoxFuture<'_, Vec<McpInstance>> {
        Box::pin(async move {
            let now = UnixMillis::now();
            let mut out = Vec::with_capacity(instances.len());
            for instance in instances {
                let due = instance
                    .auth
                    .oauth()
                    .is_some_and(|oauth| oauth_needs_refresh(&oauth.status, now));
                out.push(if due {
                    self.refresh_one(instance).await
                } else {
                    instance
                });
            }
            out
        })
    }
}

/// The OAuth state a new instance gets when it signs in with OAuth.
pub(crate) fn oauth_auth(preset: Option<&ot_api::domain::McpPreset>) -> Result<McpAuth, String> {
    match preset {
        Some(preset) => preset
            .oauth
            .as_ref()
            .map(|oauth| McpAuth::OAuth(Box::new(oauth.instance_state())))
            .ok_or_else(|| format!("{} has no OAuth sign-in", preset.name)),
        None => Ok(McpAuth::OAuth(Box::new(McpOAuth::new(false)))),
    }
}
