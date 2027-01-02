//! The toolsets (plan 01a28f12): the exact tool list for each default `--toolsets` value otd
//! and the user's own clients start `ot-mcp` with, each optional set's tools, and an unknown name
//! failing the start. Listing tools needs no daemon.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Stdio;

use anyhow::Context;
use rmcp::ServiceExt;
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use tokio::process::Command;

use crate::session::EXPECTED_TOOLS;

/// Always on: what a worker on a plan calls. `--toolsets none` serves exactly these.
const CORE: &[&str] = &[
    // plans
    "create_plan",
    "create_plans",
    "delete_plan",
    "get_plan",
    "link_plan_issue",
    "list_plans_by_status",
    "update_plan",
    // tasks
    "create_task",
    "create_tasks",
    "delete_task",
    "get_next_task",
    "get_remaining_tasks_for_plan",
    "get_task",
    "get_tasks_by_plan_id",
    "list_tasks_by_category",
    "reorder_plan_tasks",
    "update_task",
    // plan output and messages
    "append_plan_output",
    "delete_plan_output",
    "get_plan_output",
    "claim_plan_messages",
    "post_plan_message",
    // plan runs
    "get_loop_commands",
    "get_plan_runs",
    "register_plan_run",
    "register_plan_run_worktree_checkout",
    "settle_plan_run",
    // the work ledger
    "attach_session_subject",
    "begin_task_session",
    "end_session",
    "get_work_sessions",
    "record_artifact",
    // context
    "add_project_context_item",
    "get_plan_context",
    "get_project_context_item",
    "list_project_context",
    "promote_plan_context_item",
    // search, system, visuals
    "semantic_search",
    "auth_status",
    "get_machine_load",
    "health",
    "check_visual",
    "show_visual",
    "request_secret",
    "send_feedback",
];

/// Each optional set's tools, by its `--toolsets` name.
const SETS: &[(&str, &[&str])] = &[
    (
        "issues",
        &[
            "close_issue",
            "comment_on_issue",
            "create_issue",
            "get_issue",
            "list_issue_assignees",
            "list_issue_labels",
            "list_issue_transitions",
            "reopen_issue",
            "set_issue_assignees",
            "set_issue_labels",
            "transition_issue",
            "update_issue",
        ],
    ),
    (
        "projects",
        &[
            "add_plan_to_project",
            "create_project",
            "get_project",
            "get_project_plans",
            "list_projects",
            "remove_plan_from_project",
            "update_project",
            "add_project_folder",
            "import_project_workspace",
            "list_project_folders",
            "rescan_project_folders",
            "add_repository_folder",
            "clone_repository",
            "create_repository",
            "list_host_directories",
            "list_repositories",
        ],
    ),
    (
        "chats",
        &[
            "get_chat",
            "get_chat_changes",
            "list_chats",
            "rewind_chat",
            "rewind_chat_preview",
            "send_chat_message",
            "wait_for_chat",
        ],
    ),
    (
        "delegation",
        &[
            "delegate_chain",
            "delegate_chat",
            "delegate_plan",
            "delegate_task",
        ],
    ),
    (
        "automations",
        &[
            "create_automation",
            "delete_automation",
            "list_automations",
            "run_automation_now",
            "update_automation",
        ],
    ),
    (
        "notes",
        &[
            "create_note",
            "delete_note",
            "get_note",
            "list_notes",
            "update_note",
        ],
    ),
    ("terminals", &["list_terminals", "read_terminal"]),
    (
        "activity",
        &[
            "get_activity_by_date",
            "get_events",
            "get_last_activity",
            "get_skill_usage",
            "get_task_outcomes",
        ],
    ),
    (
        "pullrequests",
        &[
            "comment_on_pull_request",
            "get_pull_request",
            "get_pull_request_diff",
            "get_pull_request_threads",
            "list_pull_requests",
            "merge_pull_request",
            "open_pull_request",
            "review_pull_request",
        ],
    ),
    (
        "themes",
        &["get_theme", "list_themes", "publish_theme", "set_theme"],
    ),
];

