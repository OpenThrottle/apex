//! The environment an agent process gets: built from an allowlist, never inherited wholesale.
//!
//! A child receives only the base host keys ([`BASE_KEYS`], [`BASE_PREFIXES`]), what its driver
//! declares it needs to log in ([`HostEnv`]), the names an operator lists in
//! [`PASSTHROUGH_ENV`], and the run's explicit extras (`OT_RUN_ID` and friends). Everything else
//! the daemon holds (OT credentials, cloud keys) is left behind, and only its NAME is reported.
//! Whatever the source, `CLAUDE_CODE_*` (a parent Claude session's state), `OPENTHROTTLE_*`
//! (the platform's own secrets) and `OP_*` (1Password's tokens, which are `op`'s alone: plan
//! 01a2c5bb) never reach a child; only the run's explicit extras may carry them.
//!
//! An MCP server's secret (OT plan c95247a4) reaches a child only as one of the run's extras,
//! named `OT_MCP_<SERVER>_<FIELD>` and referenced as `${VAR}` in the MCP config the driver passes,
//! so its value never appears in argv. Neither this type's nor `CommandSpec`'s `Debug` prints
//! values.
//!
//! Mirrors v1's `child-env.ts`.

use std::collections::BTreeMap;
use std::ffi::OsString;

/// Host keys every child gets: the login identity, shell and locale a CLI needs to find its own
/// config and run tools. `USER` is load-bearing on macOS: the Claude CLI cannot find a Keychain
/// login without it.
pub const BASE_KEYS: &[&str] = &[
    "HOME", "LANG", "LC_ALL", "LOGNAME", "PATH", "SHELL", "TERM", "TMPDIR", "USER",
];

/// What a program on Windows needs on top of [`BASE_KEYS`]: where the system, the user's folders and
/// the temp folder are (without `SystemRoot` many do not even start), and who the user is. Windows
/// does not tell the case of a name apart, so neither does the allowlist there.
pub const WINDOWS_KEYS: &[&str] = &[
    "ALLUSERSPROFILE",
    "APPDATA",
    "COMMONPROGRAMFILES",
    "COMMONPROGRAMFILES(X86)",
    "COMMONPROGRAMW6432",
    "COMPUTERNAME",
    "COMSPEC",
    "HOMEDRIVE",
    "HOMEPATH",
    "LOCALAPPDATA",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "PATHEXT",
    "PROCESSOR_ARCHITECTURE",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMW6432",
    "PSMODULEPATH",
    "PUBLIC",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "USERDOMAIN",
    "USERNAME",
    "USERPROFILE",
    "WINDIR",
];

/// Host key prefixes every child gets (the rest of the `LC_*` locale family).
pub const BASE_PREFIXES: &[&str] = &["LC_"];

/// A comma- or whitespace-separated list of EXACT variable names admitted into every child on top
/// of the allowlist. Wildcards and malformed names are refused, never expanded.
pub const PASSTHROUGH_ENV: &str = "OPENTHROTTLE_AGENT_ENV_PASSTHROUGH";

/// Prefixes that never come from the host, whichever list asks for them.
const DENIED_PREFIXES: &[&str] = &["CLAUDE_CODE_", "OPENTHROTTLE_", "OP_"];

/// The host variables one CLI needs to authenticate: exact `keys`, plus `prefixes` passed through
/// wholesale for a CLI whose own namespace is configuration by construction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostEnv {
    pub keys: &'static [&'static str],
    pub prefixes: &'static [&'static str],
}

impl HostEnv {
    /// A CLI that needs nothing beyond the base keys.
    pub const NONE: Self = Self {
        keys: &[],
        prefixes: &[],
    };
}

/// A built environment, and the names (never values) of what was left behind. Its `Debug` prints
/// names only, since the run's extras may carry secrets.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ChildEnv {
    /// The variables to set on the child, sorted by name.
    pub vars: Vec<(OsString, OsString)>,
    /// Host variable names that were set but not admitted, sorted.
    pub dropped: Vec<String>,
}

impl ChildEnv {
    /// The value of `name`, as this module spells it.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&std::ffi::OsStr> {
        self.vars
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_os_str())
    }
}

impl std::fmt::Debug for ChildEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let vars: Vec<_> = self.vars.iter().map(|(name, _)| name).collect();
        f.debug_struct("ChildEnv")
            .field("vars", &vars)
            .field("dropped", &self.dropped)
            .finish()
    }
}

fn is_name(entry: &str) -> bool {
    let mut chars = entry.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The exact names in a [`PASSTHROUGH_ENV`] value; entries that are not plain variable names
/// (`NX_*`, `*`, `A-B`) are skipped, so a wildcard can never widen the child environment.
#[must_use]
pub fn parse_passthrough(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|entry| is_name(entry))
        .map(str::to_owned)
        .collect()
}

