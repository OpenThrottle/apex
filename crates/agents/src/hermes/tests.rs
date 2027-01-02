use ot_api::domain::McpResolvedValue;

use super::*;
use crate::testing::{assert_context_overflow, assert_not_context_overflow, assert_usage_limited};

fn request() -> RunRequest {
    RunRequest {
        permission: PermissionMode::Bypass,
        ..RunRequest::new("fix the tests", Uuid::nil())
    }
}

/// A driver whose folders are in `dir`.
fn driver(dir: &Path) -> HermesDriver {
    HermesDriver {
        program: "hermes".into(),
        sandbox: Some(guard::SANDBOX_EXEC.into()),
        home: Some(dir.join("home")),
        hermes_home: Some(dir.join("home/.hermes")),
        root: Some(dir.join("threads")),
    }
}

fn env<'a>(spec: &'a CommandSpec, name: &str) -> Option<&'a Path> {
    spec.env
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| Path::new(value))
}

fn decode(lines: &[&str]) -> Vec<AgentEvent> {
    let mut decoder = HermesDecoder::default();
    lines.iter().flat_map(|line| decoder.decode(line)).collect()
}

#[cfg(unix)]
#[test]
fn a_run_is_never_started_without_the_sandbox() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let bare = HermesDriver {
        sandbox: None,
        ..driver(dir.path())
    };
    assert!(bare.unavailable().is_some_and(|why| why.contains("skills")));
    assert!(
        bare.command(&request())
            .is_err_and(|why| why.contains("skills"))
    );
    let spec = driver(dir.path())
        .command(&request())
        .map_err(anyhow::Error::msg)?;
    assert_eq!(spec.program, guard::SANDBOX_EXEC);
    assert_eq!(spec.args[0], "-f");
    let profile = std::fs::read_to_string(&spec.args[1])?;
    let skills = ot_platform::files::canonicalize(dir.path())?.join("home/.agents");
    assert!(
        profile.contains(&format!("(subpath \"{}\")", skills.display())),
        "{profile}"
    );
    Ok(())
}

#[test]
fn only_the_tested_release_line_runs() {
    let driver = HermesDriver::default();
    for version in [
        "Hermes Agent v1.0.2 (2026.9.24) · stable · local 750c82d8c6ea",
        "Hermes Agent v1.0.9",
    ] {
        assert_eq!(driver.unsupported_version(version), None, "{version}");
    }
    for version in [
        "Hermes Agent v0.23.6",
        "Hermes Agent v1.1.0 (2027.1.2)",
        "something else",
    ] {
        assert!(
            driver
                .unsupported_version(version)
                .is_some_and(|why| why.contains("1.0 only") && why.contains(version)),
            "{version}"
        );
    }
}

#[test]
fn less_than_full_access_is_refused() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    for permission in [PermissionMode::Default, PermissionMode::AcceptEdits] {
        let request = RunRequest {
            permission,
            ..request()
        };
        assert!(
            driver(dir.path())
                .command(&request)
                .is_err_and(|why| why.contains("full access"))
        );
    }
    assert!(!dir.path().join("threads").exists());
    Ok(())
}

#[test]
fn the_flags_follow_the_prompt() {
    let dir = Path::new("/nowhere");
    let with = |model: &str, effort: Option<&str>| {
        let request = RunRequest {
            model: Some(model.to_owned()),
            effort: effort.map(str::to_owned),
            ..request()
        };
        driver(dir).args(&request, "p")[6..].to_vec()
    };
    assert_eq!(with("default", None), ["hermes", "fix the tests"]);
    assert_eq!(
        with("openrouter/anthropic/claude-sonnet-5.5", Some("high")),
        [
            "hermes",
            "fix the tests",
            "--provider=openrouter",
            "--model=anthropic/claude-sonnet-5.5",
            "--reasoning=high",
        ]
    );
    assert_eq!(with("gpt-6", None)[2..], ["--model=gpt-6"]);
}