fn command(dir: &Path, toolsets: Option<&str>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ot-mcp"));
    command
        .env("OTD_SOCKET", dir.join("nobody.sock"))
        .env_remove("OPENTHROTTLE_MCP_TOOLSETS")
        .env_remove("CLAUDECODE")
        .env("RUST_LOG", "warn")
        .current_dir(dir);
    if let Some(toolsets) = toolsets {
        command.args(["--toolsets", toolsets]);
    }
    command
}

async fn connect(
    dir: &Path,
    toolsets: Option<&str>,
) -> anyhow::Result<RunningService<RoleClient, ()>> {
    Ok(
        ().serve(TokioChildProcess::new(command(dir, toolsets))?)
            .await?,
    )
}

async fn served(dir: &Path, toolsets: Option<&str>) -> anyhow::Result<(BTreeSet<String>, String)> {
    let running = connect(dir, toolsets).await?;
    let names = running
        .peer()
        .list_all_tools()
        .await?
        .iter()
        .map(|tool| tool.name.to_string())
        .collect();
    let instructions = running
        .peer_info()
        .and_then(|info| info.instructions.clone())
        .context("no instructions")?;
    running.cancel().await?;
    Ok((names, instructions))
}

fn set_of<'a>(names: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    names.into_iter().map(str::to_owned).collect()
}

#[test]
fn core_and_the_sets_partition_every_tool() {
    let mut all = set_of(CORE.iter().copied());
    assert_eq!(all.len(), CORE.len(), "core lists a tool twice");
    for (name, tools) in SETS {
        for tool in *tools {
            assert!(
                all.insert((*tool).to_owned()),
                "{tool} ({name}) is in two sets"
            );
        }
    }
    assert_eq!(all, set_of(EXPECTED_TOOLS.iter().copied()));
}

/// The binary's own default (no `--toolsets`), as the user's own registration and app threads
/// and automation runs get it: every tool, and no set named as missing.
#[tokio::test]
async fn the_default_serves_every_tool() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    for toolsets in [None, Some("all")] {
        let (names, instructions) = served(dir.path(), toolsets).await?;
        assert_eq!(
            names,
            set_of(EXPECTED_TOOLS.iter().copied()),
            "{toolsets:?}"
        );
        assert!(!instructions.contains("not loaded"), "{instructions}");
    }
    Ok(())
}

/// `--toolsets none`, as loop runs and delegated chats get it: the core only, and the
/// instructions name every set that is off and how to turn it on.
#[tokio::test]
async fn none_serves_the_core_only() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (names, instructions) = served(dir.path(), Some("none")).await?;
    assert_eq!(names, set_of(CORE.iter().copied()));
    assert!(
        instructions.contains("Toolsets not loaded in this session"),
        "{instructions}"
    );
    for (name, _) in SETS {
        assert!(
            instructions.contains(&format!("\n- {name}: ")),
            "{name} in {instructions}"
        );
    }
    assert!(instructions.contains("--toolsets"), "{instructions}");
    assert!(!instructions.contains("Automations: create_automation"));
    Ok(())
}

/// Each set added after `none` serves the core and that set, and only that set is left out of
/// the instructions' missing list.
#[tokio::test]
async fn each_set_adds_its_own_tools() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    for (name, tools) in SETS {
        let (names, instructions) = served(dir.path(), Some(&format!("none,{name}"))).await?;
        let want = set_of(CORE.iter().chain(tools.iter()).copied());
        assert_eq!(names, want, "none,{name}");
        assert!(
            !instructions.contains(&format!("\n- {name}: ")),
            "{name} is loaded: {instructions}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_unknown_toolset_fails_the_start_and_lists_the_valid_names() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let output = command(dir.path(), Some("none,blog"))
        .stdin(Stdio::null())
        .output()
        .await?;
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unknown toolset \"blog\""), "{stderr}");
    assert!(
        stderr.contains(
            "known: issues, projects, chats, delegation, automations, notes, terminals, activity, pullrequests, themes, all, none"
        ),
        "{stderr}"
    );
    Ok(())
}
