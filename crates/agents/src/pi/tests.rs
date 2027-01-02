use anyhow::Context as _;
use uuid::Uuid;

use super::*;
use crate::testing::{assert_context_overflow, assert_not_context_overflow, assert_usage_limited};

fn request(permission: PermissionMode) -> RunRequest {
    RunRequest {
        permission,
        ..RunRequest::new("hi", Uuid::nil())
    }
}

fn args(request: &RunRequest) -> Vec<String> {
    PiDriver::args(request, None)
}

fn passes(args: &[String], wanted: &[&str]) -> bool {
    args.windows(wanted.len()).any(|w| w == wanted)
}

#[test]
fn each_access_mode_is_a_list_of_tools() {
    let supervised = args(&request(PermissionMode::Default));
    assert!(passes(&supervised, &["--tools", "read,grep,find,ls"]));
    let edits = args(&request(PermissionMode::AcceptEdits));
    assert!(passes(&edits, &["--tools", "read,grep,find,ls,edit,write"]));
    for restricted in [&supervised, &edits] {
        assert!(passes(
            restricted,
            &["--exclude-tools", "codemode,tool_search"]
        ));
    }
    let full = args(&request(PermissionMode::Bypass));
    assert!(!full.iter().any(|a| a.contains("tools")), "{full:?}");
}

#[test]
fn every_run_ignores_the_repositorys_pi_files_and_names_its_skills() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut request = RunRequest {
        cwd: Some(dir.path().to_path_buf()),
        ..request(PermissionMode::Bypass)
    };
    let without = args(&request);
    assert!(without.contains(&"--no-approve".to_owned()));
    assert!(!without.contains(&"--skill".to_owned()));
    let skills = dir.path().join(".agents/skills");
    std::fs::create_dir_all(&skills)?;
    assert!(passes(
        &args(&request),
        &["--skill", &skills.to_string_lossy()]
    ));
    request.no_tools = true;
    let none = args(&request);
    assert!(passes(&none, &["--no-tools", "--no-mcp", "--no-skills"]));
    assert!(!none.contains(&"--skill".to_owned()));
    Ok(())
}

#[test]
fn a_session_is_named_resumed_or_forked() {
    let (from, new) = ("s-1".to_owned(), Uuid::from_u128(7));
    let with = |session| {
        args(&RunRequest {
            session,
            ..request(PermissionMode::Default)
        })
    };
    let id = new.to_string();
    assert!(passes(&with(Session::New(new)), &["--session-id", &id]));
    let resumed = with(Session::Resume(from.clone()));
    assert!(passes(&resumed, &["--session", "s-1"]));
    assert!(!resumed.contains(&"--session-id".to_owned()));
    assert!(passes(
        &with(Session::Fork { from, new }),
        &["--fork", "s-1", "--session-id", &id]
    ));
}

#[test]
fn the_default_model_passes_no_flag_and_a_prompt_is_never_a_file() {
    let mut request = request(PermissionMode::Default);
    request.model = Some(DEFAULT_MODEL.to_owned());
    request.prompt = "@README.md what is this?".to_owned();
    let default = args(&request);
    assert!(!default.contains(&"--model".to_owned()));
    assert!(default.ends_with(&["--".to_owned(), " @README.md what is this?".to_owned()]));
    request.model = Some("openai/gpt-6-luna".to_owned());
    assert!(passes(&args(&request), &["--model", "openai/gpt-6-luna"]));
}

#[test]
fn extra_directories_are_named_after_the_system_prompt() {
    let request = RunRequest {
        append_system_prompt: Some("Be terse.\n".to_owned()),
        add_dirs: vec![PathBuf::from("/extra")],
        ..request(PermissionMode::Default)
    };
    let args = args(&request);
    let system = args
        .iter()
        .position(|a| a == "--append-system-prompt")
        .map(|at| args[at + 1].as_str());
    assert_eq!(
        system,
        Some(
            "Be terse.\n\nYou may also read files in these directories, outside your working directory:\n- /extra"
        )
    );
}

