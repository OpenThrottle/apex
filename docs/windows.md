# Windows

The whole workspace compiles and runs on Windows (plan 01a291c5), without WSL. This page says what works
differently there, and lists every test that does not run there, with its reason.

To check code for Windows from another system, run `cargo xtask check-windows`. The tests need a Windows
machine with Git for Windows; CI runs them in its `windows` job.

## Which shell runs what

Windows has no `sh` of its own. **A command line that is written down runs in the `sh` of Git for
Windows**, so one line in a repository means the same for everybody who works on it.

| What | Shell |
| --- | --- |
| A loop's `setup`, `validation`, `finalValidation` and `verify`; a task's and a plan's checks | Git's `sh -c` |
| A worktree's `create`, `setup`, `teardown` and `remove` | Git's `sh -c` |
| An automation's command | Git's `sh -c` (elsewhere the login shell) |
| A terminal the user opens, and a project action in it | the shell set in Settings; by default PowerShell 7, then Windows PowerShell, then `cmd` |
| Claude Code's commands | Git's `bash`. Its PowerShell tool is turned off (`CLAUDE_CODE_USE_POWERSHELL_TOOL=0`), because a rule such as `Bash(git log *)` says nothing about it |
| Another agent's commands | the agent's own choice, often PowerShell or `cmd`. The guard for unattended runs reads a line as either |

- Git is looked for on the `PATH`, then where its installer puts it. The `bash.exe` in `System32` is
  never used: it is WSL's, another machine with other paths.
- Without Git for Windows such a command fails, and says what to install. `cmd` or PowerShell is never
  used in its place.
- A line may use what Git's shell has (`sed`, `grep`, `cat`). It has no `python3` or `jq` of its own.

## Programs and the PATH

- The `PATH` is the one Windows keeps for the user and the machine, read from the registry, so a
  program installed since `otd` started is found, then the one `otd` inherited. No login shell is asked.
- A program is found with the endings `.exe`, `.com`, `.cmd` and `.bat`. A file without one counts only
  when its first line names `sh` or `bash`; it is started with Git's `sh`.
- npm and pnpm install an agent as a `.cmd` file, which only `cmd.exe` can run, and `cmd.exe` takes no
  argument with a line break and 8,191 characters at most. So `otd` reads that file and starts the
  program it names. Any other `.cmd` is started through `cmd.exe` with its arguments escaped; a prompt
  it cannot take stops the run with an error that says so.

## Stopping

Every agent, loop command, worktree command, terminal and browser `otd` starts is put in a job object
before it runs its first instruction. Stopping it ends everything in the job. Windows closes the jobs of
a program that ends, however it ends, so nothing outlives an `otd` that crashed or was killed.

There is no polite signal for a program without a window: a stop ends it at once, where elsewhere it has a
few seconds after `SIGTERM`.

## Starting at sign-in

The app, and `ot service install`, add `OpenThrottle` to the user's `Run` key
(`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`), so `otd` starts when the user signs in.

- **Not a scheduled task.** A user may always write their own `Run` key, while whether one may make a task
  that runs at sign-in depends on the PC's policy. Task Scheduler also runs `otd` and its agents at a lower
  priority, and does not start a program again because it ended with an error. The entry shows in Settings ›
  Apps › Startup; one the user turned off there stays off, and the app says so.
- **`otdw.exe` is what the entry starts.** It has no window. It starts the `otd.exe` beside it with a console
  that is never shown, which every command `otd` runs shares, so none of them opens a window either. It starts
  `otd` again when it failed, after 1, 2, 4 and up to 60 seconds, and ends when `otd` ended well, as
  `ot daemon stop` makes it do. It outlives the app. An installer has to put it beside `otd.exe`.
- **Uninstall.** `ot uninstall` and `ot service uninstall` stop `otdw` and `otd` and remove the entry.
  `ot uninstall` also removes what the app registered (see "The app").
- Windows starts no entry longer than 260 characters; installing one says so.
- `OT_SERVICE_LABEL` names another entry, for a second `otd` beside the installed one. `OT_DAEMON_AGENT=1`
  makes a development build of the app do all this, when `otd.exe` and `otdw.exe` are beside it.

Code: `crates/platform/src/windows/{login,supervisor}.rs`, `applications/daemon/src/otdw/main.rs`,
`applications/app/src/daemon_agent/windows.rs`, `applications/cli/src/service/login_entry.rs`.

## Keeping the PC awake

`otd` asks Windows to stay awake during a run, and while it runs when **Keep this PC awake** is on, which
also keeps the screen on so that it does not lock. `powercfg /requests`, as administrator, lists both.
Windows may ignore it on battery with a modern standby PC. A PC that sleeps is not woken for a scheduled
run, so Settings has no Wake card.

