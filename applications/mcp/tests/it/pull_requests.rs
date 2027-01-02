//! The `pullrequests` toolset against a real `otd` with the fake forge (plan 01a2a1b0): every
//! tool, a merge that asks below full access and does nothing on a decline, and the set turned
//! off like the others.

use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use ot_client::domain::{
    ChatAccess, ChatAgentEvent, ChatId, CheckoutId, CheckoutKind, NewCheckout, NewRepository,
    PermissionChoice, RepositoryId,
};
use ot_client::{ChatWait, Client, OtApiClient, connect_unix, wait_for_chat};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult, ContentBlock};
use rmcp::service::{Peer, RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::bins;

const TOOLS: &[&str] = &[
    "comment_on_pull_request",
    "get_pull_request",
    "get_pull_request_diff",
    "get_pull_request_threads",
    "list_pull_requests",
    "merge_pull_request",
    "open_pull_request",
    "review_pull_request",
];

struct Rig {
    _dir: tempfile::TempDir,
    _daemon: Child,
    socket: PathBuf,
    direct: Client,
    repository: RepositoryId,
    checkout: CheckoutId,
}

impl Rig {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        // An agent that never answers: a turn of it stays running, so a card can be put in it.
        let agent = dir.path().join("agent.sh");
        std::fs::write(&agent, "#!/bin/sh\nexec sleep 600\n")?;
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755))?;
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work)?;
        let remote = dir.path().join("remote.git");
        let git = |dir: &std::path::Path, args: &[&str]| -> anyhow::Result<()> {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .status()?;
            ensure!(status.success(), "git {args:?} failed");
            Ok(())
        };
        std::fs::create_dir_all(&remote)?;
        git(&remote, &["init", "-q", "--bare", "-b", "main"])?;
        git(&work, &["init", "-q", "-b", "main"])?;
        git(&work, &["commit", "-q", "--allow-empty", "-m", "first"])?;
        git(&work, &["checkout", "-q", "-b", "feature/work"])?;
        git(&work, &["commit", "-q", "--allow-empty", "-m", "work"])?;
        git(
            &work,
            &["remote", "add", "origin", &remote.display().to_string()],
        )?;

        let socket = dir.path().join("otd.sock");
        let mut child = Command::new(bins::otd()?)
            .env("OTD_SIGN_IN", "off")
            .arg("--db")
            .arg(dir.path().join("otd.db"))
            .arg("--socket")
            .arg(&socket)
            .arg("--model-dir")
            .arg(dir.path().join("no-model"))
            .args(["--forge", "fake"])
            .env("OT_FAKE_PULL_REQUESTS", dir.path().join("pulls.json"))
            .env("OT_CLAUDE_BIN", &agent)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .env("RUST_LOG", "warn")
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("spawning otd")?;
        let stdout = child.stdout.take().context("no stdout")?;
        let ready = tokio::time::timeout(
            Duration::from_secs(30),
            BufReader::new(stdout).lines().next_line(),
        )
        .await
        .context("otd did not get ready in time")??
        .context("otd exited before it was ready")?;
        ensure!(ready.starts_with("otd ready"), "unexpected: {ready}");

        let direct = connect_unix(&socket).await?;
        let repository = direct
            .repository_register(NewRepository {
                name: "app".to_owned(),
                remote_url: Some("https://github.com/acme/app".to_owned()),
                ..NewRepository::default()
            })
            .await?;
        let checkout = direct
            .checkout_register(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: work.display().to_string(),
                branch: Some("feature/work".to_owned()),
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok(Self {
            _dir: dir,
            _daemon: child,
            socket,
            direct,
            repository: repository.id,
            checkout: checkout.id,
        })
    }

    async fn chat(&self, access: ChatAccess) -> anyhow::Result<ChatId> {
        Ok(self
            .direct
            .chat_create(
                Some("Work".to_owned()),
                None,
                None,
                None,
                Some(access),
                Some(vec![self.checkout]),
                None,
            )
            .await?
            .id)
    }

    /// `ot-mcp` as the agent of `chat` runs it.
    async fn mcp(
        &self,
        chat: Option<ChatId>,
        toolsets: Option<&str>,
    ) -> anyhow::Result<RunningService<RoleClient, ()>> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ot-mcp"));
        command
            .env("OTD_SOCKET", &self.socket)
            .env_remove("OPENTHROTTLE_MCP_TOOLSETS")
            .env_remove("OT_CHAT_ID")
            .env_remove("CLAUDECODE")
            .env("RUST_LOG", "warn")
            .current_dir(self._dir.path());
        if let Some(chat) = chat {
            command.env("OT_CHAT_ID", chat.to_string());
        }
        if let Some(toolsets) = toolsets {
            command.env("OPENTHROTTLE_MCP_TOOLSETS", toolsets);
        }
        Ok(().serve(TokioChildProcess::new(command)?).await?)
    }

    async fn pull_state(&self, number: u64) -> anyhow::Result<Value> {
        Ok(serde_json::to_value(
            self.direct
                .pull_requests_get(self.repository, number, Some(false))
                .await?,
        )?["state"]
            .clone())
    }
}