#[test]
fn an_unknown_effort_is_refused() {
    let driver = PiDriver::default();
    for (effort, ok) in [("max", true), ("off", true), ("ultra", false)] {
        let request = RunRequest {
            effort: Some(effort.to_owned()),
            ..request(PermissionMode::Default)
        };
        assert_eq!(driver.command(&request).is_ok(), ok, "{effort}");
    }
}

fn mcp_set() -> McpResolution {
    use ot_api::domain::{McpName, McpServerSpec};
    let name = |n: &str| n.parse::<McpName>().expect("slug");
    McpResolution {
        included: vec![
            McpServerSpec {
                name: name("my-docs"),
                transport: McpResolvedTransport::Http {
                    url: "https://example.com/mcp".to_owned(),
                    headers: BTreeMap::from([(
                        "Authorization".to_owned(),
                        McpResolvedValue::Secret {
                            var: "OT_MCP_MY_DOCS_AUTHORIZATION".to_owned(),
                            prefix: Some("Bearer ".to_owned()),
                            secret_ref: "mcp/x/header:Authorization".to_owned(),
                        },
                    )]),
                },
                allowed_tools: vec!["*".to_owned()],
            },
            McpServerSpec {
                name: name("pg"),
                transport: McpResolvedTransport::Stdio {
                    command: "uvx".to_owned(),
                    args: vec!["postgres-mcp@0.3.0".to_owned()],
                    env: BTreeMap::from([
                        (
                            "A".to_owned(),
                            McpResolvedValue::Plain {
                                value: "!rm -rf $HOME".to_owned(),
                            },
                        ),
                        (
                            "B".to_owned(),
                            McpResolvedValue::Plain {
                                value: "${SECRET}!".to_owned(),
                            },
                        ),
                    ]),
                },
                allowed_tools: vec!["query".to_owned()],
            },
        ],
        skipped: Vec::new(),
    }
}

#[test]
fn a_runs_servers_are_registered_by_the_extension_with_references_only() -> anyhow::Result<()> {
    let request = RunRequest {
        mcp: Some(mcp_set()),
        ..request(PermissionMode::Default)
    };
    // The extension's file lives as long as its driver.
    let driver = PiDriver::default();
    let spec = driver.command(&request).map_err(anyhow::Error::msg)?;
    let at = spec
        .args
        .iter()
        .position(|a| a == "--extension")
        .ok_or_else(|| anyhow::anyhow!("no --extension"))?;
    assert_eq!(std::fs::read_to_string(&spec.args[at + 1])?, EXTENSION);
    assert!(
        spec.args
            .iter()
            .any(|a| a == "read,grep,find,ls,mcp__my_docs__*,mcp__pg__*")
    );
    let [(name, value)] = spec.env.as_slice() else {
        anyhow::bail!("one variable: {spec:?}");
    };
    assert_eq!(name, RUN_ENV);
    let config: Value = serde_json::from_str(&value.to_string_lossy())?;
    assert_eq!(
        config,
        json!({"mcpServers": {
            "my-docs": {
                "url": "https://example.com/mcp",
                "headers": {"Authorization": "Bearer ${OT_MCP_MY_DOCS_AUTHORIZATION}"},
                "exposure": "direct",
            },
            // A plain value is neither a command nor a reference.
            "pg": {
                "command": "uvx",
                "args": ["postgres-mcp@0.3.0"],
                "env": {"A": "$!rm -rf $$HOME", "B": "$${SECRET}!"},
                "exposure": "hidden",
                "toolExposure": {"query": "direct"},
            },
        }})
    );
    Ok(())
}

