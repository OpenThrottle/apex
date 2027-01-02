//! A scripted MCP session against a real `otd`: it starts the daemon on a temporary data
//! directory, spawns the real `ot-mcp` binary over stdio, lists the tools and calls every one,
//! checking each result's shape. No network: the daemon listens on a Unix socket in the
//! temporary directory and runs without the embedding model.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use ot_client::OtApiClient;
use ot_client::domain::{
    CheckoutId, CheckoutKind, ContextItemPatch, ContextOverrideMode, NewCheckout, NewRepository,
    Repository, RepositoryId,
};
use rmcp::ClientHandler;
use rmcp::ServiceExt;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ContentBlock, ReadResourceRequestParams,
    ResourceContents, ResourceUpdatedNotificationParam, SubscribeRequestParams,
};
use rmcp::service::NotificationContext;
use rmcp::service::{Peer, RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

/// The event feed resource (`ot-mcp`'s `feed::FEED_URI`).
const FEED_URI: &str = "openthrottle://events";

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const SHA_B: &str = "89abcdef0123456789abcdef0123456789abcdef";

/// The tools the surface must offer with every toolset on (the default): v1's core-loop tools
/// (ADR-06), under v1's names.
pub(crate) const EXPECTED_TOOLS: &[&str] = &[
    "add_plan_to_project",
    "add_project_context_item",
    "add_project_folder",
    "add_repository_folder",
    "append_plan_output",
    "attach_session_subject",
    "auth_status",
    "begin_task_session",
    "check_visual",
    "claim_plan_messages",
    "clone_repository",
    "close_issue",
    "comment_on_issue",
    "comment_on_pull_request",
    "create_issue",
    "create_note",
    "create_plan",
    "create_plans",
    "create_project",
    "create_repository",
    "create_automation",
    "create_task",
    "create_tasks",
    "delegate_chain",
    "delegate_chat",
    "delegate_plan",
    "delegate_task",
    "delete_note",
    "delete_plan",
    "delete_plan_output",
    "delete_automation",
    "delete_task",
    "end_session",
    "get_activity_by_date",
    "get_chat",
    "get_chat_changes",
    "get_events",
    "get_issue",
    "get_last_activity",
    "get_loop_commands",
    "get_machine_load",
    "get_next_task",
    "get_note",
    "get_plan",
    "get_plan_context",
    "get_plan_output",
    "get_plan_runs",
    "get_project",
    "get_project_context_item",
    "get_project_plans",
    "get_pull_request",
    "get_pull_request_diff",
    "get_pull_request_threads",
    "get_remaining_tasks_for_plan",
    "get_skill_usage",
    "get_task",
    "get_task_outcomes",
    "get_tasks_by_plan_id",
    "get_theme",
    "get_work_sessions",
    "health",
    "import_project_workspace",
    "link_plan_issue",
    "list_chats",
    "list_host_directories",
    "list_issue_assignees",
    "list_issue_labels",
    "list_issue_transitions",
    "list_notes",
    "list_plans_by_status",
    "list_project_context",
    "list_project_folders",
    "list_projects",
    "list_pull_requests",
    "list_repositories",
    "list_automations",
    "list_tasks_by_category",
    "list_terminals",
    "list_themes",
    "merge_pull_request",
    "open_pull_request",
    "post_plan_message",
    "promote_plan_context_item",
    "publish_theme",
    "read_terminal",
    "record_artifact",
    "register_plan_run",
    "register_plan_run_worktree_checkout",
    "remove_plan_from_project",
    "reopen_issue",
    "reorder_plan_tasks",
    "request_secret",
    "rescan_project_folders",
    "review_pull_request",
    "rewind_chat",
    "rewind_chat_preview",
    "run_automation_now",
    "semantic_search",
    "send_chat_message",
    "set_issue_assignees",
    "set_issue_labels",
    "set_theme",
    "settle_plan_run",
    "show_visual",
    "transition_issue",
    "update_issue",
    "update_note",
    "update_plan",
    "update_project",
    "update_automation",
    "update_task",
    "wait_for_chat",
];

/// A running `otd`, killed when dropped.
pub(crate) struct Daemon {
    _child: Child,
    pub(crate) socket: PathBuf,
}

/// The `otd` binary: built here because it belongs to another package, so cargo does not build it
/// for this test.
use crate::bins;

impl Daemon {
    pub(crate) async fn start(dir: &Path) -> anyhow::Result<Self> {
        Self::start_with(dir, |_| ()).await
    }

    /// [`Self::start`] with `change` made to the command first.
    pub(crate) async fn start_with(
        dir: &Path,
        change: impl FnOnce(&mut Command),
    ) -> anyhow::Result<Self> {
        let socket = dir.join("otd.sock");
        let mut command = Command::new(bins::otd()?);
        command
            // Never the real 7421: a test daemon serves no OAuth sign-in.
            .env("OTD_SIGN_IN", "off")
            .arg("--db")
            .arg(dir.join("otd.db"))
            .arg("--socket")
            .arg(&socket)
            // No embedding model in the test: search is full-text only.
            .arg("--model-dir")
            .arg(dir.join("no-model"))
            .args(["--forge", "fake"])
            // A delegated chat's turn must never reach a real agent CLI: this one fails at once.
            .env("OT_CLAUDE_BIN", "/usr/bin/false")
            // A git identity, so the first commit of a new project never depends on the machine.
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .env("RUST_LOG", "warn")
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        change(&mut command);
        let mut child = command.spawn().context("spawning otd")?;
        let stdout = child.stdout.take().context("no stdout")?;
        let ready = tokio::time::timeout(
            Duration::from_secs(30),
            BufReader::new(stdout).lines().next_line(),
        )
        .await
        .context("otd did not get ready in time")??
        .context("otd exited before it was ready")?;
        ensure!(ready.starts_with("otd ready"), "unexpected: {ready}");
        Ok(Self {
            _child: child,
            socket,
        })
    }
}

/// Spawn `ot-mcp` on `socket`, with `cwd` as the folder the agent works in.
pub(crate) async fn connect(
    socket: &Path,
    cwd: &Path,
) -> anyhow::Result<RunningService<RoleClient, ()>> {
    connect_with(socket, cwd, ()).await
}

async fn connect_with<H: ClientHandler>(
    socket: &Path,
    cwd: &Path,
    handler: H,
) -> anyhow::Result<RunningService<RoleClient, H>> {
    let mut command = command(socket, cwd);
    command.env("GITHUB_USER", "tester");
    Ok(handler.serve(TokioChildProcess::new(command)?).await?)
}

/// `ot-mcp` where nothing says who the user is, as on a Mac with no `GITHUB_USER`.
pub(crate) async fn connect_unnamed(
    socket: &Path,
    cwd: &Path,
) -> anyhow::Result<RunningService<RoleClient, ()>> {
    Ok(
        ().serve(TokioChildProcess::new(command(socket, cwd))?)
            .await?,
    )
}

pub(crate) fn command(socket: &Path, cwd: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ot-mcp"));
    command
        .env("OTD_SOCKET", socket)
        .env_remove("GITHUB_USER")
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        // The test names its parents; an agent's own chat or loop must not leak in.
        .env_remove("OT_CHAT_ID")
        .env_remove("OT_CHAT_TURN_ID")
        .env_remove("OT_TURN_GRANT")
        .env_remove("OT_LOOP_ID")
        .env("RUST_LOG", "warn")
        .current_dir(cwd);
    command
}

/// The feed resource's contents, parsed.
async fn feed_read(peer: &Peer<RoleClient>) -> anyhow::Result<Value> {
    let read = peer
        .read_resource(ReadResourceRequestParams::new(FEED_URI))
        .await?;
    let text = read
        .contents
        .iter()
        .find_map(|contents| match contents {
            ResourceContents::TextResourceContents { text, .. } => Some(text.clone()),
            _ => None,
        })
        .context("the feed has no text")?;
    Ok(serde_json::from_str(&text)?)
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

/// Calls tools and remembers which ones it called.
pub(crate) struct Session {
    pub(crate) peer: Peer<RoleClient>,
    pub(crate) called: BTreeSet<String>,
}

impl Session {
    async fn raw(&mut self, name: &str, args: Value) -> anyhow::Result<CallToolResult> {
        let Value::Object(args) = args else {
            bail!("arguments must be an object");
        };
        self.called.insert(name.to_owned());
        Ok(self
            .peer
            .call_tool(CallToolRequestParams::new(name.to_owned()).with_arguments(args))
            .await?)
    }

    /// Call a tool that must succeed; its structured content.
    pub(crate) async fn ok(&mut self, name: &str, args: Value) -> anyhow::Result<Value> {
        let result = self.raw(name, args).await?;
        ensure!(
            result.is_error != Some(true),
            "{name} failed: {}",
            text_of(&result)
        );
        ensure!(!text_of(&result).is_empty(), "{name} returned no text");
        result
            .structured_content
            .with_context(|| format!("{name} returned no structured content"))
    }

    /// Call a tool that must fail; its message.
    pub(crate) async fn err(&mut self, name: &str, args: Value) -> anyhow::Result<String> {
        let result = self.raw(name, args).await?;
        ensure!(
            result.is_error == Some(true),
            "{name} should have failed, got {}",
            text_of(&result)
        );
        Ok(text_of(&result))
    }
}

fn str_at<'a>(value: &'a Value, pointer: &str) -> anyhow::Result<&'a str> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .with_context(|| format!("{pointer} is not a string in {value}"))
}

fn array_at<'a>(value: &'a Value, pointer: &str) -> anyhow::Result<&'a Vec<Value>> {
    value
        .pointer(pointer)
        .and_then(Value::as_array)
        .with_context(|| format!("{pointer} is not an array in {value}"))
}

/// The project context tools (plan 3ec070a7), on a project whose one repository is `linked`.
async fn project_context(
    s: &mut Session,
    direct: &ot_client::Client,
    apex_id: &str,
    (linked, unlinked): (RepositoryId, RepositoryId),
    checkout: CheckoutId,
) -> anyhow::Result<()> {
    let none = s
        .ok("list_project_context", json!({ "projectId": apex_id }))
        .await?;
    assert!(array_at(&none, "/items")?.is_empty());
    let plan_args = json!({
        "title": "Fed", "category": "chore", "projectId": apex_id,
    });
    let fed = s.ok("create_plan", plan_args).await?;
    let fed_id = str_at(&fed, "/plan/id")?.to_owned();
    let added = s
        .ok(
            "add_project_context_item",
            json!({ "projectId": apex_id, "kind": "Spec", "title": "Goals", "body": "# Build it" }),
        )
        .await?;
    assert_eq!(str_at(&added, "/item/kind")?, "spec");
    // An agent's item starts out of every plan; the argument to change that is gone.
    assert_eq!(added["item"]["feedsPlans"], json!(false));
    let goals = str_at(&added, "/item/id")?.to_owned();
    let fed_by_agent = s
        .err(
            "add_project_context_item",
            json!({ "projectId": apex_id, "kind": "spec", "title": "Fed", "body": "b",
                "feedsPlans": true }),
        )
        .await?;
    assert!(fed_by_agent.contains("feedsPlans"), "{fed_by_agent}");
    // The project's only repository is the file's.
    let file = s
        .ok(
            "add_project_context_item",
            json!({ "projectId": apex_id, "kind": "design", "title": "Look",
                "repoFile": "docs/look.md" }),
        )
        .await?;
    assert_eq!(
        file["item"]["source"],
        json!({ "type": "repoFile", "repositoryId": linked, "path": "docs/look.md" })
    );
    // An agent may not point otd at this machine.
    let local = s
        .err(
            "add_project_context_item",
            json!({ "projectId": apex_id, "kind": "spec", "title": "Local",
                "url": "http://127.0.0.1:1/a" }),
        )
        .await?;
    assert!(local.contains("loopback"), "{local}");
    // No such host: the item is added without its text, and the result says so.
    let page = s
        .raw(
            "add_project_context_item",
            json!({ "projectId": apex_id, "kind": "spec", "title": "Page",
                "url": "http://nothing.invalid/a" }),
        )
        .await?;
    assert!(text_of(&page).contains("could not be read"), "{page:?}");
    let talk = direct
        .chat_create(None, None, None, None, None, Some(vec![checkout]), None)
        .await?;
    let thread = s
        .ok(
            "add_project_context_item",
            json!({ "projectId": apex_id, "kind": "thread", "title": "Talk",
                "chat": format!("openthrottle://chat/{}", talk.id) }),
        )
        .await?;
    assert_eq!(thread["item"]["source"]["chatId"], json!(talk.id));
    let talk_item = str_at(&thread, "/item/id")?.to_owned();

    let listed = s
        .ok("list_project_context", json!({ "projectId": apex_id }))
        .await?;
    let titles: Vec<&str> = array_at(&listed, "/items")?
        .iter()
        .filter_map(|item| item["title"].as_str())
        .collect();
    assert_eq!(titles, ["Goals", "Look", "Page", "Talk"]);
    assert_eq!(listed["items"][0]["source"]["bodyBytes"], json!(10));
    assert!(listed["items"][0]["source"]["body"].is_null(), "no text");
    let read = s
        .ok("get_project_context_item", json!({ "id": goals }))
        .await?;
    assert_eq!(str_at(&read, "/item/source/body")?, "# Build it");

    // A plan gets the defaults, less what the user excluded from it. Only the user makes an
    // agent's item a default.
    for id in [&goals, &talk_item] {
        let patch = ContextItemPatch {
            feeds_plans: Some(true),
            ..ContextItemPatch::default()
        };
        direct.project_context_update(id.parse()?, patch).await?;
    }
    direct
        .plan_context_set_override(
            fed_id.parse()?,
            goals.parse()?,
            ContextOverrideMode::Exclude,
        )
        .await?;
    let context = s
        .ok("get_plan_context", json!({ "planId": fed_id }))
        .await?;
    assert_eq!(array_at(&context, "/items")?.len(), 1);
    assert_eq!(str_at(&context, "/items/0/title")?, "Talk");
    assert_eq!(
        context["overrides"],
        json!([{ "itemId": goals, "mode": "exclude" }])
    );

    for (extra, problem) in [
        (json!({}), "exactly one of"),
        (
            json!({ "body": "b", "url": "https://e.com" }),
            "exactly one of",
        ),
        (json!({ "body": "b", "kind": "note" }), "kind must be"),
        (json!({ "body": "b", "kind": "thread" }), "source:"),
        (
            json!({ "body": "b", "repositoryId": linked }),
            "goes with repoFile",
        ),
        (json!({ "repoFile": "../x" }), "path:"),
        (
            json!({ "repoFile": "a", "repositoryId": unlinked }),
            "repository",
        ),
        (json!({ "body": "b", "title": " " }), "title:"),
    ] {
        let mut args = json!({ "projectId": apex_id, "kind": "spec", "title": "Bad" });
        for (key, value) in extra.as_object().context("an object")? {
            args[key] = value.clone();
        }
        let bad = s.err("add_project_context_item", args).await?;
        assert!(bad.contains(problem), "{extra}: {bad}");
    }
    plan_owned_context(s, direct, apex_id, &fed_id, checkout).await?;
    let unknown = "0196a3d4-0000-7000-8000-0000000000aa";
    for (tool, args) in [
        ("list_project_context", json!({ "projectId": unknown })),
        ("get_project_context_item", json!({ "id": unknown })),
        ("get_plan_context", json!({ "planId": unknown })),
    ] {
        let bad = s.err(tool, args).await?;
        assert!(bad.contains("not found"), "{tool}: {bad}");
    }
    Ok(())
}