fn text_of(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn call(peer: &Peer<RoleClient>, name: &str, args: Value) -> anyhow::Result<CallToolResult> {
    let Value::Object(args) = args else {
        bail!("arguments must be an object");
    };
    Ok(peer
        .call_tool(CallToolRequestParams::new(name.to_owned()).with_arguments(args))
        .await?)
}

async fn ok(peer: &Peer<RoleClient>, name: &str, args: Value) -> anyhow::Result<Value> {
    let result = call(peer, name, args).await?;
    ensure!(
        result.is_error != Some(true),
        "{name} failed: {}",
        text_of(&result)
    );
    result
        .structured_content
        .with_context(|| format!("{name} returned no structured content"))
}

async fn err(peer: &Peer<RoleClient>, name: &str, args: Value) -> anyhow::Result<String> {
    let result = call(peer, name, args).await?;
    ensure!(
        result.is_error == Some(true),
        "{name} should have failed, got {}",
        text_of(&result)
    );
    Ok(text_of(&result))
}

#[tokio::test]
async fn every_tool_reads_and_writes_through_otd() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let repo = rig.repository.to_string();
    // Full access: a merge needs no card.
    let chat = rig.chat(ChatAccess::FullAccess).await?;
    let mcp = rig.mcp(Some(chat), None).await?;
    let peer = mcp.peer();

    let names: BTreeSet<String> = peer
        .list_all_tools()
        .await?
        .iter()
        .map(|tool| tool.name.to_string())
        .collect();
    for tool in TOOLS {
        ensure!(names.contains(*tool), "{tool} is not served");
    }

    // list_pull_requests: open by default, narrowed by words, merged on request.
    let open = ok(peer, "list_pull_requests", json!({})).await?;
    let numbers = |value: &Value| -> Vec<u64> {
        value["pullRequests"]
            .as_array()
            .map(|all| {
                all.iter()
                    .filter_map(|pull| pull["number"].as_u64())
                    .collect()
            })
            .unwrap_or_default()
    };
    ensure!(numbers(&open).contains(&15), "{open}");
    ensure!(
        !numbers(&open).contains(&12),
        "a merged one is not open: {open}"
    );
    let merged = ok(peer, "list_pull_requests", json!({ "state": "merged" })).await?;
    ensure!(numbers(&merged) == [12], "{merged}");
    let words = ok(
        peer,
        "list_pull_requests",
        json!({ "text": "crash", "repositoryIds": [repo] }),
    )
    .await?;
    ensure!(numbers(&words) == [15], "{words}");
    // One page after another, with `next` as the `cursor`.
    let mut paged = Vec::new();
    let mut args = json!({ "limit": 1 });
    loop {
        let page = ok(peer, "list_pull_requests", args.clone()).await?;
        ensure!(numbers(&page).len() == 1, "{page}");
        ensure!(page["total"] == 3, "{page}");
        paged.extend(numbers(&page));
        let Some(next) = page["next"].as_str() else {
            break;
        };
        args["cursor"] = json!(next);
    }
    ensure!(paged == numbers(&open), "{paged:?}");
    ensure!(
        err(peer, "list_pull_requests", json!({ "state": "sideways" }))
            .await?
            .contains("state must be one of")
    );

    // get_pull_request: the overview, with what the forge can do and no patches.
    let one = ok(
        peer,
        "get_pull_request",
        json!({ "repositoryId": repo, "number": 15 }),
    )
    .await?;
    ensure!(one["title"] == "Fix the crash on launch", "{one}");
    ensure!(one["head"]["name"] == "fix/launch-crash", "{one}");
    ensure!(
        one["capabilities"]["merge"]["state"] == "supported",
        "{one}"
    );
    ensure!(one.get("reviewThreads").is_none() && one["files"][0].get("patch").is_none());
    ensure!(one["files"][0]["path"] == "src/main.rs");
    ensure!(
        err(
            peer,
            "get_pull_request",
            json!({ "repositoryId": repo, "number": 9999 })
        )
        .await
        .is_ok()
    );

    // The diff, whole and for one file.
    let diff = ok(
        peer,
        "get_pull_request_diff",
        json!({ "repositoryId": repo, "number": 15 }),
    )
    .await?;
    ensure!(diff["files"][0]["path"] == "src/main.rs", "{diff}");
    ensure!(diff["files"][0]["patch"].is_string(), "{diff}");
    let one_file = ok(
        peer,
        "get_pull_request_diff",
        json!({ "repositoryId": repo, "number": 15, "path": "src/main.rs" }),
    )
    .await?;
    ensure!(one_file["files"].as_array().map(Vec::len) == Some(1));
    ensure!(
        err(
            peer,
            "get_pull_request_diff",
            json!({ "repositoryId": repo, "number": 15, "path": "nope.rs" })
        )
        .await?
        .contains("changes no file")
    );

    // Threads, a comment, a reply that resolves, a review with a line comment.
    let threads = ok(
        peer,
        "get_pull_request_threads",
        json!({ "repositoryId": repo, "number": 15 }),
    )
    .await?;
    ensure!(
        threads["reviewThreads"][0]["id"] == "thread-15",
        "{threads}"
    );
    ensure!(
        threads["reviewThreads"][0]["resolved"] == false,
        "{threads}"
    );
    ok(
        peer,
        "comment_on_pull_request",
        json!({ "repositoryId": repo, "number": 15, "body": "Looks close" }),
    )
    .await?;
    ok(
        peer,
        "comment_on_pull_request",
        json!({ "repositoryId": repo, "number": 15, "body": "Fixed", "threadId": "thread-15", "resolve": true }),
    )
    .await?;
    ensure!(
        err(
            peer,
            "comment_on_pull_request",
            json!({ "repositoryId": repo, "number": 15, "body": "x", "resolve": true })
        )
        .await?
        .contains("threadId")
    );
    ok(
        peer,
        "review_pull_request",
        json!({
            "repositoryId": repo, "number": 15, "verdict": "approve", "body": "Ship it",
            "comments": [{ "path": "src/main.rs", "line": 2, "side": "right", "body": "nit" }]
        }),
    )
    .await?;
    let after = ok(
        peer,
        "get_pull_request_threads",
        json!({ "repositoryId": repo, "number": 15 }),
    )
    .await?;
    let bodies: Vec<&str> = after["comments"]
        .as_array()
        .context("comments")?
        .iter()
        .filter_map(|comment| comment["body"].as_str())
        .collect();
    ensure!(
        ["Looks close", "Fixed", "Ship it"]
            .iter()
            .all(|body| bodies.contains(body)),
        "{after}"
    );
    ensure!(after["reviewThreads"][0]["resolved"] == true, "{after}");
    let reviewed = ok(
        peer,
        "get_pull_request",
        json!({ "repositoryId": repo, "number": 15 }),
    )
    .await?;
    ensure!(
        reviewed["reviewers"][0]["state"] == "approved",
        "{reviewed}"
    );
    ensure!(
        err(
            peer,
            "review_pull_request",
            json!({ "repositoryId": repo, "number": 15, "verdict": "maybe" })
        )
        .await?
        .contains("verdict must be one of")
    );

    // open_pull_request: the fake forge opens one for the thread's checkout; a second call
    // returns the same one (a thread has one per repository).
    let opened = ok(
        peer,
        "open_pull_request",
        json!({ "title": "Work", "body": "Body" }),
    )
    .await?;
    ensure!(opened["error"].is_null(), "{opened}");
    let url = opened["pullRequest"]["url"]
        .as_str()
        .context("no pull request")?
        .to_owned();
    let again = ok(peer, "open_pull_request", json!({})).await?;
    ensure!(again["pullRequest"]["url"] == url.as_str(), "{again}");

    // merge_pull_request at full access goes straight through.
    ensure!(rig.pull_state(11).await? == "open");
    let merged = ok(
        peer,
        "merge_pull_request",
        json!({ "repositoryId": repo, "number": 11, "method": "squash", "title": "Fix (#11)" }),
    )
    .await?;
    ensure!(merged["merged"] == true, "{merged}");
    ensure!(rig.pull_state(11).await? == "merged");
    ensure!(
        err(
            peer,
            "merge_pull_request",
            json!({ "repositoryId": repo, "number": 14, "method": "fastforward", "title": "x" })
        )
        .await?
        .contains("method must be one of")
    );
    mcp.cancel().await?;
    Ok(())
}

