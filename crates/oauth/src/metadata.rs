//! The metadata a sign-in discovers, and the URLs it is looked for at: protected-resource metadata
//! (RFC 9728) and authorization server metadata (RFC 8414, or OpenID Connect discovery), as the
//! MCP authorization spec orders them.

use serde::Deserialize;
use url::Url;

use crate::OAuthError;

/// RFC 9728 protected-resource metadata: which authorization servers issue tokens for the server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ResourceMetadata {
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub authorization_servers: Vec<String>,
    #[serde(default)]
    pub scopes_supported: Vec<String>,
}

/// RFC 8414 authorization server metadata, the fields a sign-in uses.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ServerMetadata {
    #[serde(default)]
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    #[serde(default)]
    pub registration_endpoint: Option<String>,
    /// The server takes an HTTPS URL of the client's metadata as its `client_id` (Client ID
    /// Metadata Documents), so no registration is needed: [`crate::CLIENT_METADATA_URL`].
    #[serde(default)]
    pub client_id_metadata_document_supported: bool,
    #[serde(default)]
    pub code_challenge_methods_supported: Option<Vec<String>>,
    #[serde(default)]
    pub token_endpoint_auth_methods_supported: Option<Vec<String>>,
    #[serde(default)]
    pub scopes_supported: Vec<String>,
}