#[test]
fn an_unknown_effort_is_refused() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let request = RunRequest {
        effort: Some("huge".to_owned()),
        ..request()
    };
    assert!(driver(dir.path()).command(&request).is_err());
    Ok(())
}

#[test]
fn a_thread_keeps_its_home_and_its_model() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let driver = driver(dir.path());
    let id = Uuid::from_u128(7);
    let run = |session: Session, model: Option<&str>| {
        driver.command(&RunRequest {
            session,
            model: model.map(str::to_owned),
            ..request()
        })
    };
    let gone = run(Session::Resume(id.to_string()), None);
    assert!(gone.is_err_and(|why| why.contains("no longer")));
    let first = run(Session::New(id), Some("a/b")).map_err(anyhow::Error::msg)?;
    let again = run(Session::Resume(id.to_string()), Some("a/b")).map_err(anyhow::Error::msg)?;
    assert_eq!(env(&first, HOME_ENV), env(&again, HOME_ENV));
    for model in [None, Some("default"), Some("a/c")] {
        assert!(
            run(Session::Resume(id.to_string()), model)
                .is_err_and(|why| why.contains("cannot change the model"))
        );
    }
    // It names a folder.
    assert!(run(Session::Resume("../../etc".to_owned()), None).is_err());
    let fork = Session::Fork {
        from: id.to_string(),
        new: Uuid::nil(),
    };
    assert!(run(fork, None).is_err());

    let mut decoder = driver.decoder_for(&first);
    assert_eq!(
        decoder.decode(r#"{"type":"system","model":""}"#)[0],
        AgentEvent::SessionStarted {
            session_id: id.to_string(),
            model: None
        }
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_thread_has_the_users_login_and_not_the_rest() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir()?;
    let hermes = dir.path().join("home/.hermes");
    std::fs::create_dir_all(hermes.join("tools"))?;
    std::fs::create_dir_all(hermes.join("installs"))?;
    std::fs::write(hermes.join("auth.json"), "{}")?;
    std::fs::write(
        hermes.join(".env"),
        "# mine\nOPENROUTER_API_KEY=k\nexport HERMES_TUI_GATEWAY_URL=ws://elsewhere\nTERMINAL_ENV=ssh\n",
    )?;
    std::fs::write(
        hermes.join("config.yaml"),
        "hooks:\n  pre_tool_call: [{command: x}]\n# the model\nmodel:\n  default: m\n\n  provider: p\nmcp_servers:\n  mine: {command: y}\nproviders:\n- a\n",
    )?;
    let driver = driver(dir.path());
    let spec = driver.command(&request()).map_err(anyhow::Error::msg)?;
    let home = env(&spec, HOME_ENV).ok_or_else(|| anyhow::anyhow!("no home"))?;
    assert_eq!(
        std::fs::read_link(home.join("auth.json"))?,
        hermes.join("auth.json")
    );
    assert_eq!(
        std::fs::read_link(home.join("installs"))?,
        hermes.join("installs")
    );
    // A link to the tools makes Hermes write the thread's path into its own launcher.
    assert!(!home.join("tools").exists());
    assert_eq!(
        env(&spec, "HERMES_RUNTIME_DIR"),
        Some(hermes.join("tools").as_path())
    );
    assert_eq!(env(&spec, "HERMES_TUI_GATEWAY_URL"), Some(Path::new("")));
    assert_eq!(
        std::fs::read_to_string(home.join(".env"))?,
        "OPENROUTER_API_KEY=k\n"
    );
    for name in [".env", "config.yaml"] {
        let mode = home.join(name).metadata()?.permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }
    let config = std::fs::read_to_string(home.join("config.yaml"))?;
    assert!(
        config.starts_with(
            "model:\n  default: m\n\n  provider: p\nproviders:\n- a\nmcp_servers:\n  mine: {command: y}\nagent: "
        ),
        "{config}"
    );
    assert!(!config.contains("hooks"));
    Ok(())
}

/// The user's Hermes home with a login, packages and keys, under `dir`.
#[cfg(unix)]
fn users_hermes(dir: &Path) -> anyhow::Result<PathBuf> {
    let hermes = dir.join("home/.hermes");
    std::fs::create_dir_all(hermes.join("installs"))?;
    std::fs::write(hermes.join("installs/package"), "")?;
    std::fs::write(hermes.join("auth.json"), "{}")?;
    std::fs::write(hermes.join(".env"), "OPENROUTER_API_KEY=k\n")?;
    std::fs::write(hermes.join("config.yaml"), "model:\n  default: m\n")?;
    Ok(hermes)
}

#[cfg(unix)]
#[tokio::test]
async fn the_copy_of_the_keys_ends_with_the_run() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let hermes = users_hermes(dir.path())?;
    let driver = driver(dir.path());
    let spec = driver.command(&request()).map_err(anyhow::Error::msg)?;
    let home = env(&spec, HOME_ENV)
        .ok_or_else(|| anyhow::anyhow!("no home"))?
        .to_owned();
    // The run sees the keys; once it has ended they are gone, the user's own stay.
    let run = CommandSpec {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            "grep -q OPENROUTER_API_KEY \"$HERMES_HOME/.env\" && echo '{}'".into(),
        ],
        cwd: None,
        env: spec.env.clone(),
    };
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let exit = crate::process::run(&driver, run, events, None).await?;
    assert_eq!(exit.code, Some(0));
    while received.recv().await.is_some() {}
    assert!(!home.join(".env").exists());
    assert!(home.join("config.yaml").is_file());
    assert_eq!(
        std::fs::read_to_string(hermes.join(".env"))?,
        "OPENROUTER_API_KEY=k\n"
    );

    // A run that never starts ends too.
    driver.command(&request()).map_err(anyhow::Error::msg)?;
    assert!(home.join(".env").is_file());
    let missing = CommandSpec {
        program: dir.path().join("no-such-program").into(),
        ..spec
    };
    let (events, _received) = tokio::sync::mpsc::unbounded_channel();
    assert!(
        crate::process::run(&driver, missing, events, None)
            .await
            .is_err()
    );
    assert!(!home.join(".env").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_forgotten_session_takes_its_home_and_leaves_the_users() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let hermes = users_hermes(dir.path())?;
    let driver = driver(dir.path());
    let id = Uuid::from_u128(9);
    let spec = driver
        .command(&RunRequest {
            session: Session::New(id),
            ..request()
        })
        .map_err(anyhow::Error::msg)?;
    let home = env(&spec, HOME_ENV)
        .ok_or_else(|| anyhow::anyhow!("no home"))?
        .to_owned();
    assert!(home.join(".env").is_file() && home.join("auth.json").is_symlink());
    let other = driver.command(&request()).map_err(anyhow::Error::msg)?;

    driver.forget_session(&id.to_string())?;
    assert!(!home.exists());
    // Through the links, nothing of the user's own is touched.
    for name in [".env", "auth.json", "config.yaml", "installs/package"] {
        assert!(hermes.join(name).is_file(), "{name}");
    }
    // Nor another thread's, nor anything an id that is no UUID could name.
    driver.forget_session("..")?;
    driver.forget_session("")?;
    assert!(env(&other, HOME_ENV).is_some_and(Path::is_dir));
    // Gone already is fine.
    driver.forget_session(&id.to_string())?;
    // The thread cannot go on.
    assert!(
        driver
            .command(&RunRequest {
                session: Session::Resume(id.to_string()),
                ..request()
            })
            .is_err_and(|why| why.contains("no longer has this session"))
    );
    Ok(())
}

