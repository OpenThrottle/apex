//! `ot mcp …` (OT plan c95247a4): every subcommand run through the real `ot` binary against a real
//! `otd` whose secrets live in memory, never the Keychain, on a socket in a scratch folder.

use crate::common;
use std::path::PathBuf;
use std::process::Stdio;

use crate::common::{Daemon, PATIENCE, Timing, report};
use anyhow::{Context, ensure};
use ot_client::domain::{
    CheckoutKind, McpField, McpScope, McpTransport, McpValue, NewCheckout, NewRepository,
    Repository,
};
use ot_client::{Client, McpInstanceRef, NewMcpInstance, OtApiClient};
use tokio::io::AsyncWriteExt as _;
use tokio::process::Command;

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// The secret every test pipes in. Its masked hint is `ghp_…p123`.
const TOKEN: &str = "ghp_exampleTokenValue0123456789p123";
const HINT: &str = "ghp_…p123";

struct Fixture {
    otd: Daemon,
    dir: tempfile::TempDir,
}

impl Fixture {
    async fn start() -> anyhow::Result<Self> {
        common::bins::ot()?;
        let dir = tempfile::tempdir()?;
        let otd = Daemon::start(dir.path(), FAST).await?;
        Ok(Self { otd, dir })
    }

    async fn client(&self) -> anyhow::Result<Client> {
        self.otd.unix().await
    }

    /// Run `ot mcp <args>` against the test daemon with `stdin` piped; the stdout, which must
    /// have exited zero.
    async fn ot_stdin(&self, args: &[&str], stdin: &str) -> anyhow::Result<std::process::Output> {
        let mut child = Command::new(common::bins::ot()?)
            .arg("mcp")
            .args(args)
            .arg("--socket")
            .arg(&self.otd.socket)
            .env_remove("OTD_SOCKET")
            .env_remove("OTD_DB")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut pipe = child.stdin.take().context("no stdin")?;
        pipe.write_all(stdin.as_bytes()).await?;
        drop(pipe);
        // A hung `ot` fails here, naming itself, rather than running the test on for minutes
        // (OT plan 01a241c4); `kill_on_drop` ends it.
        tokio::time::timeout(PATIENCE, child.wait_with_output())
            .await
            .with_context(|| format!("ot mcp {args:?} did not finish in {PATIENCE:?}"))?
            .map_err(Into::into)
    }