impl ServerMetadata {
    /// Check the endpoints are URLs a token may be sent to, and that S256 PKCE is not ruled out.
    ///
    /// # Errors
    /// [`OAuthError::Metadata`] naming what is wrong.
    pub fn check(&self) -> Result<(), OAuthError> {
        check_endpoint(&self.authorization_endpoint)?;
        check_endpoint(&self.token_endpoint)?;
        if let Some(registration) = &self.registration_endpoint {
            check_endpoint(registration)?;
        }
        if let Some(methods) = &self.code_challenge_methods_supported
            && !methods.iter().any(|method| method == "S256")
        {
            return Err(OAuthError::Metadata(
                "the authorization server does not support PKCE with S256".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Parse `url`, and refuse anything but `https`, or plain `http` to this machine (a local server,
/// or a test's fake).
///
/// # Errors
/// [`OAuthError::Metadata`] for a URL a token must not be sent to.
pub fn check_endpoint(url: &str) -> Result<Url, OAuthError> {
    let parsed = Url::parse(url).map_err(|err| OAuthError::Metadata(format!("{url:?}: {err}")))?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if is_loopback(&parsed) => Ok(parsed),
        _ => Err(OAuthError::Metadata(format!(
            "{url:?} is not https (plain http is allowed only for 127.0.0.1 and localhost)"
        ))),
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(domain)) => domain == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// `path` without its trailing slash; `""` for the root.
fn path_of(url: &Url) -> &str {
    url.path().trim_end_matches('/')
}

fn at(url: &Url, path: &str) -> String {
    let mut out = url.clone();
    out.set_path(path);
    out.set_query(None);
    out.set_fragment(None);
    out.into()
}

/// Where to look for the protected-resource metadata of the server at `server` when its 401 did
/// not say: under the server's path first, then at the root (RFC 9728 § 3.1).
#[must_use]
pub fn resource_metadata_urls(server: &Url) -> Vec<String> {
    let path = path_of(server);
    let mut urls = Vec::new();
    if !path.is_empty() {
        urls.push(at(
            server,
            &format!("/.well-known/oauth-protected-resource{path}"),
        ));
    }
    urls.push(at(server, "/.well-known/oauth-protected-resource"));
    urls
}

/// Where to look for the metadata of the authorization server `issuer`: RFC 8414, then OpenID
/// Connect discovery with the path inserted, then appended (the MCP spec's order).
#[must_use]
pub fn server_metadata_urls(issuer: &Url) -> Vec<String> {
    let path = path_of(issuer);
    if path.is_empty() {
        vec![
            at(issuer, "/.well-known/oauth-authorization-server"),
            at(issuer, "/.well-known/openid-configuration"),
        ]
    } else {
        vec![
            at(
                issuer,
                &format!("/.well-known/oauth-authorization-server{path}"),
            ),
            at(issuer, &format!("/.well-known/openid-configuration{path}")),
            at(issuer, &format!("{path}/.well-known/openid-configuration")),
        ]
    }
}

/// What a `WWW-Authenticate: Bearer …` challenge says: where the resource metadata is, and the
/// scope the server wants.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Challenge {
    pub resource_metadata: Option<String>,
    pub scope: Option<String>,
}

/// Parse the parameters of a `Bearer` challenge (`key="value"` or `key=token`, comma separated).
#[must_use]
pub fn parse_challenge(header: &str) -> Challenge {
    let mut challenge = Challenge::default();
    let rest = header.trim();
    let Some(rest) = rest
        .get(..6)
        .filter(|scheme| scheme.eq_ignore_ascii_case("bearer"))
        .map(|_| &rest[6..])
    else {
        return challenge;
    };
    let mut chars = rest.chars().peekable();
    loop {
        // Key.
        while chars.peek().is_some_and(|c| *c == ',' || c.is_whitespace()) {
            chars.next();
        }
        let key: String = std::iter::from_fn(|| chars.next_if(|c| *c != '=' && *c != ','))
            .collect::<String>()
            .trim()
            .to_ascii_lowercase();
        if key.is_empty() && chars.peek().is_none() {
            break;
        }
        if chars.next_if_eq(&'=').is_none() {
            continue;
        }
        // Value: quoted (with `\` escapes) or a token.
        let value = if chars.next_if_eq(&'"').is_some() {
            let mut value = String::new();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => value.extend(chars.next()),
                    '"' => break,
                    c => value.push(c),
                }
            }
            value
        } else {
            std::iter::from_fn(|| chars.next_if(|c| *c != ','))
                .collect::<String>()
                .trim()
                .to_owned()
        };
        match key.as_str() {
            "resource_metadata" => challenge.resource_metadata = Some(value),
            "scope" => challenge.scope = Some(value),
            _ => {}
        }
    }
    challenge
}

/// Which `token_endpoint_auth_method` to use with a client secret: `client_secret_basic` unless
/// the server lists methods without it but with `client_secret_post` (RFC 8414's default is basic).
#[must_use]
pub fn secret_auth_method(metadata: &ServerMetadata) -> &'static str {
    match &metadata.token_endpoint_auth_methods_supported {
        Some(methods)
            if !methods.iter().any(|m| m == "client_secret_basic")
                && methods.iter().any(|m| m == "client_secret_post") =>
        {
            "client_secret_post"
        }
        _ => "client_secret_basic",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_metadata_is_looked_for_under_the_path_then_at_the_root() -> anyhow::Result<()> {
        assert_eq!(
            resource_metadata_urls(&Url::parse("https://mcp.linear.app/mcp")?),
            [
                "https://mcp.linear.app/.well-known/oauth-protected-resource/mcp",
                "https://mcp.linear.app/.well-known/oauth-protected-resource",
            ]
        );
        assert_eq!(
            resource_metadata_urls(&Url::parse("https://mcp.stripe.com")?),
            ["https://mcp.stripe.com/.well-known/oauth-protected-resource"]
        );
        Ok(())
    }

    #[test]
    fn server_metadata_tries_rfc_8414_then_openid() -> anyhow::Result<()> {
        assert_eq!(
            server_metadata_urls(&Url::parse("https://auth.example.com")?),
            [
                "https://auth.example.com/.well-known/oauth-authorization-server",
                "https://auth.example.com/.well-known/openid-configuration",
            ]
        );
        assert_eq!(
            server_metadata_urls(&Url::parse("https://auth.example.com/tenant1/")?),
            [
                "https://auth.example.com/.well-known/oauth-authorization-server/tenant1",
                "https://auth.example.com/.well-known/openid-configuration/tenant1",
                "https://auth.example.com/tenant1/.well-known/openid-configuration",
            ]
        );
        Ok(())
    }

    #[test]
    fn a_bearer_challenge_names_its_metadata_and_scope() {
        let header = r#"Bearer error="invalid_token", resource_metadata="https://mcp.example.com/.well-known/oauth-protected-resource", scope="read write""#;
        assert_eq!(
            parse_challenge(header),
            Challenge {
                resource_metadata: Some(
                    "https://mcp.example.com/.well-known/oauth-protected-resource".to_owned()
                ),
                scope: Some("read write".to_owned()),
            }
        );
        assert_eq!(
            parse_challenge("bearer resource_metadata=https://x.example/m"),
            Challenge {
                resource_metadata: Some("https://x.example/m".to_owned()),
                scope: None,
            }
        );
        assert_eq!(parse_challenge(r#"Basic realm="x""#), Challenge::default());
        assert_eq!(parse_challenge("Bearer"), Challenge::default());
    }

    #[test]
    fn metadata_parses_and_needs_s256_when_it_lists_methods() -> anyhow::Result<()> {
        let metadata: ServerMetadata = serde_json::from_str(
            r#"{"issuer":"https://auth.example.com","authorization_endpoint":"https://auth.example.com/authorize",
               "token_endpoint":"https://auth.example.com/token","registration_endpoint":"https://auth.example.com/register",
               "code_challenge_methods_supported":["S256"],"response_types_supported":["code"]}"#,
        )?;
        metadata.check()?;
        assert_eq!(
            metadata.registration_endpoint.as_deref(),
            Some("https://auth.example.com/register")
        );
        assert!(!metadata.client_id_metadata_document_supported);
        let cimd: ServerMetadata = serde_json::from_str(
            r#"{"authorization_endpoint":"https://auth.example.com/authorize",
               "token_endpoint":"https://auth.example.com/token",
               "client_id_metadata_document_supported":true}"#,
        )?;
        assert!(cimd.client_id_metadata_document_supported);
        let plain_only = ServerMetadata {
            code_challenge_methods_supported: Some(vec!["plain".to_owned()]),
            ..metadata.clone()
        };
        assert!(plain_only.check().is_err());
        let unlisted = ServerMetadata {
            code_challenge_methods_supported: None,
            ..metadata
        };
        unlisted.check()?;
        let resource: ResourceMetadata = serde_json::from_str(
            r#"{"resource":"https://mcp.example.com/mcp","authorization_servers":["https://auth.example.com"]}"#,
        )?;
        assert_eq!(resource.authorization_servers, ["https://auth.example.com"]);
        Ok(())
    }

    #[test]
    fn tokens_go_only_to_https_or_this_machine() {
        assert!(check_endpoint("https://auth.example.com/token").is_ok());
        assert!(check_endpoint("http://127.0.0.1:8080/token").is_ok());
        assert!(check_endpoint("http://localhost/token").is_ok());
        assert!(check_endpoint("http://[::1]:9/token").is_ok());
        assert!(check_endpoint("http://auth.example.com/token").is_err());
        assert!(check_endpoint("ftp://x").is_err());
        assert!(check_endpoint("not a url").is_err());
    }

    #[test]
    fn a_secret_goes_in_basic_unless_only_post_is_offered() {
        let mut metadata = ServerMetadata::default();
        assert_eq!(secret_auth_method(&metadata), "client_secret_basic");
        metadata.token_endpoint_auth_methods_supported =
            Some(vec!["none".to_owned(), "client_secret_post".to_owned()]);
        assert_eq!(secret_auth_method(&metadata), "client_secret_post");
    }
}