/// Wait for the permission card the merge put in `chat`'s running turn.
async fn card(
    direct: &Client,
    chat: ChatId,
) -> anyhow::Result<(ot_client::domain::ChatTurnId, String, Value)> {
    match wait_for_chat(
        direct,
        chat,
        None,
        Duration::from_secs(30),
        Duration::from_millis(100),
    )
    .await?
    {
        ChatWait::AwaitingInput { turn, input } => match input.event {
            ChatAgentEvent::PermissionRequested {
                tool, input: asked, ..
            } => {
                ensure!(tool == "merge_pull_request", "the card is for {tool}");
                Ok((turn.id, input.request_id, asked))
            }
            other => bail!("not a permission card: {other:?}"),
        },
        other => bail!("no card was raised: {other:?}"),
    }
}

#[tokio::test]
async fn a_merge_below_full_access_asks_and_a_decline_merges_nothing() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let repo = rig.repository.to_string();
    let chat = rig.chat(ChatAccess::Supervised).await?;
    // A running turn to put the card in.
    rig.direct
        .chat_send(Some(chat), "work on it".to_owned(), None, None, None)
        .await?;
    let mcp = rig.mcp(Some(chat), None).await?;
    let merge = |peer: Peer<RoleClient>| {
        let repo = repo.clone();
        async move {
            call(
                &peer,
                "merge_pull_request",
                json!({ "repositoryId": repo, "number": 14, "method": "squash", "title": "Land it" }),
            )
            .await
        }
    };

    // Declined: the card names the merge, and nothing is merged.
    let pending = tokio::spawn(merge(mcp.peer().clone()));
    let (turn, request, asked) = card(&rig.direct, chat).await?;
    ensure!(
        asked["pullRequest"] == 14 && asked["method"] == "squash",
        "{asked}"
    );
    ensure!(
        !pending.is_finished(),
        "the merge did not wait for the user"
    );
    ensure!(rig.pull_state(14).await? == "open");
    rig.direct
        .chat_permission_respond(
            chat,
            turn,
            request,
            PermissionChoice::Deny,
            Some("not yet".to_owned()),
            None,
        )
        .await?;
    let declined = pending.await??;
    ensure!(declined.is_error != Some(true), "{}", text_of(&declined));
    let data = declined.structured_content.context("no data")?;
    ensure!(data["merged"] == false, "{data}");
    ensure!(
        data["reason"]
            .as_str()
            .is_some_and(|why| why.contains("declined") && why.contains("not yet")),
        "{data}"
    );
    ensure!(
        rig.pull_state(14).await? == "open",
        "a decline must merge nothing"
    );

    // Allowed: the same call merges.
    let pending = tokio::spawn(merge(mcp.peer().clone()));
    let (turn, request, _) = card(&rig.direct, chat).await?;
    rig.direct
        .chat_permission_respond(chat, turn, request, PermissionChoice::Allow, None, None)
        .await?;
    let allowed = pending.await??;
    let data = allowed.structured_content.context("no data")?;
    ensure!(data["merged"] == true, "{data}");
    ensure!(rig.pull_state(14).await? == "merged");
    mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn a_part_the_forge_did_not_give_is_said_and_not_taken_for_empty() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    std::fs::write(
        rig._dir.path().join("pulls.json"),
        r#"{"missing": {"diff": "HTTP 406: maximum number of files (300) too_large",
            "checks": "HTTP 502: Bad Gateway", "reviewThreads": "HTTP 502: Bad Gateway"}}"#,
    )?;
    let chat = rig.chat(ChatAccess::Supervised).await?;
    rig.direct
        .chat_send(Some(chat), "work on it".to_owned(), None, None, None)
        .await?;
    let mcp = rig.mcp(Some(chat), None).await?;
    let peer = mcp.peer();
    let args = json!({ "repositoryId": rig.repository.to_string(), "number": 14 });

    let one = call(peer, "get_pull_request", args.clone()).await?;
    let text = text_of(&one);
    ensure!(text.contains("the checks could not be read"), "{text}");
    let data = one.structured_content.context("no data")?;
    ensure!(data["checks"].is_null(), "{data}");
    ensure!(
        data["missing"].as_array().map(Vec::len) == Some(3),
        "{data}"
    );

    let diff = call(peer, "get_pull_request_diff", args.clone()).await?;
    let text = text_of(&diff);
    ensure!(
        text.starts_with("The diff could not be read: This pull request changes too many files"),
        "{text}"
    );
    let data = diff.structured_content.context("no data")?;
    ensure!(data["diffMissing"].is_string(), "{data}");
    ensure!(data["files"][0]["path"] == "src/main.rs", "{data}");

    let threads = call(peer, "get_pull_request_threads", args).await?;
    let text = text_of(&threads);
    ensure!(
        text.contains("the review threads could not be read") && !text.contains("0 review threads"),
        "{text}"
    );

    // The card of a merge says it to the user too.
    let merge = {
        let (peer, repo) = (peer.clone(), rig.repository.to_string());
        tokio::spawn(async move {
            call(
                &peer,
                "merge_pull_request",
                json!({ "repositoryId": repo, "number": 14, "method": "squash", "title": "Land it" }),
            )
            .await
        })
    };
    let ChatWait::AwaitingInput { turn, input } = wait_for_chat(
        &rig.direct,
        chat,
        None,
        Duration::from_secs(30),
        Duration::from_millis(100),
    )
    .await?
    else {
        bail!("no card was raised");
    };
    let asked = serde_json::to_string(&input.event)?;
    ensure!(
        asked.contains("could not be read: the checks, the diff and the review threads")
            || asked.contains("could not be read: the diff, the review threads and the checks"),
        "{asked}"
    );
    rig.direct
        .chat_permission_respond(
            chat,
            turn.id,
            input.request_id,
            PermissionChoice::Deny,
            None,
            None,
        )
        .await?;
    merge.await??;
    mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn a_merge_with_nobody_to_ask_merges_nothing() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let repo = rig.repository.to_string();
    let args = json!({ "repositoryId": repo, "number": 15, "method": "merge", "title": "Land it" });

    // No thread at all.
    let alone = rig.mcp(None, None).await?;
    let result = ok(alone.peer(), "merge_pull_request", args.clone()).await?;
    ensure!(result["merged"] == false, "{result}");
    alone.cancel().await?;

    // A supervised thread with no running turn to ask in.
    let chat = rig.chat(ChatAccess::AutoAcceptEdits).await?;
    let idle = rig.mcp(Some(chat), None).await?;
    let result = ok(idle.peer(), "merge_pull_request", args).await?;
    ensure!(result["merged"] == false, "{result}");
    ensure!(
        result["reason"]
            .as_str()
            .is_some_and(|why| why.contains("running turn")),
        "{result}"
    );
    ensure!(rig.pull_state(15).await? == "open");
    idle.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn the_toolset_can_be_turned_off() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    for (toolsets, present) in [
        (Some("-pullrequests"), false),
        (Some("none"), false),
        (Some("none,pullrequests"), true),
        (None, true),
    ] {
        let mcp = rig.mcp(None, toolsets).await?;
        let names: BTreeSet<String> = mcp
            .peer()
            .list_all_tools()
            .await?
            .iter()
            .map(|tool| tool.name.to_string())
            .collect();
        for tool in TOOLS {
            ensure!(names.contains(*tool) == present, "{tool} with {toolsets:?}");
        }
        mcp.cancel().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_large_pull_request_is_read_whole_or_says_what_is_left_out() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let mcp = rig.mcp(None, Some("pullrequests")).await?;
    let peer = mcp.peer();
    let script = |text: &str| std::fs::write(rig._dir.path().join("pulls.json"), text);
    let target = json!({ "repositoryId": rig.repository.to_string(), "number": 15 });

    // More than one page: every file is there.
    script(r#"{"files": 485}"#)?;
    let diff = ok(peer, "get_pull_request_diff", target.clone()).await?;
    ensure!(diff["files"].as_array().map(Vec::len) == Some(485));
    ensure!(diff.get("filesLeftOut").is_none());
    let omitted = diff["files"]
        .as_array()
        .and_then(|files| files.iter().find(|file| file["path"] == "assets/logo.png"))
        .context("the binary file")?;
    ensure!(omitted["patchOmitted"].is_string() && omitted["url"].is_string());

    // A page that fails: the files before it, and how many they are not.
    script(r#"{"files": 1234, "filesFailPage": 3}"#)?;
    // A push drops what was read of the commit before it.
    ok(
        peer,
        "comment_on_pull_request",
        json!({ "repositoryId": rig.repository.to_string(), "number": 15, "body": "/fake-push" }),
    )
    .await?;
    let result = call(peer, "get_pull_request_diff", target.clone()).await?;
    ensure!(
        text_of(&result).contains("Not every file is here: only 200 of the 1234 files were read"),
        "{}",
        text_of(&result)
    );
    let one = ok(peer, "get_pull_request", target).await?;
    ensure!(one["changedFiles"] == 1234, "{one}");
    ensure!(one["filesLeftOut"].is_string(), "{one}");
    let missing = err(
        peer,
        "get_pull_request_diff",
        json!({ "repositoryId": rig.repository.to_string(), "number": 15, "path": "nope.rs" }),
    )
    .await?;
    ensure!(missing.contains("not every file was read"), "{missing}");
    Ok(())
}
