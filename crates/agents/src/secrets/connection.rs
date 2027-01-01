//! How `op` signs in (plan 01a2c5bb): the desktop app, a service account or a Connect server. This
//! decides which one a run uses and the variables and arguments that run gets for it.
//!
//! Tokens in `otd`'s own environment win over the setting. Two kinds there at once is an error, as
//! guessing could read the wrong company's vault.

use std::ffi::{OsStr, OsString};

use ot_api::{OnePasswordConfig, OnePasswordMode, OnePasswordTokenSource};

use super::{SecretError, SecretStore};

const SERVICE_ACCOUNT_TOKEN: &str = "OP_SERVICE_ACCOUNT_TOKEN";
const CONNECT_HOST: &str = "OP_CONNECT_HOST";
const CONNECT_TOKEN: &str = "OP_CONNECT_TOKEN";

/// The longest account name or token taken.
const MAX_ACCOUNT: usize = 200;
const MAX_TOKEN: usize = 16 * 1024;

/// Where `mode`'s token is in the secret store; `None` for the desktop app, which has none.
pub(super) const fn token_ref(mode: OnePasswordMode) -> Option<&'static str> {
    match mode {
        OnePasswordMode::DesktopApp => None,
        OnePasswordMode::ServiceAccount => Some("one-password/service-account"),
        OnePasswordMode::Connect => Some("one-password/connect"),
    }
}

/// What one `op` run is given to sign in. Holds a token, so it has no `Debug`.
pub(super) struct Connection {
    pub(super) mode: OnePasswordMode,
    /// The account of the desktop app to use.
    pub(super) account: Option<String>,
    /// The mode's own variables.
    pub(super) vars: Vec<(OsString, OsString)>,
}

fn unusable(why: impl Into<String>) -> SecretError {
    SecretError::OpUnusable { why: why.into() }
}

fn filled(value: Option<&String>) -> Option<&str> {
    value.map(|v| v.trim()).filter(|v| !v.is_empty())
}

/// The mode in use, and whose token it takes.
pub(super) struct Chosen {
    pub(super) mode: OnePasswordMode,
    pub(super) source: OnePasswordTokenSource,
}

/// What `otd`'s environment says of 1Password.
pub(super) struct Environment {
    service_account: Option<String>,
    /// The host and the token, when both are there: `op` needs the two.
    connect: Option<(String, String)>,
}