    async fn ot(&self, args: &[&str]) -> anyhow::Result<String> {
        let out = self.ot_stdin(args, "").await?;
        ensure!(out.status.success(), "ot mcp {args:?}: {}", report(&out));
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// The error text of a run that must fail.
    async fn ot_fails(&self, args: &[&str], stdin: &str) -> anyhow::Result<String> {
        let out = self.ot_stdin(args, stdin).await?;
        ensure!(
            !out.status.success(),
            "ot mcp {args:?} succeeded: {}",
            report(&out)
        );
        Ok(String::from_utf8_lossy(&out.stderr).into_owned())
    }

    /// A repository with a checkout in a folder of the scratch dir; returns it and the folder.
    async fn repository(
        &self,
        client: &Client,
        name: &str,
    ) -> anyhow::Result<(Repository, PathBuf)> {
        let path = self.dir.path().join(name);
        std::fs::create_dir_all(&path)?;
        let path = ot_platform::files::canonicalize(&path)?;
        let repo = client
            .repository_register(NewRepository {
                name: name.to_owned(),
                ..NewRepository::default()
            })
            .await?;
        client
            .checkout_register(NewCheckout {
                repository_id: repo.id,
                kind: CheckoutKind::Primary,
                path: path.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok((repo, path))
    }
}

fn by_name(name: &str) -> anyhow::Result<McpInstanceRef> {
    Ok(McpInstanceRef::Name(name.parse()?))
}

async fn state_of(client: &Client, name: &str) -> anyhow::Result<ot_client::McpInstanceState> {
    client
        .mcp_list()
        .await?
        .into_iter()
        .find(|state| state.instance.name.as_str() == name)
        .with_context(|| format!("no instance {name}"))
}

async fn add_github(client: &Client) -> anyhow::Result<()> {
    client
        .mcp_add(NewMcpInstance {
            preset_key: Some("github".to_owned()),
            ..NewMcpInstance::default()
        })
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn catalog_lists_the_presets_as_text_and_json() -> anyhow::Result<()> {
    let fx = Fixture::start().await?;
    let text = fx.ot(&["catalog"]).await?;
    assert!(text.starts_with("KEY"), "{text}");
    assert!(text.contains("github"), "{text}");
    assert!(
        text.contains("http: https://api.githubcopilot.com/mcp/"),
        "{text}"
    );
    let json: serde_json::Value = serde_json::from_str(&fx.ot(&["catalog", "--json"]).await?)?;
    assert!(
        json.as_array()
            .context("not an array")?
            .iter()
            .any(|entry| entry["preset"]["key"] == "github")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn list_shows_servers_and_the_resolved_and_skipped_sets() -> anyhow::Result<()> {
    let fx = Fixture::start().await?;
    let client = fx.client().await?;
    add_github(&client).await?;
    client
        .mcp_set_enabled(by_name("github")?, McpScope::Global, Some(true))
        .await?;
    let (repo, path) = fx.repository(&client, "app").await?;
    client
        .mcp_set_enabled(
            by_name("github")?,
            McpScope::Repository(repo.id),
            Some(true),
        )
        .await?;

    let global = fx.ot(&["list"]).await?;
    assert!(global.starts_with("NAME"), "{global}");
    assert!(global.contains("github"), "{global}");
    assert!(
        global.contains("header:Authorization=(not set)"),
        "{global}"
    );
    assert!(global.contains("openthrottle"), "{global}");
    assert!(
        global.contains("A run for all repositories gets:"),
        "{global}"
    );
    assert!(
        global.contains("skipped:  github (no value is saved for header:Authorization)"),
        "{global}"
    );

    // A repository by path and by id show the same resolved set.
    let by_path = fx.ot(&["list", "--repo", &path.to_string_lossy()]).await?;
    assert!(
        by_path.contains(&format!("A run for repository {} gets:", repo.id)),
        "{by_path}"
    );
    assert!(by_path.contains("skipped:  github"), "{by_path}");
    let by_id = fx.ot(&["list", "--repo", &repo.id.to_string()]).await?;
    assert!(by_id.contains("skipped:  github"), "{by_id}");

    let json: serde_json::Value = serde_json::from_str(&fx.ot(&["list", "--json"]).await?)?;
    assert!(json["servers"].as_array().is_some_and(|s| s.len() >= 2));
    assert_eq!(
        json["resolved"]["resolution"]["skipped"][0]["name"],
        "github"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn add_makes_a_preset_or_a_custom_stdio_or_http_server() -> anyhow::Result<()> {
    let fx = Fixture::start().await?;
    let client = fx.client().await?;

    let out = fx.ot(&["add", "github", "--name", "gh-work"]).await?;
    assert!(out.contains("Added gh-work (preset github"), "{out}");
    assert!(
        out.contains("ot mcp set-secret gh-work header:Authorization"),
        "{out}"
    );
    let state = state_of(&client, "gh-work").await?;
    assert_eq!(state.instance.preset_key.as_deref(), Some("github"));
    assert!(!state.enabled_globally);

    fx.ot(&["add", "github", "--enable"]).await?;
    assert!(state_of(&client, "github").await?.enabled_globally);

    let out = fx
        .ot(&[
            "add",
            "--custom",
            "--name",
            "tools",
            "--command",
            "uvx",
            "--arg",
            "--from",
            "--arg",
            "pkg",
            "--env",
            "MODE=fast",
            "--secret-env",
            "API_KEY",
        ])
        .await?;
    assert!(
        out.contains("Added tools (custom, stdio: uvx --from pkg)"),
        "{out}"
    );
    assert!(out.contains("env:API_KEY"), "{out}");
    let state = state_of(&client, "tools").await?;
    let McpTransport::Stdio { command, args, env } = &state.instance.transport else {
        anyhow::bail!("not stdio");
    };
    assert_eq!(
        (command.as_str(), args.as_slice()),
        ("uvx", &["--from".to_owned(), "pkg".to_owned()][..])
    );
    assert_eq!(env["MODE"], McpValue::plain("fast"));
    assert_eq!(env["API_KEY"], McpValue::secret(None));

    fx.ot(&[
        "add",
        "--custom",
        "--name",
        "remote",
        "--url",
        "https://example.com/mcp",
        "--header",
        "X-Team: blue",
        "--secret-header",
        "Authorization",
    ])
    .await?;
    let state = state_of(&client, "remote").await?;
    let McpTransport::Http { url, headers } = &state.instance.transport else {
        anyhow::bail!("not http");
    };
    assert_eq!(url, "https://example.com/mcp");
    assert_eq!(headers["X-Team"], McpValue::plain("blue"));
    assert_eq!(headers["Authorization"], McpValue::secret(None));

    // A custom server needs a name and a transport; a preset and --custom do not mix.
    assert!(
        !fx.ot_fails(&["add", "--custom", "--command", "x"], "")
            .await?
            .is_empty()
    );
    assert!(
        !fx.ot_fails(&["add", "--custom", "--name", "bare"], "")
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn set_secret_reads_stdin_and_prints_only_the_masked_hint() -> anyhow::Result<()> {
    let fx = Fixture::start().await?;
    let client = fx.client().await?;
    add_github(&client).await?;
    fx.ot(&[
        "add",
        "--custom",
        "--name",
        "local",
        "--command",
        "srv",
        "--secret-env",
        "TOKEN",
    ])
    .await?;

    // The field spelled out, the value piped with its trailing newline.
    let out = fx
        .ot_stdin(
            &["set-secret", "github", "header:Authorization"],
            &format!("{TOKEN}\n"),
        )
        .await?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stdout,
        format!("Saved header:Authorization for github: {HINT}\n")
    );
    assert!(!stdout.contains(TOKEN) && !stderr.contains(TOKEN));
    let hint = |state: &ot_client::McpInstanceState, field: &McpField| {
        state
            .instance
            .transport
            .fields()
            .into_iter()
            .find_map(|(f, v)| match v {
                McpValue::Secret { hint, .. } if f == *field => hint.clone(),
                _ => None,
            })
    };
    let auth = McpField::Header("Authorization".to_owned());
    assert_eq!(
        hint(&state_of(&client, "github").await?, &auth).as_deref(),
        Some(HINT)
    );

    // A bare name is a header on an HTTP server and an env var on a stdio one.
    let out = fx
        .ot_stdin(&["set-secret", "github", "Authorization"], TOKEN)
        .await?;
    assert!(out.status.success());
    let out = fx
        .ot_stdin(&["set-secret", "local", "TOKEN"], TOKEN)
        .await?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("Saved env:TOKEN for local: "));

    // No value, no save; and the value is never an argument.
    assert!(
        fx.ot_fails(&["set-secret", "github", "Authorization"], "\n")
            .await?
            .contains("no secret")
    );
    assert!(
        !fx.ot_fails(&["set-secret", "github", "Authorization", TOKEN], "")
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn allow_tools_narrows_the_list_and_star_allows_all() -> anyhow::Result<()> {
    let fx = Fixture::start().await?;
    let client = fx.client().await?;
    add_github(&client).await?;

    let out = fx
        .ot(&["allow-tools", "github", "get_issue", "list_issues"])
        .await?;
    assert_eq!(
        out,
        "github may call without asking: get_issue, list_issues\n"
    );
    assert_eq!(
        state_of(&client, "github").await?.instance.allowed_tools,
        ["get_issue", "list_issues"]
    );
    fx.ot(&["allow-tools", "github", "get_issue", "*"]).await?;
    assert_eq!(
        state_of(&client, "github").await?.instance.allowed_tools,
        ["*"]
    );
    assert!(
        !fx.ot_fails(&["allow-tools", "github", "bad tool"], "")
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn enable_disable_and_reset_work_globally_and_per_repository() -> anyhow::Result<()> {
    let fx = Fixture::start().await?;
    let client = fx.client().await?;
    add_github(&client).await?;
    let (repo, path) = fx.repository(&client, "app").await?;
    let path = path.to_string_lossy().into_owned();

    // Global is the default.
    let out = fx.ot(&["enable", "github"]).await?;
    assert_eq!(out, "github is now on for all repositories.\n");
    assert!(state_of(&client, "github").await?.enabled_globally);

    // A repository by path overrides it; by id works too.
    let out = fx.ot(&["disable", "github", "--repo", &path]).await?;
    assert!(
        out.contains(&format!("is now off for repository {}", repo.id)),
        "{out}"
    );
    let state = state_of(&client, "github").await?;
    assert!(state.enabled_globally);
    assert_eq!(state.repository_overrides.len(), 1);
    assert!(!state.repository_overrides[0].enabled);
    fx.ot(&["enable", "github", "--repo", &repo.id.to_string()])
        .await?;
    assert!(state_of(&client, "github").await?.repository_overrides[0].enabled);

    // Reset clears the override.
    let out = fx.ot(&["reset", "github", "--repo", &path]).await?;
    assert!(out.contains("follows the global setting"), "{out}");
    assert!(
        state_of(&client, "github")
            .await?
            .repository_overrides
            .is_empty()
    );

    fx.ot(&["disable", "github", "--global"]).await?;
    assert!(!state_of(&client, "github").await?.enabled_globally);

    // A folder in no repository is an error, not the global scope.
    let elsewhere = tempfile::tempdir()?;
    let err = fx
        .ot_fails(
            &[
                "enable",
                "github",
                "--repo",
                &elsewhere.path().to_string_lossy(),
            ],
            "",
        )
        .await?;
    assert!(err.contains("not in a registered repository"), "{err}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_deletes_a_server_but_not_the_built_in_one() -> anyhow::Result<()> {
    let fx = Fixture::start().await?;
    let client = fx.client().await?;
    add_github(&client).await?;

    assert_eq!(fx.ot(&["remove", "github"]).await?, "Removed github.\n");
    assert!(
        client
            .mcp_list()
            .await?
            .iter()
            .all(|state| state.instance.name.as_str() != "github")
    );
    assert!(!fx.ot_fails(&["remove", "github"], "").await?.is_empty());
    assert!(
        !fx.ot_fails(&["remove", "openthrottle"], "")
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn oauth_servers_take_a_client_from_stdin_and_list_their_sign_in_state() -> anyhow::Result<()>
{
    let fx = Fixture::start().await?;
    let client = fx.client().await?;
    let added = fx.ot(&["add", "slack"]).await?;
    assert!(added.contains("ot mcp oauth-client slack"), "{added}");
    let list = fx.ot(&["list"]).await?;
    assert!(list.contains("oauth: needs a client"), "{list}");
    // Signing in needs the client first.
    let refused = fx.ot_fails(&["login", "slack", "--no-wait"], "").await?;
    assert!(
        refused.contains("no dynamic client registration"),
        "{refused}"
    );

    let set = fx
        .ot_stdin(
            &["oauth-client", "slack", "--client-id", "123.456"],
            "slack-client-secret-0123456789\n",
        )
        .await?;
    ensure!(
        set.status.success(),
        "{}",
        String::from_utf8_lossy(&set.stderr)
    );
    let out = String::from_utf8_lossy(&set.stdout);
    assert!(out.contains("client 123.456 (secret slac…6789)"), "{out}");
    assert!(!out.contains("client-secret-0123"));
    let state = state_of(&client, "slack").await?;
    let own = state
        .instance
        .auth
        .oauth()
        .and_then(|o| o.own_client.clone())
        .context("own client")?;
    assert_eq!(own.client_id, "123.456");
    assert!(fx.ot(&["list"]).await?.contains("oauth: signed out"));

    // A public client (nothing piped), then none at all.
    let public = fx
        .ot(&["oauth-client", "slack", "--client-id", "789"])
        .await?;
    assert!(public.contains("client 789."), "{public}");
    let cleared = fx.ot(&["oauth-client", "slack", "--clear"]).await?;
    assert!(cleared.contains("no client of its own"), "{cleared}");

    // A preset added with --oauth drops its static header and says how to sign in.
    let linear = fx.ot(&["add", "linear", "--oauth"]).await?;
    assert!(linear.contains("ot mcp login linear"), "{linear}");
    assert!(!linear.contains("set-secret"), "{linear}");
    fx.ot(&["logout", "linear"]).await?;
    Ok(())
}

/// A repository's `.mcp.json` for the import tests: a stdio server with a literal (placeholder)
/// token, an HTTP one reading `${VAR}`, and one named like the GitHub preset.
fn import_fixture() -> String {
    format!(
        r#"{{"mcpServers": {{
  "tools": {{"command": "sh", "env": {{"GITHUB_TOKEN": "{TOKEN}", "MODE": "ro"}}}},
  "remote": {{"type": "http", "url": "https://mcp.example.com/mcp",
              "headers": {{"Authorization": "Bearer ${{EXAMPLE_TOKEN}}"}}}},
  "github": {{"type": "http", "url": "https://mcp.example.com/gh"}}
}}}}"#
    )
}

#[tokio::test]
async fn import_lists_candidates_without_importing() -> anyhow::Result<()> {
    let fixture = Fixture::start().await?;
    let client = fixture.client().await?;
    add_github(&client).await?;
    let (_, path) = fixture.repository(&client, "api").await?;
    std::fs::write(path.join(".mcp.json"), import_fixture())?;
    let repo = path.to_string_lossy().into_owned();

    let out = fixture.ot(&["import", "--repo", &repo]).await?;
    assert!(!out.contains(TOKEN), "{out}");
    assert!(out.contains(HINT), "{out}");
    for word in [
        "FILE",
        "EXISTS",
        "CHANGED",
        ".mcp.json",
        "tools",
        "remote",
        "github",
    ] {
        assert!(out.contains(word), "{word}: {out}");
    }
    // Listing imports nothing.
    assert_eq!(client.mcp_list().await?.len(), 2);

    let json = fixture.ot(&["import", "--repo", &repo, "--json"]).await?;
    let scan: ot_client::McpImportScan = serde_json::from_str(&json)?;
    assert_eq!(scan.candidates.len(), 3);
    assert!(!json.contains(TOKEN));

    let help = fixture.ot(&["import", "--help"]).await?;
    assert!(help.contains("--pick") && help.contains("--rename") && help.contains("--all"));
    Ok(())
}

#[tokio::test]
async fn import_picks_renames_and_shows_only_hints() -> anyhow::Result<()> {
    let fixture = Fixture::start().await?;
    let client = fixture.client().await?;
    add_github(&client).await?;
    let (repo, path) = fixture.repository(&client, "api").await?;
    std::fs::write(path.join(".mcp.json"), import_fixture())?;
    let at = path.to_string_lossy().into_owned();

    let out = fixture
        .ot(&[
            "import",
            "--repo",
            &at,
            "--pick",
            "tools",
            "--pick",
            "github",
            "--rename",
            "github=gh-repo",
        ])
        .await?;
    assert!(!out.contains(TOKEN), "{out}");
    assert!(
        out.contains("Imported tools") && out.contains("Imported gh-repo"),
        "{out}"
    );
    assert!(out.contains(HINT), "{out}");
    let tools = state_of(&client, "tools").await?;
    assert!(!tools.enabled_globally);
    assert_eq!(tools.repository_overrides.len(), 1);
    assert_eq!(tools.repository_overrides[0].repository_id, repo.id);

    // A pick that is not there, and a rename that is not a slug, fail without importing.
    let err = fixture
        .ot_fails(&["import", "--repo", &at, "--pick", "nope"], "")
        .await?;
    assert!(err.contains("nope"), "{err}");
    let err = fixture
        .ot_fails(
            &[
                "import",
                "--repo",
                &at,
                "--pick",
                "remote",
                "--rename",
                "remote=Bad Name",
            ],
            "",
        )
        .await?;
    assert!(err.contains("not a valid server name"), "{err}");
    assert!(state_of(&client, "remote").await.is_err());
    Ok(())
}

#[tokio::test]
async fn import_all_suffixes_a_clash() -> anyhow::Result<()> {
    let fixture = Fixture::start().await?;
    let client = fixture.client().await?;
    add_github(&client).await?;
    let (_, path) = fixture.repository(&client, "api").await?;
    std::fs::write(path.join(".mcp.json"), import_fixture())?;
    let at = path.to_string_lossy().into_owned();

    let out = fixture.ot(&["import", "--repo", &at, "--all"]).await?;
    assert!(!out.contains(TOKEN), "{out}");
    assert!(out.contains("Imported github-2"), "{out}");
    assert!(out.contains("EXAMPLE_TOKEN"), "{out}");
    let github = state_of(&client, "github-2").await?;
    let McpTransport::Http { url, .. } = &github.instance.transport else {
        anyhow::bail!("github-2 is an HTTP server");
    };
    assert_eq!(url, "https://mcp.example.com/gh");

    // The file is now imported: a change to it shows on the next listing.
    let listed = fixture.ot(&["import", "--repo", &at]).await?;
    assert!(!listed.contains(" yes"), "{listed}");
    std::fs::write(
        path.join(".mcp.json"),
        import_fixture().replace("\"ro\"", "\"rw\""),
    )?;
    let listed = fixture.ot(&["import", "--repo", &at]).await?;
    assert!(listed.contains(" yes"), "{listed}");
    Ok(())
}