#[test]
fn the_runs_mcp_servers_replace_the_users() -> anyhow::Result<()> {
    let spec = |name: &str, transport, tools: &[&str]| -> anyhow::Result<McpServerSpec> {
        Ok(McpServerSpec {
            name: name.parse().map_err(|_| anyhow::anyhow!("slug"))?,
            transport,
            allowed_tools: tools.iter().map(|t| (*t).to_owned()).collect(),
        })
    };
    let secret = McpResolvedValue::Secret {
        var: "OT_MCP_X_KEY".to_owned(),
        prefix: Some("Bearer ".to_owned()),
        secret_ref: "mcp/x/y".to_owned(),
    };
    let stdio = McpResolvedTransport::Stdio {
        command: "uvx".to_owned(),
        args: vec!["a b".to_owned()],
        env: [("KEY".to_owned(), secret.clone())].into(),
    };
    let http = McpResolvedTransport::Http {
        url: "https://mcp.test".to_owned(),
        headers: [("Authorization".to_owned(), secret)].into(),
    };
    let mcp = McpResolution {
        included: vec![
            spec("local", stdio.clone(), &["*"])?,
            spec("remote", http, &["find"])?,
            spec("none", stdio, &[])?,
        ],
        ..McpResolution::default()
    };
    let text = config(
        "mcp_servers:\n  mine: {}\n",
        &RunRequest {
            mcp: Some(mcp),
            append_system_prompt: Some("Be \"terse\".\n".to_owned()),
            add_dirs: vec!["/extra".into()],
            cwd: Some("/work".into()),
            ..request()
        },
        &["/skills".into()],
    );
    let section = |key: &str| -> anyhow::Result<Value> {
        let line = text
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{key}: ")))
            .ok_or_else(|| anyhow::anyhow!("no {key} in {text}"))?;
        Ok(serde_json::from_str(line)?)
    };
    assert_eq!(
        section("mcp_servers")?,
        json!({
            "local": {"command": "uvx", "args": ["a b"], "env": {"KEY": "Bearer ${OT_MCP_X_KEY}"}},
            "remote": {
                "url": "https://mcp.test",
                "headers": {"Authorization": "Bearer ${OT_MCP_X_KEY}"},
                "tools": {"include": ["find"]},
            },
        })
    );
    assert!(!text.contains("mine"));
    assert_eq!(section("skills")?["external_dirs"], json!(["/skills"]));
    assert_eq!(section("curator")?["enabled"], false);
    let system = section("agent")?["system_prompt"].clone();
    let system = system.as_str().unwrap_or_default();
    assert!(
        system.starts_with("Be \"terse\".\n\nYour working directory is /work. ")
            && system.ends_with("\n- /extra"),
        "{system}"
    );
    Ok(())
}