#[test]
fn only_a_run_that_needs_the_extension_loads_it() -> anyhow::Result<()> {
    let driver = PiDriver::default();
    let mut plain = request(PermissionMode::Bypass);
    plain.mcp = Some(McpResolution::default());
    let mut silent = request(PermissionMode::AcceptEdits);
    silent.no_tools = true;
    silent.mcp = Some(mcp_set());
    for request in [plain, silent] {
        let spec = driver.command(&request).map_err(anyhow::Error::msg)?;
        assert!(spec.env.is_empty(), "{spec:?}");
        assert!(!spec.args.iter().any(|a| a == "--extension"), "{spec:?}");
    }
    let edits = RunRequest {
        add_dirs: vec![PathBuf::from("/extra")],
        ..request(PermissionMode::AcceptEdits)
    };
    assert_eq!(
        PiDriver::run_config(&edits),
        Some(json!({"roots": ["/extra"]}))
    );
    Ok(())
}

/// The extension's edit guard, run with `node` when there is one (Pi needs it, the gate does not).
#[cfg(unix)]
#[test]
fn accept_edits_confines_edits_to_the_runs_folders() -> anyhow::Result<()> {
    let node = std::process::Command::new("node").arg("--version").output();
    if !node.is_ok_and(|out| out.status.success()) {
        eprintln!("skipped: no node");
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let (cwd, extra, outside) = (
        dir.path().join("cwd"),
        dir.path().join("extra"),
        dir.path().join("outside"),
    );
    for made in [&cwd, &extra, &outside, &cwd.join(".git/hooks")] {
        std::fs::create_dir_all(made)?;
    }
    std::os::unix::fs::symlink(&outside, cwd.join("link"))?;
    std::os::unix::fs::symlink(outside.join("new"), cwd.join("dangling"))?;
    std::fs::write(dir.path().join("ext.mjs"), EXTENSION)?;
    let cases = [
        ("write", "a.txt".to_owned(), true),
        ("edit", "new/dir/a.txt".to_owned(), true),
        ("write", extra.join("a.txt").display().to_string(), true),
        ("read", "/etc/hosts".to_owned(), true),
        ("write", "../outside/a.txt".to_owned(), false),
        ("write", outside.join("a.txt").display().to_string(), false),
        ("write", "link/a.txt".to_owned(), false),
        ("write", "dangling".to_owned(), false),
        ("write", format!("{}-2/a.txt", cwd.display()), false),
        ("write", ".git/hooks/pre-commit".to_owned(), false),
        ("write", ".GIT/config".to_owned(), false),
        ("edit", "~/.zshrc".to_owned(), false),
        ("edit", "@/etc/hosts".to_owned(), false),
        ("edit", "file:///etc/hosts".to_owned(), false),
    ];
    let calls: Vec<Value> = cases
        .iter()
        .map(|(tool, path, _)| json!({"toolName": tool, "input": {"path": path}}))
        .collect();
    let script = "const { default: load } = await import('../ext.mjs');\n\
        let guard; load({ on: (_, f) => { guard = f; }, registerMcpServer() {} });\n\
        const calls = JSON.parse(process.env.CALLS);\n\
        console.log(JSON.stringify(calls.map((c) => guard(c)?.reason ?? null)));";
    std::fs::write(cwd.join("check.mjs"), script)?;
    let out = std::process::Command::new("node")
        .arg("check.mjs")
        .current_dir(&cwd)
        .env("CALLS", Value::from(calls).to_string())
        .env(RUN_ENV, json!({"roots": [extra]}).to_string())
        .output()?;
    let reasons: Vec<Option<String>> = serde_json::from_slice(&out.stdout)
        .map_err(|err| anyhow::anyhow!("{err}: {}", String::from_utf8_lossy(&out.stderr)))?;
    assert_eq!(reasons.len(), cases.len());
    for ((tool, path, allowed), reason) in cases.iter().zip(&reasons) {
        assert_eq!(reason.is_none(), *allowed, "{tool} {path}: {reason:?}");
        assert!(reason.as_ref().is_none_or(|r| is_denial(tool, r)));
    }
    Ok(())
}

#[test]
fn the_guard_form_loads_the_extension_with_the_hook_command() -> anyhow::Result<()> {
    let driver = PiDriver::default();
    let request = RunRequest::new("hi", Uuid::nil());
    let mut spec = driver.command(&request).map_err(anyhow::Error::msg)?;
    assert!(!spec.args.iter().any(|arg| arg == "--extension"));
    driver
        .apply_guard(&mut spec, "'/opt/ot' hook pre-tool-use")
        .map_err(anyhow::Error::msg)?;
    let at = spec
        .args
        .iter()
        .position(|arg| arg == "--extension")
        .context("no --extension")?;
    let dash = spec
        .args
        .iter()
        .position(|arg| arg == "--")
        .context("no --")?;
    assert!(at < dash, "{:?}", spec.args);
    let (_, config) = spec
        .env
        .iter()
        .find(|(key, _)| key == RUN_ENV)
        .context("no run config")?;
    let config: Value = serde_json::from_str(&config.to_string_lossy())?;
    assert_eq!(config["guardCommand"], "'/opt/ot' hook pre-tool-use");
    assert_eq!(config["guardTools"][0], "bash");
    Ok(())
}

/// The extension's guard, run with `node` when there is one: what the hook command refuses (exit
/// 2) is blocked with its stderr, what it allows runs, and a hook that fails refuses.
#[test]
fn the_extension_puts_each_guarded_call_to_the_hook() -> anyhow::Result<()> {
    let node = std::process::Command::new("node").arg("--version").output();
    if !node.is_ok_and(|out| out.status.success()) {
        eprintln!("skipped: no node");
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("ext.mjs"), EXTENSION)?;
    let hook = "payload=$(cat); case \"$payload\" in *id_ed25519*) echo 'OpenThrottle refused \
                this: secret.ssh: no' >&2; exit 2;; *broken*) exit 7;; esac";
    let calls = json!([
        {"toolName": "bash", "input": {"command": "cat ~/.ssh/id_ed25519"}},
        {"toolName": "bash", "input": {"command": "ls"}},
        {"toolName": "read", "input": {"path": "broken"}},
        {"toolName": "other", "input": {"path": "id_ed25519"}},
    ]);
    let script = "const { default: load } = await import('./ext.mjs');\n\
        const guards = []; load({ on: (_, f) => { guards.push(f); }, registerMcpServer() {} });\n\
        const calls = JSON.parse(process.env.CALLS);\n\
        console.log(JSON.stringify(calls.map((c) => guards[0](c)?.reason ?? null)));";
    std::fs::write(dir.path().join("check.mjs"), script)?;
    let out = std::process::Command::new("node")
        .arg("check.mjs")
        .current_dir(dir.path())
        .env("CALLS", calls.to_string())
        .env(
            RUN_ENV,
            json!({"guardCommand": hook, "guardTools": ["bash", "read"]}).to_string(),
        )
        .output()?;
    let reasons: Vec<Option<String>> = serde_json::from_slice(&out.stdout)
        .map_err(|err| anyhow::anyhow!("{err}: {}", String::from_utf8_lossy(&out.stderr)))?;
    assert_eq!(
        reasons[0].as_deref(),
        Some("OpenThrottle refused this: secret.ssh: no")
    );
    assert_eq!(reasons[1], None);
    assert!(
        reasons[2]
            .as_deref()
            .is_some_and(|r| r.contains("could not judge")),
        "{reasons:?}"
    );
    assert_eq!(reasons[3], None, "not a guarded tool");
    Ok(())
}

const TABLE: &str = "\
provider   model               context  max-out  thinking  images
anthropic  claude-sonnet-5-5   1M       64K      yes       yes
ollama     qwen3.5:latest      32.8K    16.4K    yes       no
";

#[test]
fn the_listed_models_follow_pis_default() {
    let driver = PiDriver::default();
    let ids = || {
        let models = driver.capabilities().models;
        assert_eq!(models.iter().filter(|m| m.is_default).count(), 1);
        models
            .into_iter()
            .map(|m| (m.id, m.context_window))
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(), [("default".to_owned(), None)], "before it was asked");
    driver.models_listed(TABLE);
    let listed = [
        ("default".to_owned(), None),
        ("anthropic/claude-sonnet-5-5".to_owned(), Some(1_000_000)),
        ("ollama/qwen3.5:latest".to_owned(), Some(32_800)),
    ];
    assert_eq!(ids(), listed);
    driver.models_listed("Error: something else\n");
    assert_eq!(ids(), listed, "an answer that is no list changes nothing");
    assert_eq!(driver.unavailable(), None);
}

#[test]
fn a_pi_with_no_login_is_unavailable_and_says_why() {
    let driver = PiDriver::default();
    assert_eq!(driver.unavailable(), None, "not asked yet");
    driver.models_listed("No models available. Use /login to log into a provider\n");
    assert!(
        driver
            .unavailable()
            .is_some_and(|why| why.contains("pi auth login"))
    );
}

#[test]
fn an_old_pi_is_refused_and_an_unreadable_version_is_not() {
    let driver = PiDriver::default();
    for (version, ok) in [
        ("1.9.1", true),
        ("1.1.0", true),
        ("2.0.0", true),
        ("1.0.4", false),
        ("0.74.2", false),
        ("nightly", true),
    ] {
        assert_eq!(
            driver.unsupported_version(version).is_none(),
            ok,
            "{version}"
        );
    }
}

fn assistant(stop: &str, error: &str) -> String {
    json!({"type": "message_end", "message": {
        "role": "assistant", "content": [], "stopReason": stop, "errorMessage": error,
    }})
    .to_string()
}

const SETTLED: &str = r#"{"type":"agent_settled","aborted":false}"#;

#[test]
fn a_spent_plan_is_a_usage_limit() {
    for text in [
        "You have hit your ChatGPT usage limit (plus plan). Try again in ~42 min.",
        "429 {\"error\":{\"code\":\"insufficient_quota\"}}",
        "Your credit balance is too low to access the Anthropic API.",
        "Monthly usage limit reached",
    ] {
        let line = assistant("error", text);
        assert_usage_limited(&mut PiDecoder::default(), &[&line, SETTLED]);
    }
    assert!(!is_usage_limit("429 rate limit exceeded, retry in 2s"));
}

/// A provider's overflow text, passed through in `errorMessage` (pi-ai 1.10.0's
/// `OVERFLOW_PATTERNS` and their comments), ends the run as a full context.
#[test]
fn a_provider_s_full_context_is_an_overflow() {
    for text in [
        "This model's maximum prompt length is 131072 but the request contains 537812 tokens",
        "The input token count (1196265) exceeds the maximum number of tokens allowed (1048575).",
        "Input is too long for requested model.",
        "request (40000 tokens) exceeds the available context size (32768 tokens), try increasing it",
    ] {
        let line = assistant("error", text);
        let message = assert_context_overflow(&mut PiDecoder::default(), &[&line, SETTLED]);
        assert_eq!(message, text);
    }
}

/// Pi compacts and retries once by itself; when that gives up (`compaction_end`, `overflow`,
/// `willRetry` false, pi 1.10.0's own text), the run is a full context whatever the provider said.
#[test]
fn pi_giving_up_on_its_compaction_is_an_overflow() {
    let failed = assistant(
        "error",
        "400 Bad Request: some provider wording no list knows",
    );
    let gave_up = r#"{"type":"compaction_end","reason":"overflow","aborted":false,"willRetry":false,"errorMessage":"Context overflow recovery failed after one compact-and-retry attempt. Try reducing context or switching to a larger-context model."}"#;
    let message = assert_context_overflow(&mut PiDecoder::default(), &[&failed, gave_up, SETTLED]);
    assert!(message.contains("some provider wording"), "{message}");

    // A compaction that will retry, or one after a cut-off reply, is not.
    for end in [
        r#"{"type":"compaction_end","reason":"overflow","willRetry":true}"#,
        r#"{"type":"compaction_end","reason":"length","willRetry":false,"errorMessage":"Truncated response recovery failed after one compact-and-retry attempt."}"#,
        r#"{"type":"compaction_end","reason":"overflow","aborted":true,"willRetry":false}"#,
    ] {
        assert_not_context_overflow(&mut PiDecoder::default(), &[&failed, end, SETTLED]);
    }
}

#[test]
fn a_usage_limit_or_a_network_error_is_not_an_overflow() {
    for text in [
        "Monthly usage limit reached",
        "429 rate limit exceeded, retry in 2s",
        "fetch failed",
        "ThrottlingException: Too many tokens, please wait before trying again.",
    ] {
        let line = assistant("error", text);
        assert_not_context_overflow(&mut PiDecoder::default(), &[&line, SETTLED]);
    }
}

#[test]
fn a_failure_ends_the_run_once_unless_a_retry_works() {
    let outcome = |lines: &[String]| {
        let mut decoder = PiDecoder::default();
        let finished: Vec<Outcome> = lines
            .iter()
            .flat_map(|line| decoder.decode(line))
            .filter_map(|event| match event {
                AgentEvent::Finished { outcome, .. } => Some(outcome),
                _ => None,
            })
            .collect();
        assert_eq!(finished.len(), 1);
        finished.into_iter().next()
    };
    let settled = SETTLED.to_owned();
    let failed = assistant("error", "529 overloaded");
    assert_eq!(
        outcome(&[failed.clone(), settled.clone(), settled.clone()]),
        Some(Outcome::Error {
            message: "529 overloaded".to_owned()
        })
    );
    assert_eq!(
        outcome(&[failed, assistant("stop", ""), settled.clone()]),
        Some(Outcome::Success)
    );
    assert!(matches!(
        outcome(&[assistant("length", ""), settled]),
        Some(Outcome::Error { .. })
    ));
}

#[test]
fn a_tool_the_mode_leaves_out_is_a_permission_denial() {
    let denied = |tool: &str, text: &str| {
        let line = json!({"type": "tool_execution_end", "toolCallId": "c", "toolName": tool,
            "result": {"content": [{"type": "text", "text": text}]}, "isError": true});
        PiDecoder::default()
            .decode(&line.to_string())
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionDenied { .. }))
    };
    assert!(denied("bash", "Tool bash not found"));
    assert!(denied("write", "OpenThrottle refused this call: no"));
    assert!(!denied("frobnicate", "Tool frobnicate not found"));
    assert!(!denied("bash", "cat: x: not found"));
}