/// `name` as the lists above spell it: Windows takes `Path` and `PATH` for one variable.
fn spelled(name: &str) -> String {
    if cfg!(windows) {
        name.to_ascii_uppercase()
    } else {
        name.to_owned()
    }
}

fn denied(name: &str) -> bool {
    DENIED_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Build a child environment from `host` (normally the daemon's own), the driver's `policy`, and
/// the run's `extras`, which are admitted as given and win over host values.
#[must_use]
pub fn build(
    host: &[(OsString, OsString)],
    policy: HostEnv,
    extras: &[(OsString, OsString)],
) -> ChildEnv {
    let passthrough: Vec<String> = host
        .iter()
        .find(|(name, _)| name == PASSTHROUGH_ENV)
        .and_then(|(_, value)| value.to_str())
        .map(parse_passthrough)
        .unwrap_or_default();
    let allowed = |name: &str| {
        !denied(name)
            && (BASE_KEYS.contains(&name)
                || (cfg!(windows) && WINDOWS_KEYS.contains(&name))
                || BASE_PREFIXES.iter().any(|p| name.starts_with(p))
                || policy.keys.contains(&name)
                || policy.prefixes.iter().any(|p| name.starts_with(p))
                || passthrough.iter().any(|n| n == name))
    };
    let mut vars: BTreeMap<OsString, OsString> = BTreeMap::new();
    let mut dropped = Vec::new();
    for (name, value) in host {
        match name.to_str() {
            Some(text) if allowed(&spelled(text)) => {
                vars.insert(name.clone(), value.clone());
            }
            Some(text) => dropped.push(text.to_owned()),
            None => dropped.push(name.to_string_lossy().into_owned()),
        }
    }
    for (name, value) in ot_platform::program::GIT_ENV {
        vars.insert(name.into(), value.into());
    }
    for (name, value) in extras {
        // One variable for Windows, whichever case each spells it in.
        if cfg!(windows) {
            vars.retain(|host, _| !host.eq_ignore_ascii_case(name));
        }
        vars.insert(name.clone(), value.clone());
    }
    dropped.retain(|name| !extras.iter().any(|(extra, _)| extra == name.as_str()));
    dropped.sort();
    dropped.dedup();
    ChildEnv {
        vars: vars.into_iter().collect(),
        dropped,
    }
}

/// [`build`] over this process's own environment.
#[must_use]
pub fn current(policy: HostEnv, extras: &[(OsString, OsString)]) -> ChildEnv {
    let host = crate::search_path::host_env();
    build(&host, policy, extras)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(items: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        items
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    }

    fn names(env: &ChildEnv) -> Vec<&str> {
        env.vars.iter().filter_map(|(k, _)| k.to_str()).collect()
    }

    fn host() -> Vec<(OsString, OsString)> {
        pairs(&[
            ("PATH", "/usr/bin"),
            ("HOME", "/home/u"),
            ("USER", "u"),
            ("LC_CTYPE", "UTF-8"),
            ("LANG", "en_US.UTF-8"),
            ("ANTHROPIC_API_KEY", "sk-ant"),
            ("OPENAI_API_KEY", "sk-oai"),
            ("OPENTHROTTLE_MCP_AUTH_TOKEN", "secret"),
            ("CLAUDE_CODE_SSE_PORT", "1234"),
            ("CLAUDE_CONFIG_DIR", "/cfg"),
            ("DATABASE_URL", "sqlite://x"),
        ])
    }

    const CLAUDE: HostEnv = HostEnv {
        keys: &["ANTHROPIC_API_KEY", "CLAUDE_CONFIG_DIR"],
        prefixes: &[],
    };

    #[test]
    fn only_the_base_keys_pass_with_no_policy() {
        let env = build(&host(), HostEnv::NONE, &[]);
        let passed: Vec<_> = names(&env)
            .into_iter()
            // Git's settings, on Windows.
            .filter(|name| !name.starts_with("GIT_CONFIG_"))
            .collect();
        assert_eq!(passed, ["HOME", "LANG", "LC_CTYPE", "PATH", "USER"]);
        assert_eq!(
            env.dropped,
            [
                "ANTHROPIC_API_KEY",
                "CLAUDE_CODE_SSE_PORT",
                "CLAUDE_CONFIG_DIR",
                "DATABASE_URL",
                "OPENAI_API_KEY",
                "OPENTHROTTLE_MCP_AUTH_TOKEN",
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_names_are_one_whatever_their_case() {
        let host = pairs(&[
            ("SystemRoot", "C:\\Windows"),
            ("claude_code_sse_port", "1"),
            ("Temp", "C:\\Temp"),
            ("Secret", "x"),
        ]);
        let env = build(&host, HostEnv::NONE, &pairs(&[("TEMP", "D:\\")]));
        let names = names(&env);
        assert!(
            names.contains(&"SystemRoot") && names.contains(&"TEMP"),
            "{names:?}"
        );
        assert!(!names.contains(&"Temp"));
        assert_eq!(env.get("GIT_CONFIG_KEY_0"), Some("core.longpaths".as_ref()));
        assert_eq!(env.dropped, ["Secret", "claude_code_sse_port"]);
    }

    #[test]
    fn a_driver_adds_its_login_keys_but_never_claude_code_state() {
        let env = build(&host(), CLAUDE, &[]);
        let names = names(&env);
        assert!(names.contains(&"ANTHROPIC_API_KEY") && names.contains(&"CLAUDE_CONFIG_DIR"));
        assert!(!names.contains(&"CLAUDE_CODE_SSE_PORT"));
        assert!(!names.contains(&"OPENTHROTTLE_MCP_AUTH_TOKEN"));
        assert!(!names.contains(&"OPENAI_API_KEY"));
    }

    #[test]
    fn a_denied_prefix_stays_out_even_when_a_list_asks_for_it() {
        const GREEDY: HostEnv = HostEnv {
            keys: &["OPENTHROTTLE_MCP_AUTH_TOKEN"],
            prefixes: &["CLAUDE_"],
        };
        let mut host = host();
        host.extend(pairs(&[(
            PASSTHROUGH_ENV,
            "OPENAI_API_KEY, CLAUDE_CODE_SSE_PORT NX_*",
        )]));
        let env = build(&host, GREEDY, &[]);
        let names = names(&env);
        assert!(names.contains(&"OPENAI_API_KEY"), "named passthrough");
        assert!(names.contains(&"CLAUDE_CONFIG_DIR"), "driver prefix");
        assert!(!names.contains(&"CLAUDE_CODE_SSE_PORT"));
        assert!(!names.contains(&"OPENTHROTTLE_MCP_AUTH_TOKEN"));
    }

    #[test]
    fn no_one_password_variable_reaches_an_agent() {
        const GREEDY: HostEnv = HostEnv {
            keys: &["OP_CONNECT_TOKEN"],
            prefixes: &["OP_"],
        };
        let tokens = [
            "OP_CONNECT_HOST",
            "OP_CONNECT_TOKEN",
            "OP_SERVICE_ACCOUNT_TOKEN",
        ];
        let mut host = host();
        host.extend(tokens.map(|name| (name.into(), "secret".into())));
        host.extend(pairs(&[(PASSTHROUGH_ENV, "OP_SERVICE_ACCOUNT_TOKEN")]));
        let drivers = crate::Drivers::standard();
        for driver in drivers
            .capabilities()
            .iter()
            .filter_map(|c| drivers.get(&c.id))
        {
            let env = build(&host, driver.host_env(), &[]);
            let got = names(&env);
            assert!(!got.iter().any(|name| name.starts_with("OP_")), "{got:?}");
            assert!(
                tokens
                    .iter()
                    .all(|name| env.dropped.iter().any(|d| d == name))
            );
        }
        let env = build(&host, GREEDY, &[]);
        assert!(!names(&env).iter().any(|name| name.starts_with("OP_")));
    }

    #[test]
    fn debug_prints_names_never_values() {
        let extras = pairs(&[("OT_MCP_GITHUB_AUTHORIZATION", "ghp_secretvalue")]);
        let env = build(&host(), HostEnv::NONE, &extras);
        let printed = format!("{env:?}");
        assert!(printed.contains("OT_MCP_GITHUB_AUTHORIZATION"));
        assert!(!printed.contains("ghp_secretvalue"));
    }

    #[test]
    fn passthrough_refuses_wildcards_and_malformed_names() {
        assert_eq!(
            parse_passthrough("GH_TOKEN,NX_*  HTTPS_PROXY\n*,A-B,1X"),
            ["GH_TOKEN", "HTTPS_PROXY"]
        );
    }

    #[test]
    fn extras_are_admitted_as_given_and_win() {
        let extras = pairs(&[
            ("OT_RUN_ID", "run-1"),
            ("PATH", "/override"),
            ("OPENTHROTTLE_X", "explicit"),
        ]);
        let env = build(&host(), HostEnv::NONE, &extras);
        let get = |name: &str| {
            env.vars
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.to_string_lossy().into_owned())
        };
        assert_eq!(get("OT_RUN_ID").as_deref(), Some("run-1"));
        assert_eq!(get("PATH").as_deref(), Some("/override"));
        assert_eq!(get("OPENTHROTTLE_X").as_deref(), Some("explicit"));
        assert_eq!(get("USER").as_deref(), Some("u"));
    }
}