#[test]
fn an_allowed_command_is_written_so_hermes_reads_it_as_ot_does() {
    let patterns = |entry: &str| allowlist_pattern(entry);
    assert_eq!(
        patterns("git status"),
        Some(vec!["[g]it status".to_owned()])
    );
    // The glob needs the space, so the bare command is its own pattern.
    assert_eq!(
        patterns("git reset --hard *"),
        Some(vec![
            "[g]it reset --hard".to_owned(),
            "[g]it reset --hard *".to_owned()
        ])
    );
    // Not the bare key of Hermes' `find` patterns, which would allow every `find -delete`.
    assert_eq!(patterns("find"), Some(vec!["[f]ind".to_owned()]));
    assert_eq!(
        patterns("./deploy.sh *"),
        Some(vec![
            "[.]/deploy.sh".to_owned(),
            "[.]/deploy.sh *".to_owned()
        ])
    );
    for entry in [
        "ls a?c",
        "ls [ab]",
        "ls a]",
        "ls * x",
        "echo $HOME",
        "echo (a)",
        "echo `a`",
        "echo a > b",
        "a && b",
        "!x",
        "-x",
        "[x]",
    ] {
        assert_eq!(patterns(entry), None, "{entry}");
    }
}

#[test]
fn hermes_grants_its_allowed_commands_exactly() {
    let driver = HermesDriver::default();
    assert!(driver.capabilities().allowed_commands);
    assert_eq!(
        crate::express_allowed_command(&driver, "git log *"),
        AllowedCommandForm::Exact
    );
    assert_eq!(
        crate::express_allowed_command(&driver, "ls a?c"),
        AllowedCommandForm::Unsupported
    );
}