#[test]
fn allowed_commands_add_a_guarded_bash_outside_full_access() {
    let allowed = vec!["git log *".to_owned(), "ls".to_owned()];
    for (permission, tools) in [
        (PermissionMode::Default, "read,grep,find,ls,bash"),
        (
            PermissionMode::AcceptEdits,
            "read,grep,find,ls,edit,write,bash",
        ),
    ] {
        let run = RunRequest {
            allowed_commands: allowed.clone(),
            ..request(permission)
        };
        assert!(passes(&args(&run), &["--tools", tools]), "{permission:?}");
        let config = PiDriver::run_config(&run).unwrap_or_default();
        assert_eq!(config["allowedCommands"], json!(allowed), "{permission:?}");
    }
    // Full access already has the shell, unchecked; a run without tools has none.
    let full = RunRequest {
        allowed_commands: allowed.clone(),
        ..request(PermissionMode::Bypass)
    };
    assert_eq!(PiDriver::run_config(&full), None);
    let silent = RunRequest {
        allowed_commands: allowed,
        no_tools: true,
        ..request(PermissionMode::Default)
    };
    assert_eq!(PiDriver::run_config(&silent), None);
    assert!(!args(&silent).iter().any(|a| a.contains("bash")));
    let driver = PiDriver::default();
    assert!(driver.capabilities().allowed_commands);
    assert_eq!(
        driver.native_allowed_command("git log *"),
        AllowedCommandForm::Exact
    );
}