## The app

- **Links.** An installed app registers itself for this user, at launch, for `openthrottle:` links and as
  a browser one may choose. **Make default** in Settings › Browser opens Windows' own page for it, as only the
  user may choose there. Opening a link while the app runs hands it to that app, over a pipe only this user
  can use.
- **Notifications** are Windows' own, under the app's name. A development build shows them under PowerShell's.
- **Shortcuts** are those of macOS with Ctrl for ⌘. Ctrl+[ and Ctrl+] belong to a terminal that has the focus.
- **Dropped files** are copied into the thread. The page is given a file's content and never its path, so a
  dropped folder cannot be mentioned by its path, as it is on macOS: type `@` instead.
- **Opening a file** another person or an agent made starts no program: one Windows would run (`.exe`, `.bat`,
  `.ps1`, `.lnk` and the like) is shown in File Explorer instead.
- **Only on macOS**, and so not shown: dictation, SnapShots, the Screen Recording permission, waking for a run, fast
  worktree clone and iOS Simulators. `Os` in `crates/app-core/src/host_os.rs` decides what is offered, and
  `words` there says "this PC", "File Explorer" and "Ctrl" where the view models speak of a Mac. Give a new
  macOS-only setting a line there. `cargo xtask verify-app windows-look` shows the result on a Mac.

## Files and worktrees

- A path is stored as `C:/work/app`, with forward slashes and a capital drive letter.
- **Long paths.** Every `git` started by `otd` or by an agent of ours is told `core.longpaths=true`
  through its environment. The user's Git configuration is not changed.
- **Line ends.** `.gitattributes` checks this repository out with LF on every system, since its scripts
  and snapshots depend on it. Another repository is left as its owner set it up; a file Git
  wrote with CRLF is not a change.
- **A folder in use** cannot be deleted. Removing a worktree first checks that nothing uses it, for up to
  5 seconds. One still in use is left whole, and the error says to close what runs in it.
- **Links.** A symbolic link needs administrator rights or developer mode. A link to a skill folder is a
  junction instead, and `ot` and `ot-mcp` are put on the `PATH` as one-line `.cmd` files.

## Secrets

MCP credentials, OAuth tokens, API keys, and the logins of trackers and forges are kept in Windows
Credential Manager, as generic credentials of the user named `dev.openthrottle.otd/<ref>`. Windows encrypts
them for that user, and they stay on that PC. `otd` never falls back to a file: when it cannot save a secret, it
says so.

- One credential holds 2,560 bytes, and an OAuth token can be longer. A long value is split over
  entries named `dev.openthrottle.otd/<ref>#<id>.<n>`. Deleting one of them by hand breaks the secret; save
  it again.
- Any program the user runs can read them: Credential Manager has no access rule per program.
- Credential Manager is closed to a program outside the user's own sign-in, such as an `otd` started over SSH
  with a key. `ot doctor` shows the store, and why it does not answer.

## Agents