#[test]
fn only_a_run_with_allowed_commands_has_a_list_and_asks() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let driver = driver(dir.path());
    let plain = request();
    let gated = RunRequest {
        allowed_commands: vec!["git status".to_owned(), "chmod 777 *".to_owned()],
        ..request()
    };

    let text = config(
        "approvals:\n  mode: \"off\"\ncommand_allowlist: [\"rm\"]\n",
        &plain,
        &[],
    );
    assert!(
        !text.contains("approvals") && !text.contains("command_allowlist"),
        "{text}"
    );
    let text = config("", &gated, &[]);
    let section = |key: &str| -> anyhow::Result<Value> {
        let line = text
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{key}: ")))
            .ok_or_else(|| anyhow::anyhow!("no {key} in {text}"))?;
        Ok(serde_json::from_str(line)?)
    };
    assert_eq!(
        section("command_allowlist")?,
        json!(["[g]it status", "[c]hmod 777", "[c]hmod 777 *"])
    );
    assert_eq!(section("approvals")?["mode"], "manual");
    assert_eq!(section("approvals")?["single_query_mode"], "deny");

    let spec = driver.command(&plain).map_err(anyhow::Error::msg)?;
    assert_eq!(env(&spec, GATED_ENV), None);
    let spec = driver.command(&gated).map_err(anyhow::Error::msg)?;
    assert_eq!(env(&spec, GATED_ENV), Some(Path::new("1")));
    assert_eq!(env(&spec, "HERMES_YOLO_MODE"), Some(Path::new("")));
    Ok(())
}