/// Visual and image designs, and plan-owned items (plan 01a27cfe): by each reference form, with
/// errors that name the bad reference, and promote.
async fn plan_owned_context(
    s: &mut Session,
    direct: &ot_client::Client,
    apex_id: &str,
    plan_id: &str,
    checkout: CheckoutId,
) -> anyhow::Result<()> {
    let html = "<h1>Tabs board</h1><p>drawn</p>";
    let kept = direct.visual_record(html.to_owned()).await?.id;
    // `ot-visual:<id>` on a plan: a plan-owned design, titled from the visual's heading.
    let by_ref = s
        .ok(
            "add_project_context_item",
            json!({ "planId": plan_id, "title": "", "visual": format!("ot-visual:{kept}") }),
        )
        .await?;
    assert_eq!(by_ref["item"]["kind"], json!("design"));
    assert_eq!(
        by_ref["item"]["owner"],
        json!({ "type": "plan", "planId": plan_id })
    );
    assert_eq!(by_ref["item"]["source"]["visualId"], json!(kept));
    assert_eq!(by_ref["item"]["feedsPlans"], json!(false));
    let plan_item = str_at(&by_ref, "/item/id")?.to_owned();
    // It is the plan's, not the project's.
    let project_items = s
        .ok("list_project_context", json!({ "projectId": apex_id }))
        .await?;
    assert!(
        !array_at(&project_items, "/items")?
            .iter()
            .any(|item| item["id"] == json!(plan_item))
    );
    let plan_items = s
        .ok("get_plan_context", json!({ "planId": plan_id }))
        .await?;
    assert_eq!(str_at(&plan_items, "/items/0/id")?, plan_item);
    // The bare id works too; a project owner makes a project item.
    let bare = s
        .ok(
            "add_project_context_item",
            json!({ "projectId": apex_id, "title": "Bare", "visual": kept }),
        )
        .await?;
    assert_eq!(
        bare["item"]["owner"],
        json!({ "type": "project", "projectId": apex_id })
    );
    // A tool call that is no visual names the chat and the call.
    let talk = direct
        .chat_create(None, None, None, None, None, Some(vec![checkout]), None)
        .await?;
    let lost = s
        .err(
            "add_project_context_item",
            json!({ "planId": plan_id, "title": "x", "chatId": talk.id.to_string(),
                "toolCallId": "toolu_missing" }),
        )
        .await?;
    assert!(
        lost.contains("toolu_missing") && lost.contains(&talk.id.to_string()),
        "{lost}"
    );
    // Bad references name themselves.
    let bad_ref = s
        .err(
            "add_project_context_item",
            json!({ "planId": plan_id, "title": "x", "visual": "ot-visual:nope" }),
        )
        .await?;
    assert!(bad_ref.contains("ot-visual:nope"), "{bad_ref}");
    let absent = "ab".repeat(32);
    let missing = s
        .err(
            "add_project_context_item",
            json!({ "planId": plan_id, "title": "x", "visual": format!("ot-visual:{absent}") }),
        )
        .await?;
    assert!(missing.contains(&absent), "{missing}");
    let half = s
        .err(
            "add_project_context_item",
            json!({ "planId": plan_id, "title": "x", "toolCallId": "t" }),
        )
        .await?;
    assert!(half.contains("chatId"), "{half}");
    let owners = s
        .err(
            "add_project_context_item",
            json!({ "planId": plan_id, "projectId": apex_id, "kind": "spec", "title": "x",
                "body": "b" }),
        )
        .await?;
    assert!(owners.contains("planId and projectId"), "{owners}");
    let no_owner = s
        .err(
            "add_project_context_item",
            json!({ "kind": "spec", "title": "x", "body": "b" }),
        )
        .await?;
    assert!(no_owner.contains("planId and projectId"), "{no_owner}");

    // An image by path.
    let dir = tempfile::tempdir()?;
    let png = dir.path().join("look.png");
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&[0; 32]);
    std::fs::write(&png, &bytes)?;
    let image = s
        .ok(
            "add_project_context_item",
            json!({ "planId": plan_id, "title": "Look", "image": png.display().to_string() }),
        )
        .await?;
    assert_eq!(image["item"]["kind"], json!("design"));
    assert_eq!(image["item"]["source"]["hasImage"], json!(true));
    let image_id = str_at(&image, "/item/id")?.parse()?;
    let stored = direct
        .project_context_image(image_id)
        .await?
        .context("image stored")?;
    assert_eq!(stored.mime.as_str(), "image/png");
    let gif = dir.path().join("a.gif");
    std::fs::write(&gif, b"GIF89a....")?;
    let wrong = dir.path().join("a.txt");
    std::fs::write(&wrong, "not an image")?;
    for (path, problem) in [
        (gif, "a.gif"),
        (wrong, "a.txt"),
        (dir.path().join("none.png"), "none.png"),
    ] {
        let bad = s
            .err(
                "add_project_context_item",
                json!({ "planId": plan_id, "title": "x", "image": path.display().to_string() }),
            )
            .await?;
        assert!(bad.contains(problem), "{bad}");
    }
    let spec_image = s
        .err(
            "add_project_context_item",
            json!({ "planId": plan_id, "kind": "spec", "title": "x",
                "image": png.display().to_string() }),
        )
        .await?;
    assert!(spec_image.contains("design"), "{spec_image}");

    // Promote is the user's: an agent's connection is refused, and the user's works.
    let refused = s
        .err(
            "promote_plan_context_item",
            json!({ "planId": plan_id, "itemId": plan_item }),
        )
        .await?;
    assert!(!refused.is_empty());
    let promoted = direct
        .plan_context_promote(plan_id.parse()?, plan_item.parse()?)
        .await?;
    assert!(
        promoted
            .items
            .iter()
            .any(|item| item.id.to_string() == plan_item)
    );
    let project_items = s
        .ok("list_project_context", json!({ "projectId": apex_id }))
        .await?;
    assert!(
        array_at(&project_items, "/items")?
            .iter()
            .any(|item| item["id"] == json!(plan_item))
    );
    Ok(())
}

/// On a thread of its own: in a debug build the stack frame of the one long session outgrows a
/// test thread's 2 MB.
#[test]
fn every_tool_works_against_a_real_daemon() -> anyhow::Result<()> {
    let session = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(every_tool())
        })?;
    session
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