- **Hermes** is unavailable. It rewrites skills, and only macOS's sandbox keeps it from the user's own.
- **Antigravity** is unavailable. `agy -p` is reported to print nothing and never end on Windows, last
  on version 1.4.10 ([issue 318](https://github.com/google-antigravity/antigravity-cli/issues/318)). To
  lift this, see a run on Windows end, then take `unavailable` and the three version methods out of
  `crates/agents/src/antigravity/mod.rs`.

## Tests that do not run on Windows

Every test that is left out there is in this list; `xtask`'s own tests compare it with the sources. Not in
it: the tests inside code that only macOS or Linux has, and those that run on no system unless asked
(a real agent, a real device). Two tests in `crates/platform` need a second user account, which the CI
job makes.

The tests need the full Git for Windows (not MinGit); a few also use `python3` and `jq`.

| Test | Where | Why |
| --- | --- | --- |
| `daemon::tests`, `cli_tools::tests`, `uninstall::tests` | `applications/cli` | Links to `ot` and `ot-mcp`. **Open:** the `.cmd` files that stand for them on Windows are written and removed by code no test covers |
| `triage` | `applications/cli` | `ot` becomes the agent's process, stood in for by shell scripts on a Unix PATH. **Open:** `ot triage --agent` has not been tried on Windows |
| `words_that_are_not_text_are_told_apart_too` | `applications/cli` | Arguments that are any bytes, which Windows does not have |
| `a_signal_reaches_the_steps_command` | `applications/cli` | Signals |
| `the_webhook_example_runs_as_the_docs_have_it` | `applications/cli` | Runs `python3`, which a Windows installation of Python calls `python` |
| `the_issue_example_runs_as_the_docs_have_it` | `applications/cli` | Runs `python3`, which a Windows installation of Python calls `python` |
| `a_regular_file_at_the_socket_path_is_not_deleted`, `shutdown_leaves_a_socket_another_daemon_bound`, `socket_path` | `applications/daemon` | The socket is a file only on Unix; on Windows the path names a pipe |
| `sigterm_stops_it_cleanly_for_launchd`, `sigterm_stops_it_and_its_open_shell`, `sigterm_stops_it_mid_run_with_a_subscribed_phone_connected` | `applications/daemon` | No `SIGTERM`; stopping `otd` as Windows does is tested in `windows::` |
| `resolve_path_takes_the_login_shells_path_and_reports_it`, `resolve_path_falls_back_to_the_static_path_without_a_usable_shell`, `the_socket_answers_while_a_slow_login_shell_is_still_running` | `applications/daemon` | A login shell's PATH |
| `the_socket_is_owner_only_and_the_tls_key_is_private`, `a_data_folder_the_daemon_creates_is_private`, `the_default_data_folder_is_private_under_a_loose_umask`, `a_shared_custom_data_folder_is_left_alone_with_the_command_to_fix_it` | `applications/daemon` | File modes; the access lists are tested in `windows::` |
| `terminal_pages` | `applications/daemon` | As `terminal_pages::tests` |
| `secrets_end_to_end` | `applications/daemon` | The fake `op` is a shell script, and only `op.exe` is started on Windows. **Open:** reading a 1Password reference has not been tried there |
| `children_are_sorted_flagged_and_directories_only` | `applications/daemon` | Makes symbolic links |
| `a_killed_child_is_reported_by_its_signal` | `applications/daemon` | Signals |
| `an_agent_cli_runs_nicer_than_its_runner`, `priority::tests` | `crates/agents` | `nice` and Linux's out-of-memory score. Agents run at normal priority on Windows |
| `a_scripted_cli_is_recorded_and_sanitized`, `a_prompting_turn_records_its_stdin_answers_in_order_and_sanitized`, `a_scripted_codex_is_recorded_resumed_by_its_own_thread_and_sanitized`, `a_scripted_agy_is_recorded_with_its_gemini_home_and_account_scrubbed` | `crates/agents` | Recording an agent's stream is a developer's tool, made for macOS: it interrupts the agent with a signal and scrubs Unix paths |
| `accept_edits_confines_edits_to_the_runs_folders` | `crates/agents` | Uses symbolic links and Unix paths. **Open:** Pi's edit guard has not been tried with Windows paths |
| `an_alias_is_found_when_the_primary_name_is_missing`, `the_primary_name_wins_over_an_alias`, `an_earlier_alias_wins_and_the_path_comes_before_well_known_dirs` | `crates/agents` | Programs marked by the execute bit. Finding one by its ending is tested in `crates/platform` |
| `a_run_is_never_started_without_the_sandbox`, `a_thread_has_the_users_login_and_not_the_rest`, `the_copy_of_the_keys_ends_with_the_run`, `a_forgotten_session_takes_its_home_and_leaves_the_users`, `the_skills_of_the_run_are_guarded_wherever_they_are`, `the_sandbox_keeps_the_skills_as_they_are`, `a_turn_stops_the_gateway_it_started` | `crates/agents` | Hermes does not run on Windows |
| `the_store_is_found_under_a_path_root_or_the_data_home` | `crates/agents` | Goose's Unix folders; Windows' has a test of its own |
| `the_shell_line_means_each_word_literally_but_for_its_references` | `crates/agents` | The `sh` line that gives Goose's MCP servers their secrets |
| `one_password::tests`, `op_is_looked_up_on_the_path_agents_get`, `a_reference_reaches_the_run_resolved_and_a_listing_never_asks`, `showing_the_set_refreshes_no_client_whose_secret_is_a_reference` | `crates/agents` | The fake `op`, as `secrets_end_to_end` |
| `well_known_dirs_expand_home_and_skip_it_when_missing` | `crates/api` | Folders such as `/opt/homebrew/bin` |
| `the_file_is_private_from_the_moment_it_exists` | `crates/chat` | File modes. A secret's file takes the access list of its folder |
| `a_credentials_file_other_users_can_read_is_refused` | `crates/app-core` | File modes |
| `a_browser_from_before_the_daemon_holds_the_profile_through_its_lock` | `crates/browser` | Chromium's `SingletonLock` link, which it does not make on Windows |
| `remote::tests` | `crates/devices` | The machine at the other end, which is a Unix one, is played by this one |
| `paths_are_tidied_and_must_be_absolute` | `crates/domain` | Paths without a drive; those with one have a test of their own |
| `the_terminal_shell_is_global_only_and_an_executable` | `crates/domain` | Names `/bin/sh` and uses the execute bit |
| `does_not_follow_symlinks` | `crates/file-index` | Making a symbolic link needs rights on Windows |
| `push_hooks::tests` | `crates/git` | A hook counts only with its execute bit, which Windows does not have |
| `a_symlink_that_leaves_the_checkout_is_refused_but_one_inside_is_read`, `a_link_out_of_the_checkout_is_refused` | `crates/git` | Makes symbolic links |
| `a_mode_only_change_has_no_hunks` | `crates/git` | File modes |
| `a_timeout_kills_the_whole_process_group` | `crates/git`, `crates/service` | Process groups; ending a tree is tested in `crates/platform` |
| `dot_dot_is_taken_away`, `symbolic_links_are_followed_before_dot_dot`, `symbolic_links_are_resolved_before_a_path_is_judged` | `crates/guard` | Windows takes `..` away before it follows a link, and has a test of its own |
| `a_symlinked_target_is_neither_followed_nor_removed`, `a_symlink_is_followed_only_inside_the_worktree` | `crates/loop` | Makes symbolic links |
| `a_token_kept_in_1password_signs_in`, `a_key_kept_in_1password_is_sent` | `crates/loop`, `crates/issues`, `crates/textgen` | The fake `op`, as `secrets_end_to_end` |
| `a_gate_command_runs_nicer_than_its_runner` | `crates/loop` | `nice` |
| `files::tests` | `crates/platform` | Windows has no file modes. Its access lists have tests of their own (`windows::tests`) |
| `process::tests` | `crates/platform` | Signals and process groups. Ending a tree has tests for both systems (`tree_tests`) |
| `a_program_is_started_as_it_is_named` | `crates/platform` | On Windows a name is looked up with its endings, which has tests of its own |
| `path_env::tests` | `crates/service` | Asking a login shell for the PATH, which Windows has in its registry |
| `terminal_pages::tests` | `crates/service` | No `BROWSER` launcher in a terminal on Windows, so a page a command opens goes to the user's own browser |
| `one_password`, `secret_requests::tests`, `a_reference_given_to_a_thread_is_resolved_by_otd` | `crates/service` | The fake `op`, as `secrets_end_to_end` |
| `terminals_stop` | `crates/service` | No `SIGTERM`, so there is no time of grace to test |
| `refuses_parent_paths_and_symlinks_out_of_the_folder`, `a_symlink_in_one_copy_is_not_called_missing`, `refuses_a_file_outside_the_copies`, `file_paths_that_leave_the_checkout_are_refused` | `crates/service` | Makes symbolic links |
| `a_key_others_can_read_is_tightened` | `crates/service` | File modes |
| `the_socket_folder_is_private` | `crates/ssh` | File modes |
| `the_snapshot_follows_the_screen_not_the_output`, `a_reader_that_fell_a_little_behind_gets_the_raw_bytes_it_missed` | `crates/terminal` | A Windows console prints its own redrawing of the output, not the program's bytes |
| `stop_escalates_to_sigkill_after_the_grace`, `request_stop_returns_before_a_trapped_term_ends_and_kills_after_the_grace` | `crates/terminal` | No `SIGTERM`: a stop ends the program at once |
| `process_name_is_the_programs_name_for_a_login_shell` | `crates/terminal` | The `-zsh` name of a login shell |
| `install_script` | `xtask` | The install script for macOS and Linux |
| `the_bundle_names_the_macos_its_binaries_need`, `the_ios_bundle_declares_one_scene`, `the_bundles_declare_thread_links_and_the_mac_web_links`, `the_checksum_names_the_file_without_its_folder`, `a_helper_must_report_the_release_version` | `xtask` | Packages for macOS, Linux and iOS |
| `staged_files_are_counted_and_links_not_followed`, `a_dmg_of_the_given_size_holds_the_app` | `xtask` | The DMG for macOS, and a symbolic link |
| `an_incremental_dir_goes_with_its_unit`, `counts_a_hard_linked_file_once` | `xtask` | The sweep tells hard links by their inode. On Windows it cannot, and leaves those folders |
| `post_merge_removes_a_dangling_link`, `post_checkout_syncs_on_a_branch_checkout_only`, `a_failing_sync_does_not_fail_the_hook` | `xtask` | The Git hooks are tried on dangling symbolic links |
