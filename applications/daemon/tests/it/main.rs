//! The crate's integration tests, one module per area, linked as a single `it` binary.
//!
//! They run on Windows too, where the scripts that stand in for agent CLIs run in Git's `sh`. The few
//! tests that cannot are marked `#[cfg(unix)]` and listed in docs/windows.md (plan 01a291c5).

mod actions;
mod activity;
mod add_folder;
mod agent_clients;
mod api;
mod attachments;
mod automation_grant;
mod chat;
mod chat_continue;
mod chat_delegate;
mod chat_permission;
mod checkout_files;
mod checkouts;
mod cli_chat;
mod cli_mcp;
mod cli_model;
mod cli_project;
mod cli_project_context;
mod cli_repo;
mod cli_run;
mod cli_storage;
mod cli_theme;
mod cli_thread;
mod clone;
mod common;
mod crash_recovery;
mod create_repository;
mod devices;
mod fs_list;
mod latency;
mod ledger;
mod lifecycle;
mod loop_runs;
mod mcp;
mod mcp_chat;
mod mcp_import;
mod mcp_oauth;
mod notes;
mod pairing;
mod permission_probe;
mod phone_access;
mod planning;
mod preview_tunnel;
mod project_context;
mod project_folders;
mod projects;
mod publish;
mod relay;
mod repository_skills;
mod runs;
mod search;
#[cfg(unix)]
mod secrets_end_to_end;
mod settings;
mod shells;
mod sign_in;
mod single_instance;
mod skills_available;
mod socket_owner;
#[cfg(unix)]
mod socket_path;
mod ssh_host;
mod stale_runs;
mod terminal_latency;
// Windows gives a terminal no `BROWSER` launcher.
#[cfg(unix)]
mod terminal_pages;
mod textgen;
#[cfg(windows)]
mod windows;
mod work_log;
mod worktree_cleanup;