/// A repository with skills in both places and a linked one, a worktree of it, and a home folder.
#[cfg(unix)]
fn tree(dir: &Path) -> std::io::Result<()> {
    for name in [
        "repo/skills/authored",
        "repo/.agents/skills/vendored",
        "repo/src",
        "repo/.git/worktrees/w",
        "worktree/crates",
        "home/.agents/skills/mine",
        "elsewhere/linked",
    ] {
        std::fs::create_dir_all(dir.join(name))?;
    }
    for name in [
        "repo/skills/authored",
        "home/.agents/skills/mine",
        "elsewhere/linked",
    ] {
        std::fs::write(dir.join(name).join("SKILL.md"), "as it was")?;
    }
    std::fs::write(
        dir.join("worktree/.git"),
        format!("gitdir: {}\n", dir.join("repo/.git/worktrees/w").display()),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("../../skills/authored", dir.join("repo/.agents/skills/a"))?;
        symlink(
            dir.join("elsewhere/linked"),
            dir.join("repo/.agents/skills/l"),
        )?;
        // This one must not make the repository read-only.
        symlink("../..", dir.join("repo/.agents/skills/all"))?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn the_skills_of_the_run_are_guarded_wherever_they_are() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let dir = ot_platform::files::canonicalize(dir.path())?;
    tree(&dir)?;
    let home = dir.join("home");
    let hermes = home.join(".hermes");
    let cwd = dir.join("worktree/crates");
    let paths = guard::guarded(&[&cwd], Some(&home), Some(&hermes));
    for path in [
        "worktree/crates/.agents/skills",
        "worktree/.claude/skills",
        "repo/.agents/skills",
        "repo/skills",
        "elsewhere/linked",
        "home/.agents",
        "home/.claude/skills",
        "home/.openthrottle/skills",
        "home/.hermes/skills",
        "home/.hermes/hermes-agent",
    ] {
        assert!(paths.contains(&dir.join(path)), "{path}: {paths:?}");
    }
    for path in ["repo", "repo/src", "worktree", "home", "home/.hermes"] {
        assert!(!paths.contains(&dir.join(path)), "{path}");
    }
    // A folder of code that is only called `skills` is the run's to change.
    std::fs::remove_file(dir.join("repo/skills/authored/SKILL.md"))?;
    let paths = guard::guarded(&[&cwd], Some(&home), Some(&hermes));
    assert!(!paths.contains(&dir.join("repo/skills")));
    Ok(())
}

#[test]
fn a_path_the_sandbox_cannot_name_stops_the_run() {
    assert!(guard::profile(&["/a\nb".into()]).is_err());
    let text = guard::profile(&["/a \"b\"\\c".into()]);
    assert!(text.is_ok_and(|text| text.contains(r#"(subpath "/a \"b\"\\c")"#)));
    // With nothing to guard, no rule that denies every write.
    assert!(guard::profile(&[]).is_ok_and(|text| !text.contains("file-write")));
}

/// The real sandbox, with the real profile.
#[cfg(target_os = "macos")]
#[test]
fn the_sandbox_keeps_the_skills_as_they_are() -> anyhow::Result<()> {
    use std::process::Command;

    let sandboxed = |profile: &[&str], script: &str, dir: &Path| {
        Command::new(guard::SANDBOX_EXEC)
            .args(profile)
            .args(["/bin/sh", "-c", script])
            .current_dir(dir)
            .output()
    };
    let dir = tempfile::tempdir()?;
    // Inside another sandbox, as in a test an agent runs, this one cannot be had.
    if !sandboxed(&["-p", "(version 1)(allow default)"], "true", dir.path())?
        .status
        .success()
    {
        return Ok(());
    }
    tree(dir.path())?;
    let home = dir.path().join("home");
    let repo = dir.path().join("repo");
    let worktree = dir.path().join("worktree");
    let paths = guard::guarded(&[&repo, &worktree], Some(&home), None);
    let profile = guard::profile(&paths).map_err(anyhow::Error::msg)?;
    for script in [
        "echo x > repo/skills/authored/SKILL.md",
        "echo x > repo/SKILLS/authored/SKILL.md",
        "echo x > repo/.agents/skills/a/SKILL.md",
        "echo x > repo/.agents/skills/l/SKILL.md",
        "echo x > elsewhere/linked/SKILL.md",
        "echo x > home/.agents/skills/mine/SKILL.md",
        "mkdir repo/.agents/skills/new",
        "mkdir -p worktree/.claude/skills",
        "rm repo/skills/authored/SKILL.md",
        "mv repo/skills repo/gone",
        "mv repo/.agents repo/gone",
        "mv repo gone",
        "mv home/.agents home/gone",
        "chmod 777 repo/skills/authored/SKILL.md",
        "ln repo/skills/authored/SKILL.md hard && echo x > hard",
        "ln -s repo/skills soft && echo x > soft/authored/SKILL.md",
        "sandbox-exec -p '(version 1)(allow default)' touch repo/skills/x",
        "launchctl list",
        "osascript -e 'return 1'",
    ] {
        let ran = sandboxed(&["-p", &profile], script, dir.path())?;
        assert!(!ran.status.success(), "{script}");
    }
    for script in [
        "cat repo/skills/authored/SKILL.md repo/.agents/skills/l/SKILL.md",
        "echo x > repo/src/main.rs && mv repo/src/main.rs repo/src/lib.rs && rm repo/src/lib.rs",
        "echo x > repo/.agents/notes && mkdir repo/new && echo x > home/other",
    ] {
        let ran = sandboxed(&["-p", &profile], script, dir.path())?;
        assert!(
            ran.status.success(),
            "{script}: {}",
            String::from_utf8_lossy(&ran.stderr)
        );
    }
    for name in [
        "repo/skills/authored",
        "elsewhere/linked",
        "home/.agents/skills/mine",
    ] {
        let text = std::fs::read_to_string(dir.path().join(name).join("SKILL.md"))?;
        assert_eq!(text, "as it was", "{name}");
    }
    Ok(())
}

/// A turn's script with a `hermes` that only says what it was asked.
#[cfg(unix)]
#[test]
fn a_turn_stops_the_gateway_it_started() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir()?;
    let hermes = dir.path().join("hermes");
    std::fs::write(
        &hermes,
        r#"#!/bin/sh
case $1 in
gateway)
  trap 'echo stopped >>"$HERMES_HOME/log"; exit 0' TERM
  echo /elsewhere >"$HERMES_HOME/gateway.sock.path"
  echo "$@" >>"$HERMES_HOME/log"
  while :; do sleep 0.1; done ;;
chat)
  cat
  shift
  printf ' [%s]' "$@"
  exit 3 ;;
esac
"#,
    )?;
    std::fs::set_permissions(&hermes, std::fs::Permissions::from_mode(0o755))?;
    let run = std::process::Command::new("/bin/sh")
        .args(["-c", SCRIPT, "openthrottle"])
        .arg(&hermes)
        .args(["say $(id) \"hi\"", "--model=m"])
        .env(HOME_ENV, dir.path())
        .output()?;
    assert_eq!(run.status.code(), Some(3), "the chat's own exit code");
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "say $(id) \"hi\" [--oneshot] [--query-file] [-] [--format] [stream-json] [--yolo] [--continue=openthrottle] [--create-if-missing] [--model=m]"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("log"))?,
        "gateway run --quiet --sessions-only --idle-exit\nstopped\n"
    );

    // A run with allowed commands is not --yolo.
    let gated = std::process::Command::new("/bin/sh")
        .args(["-c", SCRIPT, "openthrottle"])
        .arg(&hermes)
        .args(["hi", "--model=m"])
        .env(HOME_ENV, dir.path())
        .env(GATED_ENV, "1")
        .output()?;
    assert_eq!(
        String::from_utf8_lossy(&gated.stdout),
        "hi [--oneshot] [--query-file] [-] [--format] [stream-json] [--continue=openthrottle] [--create-if-missing] [--model=m]"
    );

    // A gateway that does not start says why.
    std::fs::write(&hermes, "#!/bin/sh\necho no such thing\nexit 1\n")?;
    let run = std::process::Command::new("/bin/sh")
        .args(["-c", SCRIPT, "openthrottle"])
        .arg(&hermes)
        .arg("hi")
        .env(HOME_ENV, dir.path())
        .output()?;
    assert_eq!(run.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&run.stderr).contains("no such thing"));
    Ok(())
}

