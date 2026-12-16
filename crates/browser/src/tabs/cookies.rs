//! Writing imported sign-ins into the profile's browser (plan 01a27bad-f70c): `Network.setCookies`
//! on a blank tab of its own, closed straight after. Chrome stores and encrypts them itself. Only
//! the cookies handed in are written, and nothing is read back.

use serde_json::{Map, Value, json};

use super::{TabError, TabSession, string_at};

/// A cookie's `SameSite` attribute, as DevTools names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieSameSite {
    Strict,
    Lax,
    None,
}

impl CookieSameSite {
    const fn name(self) -> &'static str {
        match self {
            Self::Strict => "Strict",
            Self::Lax => "Lax",
            Self::None => "None",
        }
    }
}

/// A cookie to set, in `Network.CookieParam`'s shape. Its `Debug` never prints the value.
#[derive(Clone, PartialEq)]
pub struct NewCookie {
    pub name: String,
    pub value: String,
    /// A domain cookie (sent to subdomains too), with its leading dot. `None` for a host-only
    /// cookie, which is set by [`Self::url`] instead, so it stays host-only.
    pub domain: Option<String>,
    /// `https://<host>` (or `http://`) for a host-only cookie.
    pub url: Option<String>,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: Option<CookieSameSite>,
    /// Seconds since the Unix epoch; `None` for a session cookie.
    pub expires: Option<f64>,
}

impl std::fmt::Debug for NewCookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewCookie")
            .field("name", &self.name)
            .field("value", &"<redacted>")
            .field("domain", &self.domain)
            .field("url", &self.url)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl NewCookie {
    /// The cookie as a `Network.CookieParam`.
    #[must_use]
    pub fn param(&self) -> Value {
        let mut param = Map::new();
        param.insert("name".to_owned(), json!(self.name));
        param.insert("value".to_owned(), json!(self.value));
        if let Some(domain) = &self.domain {
            param.insert("domain".to_owned(), json!(domain));
        }
        if let Some(url) = &self.url {
            param.insert("url".to_owned(), json!(url));
        }
        param.insert("path".to_owned(), json!(self.path));
        param.insert("secure".to_owned(), json!(self.secure));
        param.insert("httpOnly".to_owned(), json!(self.http_only));
        if let Some(same_site) = self.same_site {
            param.insert("sameSite".to_owned(), json!(same_site.name()));
        }
        if let Some(expires) = self.expires {
            param.insert("expires".to_owned(), json!(expires));
        }
        Value::Object(param)
    }
}

/// What [`TabSession::set_cookies`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CookiesSet {
    /// Cookies the browser took.
    pub set: usize,
    /// Cookies it refused (a malformed name, a `__Host-` cookie with a domain, ...).
    pub refused: usize,
}

impl TabSession {
    /// Set `cookies` in the browser with `Network.setCookies`, on a blank background tab that is
    /// closed afterwards. All of them go in one call; when the browser refuses that call (one bad
    /// cookie fails it), each is set on its own and the ones it refuses are counted.
    ///
    /// # Errors
    /// When the tab cannot be made, or the connection fails.
    pub async fn set_cookies(&self, cookies: &[NewCookie]) -> Result<CookiesSet, TabError> {
        if cookies.is_empty() {
            return Ok(CookiesSet::default());
        }
        let created = self
            .cdp
            .send(
                None,
                "Target.createTarget",
                json!({ "url": "about:blank", "background": true }),
            )
            .await?;
        let target_id = string_at(&created, "Target.createTarget", "targetId")?;
        let result = self.set_cookies_on(&target_id, cookies).await;
        self.close_target(&target_id).await;
        result
    }

    async fn set_cookies_on(
        &self,
        target_id: &str,
        cookies: &[NewCookie],
    ) -> Result<CookiesSet, TabError> {
        let attached = self
            .cdp
            .send(
                None,
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
            )
            .await?;
        let session = string_at(&attached, "Target.attachToTarget", "sessionId")?;
        let session = Some(session.as_str());
        let all = self
            .cdp
            .send(
                session,
                "Network.setCookies",
                json!({ "cookies": cookies.iter().map(NewCookie::param).collect::<Vec<_>>() }),
            )
            .await;
        match all {
            Ok(_) => Ok(CookiesSet {
                set: cookies.len(),
                refused: 0,
            }),
            Err(crate::cdp::Error::Protocol { .. }) => {
                let mut out = CookiesSet::default();
                for cookie in cookies {
                    match self
                        .cdp
                        .send(
                            session,
                            "Network.setCookies",
                            json!({ "cookies": [cookie.param()] }),
                        )
                        .await
                    {
                        Ok(_) => out.set += 1,
                        Err(crate::cdp::Error::Protocol { .. }) => out.refused += 1,
                        Err(err) => return Err(err.into()),
                    }
                }
                Ok(out)
            }
            Err(err) => Err(err.into()),
        }
    }
}
