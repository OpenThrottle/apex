//! Which forge CLIs are installed and signed in, for the forge settings screen.
//!
//! [`Probe`] runs each CLI with a typed argv (no shell), a timeout and an explicit `PATH`, so a
//! test can point it at a directory of stub scripts. Answers are cached for [`CACHE_TTL`];
//! [`Probe::refresh`] skips the cache (the settings screen's refresh button). Probing never fails:
//! whatever goes wrong is a [`ForgeAvailability`] with a `reason` a person can act on.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ot_agents::secrets::SecretStore;

use ot_store::domain::ForgeKind;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

/// How long an answer is reused before the CLI is asked again.
pub const CACHE_TTL: Duration = Duration::from_secs(30);

/// How long one CLI invocation may take (`az` is slow to start). Tests run stub scripts, which a
/// loaded machine can take far longer than that to start, so there it only guards against a hang.
const COMMAND_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(120)
} else {
    Duration::from_secs(10)
};

/// `fj` older than this is not supported.
const FJ_MIN: Version = Version(0, 6, 0);
/// `tea` older than this is not supported.
const TEA_MIN: Version = Version(0, 9, 0);

/// The CLI a Forgejo or Gitea pull request is opened with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ForgejoCli {
    Fj,
    Tea,
}

/// An installed CLI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliInfo {
    /// The program, such as `gh` or `az`.
    pub name: String,
    /// The version it reported (`unknown` when its output could not be read).
    pub version: String,
}

/// Whether the CLI (or, for Bitbucket, the account) is signed in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum Auth {
    /// Signed in; `account` is the login when the CLI said it.
    Yes {
        account: Option<String>,
    },
    No,
    /// Could not be told (no CLI to ask, or it does not report).
    Unknown,
}

/// What a forge needs from this machine, and whether it has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeAvailability {
    pub kind: ForgeKind,
    /// The CLI that will be used, when a usable one is installed.
    pub cli: Option<CliInfo>,
    pub authenticated: Auth,
    /// User-facing copy saying what is missing or what to do; `None` when all is well.
    pub reason: Option<String>,
}

/// Probes forge CLIs on a `PATH`, with a short cache.
#[derive(Debug)]
pub struct Probe {
    path: OsString,
    ttl: Duration,
    /// Where Bitbucket's login is looked for; without one its sign-in is unknown.
    secrets: Option<Arc<dyn SecretStore>>,
    cache: Mutex<HashMap<ForgeKind, (Instant, ForgeAvailability)>>,
}

/// The process-wide probe on the user's `PATH`, so its cache is shared.
fn shared() -> &'static Probe {
    static SHARED: OnceLock<Probe> = OnceLock::new();
    SHARED.get_or_init(|| Probe::new(default_path()))
}

/// [`Probe::probe`] on the shared system probe.
pub async fn probe(kind: ForgeKind) -> ForgeAvailability {
    shared().probe(kind).await
}