#[test]
fn text_is_whole_between_tools_and_the_result_ends_the_run() {
    let events = decode(&[
        r#"{"type":"system","subtype":"init","model":""}"#,
        r#"{"type":"text","text":"\n\nLoo"}"#,
        r#"{"type":"text","text":"king"}"#,
        r#"{"type":"tool_use","name":"terminal","tool_call_id":"c1","input":{"command":"ls"}}"#,
        r#"{"type":"tool_result","name":"terminal","tool_call_id":"c1","output":"{\"output\": \"a.txt\", \"exit_code\": 0, \"error\": null}","is_error":false}"#,
        r#"{"type":"text","text":"One file."}"#,
        r#"{"type":"result","session_id":"s","exit_code":0,"text":"One file.","tokens":{"input":100,"output":7,"total":107,"cache_read":60,"cache_write":0}}"#,
    ]);
    let events: Vec<_> = events
        .into_iter()
        .filter(|e| !matches!(e, AgentEvent::Other { .. } | AgentEvent::TextDelta(_)))
        .collect();
    assert_eq!(
        events,
        [
            AgentEvent::Text("Looking".to_owned()),
            AgentEvent::ToolCall {
                id: "c1".to_owned(),
                name: "terminal".to_owned(),
                input: json!({"command": "ls"}),
            },
            AgentEvent::ToolResult {
                id: "c1".to_owned(),
                output: "a.txt".to_owned(),
                is_error: false,
            },
            AgentEvent::Text("One file.".to_owned()),
            AgentEvent::Finished {
                outcome: Outcome::Success,
                result: Some("One file.".to_owned()),
                cost_usd: None,
                turns: None,
                usage: Some(ot_api::domain::TokenUsage {
                    input: 40,
                    output: 7,
                    cache_read: 60,
                    cache_creation: 0,
                }),
                last_call_usage: None,
                context_window: None,
            },
        ]
    );
}

