//! Pure projections from each CLI's identity source to an [`AgentAccount`]. The IO lives in
//! [`super`]; these take raw text so every branch is testable with fixtures. Ported from v1's
//! `agent-account-parse.ts` and `claude-auth-status.ts`.
//!
//! Only non-secret fields are ever deserialized: a struct names exactly the fields it reads, so a
//! token in the same file has nowhere to land.

use ot_api::domain::{
    API_KEY_ACCOUNT_ID, AgentAccount, AgentAccountIdentity, CredentialKind, UnattributedReason,
};
use serde::Deserialize;

/// A string field's trimmed value; empty and non-string values read as absent.
fn text<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(de)?;
    Ok(match value {
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        _ => None,
    })
}

/// A bool field; anything else reads as `false`.
fn flag<'de, D: serde::Deserializer<'de>>(de: D) -> Result<bool, D::Error> {
    Ok(matches!(
        Option::<serde_json::Value>::deserialize(de)?,
        Some(serde_json::Value::Bool(true))
    ))
}

/// A JSON object of `T`, or `None` for anything else (garbage, an array, `null`).
fn object<T: for<'de> Deserialize<'de>>(raw: &str) -> Option<T> {
    serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(raw)
        .ok()
        .and_then(|map| serde_json::from_value(serde_json::Value::Object(map)).ok())
}

fn api_key(provider: &str) -> AgentAccount {
    AgentAccount::Identified(AgentAccountIdentity {
        provider: provider.to_owned(),
        external_account_id: API_KEY_ACCOUNT_ID.to_owned(),
        credential_kind: CredentialKind::ApiKey,
        email: None,
        org_id: None,
        org_name: None,
        plan: None,
    })
}

fn subscription(
    provider: &str,
    external_account_id: String,
    email: Option<String>,
) -> AgentAccountIdentity {
    AgentAccountIdentity {
        provider: provider.to_owned(),
        external_account_id,
        credential_kind: CredentialKind::Subscription,
        email,
        org_id: None,
        org_name: None,
        plan: None,
    }
}

/// What `claude auth status --json` reports; every field is optional and untrusted.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeStatusFile {
    #[serde(default, deserialize_with = "flag")]
    logged_in: bool,
    #[serde(default, deserialize_with = "text")]
    email: Option<String>,
    #[serde(default, deserialize_with = "text")]
    org_id: Option<String>,
    #[serde(default, deserialize_with = "text")]
    org_name: Option<String>,
    #[serde(default, deserialize_with = "text")]
    subscription_type: Option<String>,
    #[serde(default, deserialize_with = "text")]
    api_key_source: Option<String>,
}

/// The logged-in account, plan and key source from `claude auth status --json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeAuthStatus {
    pub logged_in: bool,
    pub email: Option<String>,
    pub org_id: Option<String>,
    pub org_name: Option<String>,
    pub subscription_type: Option<String>,
    /// The CLI reports an API key (`ANTHROPIC_API_KEY`, `apiKeyHelper`, …) as the active source.
    pub reports_api_key: bool,
}

/// Project `claude auth status --json` stdout; `None` when it is not a JSON object (the probe
/// failed). A logged-out CLI exits non-zero but still prints one, so the exit code is not asked.
#[must_use]
pub fn parse_claude_status(stdout: &str) -> Option<ClaudeAuthStatus> {
    let file = object::<ClaudeStatusFile>(stdout)?;
    Some(ClaudeAuthStatus {
        logged_in: file.logged_in,
        email: file.email,
        org_id: file.org_id,
        org_name: file.org_name,
        subscription_type: file.subscription_type,
        reports_api_key: file.api_key_source.is_some_and(|source| source != "none"),
    })
}