async fn every_tool() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    // Canonical, so the folder the MCP process reports and the one registered agree on macOS.
    let root = ot_platform::files::canonicalize(dir.path())?;
    let daemon = Daemon::start(&root).await?;

    // A repository with one checkout: the folder the agent works in.
    let work = root.join("work");
    std::fs::create_dir_all(&work)?;
    let direct = ot_client::connect_unix(&daemon.socket).await?;
    let repo: Repository = direct
        .repository_register(NewRepository {
            name: "widgets".to_owned(),
            remote_url: Some("git@github.com:acme/widgets.git".to_owned()),
            default_branch: Some("main".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    let checkout = direct
        .checkout_register(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: work.to_string_lossy().into_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let worktree = work.join("wt");

    let running = connect(&daemon.socket, &work).await?;
    let mut s = Session {
        peer: running.peer().clone(),
        called: BTreeSet::new(),
    };

    // --- the surface -------------------------------------------------------------------------
    let listed = s.peer.list_all_tools().await?;
    let names: BTreeSet<&str> = listed.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(
        names,
        EXPECTED_TOOLS.iter().copied().collect::<BTreeSet<_>>(),
        "the tool list"
    );
    for tool in &listed {
        assert!(
            tool.description.as_deref().is_some_and(|d| !d.is_empty()),
            "{}: no description",
            tool.name
        );
        assert_eq!(
            tool.input_schema.get("type").and_then(Value::as_str),
            Some("object"),
            "{}: input schema",
            tool.name
        );
    }

    // Nothing here commits, pushes, approves or runs a worktree command: an agent reads changes
    // and may rewind (behind a preview's token), and the user does the rest. The `pullrequests`
    // toolset's `open_pull_request` (plan 01a2a1b0) pushes only through `chat.openPullRequest`,
    // which asks about hooks below full access.
    for banned in [
        "remove_project_folder",
        "add_chat_repositories",
        "commit_chat",
        "push_chat",
        "ship_chat",
        "list_worktree_commands",
        "approve_worktree_command",
        "revoke_worktree_command",
    ] {
        assert!(!names.contains(banned), "{banned} must not be a tool");
    }
    // The one tool that names a worktree records a checkout for a plan run; it is not a command.
    // `get_loop_commands` only reads the resolved lists: approving and running them are not tools.
    for name in names.iter().filter(|name| **name != "get_loop_commands") {
        assert!(
            !name.contains("approve") && !name.contains("revoke") && !name.contains("command"),
            "{name} must not be a tool"
        );
    }

    // --- health ------------------------------------------------------------------------------
    let health = s.ok("health", json!({})).await?;
    assert_eq!(str_at(&health, "/serverHealth/api")?, "ok");
    let auth = s.ok("auth_status", json!({})).await?;
    assert_eq!(auth["authenticated"], json!(true));
    let load = s.ok("get_machine_load", json!({})).await?;
    assert!(
        load["cores"].as_u64().is_some_and(|cores| cores > 0),
        "{load}"
    );
    assert!(
        load["memoryTotalBytes"]
            .as_u64()
            .is_some_and(|total| total > 0)
    );
    assert!(load["diskFreeBytes"].as_u64().is_some(), "{load}");
    assert_eq!(load["activeGates"], json!(0));
    assert!(["light", "busy", "heavy"].contains(&str_at(&load, "/level")?));

    // --- show_visual ---------------------------------------------------------------------------
    let shown = s
        .ok(
            "show_visual",
            json!({"html": "<svg viewBox='0 0 10 10'></svg>", "title": " Build\ntimes "}),
        )
        .await?;
    assert_eq!(shown["shown"], json!(true));
    assert_eq!(str_at(&shown, "/title")?, "Build times");
    let blank = s.err("show_visual", json!({"html": "  "})).await?;
    assert!(blank.contains("html is required"), "{blank}");
    let huge = "x".repeat(ot_client::domain::VISUAL_HTML_MAX_BYTES + 1);
    let too_big = s.err("show_visual", json!({ "html": huge })).await?;
    assert!(too_big.contains("bytes"), "{too_big}");
    // A local image is inlined and the HTML kept in otd, named by the result, so the chat draws
    // it after the file is gone. A visual with no local image is kept too, under the id of its HTML.
    let plain = ot_client::domain::visual_record_ref(str_at(&shown, "/visual")?)
        .context("a visual with no image is kept too")?;
    assert_eq!(
        direct.visual_get(plain.to_owned()).await?,
        "<svg viewBox='0 0 10 10'></svg>"
    );
    std::fs::write(work.join("dot.gif"), b"GIF89a....")?;
    let inlined = s
        .raw("show_visual", json!({"html": "<img src=\"dot.gif\">"}))
        .await?;
    // Named in the text and the structured content alike: a driver reports one or the other.
    let text = text_of(&inlined);
    let structured = inlined.structured_content.context("structured content")?;
    let named = str_at(&structured, "/visual")?;
    let id = ot_client::domain::visual_record_ref(named).context("names the kept HTML")?;
    assert_eq!(
        ot_client::domain::visual_record_ref(&text),
        Some(id),
        "{text}"
    );
    std::fs::remove_file(work.join("dot.gif"))?;
    assert_eq!(
        direct.visual_get(id.to_owned()).await?,
        "<img src=\"data:image/gif;base64,R0lGODlhLi4uLg==\">"
    );
    // check_visual refuses what show_visual refuses, before it renders anything. The render itself
    // (WebKit, macOS only) is covered by the tool's own tests with a fake renderer.
    let unchecked = s.err("check_visual", json!({"html": "  "})).await?;
    assert!(unchecked.contains("html is required"), "{unchecked}");

    // --- plans -------------------------------------------------------------------------------
    let created = s
        .ok(
            "create_plan",
            json!({
                "title": "Ship the zebrafish feature",
                "category": "feature",
                "description": "A zebrafish-sized unique needle for search.",
                "summary": "short",
                "runConfigJson": "{\"version\":1}",
                "tags": ["follow-up", "Not A Slug", "follow-up", "docs-2"],
            }),
        )
        .await?;
    let plan_id = str_at(&created, "/plan/id")?.to_owned();
    assert_eq!(str_at(&created, "/plan/status")?, "PENDING");
    assert_eq!(
        str_at(&created, "/plan/author")?,
        "tester",
        "GITHUB_USER default"
    );
    assert_eq!(str_at(&created, "/plan/summary")?, "short");
    assert_eq!(
        str_at(&created, "/plan/repositoryId")?,
        repo.id.to_string(),
        "the working folder resolves to its repository"
    );
    // Valid slugs attach (once each); only the invalid one is a failure.
    assert_eq!(created["tags"], json!(["docs-2", "follow-up"]));
    let failures = array_at(&created, "/tagFailures")?;
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0]["tag"], json!("Not A Slug"));
    assert!(str_at(&failures[0], "/reason")?.contains("kebab-case"));
    let attached = array_at(&created, "/plan/tags")?;
    assert_eq!(
        attached[1],
        json!({ "tag": "follow-up", "dimension": "domain", "source": "agent" })
    );

    // Idempotent on a client-chosen id.
    let fixed = "0196a3d4-0000-7000-8000-00000000abcd";
    let first = s
        .ok(
            "create_plan",
            json!({ "id": fixed, "title": "Fixed", "category": "chore", "author": "x", "status": "BACKLOG", "workspacePath": "" }),
        )
        .await?;
    assert_eq!(str_at(&first, "/plan/status")?, "BACKLOG");
    assert!(
        first
            .pointer("/plan/repositoryId")
            .is_some_and(Value::is_null),
        "opted out"
    );
    let again = s
        .ok(
            "create_plan",
            json!({ "id": fixed, "title": "Fixed", "category": "chore", "author": "x" }),
        )
        .await?;
    assert_eq!(str_at(&again, "/plan/id")?, fixed);

    let batch = s
        .ok(
            "create_plans",
            json!({ "plans": [
                { "title": "Batch one", "category": "chore", "author": "x", "tags": ["follow-up", "Bad Tag"] },
                { "title": "Batch two", "category": "chore", "author": "x", "status": "BLOCKED" },
            ]}),
        )
        .await?;
    assert_eq!(batch["totalCount"], json!(2));
    assert_eq!(array_at(&batch, "/plans")?.len(), 2);
    assert_eq!(batch["plans"][0]["tags"][0]["tag"], json!("follow-up"));
    assert_eq!(batch["plans"][1]["tags"], json!([]));
    let batch_failures = array_at(&batch, "/tagFailures")?;
    assert_eq!(batch_failures.len(), 1);
    assert_eq!(
        (&batch_failures[0]["plan"], &batch_failures[0]["tag"]),
        (&json!(0), &json!("Bad Tag"))
    );
    let before = s
        .ok("list_plans_by_status", json!({ "statuses": ["all"] }))
        .await?["totalCount"]
        .clone();
    let refused = s
        .err(
            "create_plans",
            json!({ "plans": [
                { "title": "Good", "category": "chore", "author": "x" },
                { "title": "Bad", "category": "chore", "author": "x", "status": "NOPE" },
            ]}),
        )
        .await?;
    assert!(refused.contains("unknown status"), "{refused}");
    let after = s
        .ok("list_plans_by_status", json!({ "statuses": [] }))
        .await?["totalCount"]
        .clone();
    assert_eq!(before, after, "a refused batch creates nothing");

    let got = s.ok("get_plan", json!({ "id": plan_id })).await?;
    assert_eq!(str_at(&got, "/plan/title")?, "Ship the zebrafish feature");
    assert_eq!(
        got["plan"]["tags"],
        json!([
            { "tag": "docs-2", "dimension": "domain", "source": "agent" },
            { "tag": "follow-up", "dimension": "domain", "source": "agent" },
        ])
    );
    let replay = s
        .ok(
            "create_plan",
            json!({ "id": fixed, "title": "Fixed", "category": "chore", "author": "x", "tags": ["late"] }),
        )
        .await?;
    assert_eq!(replay["tags"], json!([]), "a replay attaches nothing");
    let pending = s
        .ok("list_plans_by_status", json!({ "statuses": ["pending"] }))
        .await?;
    assert!(
        array_at(&pending, "/plans")?
            .iter()
            .all(|p| p["status"] == "PENDING")
    );
    let blocked = s
        .ok(
            "list_plans_by_status",
            json!({ "statuses": ["BLOCKED"], "titleSubstring": "batch" }),
        )
        .await?;
    assert_eq!(array_at(&blocked, "/plans")?.len(), 1);
    // The fast path's totalCount comes from plan.page's counts; sorting by status walks every
    // page and counts what it kept. Both name every pending plan, whatever the limit.
    let pending_one = s
        .ok(
            "list_plans_by_status",
            json!({ "statuses": ["PENDING"], "limit": 1 }),
        )
        .await?;
    assert_eq!(array_at(&pending_one, "/plans")?.len(), 1);
    assert_eq!(
        pending_one["totalCount"],
        json!(array_at(&pending, "/plans")?.len())
    );
    assert!(
        pending_one["totalCount"].as_u64() >= Some(2),
        "{pending_one}"
    );
    let by_status = s
        .ok(
            "list_plans_by_status",
            json!({ "statuses": ["PENDING"], "sortBy": "status", "limit": 1 }),
        )
        .await?;
    assert_eq!(by_status["totalCount"], pending_one["totalCount"]);
    let titles = |value: &Value| -> anyhow::Result<Vec<String>> {
        array_at(value, "/plans")?
            .iter()
            .map(|p| Ok(str_at(p, "/title")?.to_owned()))
            .collect()
    };
    let asc = s
        .ok(
            "list_plans_by_status",
            json!({ "titleSubstring": "BATCH", "sortBy": "title", "sortOrder": "asc" }),
        )
        .await?;
    assert_eq!(titles(&asc)?, ["Batch one", "Batch two"]);
    assert_eq!(asc["totalCount"], json!(2));
    let desc = s
        .ok(
            "list_plans_by_status",
            json!({ "titleSubstring": "batch", "sortBy": "title" }),
        )
        .await?;
    assert_eq!(
        titles(&desc)?,
        ["Batch two", "Batch one"],
        "desc by default"
    );
    assert_eq!(desc["totalCount"], json!(2));
    s.ok(
        "update_plan",
        json!({ "id": str_at(&batch, "/plans/1/id")?, "assignee": "octocat" }),
    )
    .await?;
    let assigned = s
        .ok(
            "list_plans_by_status",
            json!({ "statuses": ["all"], "assignees": ["octocat", null] }),
        )
        .await?;
    assert_eq!(titles(&assigned)?, ["Batch two"]);
    assert_eq!(assigned["totalCount"], json!(1));
    let bad_status = s
        .err("list_plans_by_status", json!({ "statuses": ["SCHEDULED"] }))
        .await?;
    assert!(bad_status.contains("valid statuses"), "{bad_status}");
    let missing = s
        .err(
            "get_plan",
            json!({ "id": "0196a3d4-0000-7000-8000-000000000001" }),
        )
        .await?;
    assert!(missing.contains("not found"), "{missing}");
    let unknown_arg = s
        .err("get_plan", json!({ "id": plan_id, "bogus": 1 }))
        .await?;
    assert!(unknown_arg.contains("Invalid arguments"), "{unknown_arg}");

    // --- tasks -------------------------------------------------------------------------------
    let one = s
        .ok(
            "create_task",
            json!({ "planId": plan_id, "title": "First", "category": "infra", "requirements": ["works", { "kind": "post", "postedTweetIds": [] }], "summary": "why" }),
        )
        .await?;
    let t1 = str_at(&one, "/task/id")?.to_owned();
    assert_eq!(one["task"]["sortOrder"], json!(1000));
    // Structured requirements are kept as given, as v1 kept them.
    assert_eq!(
        one["task"]["requirements"],
        json!(["works", { "kind": "post", "postedTweetIds": [] }])
    );
    let many = s
        .ok(
            "create_tasks",
            json!({ "planId": plan_id, "tasks": [
                { "title": "Second", "wave": 1, "requirements": "[\"a\",\"b\"]" },
                { "title": "Third", "wave": 1, "status": "BACKLOG" },
                { "title": "Fourth", "category": "infra" },
            ]}),
        )
        .await?;
    let created_tasks = array_at(&many, "/created")?;
    assert_eq!(created_tasks.len(), 3);
    let t2 = str_at(&created_tasks[0], "/id")?.to_owned();
    let t3 = str_at(&created_tasks[1], "/id")?.to_owned();
    let t4 = str_at(&created_tasks[2], "/id")?.to_owned();
    assert_eq!(created_tasks[0]["sortOrder"], json!(2000));
    assert_eq!(created_tasks[0]["requirements"], json!(["a", "b"]));
    assert_eq!(created_tasks[1]["status"], json!("BACKLOG"));
    let refused = s
        .err(
            "create_tasks",
            json!({ "planId": plan_id, "tasks": [{ "title": "ok" }, { "title": "wave", "wave": 0 }] }),
        )
        .await?;
    assert!(refused.contains("wave"), "{refused}");

    let got = s.ok("get_task", json!({ "id": t1 })).await?;
    assert_eq!(str_at(&got, "/task/title")?, "First");
    let all = s
        .ok("get_tasks_by_plan_id", json!({ "planId": plan_id }))
        .await?;
    assert_eq!(array_at(&all, "/tasks")?.len(), 4);
    let remaining = s
        .ok("get_remaining_tasks_for_plan", json!({ "planId": plan_id }))
        .await?;
    assert_eq!(
        array_at(&remaining, "/tasks")?.len(),
        3,
        "BACKLOG is not remaining"
    );
    let infra = s
        .ok(
            "list_tasks_by_category",
            json!({ "category": "infra", "status": "pending" }),
        )
        .await?;
    assert_eq!(array_at(&infra, "/tasks")?.len(), 2);

    let updated = s
        .ok(
            "update_task",
            json!({ "id": t2, "status": "in_progress", "wave": null, "summary": "going", "category": "ui", "planId": plan_id }),
        )
        .await?;
    assert_eq!(str_at(&updated, "/task/status")?, "IN_PROGRESS");
    assert!(updated["task"]["wave"].is_null());
    assert_eq!(str_at(&updated, "/task/category")?, "ui");
    let moved = s
        .err(
            "update_task",
            json!({ "id": t2, "planId": "0196a3d4-0000-7000-8000-000000000002" }),
        )
        .await?;
    assert!(moved.contains("another plan"), "{moved}");

    // Caveats: an object replaces them, omitting them keeps them, null clears them.
    let caveats = json!({
        "notVerified": { "state": "items", "items": ["a live run"] },
        "decided": { "state": "items", "items": [{ "text": "kept the name", "trust": true }] },
        "obstacles": { "state": "nothing" },
    });
    let set = s
        .ok("update_task", json!({ "id": t2, "caveats": caveats }))
        .await?;
    assert_eq!(set["task"]["caveats"], caveats);
    s.ok("update_task", json!({ "id": t2, "title": "Second" }))
        .await?;
    let kept = s.ok("get_task", json!({ "id": t2 })).await?;
    assert_eq!(kept["task"]["caveats"], caveats);
    let malformed = s
        .err(
            "update_task",
            json!({ "id": t2, "caveats": { "notVerified": "a live run" } }),
        )
        .await?;
    assert!(malformed.contains("caveats"), "{malformed}");
    s.ok("update_task", json!({ "id": t2, "caveats": null }))
        .await?;
    let cleared = s.ok("get_task", json!({ "id": t2 })).await?;
    assert!(cleared["task"].get("caveats").is_none(), "{cleared}");

    // Listed tasks swap among their own positions; the unlisted one stays put.
    let reordered = s
        .ok(
            "reorder_plan_tasks",
            json!({ "planId": plan_id, "taskIds": [t4, t1] }),
        )
        .await?;
    let order: Vec<&str> = array_at(&reordered, "/tasks")?
        .iter()
        .filter_map(|task| task["id"].as_str())
        .collect();
    assert_eq!(order, [t4.as_str(), t2.as_str(), t3.as_str(), t1.as_str()]);

    // The in-progress task wins over earlier pending ones; BACKLOG is not open.
    let next = s.ok("get_next_task", json!({ "planId": plan_id })).await?;
    assert_eq!(str_at(&next, "/task/id")?, t2);
    assert_eq!(next["remaining"], json!(3));
    let empty_plan = s
        .ok(
            "create_plan",
            json!({ "title": "No tasks", "category": "chore", "author": "x" }),
        )
        .await?;
    let empty_id = str_at(&empty_plan, "/plan/id")?.to_owned();
    let none = s.ok("get_next_task", json!({ "planId": empty_id })).await?;
    assert!(none["task"].is_null(), "{none}");
    assert_eq!(none["remaining"], json!(0));
    let unknown = s
        .err(
            "get_next_task",
            json!({ "planId": "0196a3d4-0000-7000-8000-000000000009" }),
        )
        .await?;
    assert!(unknown.contains("not found"), "{unknown}");

    // A category matches across plans, newest plan first; planId and limit narrow it.
    let other = s
        .ok(
            "create_task",
            json!({ "planId": empty_id, "title": "Elsewhere", "category": "Infra" }),
        )
        .await?;
    let other_id = str_at(&other, "/task/id")?.to_owned();
    let across = s
        .ok("list_tasks_by_category", json!({ "category": " INFRA " }))
        .await?;
    let ids: Vec<&str> = array_at(&across, "/tasks")?
        .iter()
        .filter_map(|task| task["id"].as_str())
        .collect();
    assert_eq!(ids, [other_id.as_str(), t4.as_str(), t1.as_str()]);
    let in_plan = s
        .ok(
            "list_tasks_by_category",
            json!({ "category": "infra", "planId": empty_id }),
        )
        .await?;
    assert_eq!(array_at(&in_plan, "/tasks")?.len(), 1);
    let capped = s
        .ok(
            "list_tasks_by_category",
            json!({ "category": "infra", "limit": 1 }),
        )
        .await?;
    assert_eq!(array_at(&capped, "/tasks")?.len(), 1);
    let nothing = s
        .ok("list_tasks_by_category", json!({ "category": "nope" }))
        .await?;
    assert!(array_at(&nothing, "/tasks")?.is_empty(), "{nothing}");
    s.ok("delete_task", json!({ "id": other_id })).await?;

    // COMPLETED is refused while a task is unresolved.
    let refused = s
        .err(
            "update_plan",
            json!({ "id": plan_id, "status": "COMPLETED" }),
        )
        .await?;
    assert!(refused.contains("unresolved"), "{refused}");
    let plan = s
        .ok(
            "update_plan",
            json!({ "id": plan_id, "title": "Zebrafish, shipped", "status": "IN_PROGRESS", "author": "someone", "category": "epic", "description": null, "runConfigJson": "{\"version\":2}" }),
        )
        .await?;
    assert_eq!(str_at(&plan, "/plan/status")?, "IN_PROGRESS");
    assert_eq!(str_at(&plan, "/plan/author")?, "someone");
    assert_eq!(str_at(&plan, "/plan/category")?, "epic");
    assert!(plan["plan"]["description"].is_null());
    assert_eq!(plan["plan"]["runConfig"], json!({ "version": 2 }));

    // --- plan runs ---------------------------------------------------------------------------
    let run = s
        .ok(
            "register_plan_run",
            json!({ "planId": plan_id, "driver": "claude", "branch": "ot/zebra" }),
        )
        .await?;
    let run_id = str_at(&run, "/run/id")?.to_owned();
    assert_eq!(str_at(&run, "/run/status")?, "IN_PROGRESS");
    assert!(
        run["run"]["model"].is_null(),
        "a model nobody declared stays null"
    );
    let linked = s
        .ok(
            "register_plan_run_worktree_checkout",
            json!({ "planRunId": run_id, "filesystemPath": worktree.to_string_lossy() }),
        )
        .await?;
    assert!(linked["run"]["checkoutId"].is_string(), "{linked}");
    let none = s
        .ok(
            "register_plan_run_worktree_checkout",
            json!({ "planRunId": "0196a3d4-0000-7000-8000-000000000003", "filesystemPath": "/nowhere" }),
        )
        .await?;
    assert!(none["run"].is_null());
    let runs = s
        .ok("get_plan_runs", json!({ "planId": plan_id, "limit": 5 }))
        .await?;
    assert_eq!(array_at(&runs, "/runs")?.len(), 1);
    assert_eq!(str_at(&runs, "/runs/0/id")?, run_id);
    // The run's registered worktree is the default; nothing is configured, so every list is none.
    let commands = s
        .ok("get_loop_commands", json!({ "planId": plan_id }))
        .await?;
    assert_eq!(
        str_at(&commands, "/worktreePath")?,
        worktree.to_string_lossy()
    );
    for list in ["setup", "validation", "final"] {
        assert_eq!(str_at(&commands, &format!("/{list}/source"))?, "none");
    }
    assert!(commands["refusal"].is_null(), "{commands}");
    assert_eq!(commands["skipValidationBeforeFinal"], json!(false));
    // The file's `validation.skipBeforeFinal` comes back for the interactive loop to honour.
    std::fs::create_dir_all(worktree.join(".openthrottle"))?;
    std::fs::write(
        worktree.join(".openthrottle/ot-loop.json"),
        r#"{ "validation": { "commands": ["true"], "skipBeforeFinal": true } }"#,
    )?;
    let commands = s
        .ok("get_loop_commands", json!({ "planId": plan_id }))
        .await?;
    assert_eq!(str_at(&commands, "/validation/source")?, "file");
    assert_eq!(
        commands["skipValidationBeforeFinal"],
        json!(true),
        "{commands}"
    );
    std::fs::remove_dir_all(worktree.join(".openthrottle"))?;

    // --- work sessions and the ledger --------------------------------------------------------
    let begun = s
        .ok(
            "begin_task_session",
            json!({ "planId": plan_id, "taskId": t2, "model": "opus" }),
        )
        .await?;
    let session_id = str_at(&begun, "/sessionId")?.to_owned();
    assert_eq!(str_at(&begun, "/model")?, "opus");
    assert_eq!(str_at(&begun, "/subject/taskId")?, t2);
    let sessions = s
        .ok("get_work_sessions", json!({ "planId": plan_id }))
        .await?;
    assert_eq!(sessions["totalCount"], json!(1));
    assert_eq!(str_at(&sessions, "/sessions/0/id")?, session_id);
    assert_eq!(str_at(&sessions, "/sessions/0/model")?, "opus");

    // Without a subject there is nothing to attribute to; so attach first.
    let attached = s
        .ok(
            "attach_session_subject",
            json!({ "planId": plan_id, "taskId": t2 }),
        )
        .await?;
    assert_eq!(
        str_at(&attached, "/subject/sessionId")?,
        session_id,
        "same task, same session"
    );
    let commit = s
        .ok(
            "record_artifact",
            json!({ "type": "git_commit", "payloadJson": json!({ "repo": "acme/widgets", "sha": SHA }).to_string() }),
        )
        .await?;
    assert_eq!(str_at(&commit, "/artifact/kind")?, "git_commit");
    assert_eq!(str_at(&commit, "/artifact/sha")?, SHA);
    assert_eq!(str_at(&commit, "/artifact/taskId")?, t2);
    let pr = s
        .ok(
            "record_artifact",
            json!({ "type": "pull_request", "payloadJson": "{\"repo\":\"acme/widgets\",\"number\":7}" }),
        )
        .await?;
    assert_eq!(pr["artifact"]["prNumber"], json!(7));
    let refused = s
        .err(
            "record_artifact",
            json!({ "type": "document", "payloadJson": "{\"url\":\"x\"}" }),
        )
        .await?;
    assert!(refused.contains("not recorded"), "{refused}");
    // A screenshot reaches otd, which reads the file to copy it.
    let no_path = s
        .err(
            "record_artifact",
            json!({ "type": "screenshot", "payloadJson": "{}" }),
        )
        .await?;
    assert!(no_path.contains("needs path"), "{no_path}");
    let missing = s
        .err(
            "record_artifact",
            json!({ "type": "screenshot", "payloadJson": "{\"path\":\"/nonexistent/shot.png\"}" }),
        )
        .await?;
    assert!(missing.contains("does not exist"), "{missing}");
    let ended = s
        .ok("end_session", json!({ "summary": "did the thing" }))
        .await?;
    assert!(ended["session"]["endedAt"].is_number(), "{ended}");
    let nothing = s.ok("end_session", json!({})).await?;
    assert!(nothing["session"].is_null(), "no session is open any more");
    assert_eq!(direct.ledger_list(plan_id.parse()?).await?.len(), 2);

    // --- plan output -------------------------------------------------------------------------
    let mut chunk_ids = Vec::new();
    for n in 0..3 {
        let chunk = s
            .ok(
                "append_plan_output",
                json!({ "planId": plan_id, "content": format!("line {n}"), "taskId": t2, "iteration": n }),
            )
            .await?;
        chunk_ids.push(chunk["chunk"]["id"].as_i64().context("chunk id")?);
    }
    s.ok(
        "append_plan_output",
        json!({ "planId": plan_id, "content": "plan level" }),
    )
    .await?;
    let output = s
        .ok(
            "get_plan_output",
            json!({ "planId": plan_id, "taskId": t2 }),
        )
        .await?;
    // Three lines, plus the session summary end_session left on the task.
    assert_eq!(array_at(&output, "/chunks")?.len(), 4);
    let paged = s
        .ok(
            "get_plan_output",
            json!({ "planId": plan_id, "taskId": t2, "offset": 1, "limit": 2 }),
        )
        .await?;
    let contents: Vec<&str> = array_at(&paged, "/chunks")?
        .iter()
        .filter_map(|chunk| chunk["content"].as_str())
        .collect();
    // The first chunk of the task is the session summary end_session left.
    assert_eq!(contents, ["line 0", "line 1"]);
    let one_gone = s
        .ok(
            "delete_plan_output",
            json!({ "planId": plan_id, "chunkId": chunk_ids[0].to_string() }),
        )
        .await?;
    assert_eq!(one_gone["deletedCount"], json!(1));
    let task_gone = s
        .ok(
            "delete_plan_output",
            json!({ "planId": plan_id, "taskId": t2 }),
        )
        .await?;
    assert_eq!(task_gone["deletedCount"], json!(3));
    let plan_gone = s
        .ok("delete_plan_output", json!({ "planId": plan_id }))
        .await?;
    assert_eq!(plan_gone["deletedCount"], json!(1));

    // --- plan messages -----------------------------------------------------------------------
    let queue = s
        .ok(
            "post_plan_message",
            json!({ "planId": plan_id, "kind": "QUEUE", "body": "also tests" }),
        )
        .await?;
    assert_eq!(str_at(&queue, "/message/status")?, "PENDING");
    s.ok(
        "post_plan_message",
        json!({ "planId": plan_id, "kind": "STEER", "body": "skip ui", "author": "me" }),
    )
    .await?;
    let refused = s
        .err(
            "post_plan_message",
            json!({ "planId": plan_id, "kind": "FEEDBACK", "body": "x" }),
        )
        .await?;
    assert!(refused.contains("FEEDBACK"), "{refused}");
    let claim = s
        .ok(
            "claim_plan_messages",
            json!({ "planId": plan_id, "planRunId": run_id, "taskId": t2 }),
        )
        .await?;
    let kinds: Vec<&str> = array_at(&claim, "/claim/messages")?
        .iter()
        .filter_map(|message| message["kind"].as_str())
        .collect();
    assert_eq!(kinds, ["STEER", "QUEUE"], "steers first");
    assert_eq!(str_at(&claim, "/claim/messages/0/status")?, "DELIVERED");
    let again = s
        .ok("claim_plan_messages", json!({ "planId": plan_id }))
        .await?;
    assert!(
        array_at(&again, "/claim/messages")?.is_empty(),
        "delivered exactly once"
    );

    // --- issues (the fake forge's tracker) ----------------------------------------------------
    let filed = s
        .ok(
            "create_issue",
            json!({ "title": " Crash on start ", "body": "It crashes.", "labels": ["bug"], "repositoryId": repo.id.to_string() }),
        )
        .await?;
    assert_eq!(str_at(&filed, "/issue/title")?, "Crash on start");
    let key = str_at(&filed, "/issue/key")?.to_owned();
    let got = s
        .ok(
            "get_issue",
            json!({ "key": key, "repositoryId": repo.id.to_string() }),
        )
        .await?;
    assert_eq!(str_at(&got, "/issue/body")?, "It crashes.");
    let repo_id = repo.id.to_string();
    let edited = s
        .ok(
            "update_issue",
            json!({ "key": key, "title": " Crash on launch ", "body": "Still crashes.", "repositoryId": repo_id }),
        )
        .await?;
    assert_eq!(str_at(&edited, "/issue/title")?, "Crash on launch");
    assert_eq!(str_at(&edited, "/issue/body")?, "Still crashes.");
    let nothing = s
        .err(
            "update_issue",
            json!({ "key": key, "repositoryId": repo_id }),
        )
        .await?;
    assert!(!nothing.is_empty());
    let labels = s
        .ok("list_issue_labels", json!({ "repositoryId": repo_id }))
        .await?;
    let label = array_at(&labels, "/labels")?
        .first()
        .and_then(|label| label["name"].as_str())
        .ok_or_else(|| anyhow::anyhow!("no labels offered"))?
        .to_owned();
    let labelled = s
        .ok(
            "set_issue_labels",
            json!({ "key": key, "labels": [label], "repositoryId": repo_id }),
        )
        .await?;
    assert_eq!(str_at(&labelled, "/issue/labels/0/name")?, label);
    let users = s
        .ok("list_issue_assignees", json!({ "repositoryId": repo_id }))
        .await?;
    let user = str_at(&users, "/assignees/1/id")?.to_owned();
    let assigned = s
        .ok(
            "set_issue_assignees",
            json!({ "key": key, "assignees": [user, "@me"], "repositoryId": repo_id }),
        )
        .await?;
    assert_eq!(array_at(&assigned, "/issue/assignees")?.len(), 2);
    let cleared = s
        .ok(
            "set_issue_assignees",
            json!({ "key": key, "assignees": [], "repositoryId": repo_id }),
        )
        .await?;
    assert!(array_at(&cleared, "/issue/assignees")?.is_empty());
    let unknown = s
        .err(
            "set_issue_labels",
            json!({ "key": "999", "labels": [], "repositoryId": repo_id }),
        )
        .await?;
    assert!(unknown.contains("not found"), "{unknown}");
    let untitled = s
        .err(
            "create_issue",
            json!({ "title": " ", "repositoryId": repo.id.to_string() }),
        )
        .await?;
    assert!(untitled.contains("title"), "{untitled}");
    let missing = s
        .err(
            "get_issue",
            json!({ "key": "999", "repositoryId": repo.id.to_string() }),
        )
        .await?;
    assert!(missing.contains("not found"), "{missing}");

    // Transitions and comments: close, reopen, comment, close as a duplicate.
    let moves = s
        .ok(
            "list_issue_transitions",
            json!({ "key": key, "repositoryId": repo_id }),
        )
        .await?;
    assert_eq!(array_at(&moves, "/transitions")?.len(), 1, "{moves}");
    assert_eq!(str_at(&moves, "/transitions/0/id")?, "close");
    assert_eq!(str_at(&moves, "/transitions/0/to/category")?, "done");
    let closed = s
        .ok(
            "transition_issue",
            json!({ "key": key, "transition": "close", "reason": "not_planned", "repositoryId": repo_id }),
        )
        .await?;
    assert_eq!(str_at(&closed, "/issue/state/category")?, "done");
    assert_eq!(str_at(&closed, "/issue/state/reason")?, "notPlanned");
    let moves = s
        .ok(
            "list_issue_transitions",
            json!({ "key": key, "repositoryId": repo_id }),
        )
        .await?;
    assert_eq!(str_at(&moves, "/transitions/0/id")?, "reopen");
    assert_eq!(str_at(&moves, "/transitions/0/to/category")?, "open");
    let not_on_offer = s
        .err(
            "transition_issue",
            json!({ "key": key, "transition": "close", "repositoryId": repo_id }),
        )
        .await?;
    assert!(not_on_offer.contains("close"), "{not_on_offer}");
    let reopened = s
        .ok(
            "transition_issue",
            json!({ "key": key, "transition": "reopen", "repositoryId": repo_id }),
        )
        .await?;
    assert_eq!(str_at(&reopened, "/issue/state/category")?, "open");
    let commented = s
        .ok(
            "comment_on_issue",
            json!({ "key": key, "body": "Tracked as a plan.", "repositoryId": repo_id }),
        )
        .await?;
    assert_eq!(str_at(&commented, "/comment/body")?, "Tracked as a plan.");
    let with_comment = s
        .ok("get_issue", json!({ "key": key, "repositoryId": repo_id }))
        .await?;
    assert_eq!(
        str_at(&with_comment, "/issue/comments/0/body")?,
        "Tracked as a plan."
    );
    let blank = s
        .err(
            "comment_on_issue",
            json!({ "key": key, "body": " ", "repositoryId": repo_id }),
        )
        .await?;
    assert!(!blank.is_empty());
    let copy = s
        .ok(
            "create_issue",
            json!({ "title": "Crash on launch, again", "repositoryId": repo_id }),
        )
        .await?;
    let copy_key = str_at(&copy, "/issue/key")?.to_owned();
    let duplicate = s
        .ok(
            "transition_issue",
            json!({ "key": copy_key, "transition": "close", "reason": "duplicate", "duplicateOf": key, "repositoryId": repo_id }),
        )
        .await?;
    assert_eq!(str_at(&duplicate, "/issue/state/reason")?, "duplicate");

    // close_issue and reopen_issue pick the move themselves.
    let closed = s
        .ok(
            "close_issue",
            json!({ "key": key, "repositoryId": repo_id }),
        )
        .await?;
    assert_eq!(str_at(&closed, "/issue/state/category")?, "done");
    let twice = s
        .err(
            "close_issue",
            json!({ "key": key, "repositoryId": repo_id }),
        )
        .await?;
    assert!(twice.contains("no move would close"), "{twice}");
    assert!(twice.contains("reopen"), "lists what is on offer: {twice}");
    assert!(twice.contains("transition_issue"), "{twice}");
    let reopened = s
        .ok(
            "reopen_issue",
            json!({ "key": key, "comment": "Not fixed after all.", "repositoryId": repo_id }),
        )
        .await?;
    assert_eq!(str_at(&reopened, "/issue/state/category")?, "open");
    let again = s
        .err(
            "reopen_issue",
            json!({ "key": key, "repositoryId": repo_id }),
        )
        .await?;
    assert!(again.contains("no move would reopen"), "{again}");
    let with_note = s
        .ok(
            "close_issue",
            json!({ "key": key, "reason": "completed", "comment": "Tracked as plan 01a25785.", "repositoryId": repo_id }),
        )
        .await?;
    assert_eq!(str_at(&with_note, "/issue/state/reason")?, "completed");
    let read = s
        .ok("get_issue", json!({ "key": key, "repositoryId": repo_id }))
        .await?;
    let bodies: Vec<&str> = array_at(&read, "/issue/comments")?
        .iter()
        .filter_map(|comment| comment["body"].as_str())
        .collect();
    assert_eq!(
        bodies,
        [
            "Tracked as a plan.",
            "Not fixed after all.",
            "Tracked as plan 01a25785."
        ]
    );
    let refused = s
        .err(
            "close_issue",
            json!({ "key": key, "comment": "Should not be posted.", "repositoryId": repo_id }),
        )
        .await?;
    assert!(refused.contains("no move would close"), "{refused}");
    let read = s
        .ok("get_issue", json!({ "key": key, "repositoryId": repo_id }))
        .await?;
    assert_eq!(
        array_at(&read, "/issue/comments")?.len(),
        3,
        "a refused close posts no comment"
    );
    let second_copy = s
        .ok(
            "create_issue",
            json!({ "title": "Crash on launch, once more", "repositoryId": repo_id }),
        )
        .await?;
    let second_key = str_at(&second_copy, "/issue/key")?.to_owned();
    let as_duplicate = s
        .ok(
            "close_issue",
            json!({ "key": second_key, "reason": "duplicate", "duplicateOf": key, "repositoryId": repo_id }),
        )
        .await?;
    assert_eq!(str_at(&as_duplicate, "/issue/state/category")?, "done");
    assert_eq!(str_at(&as_duplicate, "/issue/state/reason")?, "duplicate");
    let unknown_close = s
        .err(
            "close_issue",
            json!({ "key": "999", "repositoryId": repo_id }),
        )
        .await?;
    assert!(unknown_close.contains("not found"), "{unknown_close}");
    let unknown_move = s
        .err(
            "list_issue_transitions",
            json!({ "key": "999", "repositoryId": repo_id }),
        )
        .await?;
    assert!(unknown_move.contains("not found"), "{unknown_move}");

    // A plan linked to the issue: read from the plan's repository's tracker.
    let for_issue = direct
        .plan_create(ot_client::domain::NewPlan {
            title: "Fix the crash".to_owned(),
            author: "tester".to_owned(),
            category: "feature".to_owned(),
            repository_id: Some(repo_id.clone()),
            ..ot_client::domain::NewPlan::default()
        })
        .await?;
    let linked = s
        .ok(
            "link_plan_issue",
            json!({ "planId": for_issue.id.to_string(), "issue": format!("#{key}") }),
        )
        .await?;
    assert_eq!(str_at(&linked, "/issues/0/key")?, key);
    assert_eq!(str_at(&linked, "/issues/0/title")?, "Crash on launch");
    let no_issue = s
        .err(
            "link_plan_issue",
            json!({ "planId": for_issue.id.to_string(), "issue": "999" }),
        )
        .await?;
    assert!(no_issue.contains("not found"), "{no_issue}");

    // --- notes -------------------------------------------------------------------------------
    let note = s
        .ok(
            "create_note",
            json!({ "content": "remember the walrus", "author": "tester", "tags": ["b", "a"] }),
        )
        .await?;
    let note_id = str_at(&note, "/note/id")?.to_owned();
    assert_eq!(note["note"]["tags"], json!(["a", "b"]));
    let got = s.ok("get_note", json!({ "id": note_id })).await?;
    assert_eq!(str_at(&got, "/note/content")?, "remember the walrus");
    let listed = s.ok("list_notes", json!({})).await?;
    assert_eq!(array_at(&listed, "/notes")?.len(), 1);
    let tagged = s.ok("list_notes", json!({ "tag": "zzz" })).await?;
    assert!(array_at(&tagged, "/notes")?.is_empty());
    let changed = s
        .ok("update_note", json!({ "id": note_id, "content": "remember the narwhal", "author": null, "tags": ["c"] }))
        .await?;
    assert_eq!(str_at(&changed, "/note/content")?, "remember the narwhal");
    assert!(changed["note"]["author"].is_null());
    assert_eq!(changed["note"]["tags"], json!(["c"]));

    // --- chats (get_chat resolves the links pasted into a composer) ---------------------------
    let chat = direct
        .chat_create(
            Some("Fix flaky test".to_owned()),
            None,
            None,
            None,
            None,
            Some(vec![checkout.id]),
            None,
        )
        .await?;
    let by_link = s
        .ok(
            "get_chat",
            json!({ "id": format!("openthrottle://chat/{}", chat.id) }),
        )
        .await?;
    assert_eq!(str_at(&by_link, "/chat/title")?, "Fix flaky test");
    assert!(array_at(&by_link, "/turns")?.is_empty());
    let by_id = s
        .ok("get_chat", json!({ "id": chat.id.to_string(), "turns": 1 }))
        .await?;
    assert_eq!(by_id["chat"]["id"], by_link["chat"]["id"]);
    // A cursor pages back; with no turns there is nothing before it and no earlier cursor.
    let paged = s
        .ok(
            "get_chat",
            json!({ "id": chat.id.to_string(), "before": 5 }),
        )
        .await?;
    assert!(paged["earlier"].is_null());
    assert!(array_at(&paged, "/turns")?.is_empty());
    let group = direct.chat_group_create("Flaky".to_owned()).await?;
    direct.chat_set_group(chat.id, Some(group.id)).await?;
    let second = direct
        .chat_create(
            Some("Second thread".to_owned()),
            None,
            None,
            None,
            None,
            Some(vec![checkout.id]),
            None,
        )
        .await?;
    let listed = s.ok("list_chats", json!({})).await?;
    let chats = array_at(&listed, "/chats")?;
    assert_eq!(chats.len(), 2);
    let ours = chats
        .iter()
        .find(|c| c["id"] == chat.id.to_string())
        .context("list_chats lacks the chat")?;
    assert_eq!(ours["title"], "Fix flaky test");
    assert_eq!(ours["link"], format!("openthrottle://chat/{}", chat.id));
    assert_eq!(ours["group"], "Flaky");
    assert_eq!(ours["pinned"], false);
    assert_eq!(ours["archived"], false);
    assert!(ours["updatedAt"].is_number());
    assert!(listed["nextCursor"].is_null());
    let page_one = s.ok("list_chats", json!({ "limit": 1 })).await?;
    assert_eq!(array_at(&page_one, "/chats")?.len(), 1);
    let cursor = str_at(&page_one, "/nextCursor")?;
    let page_two = s
        .ok("list_chats", json!({ "limit": 1, "cursor": cursor }))
        .await?;
    assert_eq!(array_at(&page_two, "/chats")?.len(), 1);
    assert_ne!(page_one["chats"][0]["id"], page_two["chats"][0]["id"]);
    s.err("list_chats", json!({ "cursor": "not-a-cursor" }))
        .await?;
    direct.chat_archive(second.id, None).await?;
    let archived = s.ok("list_chats", json!({ "view": "archived" })).await?;
    assert_eq!(array_at(&archived, "/chats")?.len(), 1);
    assert_eq!(archived["chats"][0]["id"], second.id.to_string());
    assert_eq!(archived["chats"][0]["archived"], true);
    // The old `archived` flag still means view=archived, and `view` wins when both are given.
    let old = s.ok("list_chats", json!({ "archived": true })).await?;
    assert_eq!(old["chats"][0]["id"], second.id.to_string());
    let both = s
        .ok("list_chats", json!({ "archived": true, "view": "active" }))
        .await?;
    assert!(
        array_at(&both, "/chats")?
            .iter()
            .all(|chat| chat["id"] != second.id.to_string())
    );
    let settled = s.ok("list_chats", json!({ "view": "settled" })).await?;
    assert!(array_at(&settled, "/chats")?.is_empty());
    direct.chat_snooze(chat.id, None, None).await?;
    let snoozed = s.ok("list_chats", json!({ "view": "snoozed" })).await?;
    assert_eq!(array_at(&snoozed, "/chats")?.len(), 1);
    assert_eq!(snoozed["chats"][0]["id"], chat.id.to_string());
    assert_eq!(snoozed["chats"][0]["snoozed"], true);
    assert!(snoozed["chats"][0]["snoozedUntil"].is_null());
    direct.chat_wake(chat.id, None).await?;
    let mut found = Value::Null;
    for _ in 0..100 {
        found = s.ok("list_chats", json!({ "query": "flaky" })).await?;
        if !array_at(&found, "/chats")?.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(found["chats"][0]["id"], chat.id.to_string());
    assert_eq!(found["chats"][0]["group"], "Flaky");
    assert!(found["chats"][0]["snippet"].is_string());
    s.err(
        "get_chat",
        json!({ "id": "openthrottle://chat/not-a-uuid" }),
    )
    .await?;
    s.err(
        "get_chat",
        json!({ "id": "00000000-0000-4000-8000-000000000000" }),
    )
    .await?;

    // --- delegate_chat (plan 01a2344c): a child chat of `chat`, waited on -----------------------
    let delegated = s
        .ok(
            "delegate_chat",
            json!({
                "prompt": "Summarise the flaky test",
                "parentChatId": chat.id.to_string(),
                "wait": true,
                "timeoutMinutes": 1,
            }),
        )
        .await?;
    let child_id = str_at(&delegated, "/chat/id")?.to_owned();
    assert_eq!(
        str_at(&delegated, "/chat/parentChatId")?,
        chat.id.to_string()
    );
    // The CLI here is /usr/bin/false, so the child's turn settles as a failure.
    assert_eq!(str_at(&delegated, "/status")?, "FAILED");
    let children = direct.chat_children(chat.id).await?;
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].item.chat.id.to_string(), child_id);
    let parent_turns = direct.chat_turns(chat.id, None, None).await?;
    assert!(parent_turns.turns.is_empty(), "no parent turn was running");
    s.err(
        "delegate_chat",
        json!({ "prompt": "go", "parentChatId": chat.id.to_string(), "target": "machine" }),
    )
    .await?;
    s.err(
        "delegate_chat",
        json!({ "prompt": "go", "parentChatId": "00000000-0000-4000-8000-000000000000" }),
    )
    .await?;
    s.err("delegate_chat", json!({ "prompt": "go" })).await?;

    // --- delegate_task (plan 01a25266): a child chat bound to an OT task ------------------------
    let bound = s
        .ok(
            "create_task",
            json!({ "planId": plan_id, "title": "Delegated work" }),
        )
        .await?;
    let bound_id = str_at(&bound, "/task/id")?.to_owned();
    let delegated = s
        .ok(
            "delegate_task",
            json!({
                "taskId": bound_id,
                "parentChatId": chat.id.to_string(),
                "wait": true,
                "timeoutMinutes": 1,
            }),
        )
        .await?;
    assert_eq!(str_at(&delegated, "/taskId")?, bound_id);
    assert_eq!(str_at(&delegated, "/chat/title")?, "Delegated work");
    // The child's turn failed, so the task stays started rather than completed.
    assert_eq!(str_at(&delegated, "/status")?, "FAILED");
    assert_eq!(str_at(&delegated, "/taskStatus")?, "IN_PROGRESS");
    let missing = s
        .err(
            "delegate_task",
            json!({ "prompt": "go", "parentChatId": chat.id.to_string() }),
        )
        .await?;
    assert!(missing.contains("delegate_chat"), "{missing}");
    // Out of the way of the plan's completion below.
    s.ok("delete_task", json!({ "id": bound_id })).await?;
    s.err(
        "delegate_task",
        json!({ "taskId": "00000000-0000-4000-8000-000000000000", "parentChatId": chat.id.to_string() }),
    )
    .await?;

    // --- delegate_plan and delegate_chain (plan 01a25266): no loop here to delegate from -------
    let no_loop = s.err("delegate_plan", json!({ "planId": plan_id })).await?;
    assert!(no_loop.contains("parentLoopId"), "{no_loop}");
    s.err(
        "delegate_plan",
        json!({ "planId": plan_id, "parentLoopId": "00000000-0000-4000-8000-000000000000" }),
    )
    .await?;
    s.err(
        "delegate_chain",
        json!({ "name": "Ship", "planIds": [], "parentLoopId": "00000000-0000-4000-8000-000000000000" }),
    )
    .await?;

    // --- send_chat_message, wait_for_chat, get_events and the feed (plan 01a23a7f) -------------
    let cursor = s.ok("get_events", json!({})).await?;
    let cursor = cursor["next"]
        .as_i64()
        .context("get_events gave no cursor")?;
    let resources = s.peer.list_all_resources().await?;
    assert_eq!(resources.len(), 1);
    assert_eq!(resources[0].uri, FEED_URI);
    // The first read fixes where this server's view of the feed starts: nothing yet.
    let before = feed_read(&s.peer).await?;
    assert!(array_at(&before, "/events")?.is_empty(), "{before}");
    let sent = s
        .ok(
            "send_chat_message",
            json!({
                "chat": format!("openthrottle://chat/{}", chat.id),
                "prompt": "Try again",
                "wait": true,
                "timeoutSeconds": 60,
            }),
        )
        .await?;
    let sent_turn = str_at(&sent, "/turnId")?.to_owned();
    assert_eq!(sent["queued"], false);
    // The CLI here is /usr/bin/false, so the turn settles as a failure.
    assert_eq!(str_at(&sent, "/state")?, "settled");
    assert_eq!(str_at(&sent, "/status")?, "FAILED");
    let waited = s
        .ok(
            "wait_for_chat",
            json!({ "chat": chat.id.to_string(), "timeoutSeconds": 0 }),
        )
        .await?;
    assert_eq!(str_at(&waited, "/state")?, "settled");
    assert_eq!(str_at(&waited, "/turnId")?, sent_turn, "the newest turn");
    let by_turn = s
        .ok(
            "wait_for_chat",
            json!({ "chat": chat.id.to_string(), "turnId": sent_turn, "timeoutSeconds": 0 }),
        )
        .await?;
    assert_eq!(str_at(&by_turn, "/status")?, "FAILED");
    let events = s
        .ok(
            "get_events",
            json!({ "since": cursor, "chat": chat.id.to_string() }),
        )
        .await?;
    let settled = array_at(&events, "/events")?
        .iter()
        .find(|event| event["kind"] == "turnSettled" && event["turnId"] == sent_turn.as_str())
        .context("get_events lacks the settled turn")?;
    assert_eq!(settled["status"], "FAILED");
    assert!(events["next"].as_i64() > Some(cursor));
    let none = s
        .ok(
            "get_events",
            json!({ "since": cursor, "kinds": ["prOpened"] }),
        )
        .await?;
    assert!(array_at(&none, "/events")?.is_empty());
    s.err("get_events", json!({ "since": 0, "kinds": ["nope"] }))
        .await?;
    let after = feed_read(&s.peer).await?;
    assert!(
        array_at(&after, "/events")?
            .iter()
            .any(|event| event["turnId"] == sent_turn.as_str()),
        "{after}"
    );
    let no_turns = s
        .err("wait_for_chat", json!({ "chat": second.id.to_string() }))
        .await?;
    assert!(no_turns.contains("no turns"), "{no_turns}");
    s.err(
        "send_chat_message",
        json!({ "chat": "00000000-0000-4000-8000-000000000000", "prompt": "hi" }),
    )
    .await?;
    s.err(
        "send_chat_message",
        json!({ "chat": chat.id.to_string(), "prompt": "  " }),
    )
    .await?;

    // --- search (full text; changes are indexed a moment after they are written) -------------
    let mut hits = Value::Null;
    for _ in 0..100 {
        hits = s
            .ok(
                "semantic_search",
                json!({ "query": "zebrafish", "limit": 3 }),
            )
            .await?;
        if !array_at(&hits, "/chunks")?.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(str_at(&hits, "/mode")?, "lexical");
    assert!(hits["reason"].is_string(), "the fallback says why");
    assert_eq!(str_at(&hits, "/chunks/0/source")?, "plan");
    assert_eq!(str_at(&hits, "/chunks/0/id")?, plan_id);
    assert!(hits["chunks"][0]["content"].is_string());
    let bad = s
        .err("semantic_search", json!({ "query": "x", "limit": 99 }))
        .await?;
    assert!(bad.contains("limit"), "{bad}");

    // --- skill usage (plan 01a25698) --------------------------------------------------------
    let skills = s.ok("get_skill_usage", json!({ "daysBack": 7 })).await?;
    assert!(skills["skillUsage"]["skills"].is_array(), "{skills}");
    assert!(skills["skillUsage"]["calls"].is_u64(), "{skills}");
    let codex = s.ok("get_skill_usage", json!({ "agent": "Codex" })).await?;
    assert_eq!(str_at(&codex, "/skillUsage/agent")?, "codex");
    let bad = s.err("get_skill_usage", json!({ "daysBack": 0 })).await?;
    assert!(bad.contains("daysBack"), "{bad}");
    let bad = s
        .err("get_skill_usage", json!({ "agent": "cursor" }))
        .await?;
    assert!(bad.contains("agent"), "{bad}");

    // --- task outcomes (plan 01a28f12; seeded rows in `task_outcomes.rs`) ---------------------
    let outcomes = s.ok("get_task_outcomes", json!({ "daysBack": 7 })).await?;
    assert_eq!(
        outcomes["taskOutcomes"]["totals"]["tasks"],
        json!(0),
        "{outcomes}"
    );
    let bad = s
        .err("get_task_outcomes", json!({ "daysBack": 400 }))
        .await?;
    assert!(bad.contains("daysBack"), "{bad}");

    // --- settle ------------------------------------------------------------------------------
    let settled = s
        .ok(
            "settle_plan_run",
            json!({ "planRunId": run_id, "status": "COMPLETED", "headSha": SHA_B, "prNumber": 9 }),
        )
        .await?;
    assert_eq!(str_at(&settled, "/run/status")?, "COMPLETED");
    assert_eq!(settled["run"]["prNumber"], json!(9));
    assert_eq!(settled["changed"], json!(true));
    let again = s
        .ok(
            "settle_plan_run",
            json!({ "planRunId": run_id, "status": "FAILED" }),
        )
        .await?;
    assert_eq!(
        str_at(&again, "/run/status")?,
        "COMPLETED",
        "settling twice changes nothing"
    );
    assert_eq!(again["changed"], json!(false), "and says so");
    let unknown = s
        .ok(
            "settle_plan_run",
            json!({ "planRunId": "0196a3d4-0000-7000-8000-000000000004", "status": "FAILED" }),
        )
        .await?;
    assert!(unknown["run"].is_null(), "an unknown run is a no-op");
    let bad = s
        .err(
            "settle_plan_run",
            json!({ "planRunId": run_id, "status": "IN_PROGRESS" }),
        )
        .await?;
    assert!(bad.contains("COMPLETED"), "{bad}");
    // Settling a COMPLETED run wrote the ledger: the two manual artifacts plus the run's own.
    assert!(direct.ledger_list(plan_id.parse()?).await?.len() >= 3);

    // --- activity ----------------------------------------------------------------------------
    let activity = s
        .ok("get_activity_by_date", json!({ "daysBack": 1 }))
        .await?;
    assert_eq!(activity["activity"]["hasNext"], json!(false));
    assert!(activity["activity"]["totalCount"].as_i64().unwrap_or(0) >= 5);
    let commits = array_at(&activity, "/activity/commits")?;
    assert!(
        commits
            .iter()
            .any(|c| c["sha"] == json!(SHA) && c["repo"] == json!("acme/widgets")),
        "{activity}"
    );
    assert!(commits.iter().all(|c| c["message"].is_null()));
    assert!(
        array_at(&activity, "/activity/tasksUpdated")?
            .iter()
            .any(|t| t["id"] == json!(t2) && t["planId"] == json!(plan_id)),
        "{activity}"
    );
    assert!(!array_at(&activity, "/activity/sessions")?.is_empty());
    assert!(!array_at(&activity, "/activity/runs")?.is_empty());
    assert!(!array_at(&activity, "/activity/plansUpdated")?.is_empty());
    let paged = s
        .ok(
            "get_activity_by_date",
            json!({ "daysBack": 1, "limit": 1, "offset": 0 }),
        )
        .await?;
    assert_eq!(paged["activity"]["hasNext"], json!(true));
    let ancient = s
        .ok("get_activity_by_date", json!({ "date": "2001-02-03" }))
        .await?;
    assert_eq!(ancient["activity"]["totalCount"], json!(0));
    for args in [
        json!({}),
        json!({ "date": "2026-01-01", "daysBack": 2 }),
        json!({ "date": "someday" }),
        json!({ "daysBack": 2, "extra": true }),
    ] {
        s.err("get_activity_by_date", args).await?;
    }
    let last = s
        .ok("get_last_activity", json!({ "planId": plan_id }))
        .await?;
    assert!(last["result"]["kind"].is_string(), "{last}");
    assert_eq!(str_at(&last, "/result/planId")?, plan_id);
    let scoped = s
        .ok(
            "get_last_activity",
            json!({ "planId": plan_id, "taskId": t2 }),
        )
        .await?;
    assert_eq!(str_at(&scoped, "/result/taskId")?, t2);
    let nothing = s
        .ok(
            "get_last_activity",
            json!({ "planId": "0196a3d4-0000-7000-8000-000000000005" }),
        )
        .await?;
    assert!(nothing["result"].is_null());
    let bad = s
        .err("get_last_activity", json!({ "planId": "nope" }))
        .await?;
    assert!(bad.contains("planId"), "{bad}");

    // --- projects and repositories -----------------------------------------------------------
    let apex = s
        .ok(
            "create_project",
            json!({ "name": "Apex Rebuild", "description": "The Rust rewrite." }),
        )
        .await?;
    let apex_id = str_at(&apex, "/project/id")?.to_owned();
    assert_eq!(str_at(&apex, "/project/abbreviation")?, "AR", "derived");
    assert_eq!(apex["project"]["abbreviationPinned"], json!(false));
    assert!(str_at(&apex, "/project/color")?.starts_with('#'), "picked");
    assert_eq!(apex["project"]["planCount"], json!(0));
    assert!(array_at(&apex, "/project/repositories")?.is_empty());
    let other = s
        .ok(
            "create_project",
            json!({ "name": "Side Quest", "abbreviation": "SQ", "color": "#336699" }),
        )
        .await?;
    let other_id = str_at(&other, "/project/id")?.to_owned();
    assert_eq!(str_at(&other, "/project/abbreviation")?, "SQ");
    assert_eq!(other["project"]["abbreviationPinned"], json!(true));
    assert_eq!(str_at(&other, "/project/color")?, "#336699");
    let bad = s
        .err("create_project", json!({ "name": "X", "color": "red" }))
        .await?;
    assert!(bad.contains("color"), "{bad}");
    let bad = s
        .err(
            "create_project",
            json!({ "name": "X", "abbreviation": "toolong" }),
        )
        .await?;
    assert!(bad.contains("abbreviation"), "{bad}");
    let bad = s.err("create_project", json!({ "name": "  " })).await?;
    assert!(bad.contains("name"), "{bad}");

    // Link repositories directly: linking is a UI job, not an MCP tool.
    let gadgets = direct
        .repository_register(NewRepository {
            name: "gadgets".to_owned(),
            remote_url: Some("git@github.com:acme/gadgets.git".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    direct
        .project_link_repository(apex_id.parse()?, repo.id)
        .await?;
    direct
        .project_link_repository(other_id.parse()?, gadgets.id)
        .await?;

    // Name filtering is a case-insensitive substring; the rest is v1's shape.
    let all = s.ok("list_projects", json!({})).await?;
    assert_eq!(array_at(&all, "/projects")?.len(), 2);
    let found = s.ok("list_projects", json!({ "name": "APEX" })).await?;
    let found = array_at(&found, "/projects")?;
    assert_eq!(found.len(), 1);
    assert_eq!(str_at(&found[0], "/id")?, apex_id);
    assert_eq!(str_at(&found[0], "/description")?, "The Rust rewrite.");
    assert_eq!(
        found[0]["repositories"],
        json!([{
            "id": repo.id,
            "name": "widgets",
            "normalizedRemoteUrl": "https://github.com/acme/widgets",
        }])
    );
    let none = s.ok("list_projects", json!({ "name": "zzz" })).await?;
    assert!(array_at(&none, "/projects")?.is_empty());

    let got = s.ok("get_project", json!({ "id": apex_id })).await?;
    assert_eq!(str_at(&got, "/project/name")?, "Apex Rebuild");
    assert!(got["project"]["avatarVersion"].is_null());
    assert!(got["project"]["createdAt"].is_number());
    let missing = s
        .err(
            "get_project",
            json!({ "id": "0196a3d4-0000-7000-8000-0000000000aa" }),
        )
        .await?;
    assert!(missing.contains("not found"), "{missing}");

    let updated = s
        .ok(
            "update_project",
            json!({ "id": apex_id, "name": "Apex", "description": null, "abbreviation": "AX", "color": "#abcdef" }),
        )
        .await?;
    assert_eq!(str_at(&updated, "/project/name")?, "Apex");
    assert!(updated["project"]["description"].is_null());
    assert_eq!(str_at(&updated, "/project/abbreviation")?, "AX");
    assert_eq!(str_at(&updated, "/project/color")?, "#ABCDEF");
    let unpinned = s
        .ok(
            "update_project",
            json!({ "id": apex_id, "abbreviation": null }),
        )
        .await?;
    assert_eq!(
        str_at(&unpinned, "/project/abbreviation")?,
        "AP",
        "derived again"
    );
    assert_eq!(str_at(&unpinned, "/project/name")?, "Apex", "untouched");

    // Pin and archive: pinned ones first, archived ones only when asked for.
    let pinned = s
        .ok("update_project", json!({ "id": apex_id, "pinned": true }))
        .await?;
    assert!(pinned["project"]["pinnedAt"].is_number());
    let all = s.ok("list_projects", json!({})).await?;
    assert_eq!(str_at(&array_at(&all, "/projects")?[0], "/id")?, apex_id);
    let archived = s
        .ok(
            "update_project",
            json!({ "id": apex_id, "pinned": false, "archived": true }),
        )
        .await?;
    assert!(archived["project"]["pinnedAt"].is_null());
    assert!(archived["project"]["archivedAt"].is_number());
    let active = s.ok("list_projects", json!({})).await?;
    assert_eq!(array_at(&active, "/projects")?.len(), 1);
    let every = s
        .ok("list_projects", json!({ "includeArchived": true }))
        .await?;
    assert_eq!(array_at(&every, "/projects")?.len(), 2);
    s.ok(
        "update_project",
        json!({ "id": apex_id, "archived": false }),
    )
    .await?;
    let back = s.ok("list_projects", json!({})).await?;
    assert_eq!(array_at(&back, "/projects")?.len(), 2);

    // Add, list and remove a plan.
    let added = s
        .ok(
            "add_plan_to_project",
            json!({ "planId": plan_id, "projectId": apex_id }),
        )
        .await?;
    assert_eq!(str_at(&added, "/plan/projectId")?, apex_id);
    let again = s
        .ok(
            "add_plan_to_project",
            json!({ "planId": plan_id, "projectId": apex_id }),
        )
        .await?;
    assert_eq!(str_at(&again, "/plan/projectId")?, apex_id, "idempotent");
    let counted = s.ok("get_project", json!({ "id": apex_id })).await?;
    assert_eq!(counted["project"]["planCount"], json!(1));
    let members = s
        .ok("get_project_plans", json!({ "projectId": apex_id }))
        .await?;
    assert_eq!(members["totalCount"], json!(1));
    assert_eq!(str_at(&members, "/plans/0/id")?, plan_id);
    assert!(!array_at(&members, "/plans/0/tasks")?.is_empty());
    let empty = s
        .ok("get_project_plans", json!({ "projectId": other_id }))
        .await?;
    assert!(array_at(&empty, "/plans")?.is_empty());
    let in_project = s
        .ok("list_plans_by_status", json!({ "projectId": apex_id }))
        .await?;
    assert_eq!(in_project["totalCount"], json!(1));

    // The plan runs in widgets, which "Side Quest" does not link: a readable conflict.
    let conflict = s
        .err(
            "add_plan_to_project",
            json!({ "planId": plan_id, "projectId": other_id }),
        )
        .await?;
    assert!(
        conflict.contains(&format!("repository {} is not one of project", repo.id))
            && conflict.contains(&other_id),
        "{conflict}"
    );
    assert!(
        conflict.contains("add the repository to the project"),
        "{conflict}"
    );
    let conflict = s
        .err(
            "update_plan",
            json!({ "id": plan_id, "projectId": other_id }),
        )
        .await?;
    assert!(conflict.contains("is not one of project"), "{conflict}");
    let unknown = s
        .err(
            "add_plan_to_project",
            json!({ "planId": plan_id, "projectId": "0196a3d4-0000-7000-8000-0000000000aa" }),
        )
        .await?;
    assert!(unknown.contains("project not found"), "{unknown}");
    let still = s.ok("get_plan", json!({ "id": plan_id })).await?;
    assert_eq!(
        str_at(&still, "/plan/projectId")?,
        apex_id,
        "a refusal changes nothing"
    );

    let removed = s
        .ok("remove_plan_from_project", json!({ "planId": plan_id }))
        .await?;
    assert!(removed["plan"]["projectId"].is_null());
    let removed = s
        .ok("remove_plan_from_project", json!({ "planId": plan_id }))
        .await?;
    assert!(removed["plan"]["projectId"].is_null(), "unchanged");
    let via_update = s
        .ok(
            "update_plan",
            json!({ "id": plan_id, "projectId": apex_id }),
        )
        .await?;
    assert_eq!(str_at(&via_update, "/plan/projectId")?, apex_id);
    let cleared = s
        .ok("update_plan", json!({ "id": plan_id, "projectId": null }))
        .await?;
    assert!(cleared["plan"]["projectId"].is_null());

    // create_plan takes projectId; a workspace repository the project lacks is only a hint.
    let filed = s
        .ok(
            "create_plan",
            json!({ "title": "Filed", "category": "chore", "projectId": other_id }),
        )
        .await?;
    assert_eq!(str_at(&filed, "/plan/projectId")?, other_id);
    assert!(filed["plan"]["repositoryId"].is_null(), "hint dropped");
    let filed = s
        .ok(
            "create_plan",
            json!({ "title": "Filed too", "category": "chore", "projectId": apex_id }),
        )
        .await?;
    assert_eq!(str_at(&filed, "/plan/projectId")?, apex_id);
    assert_eq!(str_at(&filed, "/plan/repositoryId")?, repo.id.to_string());
    let bad = s
        .err(
            "create_plan",
            json!({ "title": "Bad", "category": "chore", "projectId": "nope" }),
        )
        .await?;
    assert!(bad.contains("projectId"), "{bad}");

    project_context(
        &mut s,
        &direct,
        &apex_id,
        (repo.id, gadgets.id),
        checkout.id,
    )
    .await?;
    for changing in [
        "update_project_context_item",
        "delete_project_context_item",
        "set_plan_context_override",
    ] {
        assert!(!names.contains(changing), "{changing} must not be a tool");
    }

    // Repositories, with their checkouts; archived ones only on request.
    direct.repository_archive(gadgets.id).await?;
    let repos = s.ok("list_repositories", json!({})).await?;
    let repos = array_at(&repos, "/repositories")?;
    assert_eq!(repos.len(), 1);
    assert_eq!(str_at(&repos[0], "/name")?, "widgets");
    assert_eq!(
        str_at(&repos[0], "/remoteUrl")?,
        "https://github.com/acme/widgets"
    );
    assert_eq!(str_at(&repos[0], "/defaultBranch")?, "main");
    assert!(repos[0]["archivedAt"].is_null());
    assert_eq!(array_at(&repos[0], "/checkouts")?.len(), 1);
    assert_eq!(str_at(&repos[0], "/checkouts/0/branch")?, "main");
    let everything = s
        .ok("list_repositories", json!({ "includeArchived": true }))
        .await?;
    let everything = array_at(&everything, "/repositories")?;
    assert_eq!(everything.len(), 2);
    let archived = everything
        .iter()
        .find(|r| r["name"] == "gadgets")
        .context("gadgets listed")?;
    assert!(archived["archivedAt"].is_number());
    assert!(array_at(archived, "/checkouts")?.is_empty());

    // Host folders: one level, directories only, git folders flagged.
    let tree = ot_platform::files::canonicalize(dir.path())?.join("browse");
    std::fs::create_dir_all(tree.join("proj/.git"))?;
    std::fs::create_dir_all(tree.join("plain"))?;
    std::fs::write(tree.join("file.txt"), "x")?;
    let listed = s
        .ok(
            "list_host_directories",
            json!({ "path": tree.to_string_lossy() }),
        )
        .await?;
    assert_eq!(str_at(&listed, "/path")?, tree.to_string_lossy());
    let entries = array_at(&listed, "/entries")?;
    assert_eq!(entries.len(), 2);
    assert_eq!(str_at(&entries[0], "/name")?, "plain");
    assert_eq!(entries[1]["isGitRepository"], json!(true));
    assert_eq!(listed["truncated"], json!(false));
    let missing = s
        .err(
            "list_host_directories",
            json!({ "path": tree.join("nope").to_string_lossy() }),
        )
        .await?;
    assert!(missing.contains("cannot be used"), "{missing}");

    // Add a folder: a git repository registers, a plain folder needs consent to be initialised.
    let project = tree.join("project");
    std::fs::create_dir_all(&project)?;
    let git = |dir: &Path, args: &[&str]| -> anyhow::Result<()> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()?;
        ensure!(out.status.success(), "git {args:?}: {out:?}");
        Ok(())
    };
    git(&project, &["init", "-q", "-b", "main"])?;
    std::fs::write(project.join("a"), "a")?;
    git(&project, &["add", "a"])?;
    git(&project, &["commit", "-q", "-m", "a"])?;
    let added = s
        .ok(
            "add_repository_folder",
            json!({ "path": project.to_string_lossy() }),
        )
        .await?;
    assert_eq!(str_at(&added, "/repository/name")?, "project");
    assert_eq!(str_at(&added, "/checkout/path")?, project.to_string_lossy());
    assert!(added["repository"]["remoteUrl"].is_null());
    let plain = tree.join("plain");
    let refused = s
        .err(
            "add_repository_folder",
            json!({ "path": plain.to_string_lossy() }),
        )
        .await?;
    assert!(refused.contains("not a git repository"), "{refused}");
    assert!(refused.contains("initialise: true"), "{refused}");

    // --- clone a repository, then ask for it again ---------------------------------------------
    let bare = tree.join("remote.git");
    git(
        &tree,
        &[
            "clone",
            "-q",
            "--bare",
            &project.to_string_lossy(),
            &bare.to_string_lossy(),
        ],
    )?;
    let bare = ot_client::domain::stored_path(&ot_platform::files::canonicalize(&bare)?);
    let remote = format!("file://{bare}");
    let target = tree.join("cloned");
    let cloned = s
        .ok(
            "clone_repository",
            json!({ "url": remote, "destination": target.to_string_lossy() }),
        )
        .await?;
    assert_eq!(str_at(&cloned, "/outcome")?, "cloned");
    assert!(target.join("a").is_file());
    assert!(str_at(&cloned, "/checkout/path")?.ends_with("/cloned"));
    // The same remote again with no destination, or the primary's own folder, clones nothing.
    let again = s.ok("clone_repository", json!({ "url": remote })).await?;
    assert_eq!(str_at(&again, "/outcome")?, "already");
    let own = s
        .ok(
            "clone_repository",
            json!({ "url": remote, "destination": target.to_string_lossy() }),
        )
        .await?;
    assert_eq!(str_at(&own, "/outcome")?, "already");
    // Another folder makes a second clone of the same repository.
    let second = s
        .ok(
            "clone_repository",
            json!({ "url": remote, "destination": tree.join("again").to_string_lossy() }),
        )
        .await?;
    assert_eq!(str_at(&second, "/outcome")?, "cloned");
    assert!(tree.join("again").join("a").is_file());
    assert_eq!(
        str_at(&second, "/repository/id")?,
        str_at(&cloned, "/repository/id")?
    );
    let bad = s
        .err(
            "clone_repository",
            json!({ "kind": "svn", "owner": "o", "name": "n" }),
        )
        .await?;
    assert!(bad.contains("unknown kind"), "{bad}");

    // --- create a new project: folder, README, first commit, registered; no remote ------------
    let fresh = tree.join("fresh");
    let created = s
        .ok(
            "create_repository",
            json!({ "name": "fresh", "destination": fresh.to_string_lossy() }),
        )
        .await?;
    assert_eq!(str_at(&created, "/repository/name")?, "fresh");
    assert_eq!(
        str_at(&created, "/path")?,
        ot_platform::files::canonicalize(&fresh)?.to_string_lossy()
    );
    assert!(created["repository"]["remoteUrl"].is_null());
    assert_eq!(
        std::fs::read_to_string(fresh.join("README.md"))?,
        "# fresh\n"
    );
    let taken = s
        .err(
            "create_repository",
            json!({ "name": "fresh", "destination": fresh.to_string_lossy() }),
        )
        .await?;
    assert!(taken.contains("not empty"), "{taken}");
    // The tool has no remote parameter.
    let remote_arg = s
        .err(
            "create_repository",
            json!({ "name": "x", "remote": { "kind": "github" } }),
        )
        .await?;
    assert!(remote_arg.contains("remote"), "{remote_arg}");

    // --- project folders, per-repo changes and rewind preview (OT plan a2a61f62) ----------------
    let folders_project = s.ok("create_project", json!({ "name": "Folders" })).await?;
    let folders_project = str_at(&folders_project, "/project/id")?.to_owned();
    let added = s
        .ok(
            "add_project_folder",
            json!({ "projectId": folders_project, "path": project.to_string_lossy() }),
        )
        .await?;
    assert_eq!(str_at(&added, "/folder/kind")?, "external");
    assert_eq!(str_at(&added, "/folder/path")?, project.to_string_lossy());
    let again = s
        .ok(
            "add_project_folder",
            json!({ "projectId": folders_project, "path": project.to_string_lossy() }),
        )
        .await?;
    assert_eq!(
        again["folder"]["id"], added["folder"]["id"],
        "adding twice is the same folder"
    );
    let root = s
        .ok(
            "add_project_folder",
            json!({ "projectId": folders_project, "path": tree.join("plain").to_string_lossy() }),
        )
        .await?;
    assert_eq!(str_at(&root, "/folder/kind")?, "root");
    let listed = s
        .ok(
            "list_project_folders",
            json!({ "projectId": folders_project }),
        )
        .await?;
    assert_eq!(array_at(&listed, "/folders")?.len(), 2);
    let rescanned = s
        .ok(
            "rescan_project_folders",
            json!({ "projectId": folders_project }),
        )
        .await?;
    assert_eq!(array_at(&rescanned, "/reports")?.len(), 2);
    std::fs::write(
        tree.join("ws.code-workspace"),
        r#"{ "folders": [ { "path": "project" }, { "path": "plain" }, { "path": "nope" } ] }"#,
    )?;
    let imported = s
        .ok(
            "import_project_workspace",
            json!({
                "projectId": folders_project,
                "path": tree.join("ws.code-workspace").to_string_lossy(),
            }),
        )
        .await?;
    // A plain folder is imported as a root (already one here), only the missing path is refused.
    let added = array_at(&imported, "/added")?;
    assert_eq!(added.len(), 2, "{imported}");
    assert_eq!(added[1]["kind"], "root", "{imported}");
    let refused = array_at(&imported, "/refused")?;
    assert_eq!(refused.len(), 1, "{imported}");
    assert_eq!(refused[0]["reason"], "missing");
    s.err(
        "import_project_workspace",
        json!({
            "projectId": folders_project,
            "path": tree.join("absent.code-workspace").to_string_lossy(),
        }),
    )
    .await?;
    s.err(
        "add_project_folder",
        json!({ "projectId": "nope", "path": project.to_string_lossy() }),
    )
    .await?;

    // The chat's checkout is a plain folder, not a repository: its group carries the error and
    // the call still succeeds.
    let changes = s
        .ok("get_chat_changes", json!({ "chatId": chat.id.to_string() }))
        .await?;
    assert_eq!(array_at(&changes, "/groups")?.len(), 1, "{changes}");
    assert!(changes["groups"][0]["error"].is_string(), "{changes}");
    assert_eq!(changes["truncated"], false);
    let with_hunks = s
        .ok(
            "get_chat_changes",
            json!({
                "chatId": format!("openthrottle://chat/{}", chat.id),
                "base": "head",
                "includeHunks": true,
                "maxLines": 10,
            }),
        )
        .await?;
    assert_eq!(array_at(&with_hunks, "/groups")?.len(), 1);
    s.err(
        "get_chat_changes",
        json!({ "chatId": chat.id.to_string(), "base": "main" }),
    )
    .await?;
    s.err(
        "get_chat_changes",
        json!({ "chatId": "00000000-0000-4000-8000-000000000000" }),
    )
    .await?;
    let preview = s
        .ok(
            "rewind_chat_preview",
            json!({ "chatId": chat.id.to_string(), "turnId": sent_turn }),
        )
        .await?;
    assert_eq!(str_at(&preview, "/turnId")?, sent_turn);
    assert!(preview["repos"].is_array(), "{preview}");
    let token = str_at(&preview, "/rewindToken")?;
    // A rewind needs the token of a preview of this very turn.
    let refused = s
        .err(
            "rewind_chat",
            json!({ "chatId": chat.id.to_string(), "turnId": sent_turn, "rewindToken": "0000" }),
        )
        .await?;
    assert!(refused.contains("rewindToken"), "{refused}");
    if !preview["blocked"].is_null() {
        // With the right token the daemon's own refusal comes through, and nothing is rewound.
        s.err(
            "rewind_chat",
            json!({ "chatId": chat.id.to_string(), "turnId": sent_turn, "rewindToken": token }),
        )
        .await?;
    }
    s.err(
        "rewind_chat_preview",
        json!({ "chatId": chat.id.to_string(), "turnId": "00000000-0000-4000-8000-000000000000" }),
    )
    .await?;

    // --- finish the plan, then delete --------------------------------------------------------
    for task in [&t1, &t2, &t4] {
        s.ok("update_task", json!({ "id": task, "status": "COMPLETED" }))
            .await?;
    }
    s.ok("update_task", json!({ "id": t3, "status": "SKIPPED" }))
        .await?;
    let done = s
        .ok(
            "update_plan",
            json!({ "id": plan_id, "status": "COMPLETED" }),
        )
        .await?;
    assert_eq!(str_at(&done, "/plan/status")?, "COMPLETED");
    assert!(done["plan"]["completedAt"].is_number());
    let gone = s.ok("delete_task", json!({ "id": t3 })).await?;
    assert_eq!(gone["deleted"], json!(true));
    let gone = s.ok("delete_task", json!({ "id": t3 })).await?;
    assert_eq!(gone["deleted"], json!(false));
    let gone = s.ok("delete_note", json!({ "id": note_id })).await?;
    assert_eq!(gone["deleted"], json!(true));
    let gone = s.ok("delete_plan", json!({ "id": plan_id })).await?;
    assert_eq!(gone["deleted"], json!(true));
    let gone = s.ok("delete_plan", json!({ "id": plan_id })).await?;
    assert_eq!(gone["deleted"], json!(false));

    // --- list_terminals and read_terminal (plan 01a2445b) --------------------------------------
    let none = s.ok("list_terminals", json!({})).await?;
    assert!(array_at(&none, "/terminals")?.is_empty());
    let shell = direct.terminals_open(None, None).await?;
    direct.terminals_resize(shell.id.clone(), 6, 60).await?;
    let listed = s.ok("list_terminals", json!({})).await?;
    assert_eq!(str_at(&listed, "/terminals/0/id")?, shell.id.0);
    // The marker is computed, so the echoed command line does not hold it.
    direct
        .terminals_input(
            shell.id.clone(),
            ot_client::Base64Bytes(
                b"for i in 1 2 3 4 5 6 7 8; do echo row$i; done; echo mk-$((6*7))\n".to_vec(),
            ),
        )
        .await?;
    // The shell may not have drawn anything yet, and a blank screen reads back as no text, so
    // poll until the marker shows, within a deadline. The deadline is generous: it includes the
    // user's shell starting, on a machine the rest of the suite is loading.
    let mut last = String::new();
    let screen = tokio::time::timeout(Duration::from_secs(90), async {
        let mut poll = tokio::time::interval(Duration::from_millis(50));
        loop {
            poll.tick().await;
            let read = s
                .raw(
                    "read_terminal",
                    json!({ "terminalId": shell.id.0, "scrollbackLines": 100 }),
                )
                .await?;
            ensure!(
                read.is_error != Some(true),
                "read_terminal failed: {}",
                text_of(&read)
            );
            last = text_of(&read);
            if last.is_empty() {
                continue;
            }
            let screen = read
                .structured_content
                .context("read_terminal returned no structured content")?;
            if array_at(&screen, "/lines")?
                .iter()
                .any(|line| line.as_str() == Some("mk-42"))
            {
                return anyhow::Ok(screen);
            }
        }
    })
    .await
    .with_context(|| {
        format!("read_terminal showed no `mk-42` within 90s; last read: {last:?}")
    })??;
    let lines = array_at(&screen, "/lines")?;
    assert!(
        lines.iter().any(|l| l.as_str() == Some("mk-42")),
        "{screen}"
    );
    assert!(
        lines.iter().any(|l| l.as_str() == Some("row1")),
        "history: {screen}"
    );
    assert_eq!(screen["rows"], json!(6));
    assert_eq!(screen["altScreen"], json!(false));
    assert_eq!(array_at(&screen, "/wrapped")?.len(), lines.len());
    let visible = s
        .ok("read_terminal", json!({ "terminalId": shell.id.0 }))
        .await?;
    assert_eq!(array_at(&visible, "/lines")?.len(), 6);
    assert_eq!(visible["scrollbackLines"], json!(0));
    let missing = s
        .err("read_terminal", json!({ "terminalId": "nope" }))
        .await?;
    assert!(missing.contains("terminal"), "{missing}");
    s.err("read_terminal", json!({ "terminalId": " " })).await?;
    direct.terminals_dismiss(shell.id).await?;

    // --- secrets: this session is in no thread -----------------------------------------------
    let why = s
        .err(
            "request_secret",
            json!({"name": "API_KEY", "reason": "to call the API"}),
        )
        .await?;
    ensure!(why.contains("API_KEY"), "{why}");

    // --- coverage: every tool on the list was called -----------------------------------------
    let called: BTreeSet<&str> = s.called.iter().map(String::as_str).collect();
    // The automation tools are exercised in `automations.rs`, against their own guardrails, and the
    // pull request tools in `pull_requests.rs`, against the fake forge. The theme tools are in
    // `themes.rs`.
    assert_eq!(
        called,
        EXPECTED_TOOLS
            .iter()
            .copied()
            .filter(|name| {
                !["_automation", "pull_request", "_theme"]
                    .iter()
                    .any(|elsewhere| name.contains(elsewhere))
            })
            .collect::<BTreeSet<_>>(),
        "every tool was exercised"
    );
    running.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn without_a_daemon_the_server_lists_tools_and_tools_fail_readably() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let running = connect(&dir.path().join("nobody.sock"), dir.path()).await?;
    let mut s = Session {
        peer: running.peer().clone(),
        called: BTreeSet::new(),
    };
    assert_eq!(s.peer.list_all_tools().await?.len(), EXPECTED_TOOLS.len());
    let message = s.err("health", json!({})).await?;
    assert!(message.contains("could not reach otd"), "{message}");
    assert!(message.contains("nobody.sock"), "{message}");
    running.cancel().await?;
    Ok(())
}

/// Counts `notifications/resources/updated` for the feed.
#[derive(Clone, Default)]
struct FeedUpdates(std::sync::Arc<tokio::sync::Notify>);

impl ClientHandler for FeedUpdates {
    async fn on_resource_updated(
        &self,
        params: ResourceUpdatedNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) {
        if params.uri == FEED_URI {
            self.0.notify_one();
        }
    }
}

#[tokio::test]
async fn a_feed_subscriber_hears_of_a_settled_run() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = ot_platform::files::canonicalize(dir.path())?;
    let daemon = Daemon::start(&root).await?;
    let updates = FeedUpdates::default();
    let running = connect_with(&daemon.socket, &root, updates.clone()).await?;
    let peer = running.peer().clone();
    // Read first, so the server's view of the feed starts before the run settles.
    assert!(array_at(&feed_read(&peer).await?, "/events")?.is_empty());
    #[allow(deprecated)]
    peer.subscribe(SubscribeRequestParams::new(FEED_URI))
        .await?;

    let direct = ot_client::connect_unix(&daemon.socket).await?;
    let plan = direct
        .plan_create(ot_client::domain::NewPlan {
            title: "Feed".to_owned(),
            author: "tester".to_owned(),
            category: "feature".to_owned(),
            ..ot_client::domain::NewPlan::default()
        })
        .await?;
    let run = direct.run_register(plan.id, None, None, None).await?;
    direct
        .run_settle(
            run.id,
            ot_client::domain::RunStatus::Completed,
            None,
            Some(4),
            None,
        )
        .await?;

    tokio::time::timeout(Duration::from_secs(20), updates.0.notified())
        .await
        .context("no resources/updated for the feed")?;
    let feed = feed_read(&peer).await?;
    let events = array_at(&feed, "/events")?;
    assert_eq!(events.len(), 1, "{feed}");
    assert_eq!(events[0]["kind"], "runSettled");
    assert_eq!(events[0]["prNumber"], 4);
    running.cancel().await?;
    Ok(())
}
