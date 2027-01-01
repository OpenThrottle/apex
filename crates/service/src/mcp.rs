//! The MCP server methods (OT plan c95247a4): the catalog, instance CRUD, write-only secrets,
//! enablement and resolution. Values go to the secret store; the database keeps masked hints.

use ot_agents::mcp::{missing_runtimes, runtimes_of};
use ot_agents::{SecretError, SecretValue};
use ot_api::domain::secret_reference::credential_hint;
use ot_api::domain::{
    McpAuth, McpField, McpInstance, McpOAuthSecret, McpOAuthStatus, McpOwnClient, McpScope,
    McpTransport, McpValue, RepositoryId, mcp_preset, mcp_presets, oauth_secret_ref, secret_ref,
};
use ot_api::{
    ApiError, McpCatalogEntry, McpInstancePatch, McpInstanceRef, McpInstanceState, McpOAuthStarted,
    McpResolved, McpSecretSaved, NewMcpInstance, RpcResult,
};
use ot_store::{McpEnablements, McpLookup, McpRowPatch, NewMcpRow, StoreError};

use crate::Service;
use crate::oauth::{StartError, oauth_auth};
use crate::rpc::store_error;

pub(crate) fn invalid(why: impl Into<String>) -> jsonrpsee::types::ErrorObjectOwned {
    ApiError::Invalid(why.into()).into()
}

pub(crate) fn secret_error(err: SecretError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        SecretError::Store(_) => {
            tracing::error!(%err, "secret store call failed");
            ApiError::Internal(err.to_string()).into()
        }
        _ => invalid(err.to_string()),
    }
}

/// A client's transport with every secret's hint cleared: a hint is the daemon's to set, after it
/// saves a value.
fn without_hints(mut transport: McpTransport) -> McpTransport {
    let fields: Vec<McpField> = transport
        .fields()
        .into_iter()
        .map(|(field, _)| field)
        .collect();
    for field in fields {
        if let Some(McpValue::Secret { hint, .. }) = transport.field_mut(&field) {
            *hint = None;
        }
    }
    transport
}

/// The secret fields of `transport`.
pub(crate) fn secret_fields(transport: &McpTransport) -> Vec<McpField> {
    transport
        .fields()
        .into_iter()
        .filter(|(_, value)| value.is_secret())
        .map(|(field, _)| field)
        .collect()
}

fn state(instance: McpInstance, enablements: McpEnablements) -> McpInstanceState {
    let missing = missing_runtimes(&runtimes_of(&instance));
    McpInstanceState {
        instance,
        enabled_globally: enablements.global,
        repository_overrides: enablements.overrides,
        repository_transports: enablements.transports,
        missing_runtimes: missing,
    }
}

impl Service {
    pub(crate) fn mcp_catalog_entries() -> Vec<McpCatalogEntry> {
        mcp_presets()
            .into_iter()
            .map(|preset| McpCatalogEntry {
                missing_runtimes: missing_runtimes(&preset.runtimes),
                preset,
            })
            .collect()
    }