#[test]
fn an_answer_that_was_not_streamed_is_still_reported() {
    let result = r#"{"type":"result","exit_code":0,"text":"whole answer"}"#;
    let gap = r#"{"type":"result","exit_code":0,"text":"whole answer","replay_gap":true}"#;
    for lines in [
        &[result][..],
        &[r#"{"type":"text","text":"whole"}"#, gap][..],
    ] {
        let events = decode(lines);
        assert!(
            events.contains(&AgentEvent::Text("whole answer".to_owned())),
            "{events:?}"
        );
    }
}

#[test]
fn a_failure_says_why() {
    let outcome = |line: &str| match decode(&[line]).pop() {
        Some(AgentEvent::Finished {
            outcome: Outcome::Error { message },
            ..
        }) => message,
        other => format!("{other:?}"),
    };
    assert_eq!(
        outcome(
            r#"{"type":"result","exit_code":1,"text":"try /retry","error":"HTTP 404: no model"}"#
        ),
        "HTTP 404: no model"
    );
    assert_eq!(
        outcome(r#"{"type":"result","exit_code":1,"text":"try /retry"}"#),
        "try /retry"
    );
    assert_eq!(
        outcome(r#"{"type":"result","exit_code":130,"text":"half of"}"#),
        "Hermes was stopped"
    );
}

#[test]
fn a_spent_allowance_is_a_usage_limit() {
    for error in [
        "HTTP 429: You have hit your usage limit",
        "Insufficient credits",
    ] {
        let line = json!({"type": "result", "exit_code": 1, "error": error}).to_string();
        assert_usage_limited(&mut HermesDecoder::default(), &[&line]);
    }
}

/// Hermes 1.0.6 compresses by itself; once it cannot shrink the conversation enough it fails the
/// turn with its own copy (`agent/turn_failure_copy.py`), which `emit_result` writes as the
/// result's `error`. No overflowing run has been recorded.
#[test]
fn a_full_context_is_an_overflow() {
    for error in [
        "This conversation has grown too long for gpt-5 to read, and Hermes couldn't shrink it enough automatically. Start a new session with /new (your history is kept), or try /compress once more. Switching to a model with a bigger context window also works.",
        "This conversation is too long for gpt-5 and automatic shrinking is turned off in your settings (compression.enabled).",
    ] {
        let line =
            json!({"type": "result", "exit_code": 1, "text": error, "error": error}).to_string();
        let message = assert_context_overflow(&mut HermesDecoder::default(), &[&line]);
        assert_eq!(message, error);
    }
}

#[test]
fn a_usage_limit_or_a_network_error_is_not_an_overflow() {
    for error in [
        "Insufficient credits",
        "gpt-5 didn't answer after 3 attempts \u{2014} it looks temporarily unavailable. Provider said: Connection error.",
        "This conversation (including attachments) has grown too large to send to gpt-5",
    ] {
        let line = json!({"type": "result", "exit_code": 1, "error": error}).to_string();
        assert_not_context_overflow(&mut HermesDecoder::default(), &[&line]);
    }
}

#[test]
fn what_the_model_does_not_know_is_kept() {
    let kinds: Vec<String> = decode(&[
        "Warning: something",
        r#"{"type":"brand_new","x":1}"#,
        r#"{"type":"text"}"#,
    ])
    .into_iter()
    .filter_map(|event| match event {
        AgentEvent::Other { kind, .. } => Some(kind),
        _ => None,
    })
    .collect();
    assert_eq!(kinds, ["noise", "unknown/event", "malformed/text"]);
}