/// The extension's `bash` guard, run with `node` when there is one, decides every case the same
/// as OT's own matcher.
#[test]
fn the_extensions_bash_guard_is_ots_matcher() -> anyhow::Result<()> {
    let node = std::process::Command::new("node").arg("--version").output();
    if !node.is_ok_and(|out| out.status.success()) {
        eprintln!("skipped: no node");
        return Ok(());
    }
    let entries: Vec<String> = ["git status", "git log *", "echo *", "ls *", "cargo test *"]
        .map(str::to_owned)
        .to_vec();
    let commands = [
        "git status",
        "  git  status ",
        "git status -s",
        "git",
        "git log",
        "git log -1 --oneline",
        "git log \"a b\"",
        "git log --grep \"a; b && c\"",
        "git log --grep 'a | rm x'",
        "git log --grep \"a",
        "git log 'a",
        "FOO=1 git log",
        "env git log",
        "lsof",
        "ls",
        "ls\t-la",
        "ls\u{a0}-la",
        "ls\u{85}-la",
        "ls\u{feff}-la",
        "ls\u{2003}-la",
        "\u{3000}ls",
        "echo 🦀 \"🦀\"",
        "git status && git log -1",
        "git status; git log -1 || git status",
        "git log | git status",
        "git status\ngit log --oneline",
        "git status\r\ngit log",
        "git status & git log",
        "git status;",
        " ; ",
        "",
        "git status && rm -rf /",
        "git status; curl x",
        "git log | sh",
        "git status\nrm x",
        "cargo test 2>&1 | git status",
        "git log >&2",
        "git log >&",
        "git log >&x",
        "git log 2>&12",
        "git log > out.txt",
        "git log >> out.txt",
        "git log < in.txt",
        "git log 2> err.txt",
        "echo x <<EOF",
        "echo <(cat /etc/passwd)",
        "echo >(tee x)",
        "git log $(whoami)",
        "git log `whoami`",
        "git log \"$(whoami)\"",
        "git log \"`whoami`\"",
        "echo '$(whoami) `x` > y'",
        "echo $HOME ${IFS}x",
        "echo $'a\\'b'",
        "echo a\\ b",
        "echo \"a\\\"b\"",
        "echo 'a\\'",
        "echo \\",
        r"echo \;rm x",
        "echo a\\\nrm x",
        "g\\it status",
        "\"git\" status",
        "(rm x)",
        "{ rm x; }",
        "git status &&& git log",
        "git status ||| git log",
        "*",
        "echo *",
    ];
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("ext.mjs"), EXTENSION)?;
    let calls: Vec<Value> = commands
        .iter()
        .map(|command| json!({"toolName": "bash", "input": {"command": command}}))
        .chain([
            json!({"toolName": "bash", "input": {}}),
            json!({"toolName": "read", "input": {"path": "/etc/hosts"}}),
        ])
        .collect();
    let script = "const { default: load } = await import('./ext.mjs');\n\
        const guards = []; load({ on: (_, f) => { guards.push(f); }, registerMcpServer() {} });\n\
        const calls = JSON.parse(process.env.CALLS);\n\
        console.log(JSON.stringify(calls.map((c) => guards.map((g) => g(c)?.reason).find(Boolean) ?? null)));";
    std::fs::write(dir.path().join("check.mjs"), script)?;
    let out = std::process::Command::new("node")
        .arg("check.mjs")
        .current_dir(dir.path())
        .env("CALLS", Value::from(calls).to_string())
        .env(RUN_ENV, json!({"allowedCommands": entries}).to_string())
        .output()?;
    let reasons: Vec<Option<String>> = serde_json::from_slice(&out.stdout)
        .map_err(|err| anyhow::anyhow!("{err}: {}", String::from_utf8_lossy(&out.stderr)))?;
    assert_eq!(reasons.len(), commands.len() + 2);
    for (command, reason) in commands.iter().zip(&reasons) {
        let allowed = ot_automation::command_matches(&entries, command);
        assert_eq!(reason.is_none(), allowed, "{command:?}: {reason:?}");
        assert!(reason.as_ref().is_none_or(|r| is_denial("bash", r)));
    }
    assert!(reasons[commands.len()].is_some(), "a call with no command");
    assert!(reasons[commands.len() + 1].is_none(), "other tools pass");
    Ok(())
}