    pub(crate) async fn mcp_states(&self) -> RpcResult<Vec<McpInstanceState>> {
        Ok(self
            .store
            .list_mcp_instances()
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|(instance, enablements)| state(instance, enablements))
            .collect())
    }

    async fn mcp_state(&self, instance: &McpInstance) -> RpcResult<McpInstanceState> {
        self.mcp_states()
            .await?
            .into_iter()
            .find(|entry| entry.instance.id == instance.id)
            .ok_or_else(|| ApiError::NotFound("MCP server".to_owned()).into())
    }

    pub(crate) async fn mcp_add(&self, new: NewMcpInstance) -> RpcResult<McpInstanceState> {
        self.local_only("add an MCP server")?;
        let preset = new
            .preset_key
            .as_deref()
            .map(mcp_preset)
            .transpose()
            .map_err(|err| invalid(err.to_string()))?;
        let name = match (new.name, &preset) {
            (Some(name), _) => name,
            (None, Some(preset)) => preset
                .key
                .parse()
                .map_err(|err: ot_api::domain::McpValueError| invalid(err.to_string()))?,
            (None, None) => return Err(invalid("a custom MCP server needs a name")),
        };
        // A preset that offers only OAuth always signs in with it.
        let oauth = new.oauth
            || preset
                .as_ref()
                .is_some_and(ot_api::domain::McpPreset::oauth_only);
        let auth = if oauth {
            oauth_auth(preset.as_ref()).map_err(invalid)?
        } else {
            McpAuth::Static
        };
        let transport = match (new.transport, &preset) {
            (Some(transport), _) => without_hints(transport),
            (None, Some(preset)) => {
                preset
                    .template(oauth)
                    .map_err(|err| invalid(err.to_string()))?
                    .0
            }
            (None, None) => return Err(invalid("a custom MCP server needs a transport")),
        };
        let instance = self
            .store
            .create_mcp_instance(
                NewMcpRow {
                    name,
                    preset_key: preset.map(|preset| preset.key),
                    transport,
                    auth,
                    allowed_tools: new
                        .allowed_tools
                        .unwrap_or_else(ot_api::domain::default_allowed_tools),
                },
                new.enable_globally,
                new.enable_for_repository,
            )
            .await
            .map_err(store_error)?;
        self.mcp_state(&instance).await
    }

    pub(crate) async fn mcp_update(
        &self,
        instance: McpInstanceRef,
        patch: McpInstancePatch,
    ) -> RpcResult<McpInstanceState> {
        self.local_only("change an MCP server")?;
        let lookup = McpLookup::from(instance);
        let auth = match patch.oauth {
            None => None,
            Some(oauth) => {
                let current = self
                    .store
                    .get_mcp_instance(&lookup)
                    .await
                    .map_err(store_error)?
                    .ok_or_else(|| ApiError::NotFound("MCP server".to_owned()))?;
                match (oauth, &current.auth) {
                    (true, McpAuth::OAuth(_)) | (false, McpAuth::Static) => None,
                    (true, McpAuth::Static) => {
                        let preset = current
                            .preset_key
                            .as_deref()
                            .and_then(|key| mcp_preset(key).ok());
                        Some(oauth_auth(preset.as_ref()).map_err(invalid)?)
                    }
                    (false, McpAuth::OAuth(_)) => Some(McpAuth::Static),
                }
            }
        };
        let (old, new) = self
            .store
            .update_mcp_instance(
                &lookup,
                McpRowPatch {
                    name: patch.name,
                    transport: patch.transport.map(without_hints),
                    auth,
                    allowed_tools: patch.allowed_tools,
                },
            )
            .await
            .map_err(store_error)?;
        if old.auth.oauth().is_some() && new.auth.oauth().is_none() {
            self.oauth.cancel(new.id);
            self.oauth.forget(new.id, &McpOAuthSecret::ALL);
        }
        // A secret the new transport no longer has must not linger in the Keychain.
        let kept = secret_fields(&new.transport);
        for field in secret_fields(&old.transport) {
            if !kept.contains(&field) {
                self.forget_secret(&old, &field);
            }
        }
        self.mcp_state(&new).await
    }

    pub(crate) async fn mcp_set_secret(
        &self,
        instance: McpInstanceRef,
        field: McpField,
        value: String,
    ) -> RpcResult<McpSecretSaved> {
        self.local_only("save an MCP server's secret")?;
        self.save_mcp_secret(instance.into(), field, &value).await
    }

    /// Save `value`, or a reference to it, in a secret field. The caller has checked who asks.
    pub(crate) async fn save_mcp_secret(
        &self,
        lookup: McpLookup,
        field: McpField,
        value: &str,
    ) -> RpcResult<McpSecretSaved> {
        let found = self
            .store
            .get_mcp_instance(&lookup)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("MCP server".to_owned()))?;
        if !secret_fields(&found.transport).contains(&field) {
            return Err(invalid(format!(
                "{field} is not a secret field of {}",
                found.name
            )));
        }
        let value = SecretValue::new(value.trim());
        self.mcp
            .secrets
            .put(&secret_ref(found.id, &field), &value)
            .map_err(secret_error)?;
        let hint = credential_hint(value.expose());
        self.store
            .set_mcp_secret_hint(&McpLookup::Id(found.id), &field, Some(hint.clone()))
            .await
            .map_err(store_error)?;
        Ok(McpSecretSaved { field, hint })
    }

    pub(crate) async fn mcp_remove(&self, instance: McpInstanceRef) -> RpcResult<()> {
        self.local_only("remove an MCP server")?;
        let removed = self
            .store
            .delete_mcp_instance(&instance.into())
            .await
            .map_err(store_error)?;
        for field in secret_fields(&removed.transport) {
            self.forget_secret(&removed, &field);
        }
        self.oauth.cancel(removed.id);
        self.oauth.forget(removed.id, &McpOAuthSecret::ALL);
        Ok(())
    }

    async fn mcp_instance(&self, instance: McpInstanceRef) -> RpcResult<McpInstance> {
        self.store
            .get_mcp_instance(&instance.into())
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("MCP server".to_owned()).into())
    }

    pub(crate) async fn mcp_oauth_start(
        &self,
        instance: McpInstanceRef,
    ) -> RpcResult<McpOAuthStarted> {
        self.local_only("sign in to an MCP server")?;
        let instance = self.mcp_instance(instance).await?;
        self.oauth.start(&instance).await.map_err(|err| match err {
            StartError::Invalid(why) => invalid(why),
            StartError::OAuth(err) => invalid(format!("Sign-in could not start: {err}")),
            StartError::Store(err) => store_error(err),
            StartError::Secrets(why) => {
                tracing::error!(%why, "secret store call failed");
                ApiError::Internal(why).into()
            }
        })
    }

    pub(crate) async fn mcp_oauth_client(
        &self,
        instance: McpInstanceRef,
        client_id: Option<String>,
        client_secret: Option<String>,
    ) -> RpcResult<McpInstanceState> {
        self.local_only("set an MCP server's OAuth client")?;
        let found = self.mcp_instance(instance).await?;
        if found.auth.oauth().is_none() {
            return Err(invalid(format!(
                "{} uses a static secret, not OAuth sign-in",
                found.name
            )));
        }
        let client_id = client_id
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
        let client_secret = client_secret
            .map(|secret| secret.trim().to_owned())
            .filter(|secret| !secret.is_empty());
        if client_id.is_none() && client_secret.is_some() {
            return Err(invalid("a client secret needs its client ID"));
        }
        let secret_ref = oauth_secret_ref(found.id, McpOAuthSecret::ClientSecret);
        let secret_hint = match &client_secret {
            Some(secret) => {
                self.mcp
                    .secrets
                    .put(&secret_ref, &SecretValue::new(secret.as_str()))
                    .map_err(secret_error)?;
                Some(credential_hint(secret))
            }
            None => {
                self.oauth.forget(found.id, &[McpOAuthSecret::ClientSecret]);
                None
            }
        };
        // Tokens were issued to the old client: sign out.
        self.oauth.cancel(found.id);
        self.oauth.forget(
            found.id,
            &[McpOAuthSecret::AccessToken, McpOAuthSecret::RefreshToken],
        );
        let updated = self
            .store
            .update_mcp_auth(&McpLookup::Id(found.id), move |auth| {
                let Some(oauth) = auth.oauth_mut() else {
                    return Err(StoreError::Invalid("not an OAuth server".to_owned()));
                };
                oauth.own_client = client_id.map(|client_id| McpOwnClient {
                    client_id,
                    secret_hint,
                });
                oauth.status = McpOAuthStatus::SignedOut;
                oauth.session = None;
                Ok(true)
            })
            .await
            .map_err(store_error)?;
        self.mcp_state(&updated).await
    }

    pub(crate) async fn mcp_oauth_sign_out(
        &self,
        instance: McpInstanceRef,
    ) -> RpcResult<McpInstanceState> {
        self.local_only("sign out of an MCP server")?;
        let found = self.mcp_instance(instance).await?;
        let Some(oauth) = found.auth.oauth() else {
            return Err(invalid(format!(
                "{} uses a static secret, not OAuth sign-in",
                found.name
            )));
        };
        self.oauth.cancel(found.id);
        let mut forget = vec![McpOAuthSecret::AccessToken, McpOAuthSecret::RefreshToken];
        if oauth.own_client.is_none() {
            // A registered client's secret goes with its session; the user's own stays.
            forget.push(McpOAuthSecret::ClientSecret);
        }
        self.oauth.forget(found.id, &forget);
        let updated = self
            .store
            .update_mcp_auth(&McpLookup::Id(found.id), |auth| {
                Ok(match auth.oauth_mut() {
                    Some(oauth) => {
                        oauth.status = McpOAuthStatus::SignedOut;
                        oauth.session = None;
                        true
                    }
                    None => false,
                })
            })
            .await
            .map_err(store_error)?;
        self.mcp_state(&updated).await
    }

    pub(crate) async fn mcp_set_enabled(
        &self,
        instance: McpInstanceRef,
        scope: McpScope,
        enabled: Option<bool>,
    ) -> RpcResult<McpInstanceState> {
        self.local_only("enable or disable an MCP server")?;
        let instance = self
            .store
            .set_mcp_enabled(&instance.into(), scope, enabled)
            .await
            .map_err(store_error)?;
        self.mcp_state(&instance).await
    }

    pub(crate) async fn mcp_set_repository_transport(
        &self,
        instance: McpInstanceRef,
        repository_id: RepositoryId,
        transport: Option<McpTransport>,
    ) -> RpcResult<McpInstanceState> {
        self.local_only("change how an MCP server runs for a repository")?;
        let instance = self
            .store
            .set_mcp_repository_transport(
                &instance.into(),
                repository_id,
                transport.map(without_hints),
            )
            .await
            .map_err(store_error)?;
        self.mcp_state(&instance).await
    }

    pub(crate) async fn mcp_resolve(
        &self,
        path: Option<String>,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<McpResolved> {
        let repository_id = match path {
            Some(path) => self
                .store
                .resolve_checkout(&path)
                .await
                .map_err(store_error)?
                .map(|resolved| resolved.repository.id),
            None => repository_id,
        };
        let instances = self
            .store
            .resolve_effective_mcp(repository_id)
            .await
            .map_err(store_error)?;
        Ok(McpResolved {
            repository_id,
            resolution: self.mcp.resolve(&instances).await,
        })
    }

    /// Delete one secret of an instance; a failure is logged, not returned, since the row it
    /// belonged to is already gone.
    fn forget_secret(&self, instance: &McpInstance, field: &McpField) {
        if let Err(err) = self.mcp.secrets.delete(&secret_ref(instance.id, field)) {
            tracing::warn!(%err, server = %instance.name, %field, "could not delete an MCP secret");
        }
    }
}