impl Environment {
    pub(super) fn read(host: &[(OsString, OsString)]) -> Self {
        let var = |name: &str| {
            host.iter()
                .find(|(key, _)| key == OsStr::new(name))
                .and_then(|(_, value)| value.to_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        Self {
            service_account: var(SERVICE_ACCOUNT_TOKEN),
            connect: var(CONNECT_HOST).zip(var(CONNECT_TOKEN)),
        }
    }

    /// Whether it decides the mode, or tries to.
    pub(super) const fn is_set(&self) -> bool {
        self.service_account.is_some() || self.connect.is_some()
    }

    /// The mode in use: this environment's, else `config`'s.
    pub(super) fn choose(&self, config: &OnePasswordConfig) -> Result<Chosen, SecretError> {
        let (mode, source) = match (&self.service_account, &self.connect) {
            (Some(_), Some(_)) => {
                return Err(unusable(format!(
                    "otd's environment has both {SERVICE_ACCOUNT_TOKEN} and {CONNECT_HOST} with \
                     {CONNECT_TOKEN}: remove one of the two and restart otd"
                )));
            }
            (Some(_), None) => (
                OnePasswordMode::ServiceAccount,
                OnePasswordTokenSource::Environment,
            ),
            (None, Some(_)) => (
                OnePasswordMode::Connect,
                OnePasswordTokenSource::Environment,
            ),
            (None, None) => (config.mode, OnePasswordTokenSource::Saved),
        };
        Ok(Chosen { mode, source })
    }

    /// What a run signs in with now. Saved tokens are read from `tokens`.
    pub(super) fn connection(
        &self,
        config: &OnePasswordConfig,
        tokens: &dyn SecretStore,
    ) -> Result<Connection, SecretError> {
        let mode = self.choose(config)?.mode;
        let saved = |variable: &str| -> Result<String, SecretError> {
            let secret_ref = token_ref(mode).unwrap_or_default();
            match tokens.get(secret_ref)? {
                Some(token) => Ok(token.expose().to_owned()),
                None => Err(no_token(mode, variable)),
            }
        };
        let mut connection = Connection {
            mode,
            account: None,
            vars: Vec::new(),
        };
        match mode {
            OnePasswordMode::DesktopApp => {
                connection.account = filled(config.account.as_ref()).map(str::to_owned);
            }
            OnePasswordMode::ServiceAccount => {
                let token = match &self.service_account {
                    Some(token) => token.clone(),
                    None => saved(SERVICE_ACCOUNT_TOKEN)?,
                };
                connection
                    .vars
                    .push((SERVICE_ACCOUNT_TOKEN.into(), token.into()));
            }
            OnePasswordMode::Connect => {
                // The host first: a token never goes to one that is refused.
                let (host, token) = match &self.connect {
                    Some((host, token)) => (check_host(host)?, token.clone()),
                    None => (saved_host(config)?, saved(CONNECT_TOKEN)?),
                };
                connection.vars.push((CONNECT_HOST.into(), host.into()));
                connection.vars.push((CONNECT_TOKEN.into(), token.into()));
            }
        }
        Ok(connection)
    }

    /// Why [`Self::connection`] would fail, without reading a saved token.
    pub(super) fn problem(
        &self,
        config: &OnePasswordConfig,
        tokens: &dyn SecretStore,
    ) -> Result<(), SecretError> {
        let Chosen { mode, source } = self.choose(config)?;
        if mode == OnePasswordMode::Connect {
            match &self.connect {
                Some((host, _)) => check_host(host)?,
                None => saved_host(config)?,
            };
        }
        let variable = match mode {
            OnePasswordMode::DesktopApp => return Ok(()),
            OnePasswordMode::ServiceAccount => SERVICE_ACCOUNT_TOKEN,
            OnePasswordMode::Connect => CONNECT_TOKEN,
        };
        let secret_ref = token_ref(mode).unwrap_or_default();
        if source == OnePasswordTokenSource::Saved && !tokens.status(secret_ref)?.is_saved() {
            return Err(no_token(mode, variable));
        }
        Ok(())
    }
}

fn no_token(mode: OnePasswordMode, variable: &str) -> SecretError {
    let with = if mode == OnePasswordMode::Connect {
        format!("{CONNECT_HOST} and {variable}")
    } else {
        variable.to_owned()
    };
    unusable(format!(
        "no {} token is saved: save one, or start otd with {with} set",
        mode.name()
    ))
}

fn saved_host(config: &OnePasswordConfig) -> Result<String, SecretError> {
    filled(config.connect_host.as_ref())
        .ok_or_else(|| unusable("the Connect server's address is not set"))
        .and_then(check_host)
}

/// `host` as the URL of a Connect server, which is sent a token: `https://`, or `http://` when it is
/// this computer or a private address. What was given is not repeated, as it may hold a password.
fn check_host(host: &str) -> Result<String, SecretError> {
    let host = host.trim();
    let url = url::Url::parse(host)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
        .ok_or_else(|| {
            unusable(
                "the Connect server's address must be a URL such as https://connect.example.com",
            )
        })?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(unusable(
            "the Connect server's address must have no user name, password, query or fragment",
        ));
    }
    let near = match url.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private(),
        Some(url::Host::Ipv6(ip)) => {
            ip.is_loopback()
                || ip.is_unique_local()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|ip| ip.is_loopback() || ip.is_private())
        }
        None => false,
    };
    if url.scheme() != "https" && !near {
        return Err(unusable(
            "the Connect server's address must start with https://: http:// is only for this \
             computer or a private IP address",
        ));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// `config`, tidied, when it can be saved. A field of a mode not in use is checked too.
pub(super) fn check_config(config: OnePasswordConfig) -> Result<OnePasswordConfig, SecretError> {
    let account = filled(config.account.as_ref()).map(str::to_owned);
    if account
        .as_deref()
        .is_some_and(|a| a.len() > MAX_ACCOUNT || a.chars().any(char::is_control))
    {
        return Err(unusable(
            "the account must be a shorthand, a sign-in address or an account id",
        ));
    }
    let connect_host = match filled(config.connect_host.as_ref()) {
        Some(host) => Some(check_host(host)?),
        None if config.mode == OnePasswordMode::Connect => {
            return Err(unusable("the Connect server's address is not set"));
        }
        None => None,
    };
    Ok(OnePasswordConfig {
        mode: config.mode,
        account,
        connect_host,
    })
}

/// `token`, tidied, when it can be saved. `None` deletes the saved one.
pub(super) fn check_token(token: Option<&str>) -> Result<Option<&str>, SecretError> {
    let Some(token) = token.map(str::trim).filter(|token| !token.is_empty()) else {
        return Ok(None);
    };
    if super::is_reference(token) {
        return Err(unusable(
            "a 1Password token cannot itself be a 1Password reference: save the token",
        ));
    }
    if token.len() > MAX_TOKEN || token.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(unusable("that is not a 1Password token"));
    }
    Ok(Some(token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connect_host_is_https_unless_it_is_near() -> Result<(), SecretError> {
        for (host, kept) in [
            (
                "https://connect.example.com/",
                "https://connect.example.com",
            ),
            ("http://localhost:8080", "http://localhost:8080"),
            ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("http://[::1]:8080", "http://[::1]:8080"),
            ("http://10.1.2.3", "http://10.1.2.3"),
            ("http://172.16.0.9:8080", "http://172.16.0.9:8080"),
            (" http://192.168.1.4:8080/ ", "http://192.168.1.4:8080"),
            ("http://[fd00::1]:8080", "http://[fd00::1]:8080"),
        ] {
            assert_eq!(check_host(host)?, kept);
        }
        for host in [
            "http://connect.example.com",
            "http://localhost.example.com",
            "http://10.0.0.1.example.com",
            "http://172.32.0.1",
            "http://8.8.8.8:8080",
            "http://[2001:db8::1]",
            "ftp://10.0.0.1",
            "connect.example.com",
            "https://me:hunter2@connect.example.com",
            "https://connect.example.com/?token=hunter2",
            "",
        ] {
            let why = match check_host(host) {
                Ok(_) => panic!("{host} was taken"),
                Err(err) => err.to_string(),
            };
            assert!(!why.contains("hunter2"), "{why}");
        }
        Ok(())
    }

    #[test]
    fn a_token_is_one_word_and_no_reference() {
        assert!(matches!(check_token(Some("  ")), Ok(None)));
        assert!(matches!(check_token(Some(" ops_a \n")), Ok(Some("ops_a"))));
        for token in ["op://Work/Connect/token", "two words", "nul\0"] {
            assert!(check_token(Some(token)).is_err(), "{token:?}");
        }
    }
}