/// The environment's `PATH` plus the usual install directories a GUI-launched daemon lacks.
pub(super) fn default_path() -> OsString {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    for extra in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let extra = PathBuf::from(extra);
        if !dirs.contains(&extra) {
            dirs.push(extra);
        }
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

impl Probe {
    /// A probe that finds CLIs only on `path` (a `PATH`-style list).
    #[must_use]
    pub fn new(path: impl Into<OsString>) -> Self {
        Self {
            path: path.into(),
            ttl: CACHE_TTL,
            secrets: None,
            cache: Mutex::default(),
        }
    }

    /// A probe on the user's `PATH` plus the usual install directories (what the daemon owns).
    #[must_use]
    pub fn system() -> Self {
        Self::new(default_path())
    }

    /// The same probe checking `secrets` for Bitbucket's saved login (no network call).
    #[must_use]
    pub fn with_secrets(mut self, secrets: Arc<dyn SecretStore>) -> Self {
        self.secrets = Some(secrets);
        self
    }

    /// The same probe with another cache lifetime.
    #[must_use]
    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// The cached answer for `kind`, or a fresh one when it is older than the TTL.
    pub async fn probe(&self, kind: ForgeKind) -> ForgeAvailability {
        if let Ok(cache) = self.cache.lock()
            && let Some((at, found)) = cache.get(&kind)
            && at.elapsed() < self.ttl
        {
            return found.clone();
        }
        self.refresh(kind).await
    }

    /// Ask the CLIs again, whatever is cached.
    pub async fn refresh(&self, kind: ForgeKind) -> ForgeAvailability {
        let found = match kind {
            ForgeKind::GitHub => {
                self.simple(kind, "gh", &["auth", "status"], "gh auth login")
                    .await
            }
            ForgeKind::GitLab => {
                self.simple(kind, "glab", &["auth", "status"], "glab auth login")
                    .await
            }
            ForgeKind::Forgejo => self.forgejo().await,
            ForgeKind::AzureDevOps => self.azure().await,
            ForgeKind::Bitbucket => self.bitbucket(),
        };
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(kind, (Instant::now(), found.clone()));
        }
        found
    }

    /// Bitbucket Cloud has no CLI: signed in means a login is saved for `bitbucket.org` (the
    /// host's, not a repository's own override). Asked of the secret store; never the network.
    fn bitbucket(&self) -> ForgeAvailability {
        let kind = ForgeKind::Bitbucket;
        let (authenticated, reason) = match self.secrets.as_deref() {
            None => (
                Auth::Unknown,
                Some("Bitbucket has no CLI: connect it with an API token instead".to_owned()),
            ),
            Some(store) => {
                match super::credentials::saved_exact(store, kind, "bitbucket.org", None) {
                    Ok(Some(login)) => (
                        Auth::Yes {
                            account: Some(login.username),
                        },
                        None,
                    ),
                    Ok(None) => (
                        Auth::No,
                        Some(
                            "Not authenticated: add an API token in Source control settings"
                                .to_owned(),
                        ),
                    ),
                    Err(_) => (
                        Auth::Unknown,
                        Some("The secret store could not be read to check Bitbucket".to_owned()),
                    ),
                }
            }
        };
        ForgeAvailability {
            kind,
            cli: None,
            authenticated,
            reason,
        }
    }

    /// Every forge, probed together.
    pub async fn probe_all(&self) -> Vec<ForgeAvailability> {
        let (a, b, c, d, e) = tokio::join!(
            self.probe(ForgeKind::GitHub),
            self.probe(ForgeKind::GitLab),
            self.probe(ForgeKind::Bitbucket),
            self.probe(ForgeKind::Forgejo),
            self.probe(ForgeKind::AzureDevOps),
        );
        vec![a, b, c, d, e]
    }

    /// [`Self::probe_all`], ignoring the cache.
    pub async fn refresh_all(&self) -> Vec<ForgeAvailability> {
        let (a, b, c, d, e) = tokio::join!(
            self.refresh(ForgeKind::GitHub),
            self.refresh(ForgeKind::GitLab),
            self.refresh(ForgeKind::Bitbucket),
            self.refresh(ForgeKind::Forgejo),
            self.refresh(ForgeKind::AzureDevOps),
        );
        vec![a, b, c, d, e]
    }

    /// `gh` and `glab`: `<cli> --version`, then an auth status command that exits 0 when signed in.
    async fn simple(
        &self,
        kind: ForgeKind,
        cli: &str,
        auth_args: &[&str],
        login: &str,
    ) -> ForgeAvailability {
        let Some(info) = self.version_of(cli).await else {
            return missing(kind, format!("Not available: install `{cli}`"));
        };
        let authenticated = match self.run(cli, auth_args).await {
            Some(out) if out.success => Auth::Yes {
                account: account_from(&out.all()),
            },
            Some(_) => Auth::No,
            None => Auth::Unknown,
        };
        let reason =
            (authenticated == Auth::No).then(|| format!("Not authenticated: run `{login}`"));
        ForgeAvailability {
            kind,
            cli: Some(info),
            authenticated,
            reason,
        }
    }

    /// The Forgejo CLI a pull request is opened with: `fj` when it is installed and at least
    /// [`FJ_MIN`], else `tea` at least [`TEA_MIN`] (a version that cannot be read passes).
    pub(super) async fn forgejo_cli(&self) -> Option<ForgejoCli> {
        for (cli, name, min) in [
            (ForgejoCli::Fj, "fj", FJ_MIN),
            (ForgejoCli::Tea, "tea", TEA_MIN),
        ] {
            let Some(info) = self.version_of(name).await else {
                continue;
            };
            if Version::parse(&info.version).is_some_and(|v| v < min) {
                continue;
            }
            return Some(cli);
        }
        None
    }

    /// `fj` (0.6+) or `tea` (0.9+), preferring `fj`.
    async fn forgejo(&self) -> ForgeAvailability {
        let kind = ForgeKind::Forgejo;
        let install = "Not available: install `fj` 0.6+ or `tea` 0.9+".to_owned();
        let mut too_old = None;
        for (cli, min, auth_args, login) in [
            ("fj", FJ_MIN, ["auth", "list"], "fj auth login"),
            ("tea", TEA_MIN, ["login", "list"], "tea login add"),
        ] {
            let Some(info) = self.version_of(cli).await else {
                continue;
            };
            if Version::parse(&info.version).is_some_and(|v| v < min) {
                too_old.get_or_insert((info, cli, min));
                continue;
            }
            let authenticated = match self.run(cli, &auth_args).await {
                Some(out) if out.success => {
                    if has_table_rows(&out.stdout) {
                        Auth::Yes { account: None }
                    } else {
                        Auth::No
                    }
                }
                _ => Auth::Unknown,
            };
            let reason =
                (authenticated == Auth::No).then(|| format!("Not authenticated: run `{login}`"));
            return ForgeAvailability {
                kind,
                cli: Some(info),
                authenticated,
                reason,
            };
        }
        match too_old {
            Some((info, cli, min)) => ForgeAvailability {
                kind,
                authenticated: Auth::Unknown,
                reason: Some(format!(
                    "`{cli}` {} is too old: install `{cli}` {}+ or upgrade it",
                    info.version,
                    min.short()
                )),
                cli: Some(info),
            },
            None => missing(kind, install),
        }
    }

    /// `az` with its `azure-devops` extension, signed in to an account.
    async fn azure(&self) -> ForgeAvailability {
        let kind = ForgeKind::AzureDevOps;
        let Some(info) = self.version_of("az").await else {
            return missing(
                kind,
                "Not available: install the Azure CLI (`az`)".to_owned(),
            );
        };
        let extension = self
            .run("az", &["extension", "show", "--name", "azure-devops"])
            .await;
        if !extension.is_some_and(|out| out.success) {
            return ForgeAvailability {
                kind,
                cli: Some(info),
                authenticated: Auth::Unknown,
                reason: Some(
                    "Install the azure-devops extension: `az extension add --name azure-devops`"
                        .to_owned(),
                ),
            };
        }
        let authenticated = match self
            .run(
                "az",
                &["account", "show", "--query", "user.name", "-o", "tsv"],
            )
            .await
        {
            Some(out) if out.success => Auth::Yes {
                account: Some(out.stdout.trim().to_owned()).filter(|s| !s.is_empty()),
            },
            Some(_) => Auth::No,
            None => Auth::Unknown,
        };
        let reason =
            (authenticated == Auth::No).then(|| "Not authenticated: run `az login`".to_owned());
        ForgeAvailability {
            kind,
            cli: Some(info),
            authenticated,
            reason,
        }
    }

    /// The CLI's name and version, or `None` when it is not installed (or does not run).
    pub async fn version_of(&self, cli: &str) -> Option<CliInfo> {
        // A program's version changes only with its file: each Settings open ran `--version`
        // again for an answer known since the first (plan f7745a8b).
        let key = find_on_path(cli, &self.path).map(|exe| {
            let meta = std::fs::metadata(&exe).ok();
            let stamp = meta.as_ref().map(|m| (m.modified().ok(), m.len()));
            (cli.to_owned(), exe, stamp)
        });
        if let Some(key) = &key
            && let Ok(versions) = versions().lock()
            && let Some(info) = versions.get(key)
        {
            return Some(info.clone());
        }
        let out = self.run(cli, &["--version"]).await?;
        if !out.success {
            return None;
        }
        let first = out.stdout.lines().next().unwrap_or_default();
        let version = parse_version(first)
            .or_else(|| parse_version(out.stderr.lines().next().unwrap_or_default()));
        let info = CliInfo {
            name: cli.to_owned(),
            version: version.map_or_else(|| "unknown".to_owned(), |v| v.to_string()),
        };
        if let Some(key) = key
            && let Ok(mut versions) = versions().lock()
        {
            versions.insert(key, info.clone());
        }
        Some(info)
    }

    /// Run `program` found on this probe's `PATH`; `None` when it is not there, cannot start or
    /// times out.
    async fn run(&self, program: &str, args: &[&str]) -> Option<Out> {
        let exe = find_on_path(program, &self.path)?;
        let mut command = Command::new(exe);
        command
            .args(args)
            .env("PATH", &self.path)
            .env("NO_COLOR", "1")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GLAB_NO_PROMPT", "1")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let output = tokio::time::timeout(COMMAND_TIMEOUT, command.output())
            .await
            .ok()?
            .ok()?;
        Some(Out {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

fn missing(kind: ForgeKind, reason: String) -> ForgeAvailability {
    ForgeAvailability {
        kind,
        cli: None,
        authenticated: Auth::Unknown,
        reason: Some(reason),
    }
}

struct Out {
    success: bool,
    stdout: String,
    stderr: String,
}

impl Out {
    fn all(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }
}

/// The first executable file called `name` in a `PATH`-style list.
pub(super) fn find_on_path(name: &str, path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// A `major.minor.patch` version; missing parts are 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version(u64, u64, u64);

impl Version {
    /// A bare version such as `2.63.0` or `0.6`.
    fn parse(text: &str) -> Option<Self> {
        let core = text.split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().map_or(Some(0), |p| p.parse().ok())?;
        let patch = parts.next().map_or(Some(0), |p| p.parse().ok())?;
        Some(Self(major, minor, patch))
    }

    fn short(self) -> String {
        format!("{}.{}", self.0, self.1)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// The first version-looking word of a line: `gh version 2.63.0 (2024-11-01)` is 2.63.0.
fn parse_version(line: &str) -> Option<Version> {
    line.split_whitespace().find_map(|word| {
        let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        let word = word.strip_prefix('v').unwrap_or(word);
        if word.starts_with(|c: char| c.is_ascii_digit()) {
            Version::parse(word)
        } else {
            None
        }
    })
}

/// The login in a `Logged in to <host> account <name>` or `... as <name>` line.
fn account_from(text: &str) -> Option<String> {
    text.lines()
        .filter(|line| line.contains("Logged in to"))
        .find_map(|line| {
            let mut words = line.split_whitespace();
            words.find(|w| *w == "account" || *w == "as")?;
            let name = words
                .next()?
                .trim_matches(|c: char| c == '(' || c == ')' || c == ',');
            (!name.is_empty()).then(|| name.to_owned())
        })
}

/// Whether a CLI's table has a row below its header (`tea login list`).
fn has_table_rows(text: &str) -> bool {
    text.lines()
        .filter(|line| line.chars().any(char::is_alphanumeric))
        .count()
        > 1
}

/// A program, the file it ran from, and that file's modification time and size.
type VersionKey = (
    String,
    PathBuf,
    Option<(Option<std::time::SystemTime>, u64)>,
);

/// The versions read so far, for the daemon's lifetime.
fn versions() -> &'static Mutex<HashMap<VersionKey, CliInfo>> {
    static VERSIONS: OnceLock<Mutex<HashMap<VersionKey, CliInfo>>> = OnceLock::new();
    VERSIONS.get_or_init(Mutex::default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_from_real_looking_output() {
        for (line, want) in [
            ("gh version 2.63.0 (2024-11-01)", Some(Version(2, 63, 0))),
            ("glab 1.48.0 (2024-10-02)", Some(Version(1, 48, 0))),
            ("glab version 1.36.0", Some(Version(1, 36, 0))),
            ("fj 0.6.1", Some(Version(0, 6, 1))),
            ("tea version 0.9.2", Some(Version(0, 9, 2))),
            (
                "azure-cli                         2.67.0 *",
                Some(Version(2, 67, 0)),
            ),
            ("forgejo-cli v0.7.0-rc1", Some(Version(0, 7, 0))),
            ("no version here", None),
        ] {
            assert_eq!(parse_version(line), want, "{line}");
        }
        assert!(Version(0, 5, 9) < FJ_MIN && Version(0, 6, 0) >= FJ_MIN);
        assert!(Version(0, 8, 9) < TEA_MIN && Version(0, 9, 0) >= TEA_MIN);
    }

    #[test]
    fn accounts_are_read_from_status_text() {
        assert_eq!(
            account_from("github.com\n  ✓ Logged in to github.com account octocat (keyring)\n"),
            Some("octocat".to_owned())
        );
        assert_eq!(
            account_from("Logged in to gitlab.com as jdoe (GITLAB_TOKEN)"),
            Some("jdoe".to_owned())
        );
        assert_eq!(account_from("You are not logged in"), None);
    }

    #[test]
    fn table_rows() {
        assert!(!has_table_rows("NAME  URL  USER\n"));
        assert!(has_table_rows("NAME  URL  USER\nmain  https://x  me\n"));
    }

    #[cfg(unix)]
    mod stubs {
        use std::fs;
        use std::os::unix::fs::PermissionsExt as _;

        use super::super::*;

        /// A directory of stub CLIs; the probe's `PATH` is that directory alone.
        struct Bin(tempfile::TempDir);

        impl Bin {
            fn new() -> anyhow::Result<Self> {
                Ok(Self(tempfile::tempdir()?))
            }

            fn stub(&self, name: &str, script: &str) -> anyhow::Result<()> {
                let path = self.0.path().join(name);
                fs::write(&path, format!("#!/bin/sh\n{script}\n"))?;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
                Ok(())
            }

            fn probe(&self) -> Probe {
                Probe::new(self.0.path())
            }
        }

        #[tokio::test]
        async fn a_missing_cli_says_to_install_it() -> anyhow::Result<()> {
            let bin = Bin::new()?;
            let found = bin.probe().probe(ForgeKind::GitHub).await;
            assert_eq!(found.cli, None);
            assert_eq!(found.authenticated, Auth::Unknown);
            assert_eq!(found.reason.as_deref(), Some("Not available: install `gh`"));
            Ok(())
        }

        #[tokio::test]
        async fn an_installed_but_signed_out_cli_says_to_log_in() -> anyhow::Result<()> {
            let bin = Bin::new()?;
            bin.stub(
                "glab",
                r#"case "$1" in --version) echo "glab 1.48.0 (2024-10-02)";; *) echo "not logged in" >&2; exit 1;; esac"#,
            )?;
            let found = bin.probe().probe(ForgeKind::GitLab).await;
            assert_eq!(
                found.cli,
                Some(CliInfo {
                    name: "glab".to_owned(),
                    version: "1.48.0".to_owned()
                })
            );
            assert_eq!(found.authenticated, Auth::No);
            assert_eq!(
                found.reason.as_deref(),
                Some("Not authenticated: run `glab auth login`")
            );
            Ok(())
        }

        #[tokio::test]
        async fn a_signed_in_cli_reports_its_account() -> anyhow::Result<()> {
            let bin = Bin::new()?;
            bin.stub(
                "gh",
                r#"case "$1" in --version) echo "gh version 2.63.0 (2024-11-01)";; *) echo "github.com" >&2; echo "  Logged in to github.com account octocat (keyring)" >&2;; esac"#,
            )?;
            let found = bin.probe().probe(ForgeKind::GitHub).await;
            assert_eq!(
                found.authenticated,
                Auth::Yes {
                    account: Some("octocat".to_owned())
                }
            );
            assert_eq!(found.reason, None);
            Ok(())
        }

        #[tokio::test]
        async fn forgejo_needs_a_recent_fj_or_tea() -> anyhow::Result<()> {
            // Neither installed.
            let bin = Bin::new()?;
            let found = bin.probe().probe(ForgeKind::Forgejo).await;
            assert_eq!(found.cli, None);
            assert_eq!(
                found.reason.as_deref(),
                Some("Not available: install `fj` 0.6+ or `tea` 0.9+")
            );

            // fj too old, tea absent: reported as too old.
            bin.stub("fj", r#"echo "fj 0.5.0""#)?;
            let found = bin.probe().refresh(ForgeKind::Forgejo).await;
            assert_eq!(
                found.cli.as_ref().map(|c| c.version.as_str()),
                Some("0.5.0")
            );
            assert!(found.reason.is_some_and(|r| r.contains("too old")));

            // fj too old but tea present and signed in: tea is used.
            bin.stub(
                "tea",
                r#"case "$1" in --version) echo "tea version 0.10.1";; *) echo "NAME URL USER"; echo "main https://x me";; esac"#,
            )?;
            let found = bin.probe().refresh(ForgeKind::Forgejo).await;
            assert_eq!(found.cli.as_ref().map(|c| c.name.as_str()), Some("tea"));
            assert_eq!(found.authenticated, Auth::Yes { account: None });
            assert_eq!(found.reason, None);
            Ok(())
        }

        #[tokio::test]
        async fn fj_is_preferred_and_an_empty_login_list_is_signed_out() -> anyhow::Result<()> {
            let bin = Bin::new()?;
            bin.stub(
                "fj",
                r#"case "$1" in --version) echo "fj 0.6.1";; *) echo "NAME";; esac"#,
            )?;
            bin.stub("tea", r#"echo "tea version 0.10.1""#)?;
            let found = bin.probe().probe(ForgeKind::Forgejo).await;
            assert_eq!(found.cli.as_ref().map(|c| c.name.as_str()), Some("fj"));
            assert_eq!(found.authenticated, Auth::No);
            Ok(())
        }

        #[tokio::test]
        async fn azure_needs_the_extension_then_a_login() -> anyhow::Result<()> {
            let bin = Bin::new()?;
            bin.stub(
                "az",
                r#"case "$1" in --version) echo "azure-cli                         2.67.0 *";; extension) exit 1;; esac"#,
            )?;
            let found = bin.probe().probe(ForgeKind::AzureDevOps).await;
            assert_eq!(
                found.cli.as_ref().map(|c| c.version.as_str()),
                Some("2.67.0")
            );
            assert_eq!(
                found.reason.as_deref(),
                Some("Install the azure-devops extension: `az extension add --name azure-devops`")
            );

            bin.stub(
                "az",
                r#"case "$1" in --version) echo "azure-cli 2.67.0";; extension) echo "{}";; account) echo "me@example.com";; esac"#,
            )?;
            let found = bin.probe().refresh(ForgeKind::AzureDevOps).await;
            assert_eq!(
                found.authenticated,
                Auth::Yes {
                    account: Some("me@example.com".to_owned())
                }
            );
            assert_eq!(found.reason, None);
            Ok(())
        }

        #[tokio::test]
        async fn bitbucket_has_no_cli_and_is_not_an_install_error() -> anyhow::Result<()> {
            let bin = Bin::new()?;
            let found = bin.probe().probe(ForgeKind::Bitbucket).await;
            assert_eq!(found.cli, None);
            assert_eq!(found.authenticated, Auth::Unknown);
            let reason = found.reason.unwrap_or_default();
            assert!(reason.contains("token") && !reason.contains("install"));
            Ok(())
        }

        #[tokio::test]
        async fn bitbucket_sign_in_is_whether_a_login_is_saved() -> anyhow::Result<()> {
            use ot_agents::secrets::MemorySecretStore;

            use crate::forge::{ForgeCredential, credential_ref};
            let bin = Bin::new()?;
            let secrets = Arc::new(MemorySecretStore::new());
            let probe = || bin.probe().with_secrets(secrets.clone());
            let found = probe().refresh(ForgeKind::Bitbucket).await;
            assert_eq!(found.authenticated, Auth::No);
            assert_eq!(found.cli, None);
            let login = ForgeCredential {
                username: "me@example.com".to_owned(),
                token: "tok".to_owned(),
            };
            secrets.put(
                &credential_ref(ForgeKind::Bitbucket, "bitbucket.org", None),
                &login.to_secret()?,
            )?;
            let found = probe().refresh(ForgeKind::Bitbucket).await;
            assert_eq!(
                found.authenticated,
                Auth::Yes {
                    account: Some("me@example.com".to_owned())
                }
            );
            assert_eq!(found.reason, None);
            Ok(())
        }

        #[tokio::test]
        async fn answers_are_cached_until_refreshed() -> anyhow::Result<()> {
            let bin = Bin::new()?;
            let count = bin.0.path().join("count");
            bin.stub(
                "gh",
                &format!(
                    r#"echo x >> '{}'; case "$1" in --version) echo "gh version 2.63.0";; esac"#,
                    count.display()
                ),
            )?;
            let probe = bin.probe();
            let calls = || fs::read_to_string(&count).map(|s| s.lines().count());
            probe.probe(ForgeKind::GitHub).await;
            let first = calls()?;
            probe.probe(ForgeKind::GitHub).await;
            assert_eq!(calls()?, first);
            probe.refresh(ForgeKind::GitHub).await;
            assert!(calls()? > first);
            let expired = bin.probe().with_ttl(Duration::ZERO);
            let before = calls()?;
            expired.probe(ForgeKind::GitHub).await;
            expired.probe(ForgeKind::GitHub).await;
            // Each expired probe asks auth again; the version is kept while `gh`'s file is.
            assert!(calls()? >= before + 2);
            Ok(())
        }

        #[tokio::test]
        async fn a_version_is_read_once_until_the_program_changes() -> anyhow::Result<()> {
            let bin = Bin::new()?;
            bin.stub("glab", r#"echo "glab version 1.40.0""#)?;
            let probe = bin.probe();
            let version = |info: Option<CliInfo>| info.map(|i| i.version);
            assert_eq!(
                version(probe.version_of("glab").await).as_deref(),
                Some("1.40.0")
            );
            bin.stub("glab", r#"echo "glab version 1.41.10""#)?;
            assert_eq!(
                version(probe.version_of("glab").await).as_deref(),
                Some("1.41.10"),
                "an upgrade is a new file"
            );
            Ok(())
        }

        #[tokio::test]
        async fn probe_all_covers_every_kind() -> anyhow::Result<()> {
            let bin = Bin::new()?;
            let all = bin.probe().probe_all().await;
            assert_eq!(all.len(), ForgeKind::ALL.len());
            assert!(all.iter().all(|a| a.reason.is_some()));
            Ok(())
        }
    }
}