/// Claude: the key is `<orgId>:<email>`, so one person's personal and company logins are two
/// accounts. An API key (`has_api_key`: `ANTHROPIC_API_KEY` is set in the run's environment, or the
/// CLI reports one) wins over a login in `-p` mode, so it is the billed account.
#[must_use]
pub fn claude_account(status: Option<&ClaudeAuthStatus>, has_api_key: bool) -> AgentAccount {
    let provider = "claude";
    if has_api_key || status.is_some_and(|s| s.reports_api_key) {
        return api_key(provider);
    }
    let Some(status) = status else {
        return AgentAccount::unattributed(UnattributedReason::ProbeFailed);
    };
    let email = status.email.as_deref().map(str::to_lowercase);
    let key = [status.org_id.as_deref(), email.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(":");
    if !status.logged_in || key.is_empty() {
        return AgentAccount::unattributed(UnattributedReason::NotLoggedIn);
    }
    AgentAccount::Identified(AgentAccountIdentity {
        email,
        org_id: status.org_id.clone(),
        org_name: status.org_name.clone(),
        plan: status.subscription_type.clone(),
        ..subscription(provider, key, None)
    })
}

/// The two fields of Codex's `auth.json` that are read. Every other field, tokens included, is
/// skipped by the deserializer and never decoded (the `id_token` above all).
#[derive(Debug, Default, Deserialize)]
struct CodexAuthFile {
    #[serde(default, deserialize_with = "text")]
    auth_mode: Option<String>,
    #[serde(default)]
    tokens: Option<CodexTokens>,
}

#[derive(Debug, Default, Deserialize)]
struct CodexTokens {
    #[serde(default, deserialize_with = "text")]
    account_id: Option<String>,
}

/// Codex, from `$CODEX_HOME/auth.json`: reads only `auth_mode` and `tokens.account_id`, so there is
/// no email or plan. Key: the account id. `has_api_key` is `OPENAI_API_KEY` in the run's
/// environment, which wins.
#[must_use]
pub fn codex_account(auth_json: Option<&str>, has_api_key: bool) -> AgentAccount {
    let provider = "codex";
    if has_api_key {
        return api_key(provider);
    }
    let Some(file) = auth_json.and_then(object::<CodexAuthFile>) else {
        return AgentAccount::unattributed(UnattributedReason::NotLoggedIn);
    };
    if file
        .auth_mode
        .is_some_and(|mode| matches!(mode.to_lowercase().as_str(), "api_key" | "apikey"))
    {
        return api_key(provider);
    }
    match file.tokens.and_then(|tokens| tokens.account_id) {
        Some(id) => AgentAccount::Identified(subscription(provider, id, None)),
        None => AgentAccount::unattributed(UnattributedReason::NotLoggedIn),
    }
}

#[derive(Debug, Default, Deserialize)]
struct GoogleAccountsFile {
    #[serde(default, deserialize_with = "text")]
    active: Option<String>,
}

/// Antigravity (`agy`), from `~/.gemini/google_accounts.json`'s `active` (a plain email; the OAuth
/// credentials live in another file that is never read). `has_api_key` is `GEMINI_API_KEY` or
/// `GOOGLE_API_KEY` in the run's environment, which wins. Key: the email.
#[must_use]
pub fn antigravity_account(accounts_json: Option<&str>, has_api_key: bool) -> AgentAccount {
    let provider = "antigravity";
    if has_api_key {
        return api_key(provider);
    }
    match accounts_json
        .and_then(object::<GoogleAccountsFile>)
        .and_then(|file| file.active)
        .map(|email| email.to_lowercase())
    {
        Some(email) => AgentAccount::Identified(subscription(provider, email.clone(), Some(email))),
        None => AgentAccount::unattributed(UnattributedReason::NotLoggedIn),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUBSCRIPTION_JSON: &str = r#"{"authMethod":"claude.ai","email":"Dev@Example.com","loggedIn":true,"orgId":"org-1","orgName":"Example Org","subscriptionType":"team"}"#;

    fn claude(json: &str, key: bool) -> AgentAccount {
        claude_account(parse_claude_status(json).as_ref(), key)
    }

    fn not_logged_in() -> AgentAccount {
        AgentAccount::unattributed(UnattributedReason::NotLoggedIn)
    }

    fn api_key_for(provider: &str) -> AgentAccount {
        api_key(provider)
    }

    #[test]
    fn claude_keys_the_account_on_org_and_lowercased_email_and_keeps_the_plan() {
        assert_eq!(
            claude(SUBSCRIPTION_JSON, false),
            AgentAccount::Identified(AgentAccountIdentity {
                provider: "claude".to_owned(),
                external_account_id: "org-1:dev@example.com".to_owned(),
                credential_kind: CredentialKind::Subscription,
                email: Some("dev@example.com".to_owned()),
                org_id: Some("org-1".to_owned()),
                org_name: Some("Example Org".to_owned()),
                plan: Some("team".to_owned()),
            })
        );
    }

    #[test]
    fn claude_an_api_key_in_the_environment_wins_over_a_login() {
        assert_eq!(claude(SUBSCRIPTION_JSON, true), api_key_for("claude"));
    }

    #[test]
    fn claude_a_key_the_cli_reports_is_an_active_key() {
        for source in ["ANTHROPIC_API_KEY", "apiKeyHelper"] {
            let json = format!(
                r#"{{"apiKeySource":"{source}","authMethod":"claude.ai","loggedIn":true,"subscriptionType":"max"}}"#
            );
            assert_eq!(claude(&json, false), api_key_for("claude"), "{source}");
        }
    }

    #[test]
    fn claude_a_key_source_of_none_is_not_a_key() {
        let json =
            r#"{"apiKeySource":"none","email":"a@b.c","loggedIn":true,"subscriptionType":"pro"}"#;
        let account = claude(json, false);
        assert_eq!(
            account.identity().map(|i| i.credential_kind),
            Some(CredentialKind::Subscription)
        );
        assert_eq!(
            account.identity().map(|i| i.external_account_id.as_str()),
            Some("a@b.c"),
            "no org: the key is the email alone"
        );
    }

    #[test]
    fn claude_logged_out_is_not_logged_in_and_a_key_still_wins() {
        assert_eq!(claude(r#"{"loggedIn":false}"#, false), not_logged_in());
        assert_eq!(claude(r#"{"loggedIn":false}"#, true), api_key_for("claude"));
    }

    #[test]
    fn claude_logged_in_without_an_email_or_org_is_not_attributable() {
        assert_eq!(claude(r#"{"loggedIn":true}"#, false), not_logged_in());
    }

    #[test]
    fn claude_output_that_is_not_an_object_is_a_failed_probe() {
        for raw in ["", "not json", "[]", "null", "42"] {
            assert_eq!(parse_claude_status(raw), None, "{raw:?}");
            assert_eq!(
                claude(raw, false),
                AgentAccount::unattributed(UnattributedReason::ProbeFailed)
            );
        }
        assert_eq!(
            claude("", true),
            api_key_for("claude"),
            "a key needs no probe"
        );
    }

    #[test]
    fn claude_wrongly_typed_fields_read_as_absent() {
        assert_eq!(
            claude(r#"{"loggedIn":"yes","email":5}"#, false),
            not_logged_in()
        );
    }

    #[test]
    fn codex_keys_the_account_on_the_account_id_only() {
        let json = r#"{"auth_mode":"chatgpt","tokens":{"access_token":"not-read","account_id":"acct-123","id_token":"header.payload.signature","refresh_token":"x"}}"#;
        assert_eq!(
            codex_account(Some(json), false),
            AgentAccount::Identified(subscription("codex", "acct-123".to_owned(), None))
        );
    }

    #[test]
    fn codex_an_api_key_mode_or_variable_is_the_api_key_account() {
        for mode in ["apikey", "api_key", "ApiKey"] {
            let json = format!(r#"{{"auth_mode":"{mode}"}}"#);
            assert_eq!(codex_account(Some(&json), false), api_key_for("codex"));
        }
        let chatgpt = r#"{"auth_mode":"chatgpt","tokens":{"account_id":"acct-1"}}"#;
        assert_eq!(codex_account(Some(chatgpt), true), api_key_for("codex"));
        assert_eq!(codex_account(None, true), api_key_for("codex"));
    }

    #[test]
    fn codex_no_usable_auth_file_is_not_logged_in() {
        for json in [
            None,
            Some("not json"),
            Some("[]"),
            Some(r#"{"auth_mode":"chatgpt","tokens":{}}"#),
            Some(r#"{"auth_mode":"chatgpt","tokens":"x"}"#),
            Some(r#"{"tokens":{"account_id":"  "}}"#),
        ] {
            assert_eq!(codex_account(json, false), not_logged_in(), "{json:?}");
        }
    }

    #[test]
    fn antigravity_keys_the_account_on_the_active_email() {
        let account = antigravity_account(Some(r#"{"active":"Dev@Example.com","old":[]}"#), false);
        let identity = account.identity().expect("identified");
        assert_eq!(identity.external_account_id, "dev@example.com");
        assert_eq!(identity.email.as_deref(), Some("dev@example.com"));
        assert_eq!(identity.provider, "antigravity");
        assert_eq!(identity.credential_kind, CredentialKind::Subscription);
    }

    #[test]
    fn antigravity_a_key_wins_and_no_active_account_is_not_logged_in() {
        assert_eq!(antigravity_account(None, true), api_key_for("antigravity"));
        for json in [None, Some("{}"), Some(r#"{"active":null}"#), Some("broken")] {
            assert_eq!(
                antigravity_account(json, false),
                not_logged_in(),
                "{json:?}"
            );
        }
    }

    #[test]
    fn the_wire_shapes_are_snake_case_values_in_camel_case_objects() {
        let identified = serde_json::to_value(api_key_for("codex")).expect("json");
        assert_eq!(
            identified,
            serde_json::json!({
                "kind": "identified",
                "provider": "codex",
                "externalAccountId": "api_key",
                "credentialKind": "api_key",
                "email": null,
                "orgId": null,
                "orgName": null,
                "plan": null
            })
        );
        assert_eq!(
            serde_json::to_value(not_logged_in()).expect("json"),
            serde_json::json!({"kind": "unattributed", "reason": "not_logged_in"})
        );
    }
}
