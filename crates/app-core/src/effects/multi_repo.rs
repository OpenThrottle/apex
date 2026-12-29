//! Performing the effects of project folders, per-repository changes, rewind and a repository's
//! worktree commands (OT plan a2a61f62).

use ot_client::domain::{ChatId, ProjectId};

use super::Out;
use crate::app::Event;
use crate::chat_changes::{self, GroupAction};
use crate::chat_files;
use crate::client::{AppClient, ClientFailure, Fallible};
use crate::conversation;
use crate::effect::Effect;
use crate::loop_validation::{self, Write};
use crate::project_folders::{self, Added, Imported};
use crate::projects;
use crate::repository_browser;
use crate::rewind;
use crate::settings;
use crate::thread_repositories;
use crate::worktree_settings as worktrees;

fn folders(event: project_folders::Event) -> Event {
    Event::ProjectDetail(projects::Event::Folders(event))
}

fn changes(chat_id: ChatId, event: chat_changes::Event) -> Event {
    Event::Conversation(conversation::Event::Changes {
        chat_id: Some(chat_id),
        event,
    })
}

fn rewinding(chat_id: ChatId, event: rewind::Event) -> Event {
    Event::Conversation(conversation::Event::Rewind {
        chat_id: Some(chat_id),
        event,
    })
}

fn thread(chat_id: ChatId, event: thread_repositories::Event) -> Event {
    Event::Conversation(conversation::Event::ThreadRepositories {
        chat_id: Some(chat_id),
        event,
    })
}

fn loop_validation(event: loop_validation::Event) -> Event {
    Event::LoopValidation(event)
}

fn worktree(event: worktrees::Event) -> Event {
    Event::Settings(settings::Event::Worktrees(event))
}

/// How many repositories `project_id` holds now, when the list can be read.
async fn repository_count<C: AppClient>(client: &C, project_id: ProjectId) -> Option<u32> {
    let projects = client.project_list(true).await.ok()?;
    projects
        .iter()
        .find(|p| p.project.id == project_id)
        .map(|p| u32::try_from(p.repository_ids.len()).unwrap_or(u32::MAX))
}

/// Report a call's failure unless the connection is the problem, which the app handles.
fn settle<T>(out: &Out, result: Fallible<T>) -> Result<T, ClientFailure> {
    if let Err(failure) = &result {
        out.failed(failure);
    }
    result
}

/// Perform one of the multi-repository effects that needs a client.
#[allow(clippy::too_many_lines)]
pub(super) async fn perform<C: AppClient>(client: &C, effect: Effect, out: &Out) {
    match effect {
        Effect::LoadProjectFolders { project_id } => {
            let (listed, checkouts) = tokio::join!(
                client.project_list_folders(project_id),
                client.checkout_list(None)
            );
            let event = match listed.and_then(|f| checkouts.map(|c| (f, c))) {
                Ok((folder_list, checkouts)) => project_folders::Event::Loaded {
                    project_id,
                    folders: folder_list,
                    checkouts,
                },
                Err(failure) => {
                    out.failed(&failure);
                    project_folders::Event::LoadFailed {
                        project_id,
                        failure,
                    }
                }
            };
            out.send(folders(event));
        }
        Effect::AddProjectFolder { project_id, path } => {
            let before = repository_count(client, project_id).await;
            let outcome = settle(
                out,
                client.project_add_folder(project_id, path.clone()).await,
            );
            let after = repository_count(client, project_id).await;
            out.send(folders(project_folders::Event::Added {
                project_id,
                path,
                outcome: outcome.map(|folder| Added {
                    folder,
                    repositories_before: before.unwrap_or(0),
                    repositories_after: after.or(before).unwrap_or(0),
                }),
            }));
        }
        Effect::ImportProjectWorkspace { project_id, path } => {
            let before = repository_count(client, project_id).await;
            let outcome = settle(
                out,
                client
                    .project_import_workspace(project_id, path.clone())
                    .await,
            );
            let after = repository_count(client, project_id).await;
            out.send(folders(project_folders::Event::Imported {
                project_id,
                path,
                outcome: outcome.map(|import| Imported {
                    import,
                    repositories_before: before.unwrap_or(0),
                    repositories_after: after.or(before).unwrap_or(0),
                }),
            }));
        }
        Effect::RemoveProjectFolder {
            project_id,
            folder_id,
            path,
        } => {
            let outcome = settle(
                out,
                client.project_remove_folder(project_id, folder_id).await,
            );
            out.send(folders(project_folders::Event::Removed {
                project_id,
                folder_id,
                path,
                outcome,
            }));
        }
        Effect::RescanProjectFolders { project_id } => {
            let outcome = settle(out, client.project_rescan_folders(project_id).await);
            out.send(folders(project_folders::Event::Rescanned {
                project_id,
                outcome,
            }));
        }
        Effect::LoadChatChanges {
            chat_id,
            base,
            ignore_whitespace,
            generation,
        } => {
            let outcome = settle(
                out,
                client
                    .chat_changes(chat_id, Some(base), ignore_whitespace)
                    .await,
            );
            out.send(changes(
                chat_id,
                chat_changes::Event::Loaded {
                    generation,
                    outcome,
                },
            ));
        }
        Effect::LoadChatFileList {
            chat_id,
            checkout_id,
            dir,
            show_ignored,
            generation,
        } => {
            let outcome = settle(
                out,
                client
                    .chat_files_list(
                        chat_id,
                        checkout_id,
                        Some(dir.clone()).filter(|d| !d.is_empty()),
                        show_ignored,
                    )
                    .await,
            );
            out.send(changes(
                chat_id,
                chat_changes::Event::Files(chat_files::Event::Listed {
                    generation,
                    checkout_id,
                    dir,
                    outcome,
                }),
            ));
        }
        Effect::ReadChatFile {
            chat_id,
            checkout_id,
            path,
            generation,
        } => {
            let outcome = settle(
                out,
                client.chat_files_read(chat_id, checkout_id, path).await,
            );
            out.send(changes(
                chat_id,
                chat_changes::Event::Files(chat_files::Event::Read {
                    generation,
                    outcome,
                }),
            ));
        }
        Effect::WriteChatFile {
            chat_id,
            checkout_id,
            path,
            text,
            fingerprint,
            overwrite,
            generation,
        } => {
            let outcome = settle(
                out,
                client
                    .chat_files_write(chat_id, checkout_id, path, text, fingerprint, overwrite)
                    .await,
            );
            out.send(changes(
                chat_id,
                chat_changes::Event::Files(chat_files::Event::Written {
                    generation,
                    outcome,
                }),
            ));
        }
        Effect::LoadChatCommits {
            chat_id,
            checkout_id,
            generation,
        } => {
            let outcome = settle(out, client.chat_commits(chat_id, checkout_id).await);
            out.send(changes(
                chat_id,
                chat_changes::Event::CommitsLoaded {
                    generation,
                    outcome,
                },
            ));
        }
        Effect::LoadChatCommit {
            chat_id,
            checkout_id,
            sha,
            ignore_whitespace,
            generation,
        } => {
            let outcome = settle(
                out,
                client
                    .chat_commit_changes(chat_id, checkout_id, sha.clone(), ignore_whitespace)
                    .await,
            );
            out.send(changes(
                chat_id,
                chat_changes::Event::CommitLoaded {
                    generation,
                    sha,
                    outcome,
                },
            ));
        }
        Effect::MarkChatFile {
            chat_id,
            checkout_id,
            path,
            fingerprint,
        } => {
            let outcome = settle(
                out,
                client
                    .chat_mark_file(chat_id, checkout_id, path, fingerprint)
                    .await,
            );
            out.send(changes(chat_id, chat_changes::Event::MarkDone { outcome }));
        }
        Effect::UnmarkChatFile {
            chat_id,
            checkout_id,
            path,
        } => {
            let outcome = settle(
                out,
                client.chat_unmark_file(chat_id, checkout_id, path).await,
            );
            out.send(changes(chat_id, chat_changes::Event::MarkDone { outcome }));
        }
        Effect::CommitChat {
            chat_id,
            checkout_id,
            message,
        } => {
            let outcome = settle(out, client.chat_commit(chat_id, checkout_id, message).await);
            out.send(changes(
                chat_id,
                chat_changes::Event::ActionDone {
                    checkout_id,
                    action: GroupAction::Commit,
                    outcome,
                },
            ));
        }
        Effect::PushChat {
            chat_id,
            checkout_id,
            confirm_hooks,
        } => {
            let outcome = settle(
                out,
                client.chat_push(chat_id, checkout_id, confirm_hooks).await,
            );
            out.send(changes(
                chat_id,
                chat_changes::Event::ActionDone {
                    checkout_id,
                    action: GroupAction::Push,
                    outcome,
                },
            ));
        }
        Effect::OpenChatPullRequest {
            chat_id,
            checkout_id,
            draft,
            confirm_hooks,
        } => {
            let outcome = settle(
                out,
                client
                    .chat_open_pull_request(chat_id, checkout_id, draft, confirm_hooks)
                    .await,
            );
            out.send(changes(
                chat_id,
                chat_changes::Event::ActionDone {
                    checkout_id,
                    action: GroupAction::PullRequest,
                    outcome,
                },
            ));
        }
        Effect::ShipChat {
            chat_id,
            messages,
            draft,
            confirm_hooks,
        } => {
            let outcome = settle(
                out,
                client
                    .chat_ship_all(
                        chat_id,
                        Some(messages).filter(|m| !m.is_empty()),
                        draft,
                        confirm_hooks,
                    )
                    .await,
            );
            out.send(changes(chat_id, chat_changes::Event::ShipDone { outcome }));
        }
        Effect::AddChatRepositories {
            chat_id,
            repository_ids,
            base,
        } => {
            let outcome = settle(
                out,
                client
                    .chat_add_repositories(chat_id, repository_ids.clone(), base)
                    .await,
            );
            out.send(thread(
                chat_id,
                thread_repositories::Event::Added {
                    requested: repository_ids,
                    outcome,
                },
            ));
        }
        Effect::RemovePendingChatRepository {
            chat_id,
            repository_id,
        } => {
            let outcome = settle(
                out,
                client
                    .chat_remove_pending_repository(chat_id, repository_id)
                    .await,
            );
            out.send(thread(
                chat_id,
                thread_repositories::Event::PendingRemoved {
                    repository_id,
                    outcome,
                },
            ));
        }
        Effect::PreviewRewind { chat_id, turn_id } => {
            let outcome = settle(out, client.chat_rewind_preview(chat_id, turn_id).await);
            out.send(rewinding(
                chat_id,
                rewind::Event::Previewed { turn_id, outcome },
            ));
        }
        Effect::RewindChat {
            chat_id,
            turn_id,
            confirm,
        } => {
            let outcome = settle(out, client.chat_rewind(chat_id, turn_id, confirm).await);
            out.send(rewinding(chat_id, rewind::Event::Done { turn_id, outcome }));
        }
        Effect::LoadRepositoryBrowser { repository_id } => {
            let loaded = async {
                Ok(repository_browser::Loaded {
                    sites: client.browser_sites(repository_id).await?,
                    status: client.browser_status().await?,
                })
            }
            .await;
            let event = match loaded {
                Ok(loaded) => repository_browser::Event::Loaded(Box::new(loaded)),
                Err(failure) => {
                    out.failed(&failure);
                    repository_browser::Event::LoadFailed {
                        repository_id,
                        failure,
                    }
                }
            };
            out.send(Event::RepositoryBrowser(event));
        }
        Effect::ApproveBrowserSites {
            repository_id,
            hash,
        } => {
            let outcome = settle(out, client.browser_approve_sites(repository_id, hash).await);
            out.send(Event::RepositoryBrowser(
                repository_browser::Event::Written {
                    repository_id,
                    write: repository_browser::Write::Approve,
                    outcome,
                },
            ));
        }
        Effect::RevokeBrowserSites { repository_id } => {
            let outcome = settle(out, client.browser_revoke_sites(repository_id).await);
            out.send(Event::RepositoryBrowser(
                repository_browser::Event::Written {
                    repository_id,
                    write: repository_browser::Write::Revoke,
                    outcome,
                },
            ));
        }
        Effect::LoadLoopCommands { repository_id } => {
            let event = match client.loop_commands(repository_id).await {
                Ok(commands) => loop_validation::Event::Loaded { commands },
                Err(failure) => {
                    out.failed(&failure);
                    loop_validation::Event::LoadFailed {
                        repository_id,
                        failure,
                    }
                }
            };
            out.send(loop_validation(event));
        }
        Effect::SetLoopCommands {
            repository_id,
            setting,
        } => {
            let outcome = settle(out, client.loop_commands_set(repository_id, setting).await);
            out.send(loop_validation(loop_validation::Event::Written {
                repository_id,
                write: Write::Setting,
                outcome,
            }));
        }
        Effect::ApproveLoopCommands {
            repository_id,
            list,
            hash,
        } => {
            let outcome = settle(
                out,
                client
                    .loop_commands_approve(repository_id, list, hash)
                    .await,
            );
            out.send(loop_validation(loop_validation::Event::Written {
                repository_id,
                write: Write::Approve(list),
                outcome,
            }));
        }
        Effect::WithdrawLoopCommands {
            repository_id,
            list,
        } => {
            let outcome = settle(
                out,
                client.loop_commands_withdraw(repository_id, list).await,
            );
            out.send(loop_validation(loop_validation::Event::Written {
                repository_id,
                write: Write::Withdraw(list),
                outcome,
            }));
        }
        Effect::ApproveLoopVerify {
            repository_id,
            hash,
        } => {
            let outcome = settle(
                out,
                client
                    .loop_commands_approve_verify(repository_id, hash)
                    .await,
            );
            out.send(loop_validation(loop_validation::Event::Written {
                repository_id,
                write: Write::ApproveVerify,
                outcome,
            }));
        }
        Effect::WithdrawLoopVerify { repository_id } => {
            let outcome = settle(
                out,
                client.loop_commands_withdraw_verify(repository_id).await,
            );
            out.send(loop_validation(loop_validation::Event::Written {
                repository_id,
                write: Write::WithdrawVerify,
                outcome,
            }));
        }
        Effect::LoadWorktreeCommands { repository_id } => {
            let event = match client.worktree_commands(repository_id).await {
                Ok(commands) => worktrees::Event::CommandsLoaded { commands },
                Err(failure) => {
                    out.failed(&failure);
                    worktrees::Event::CommandsFailed {
                        repository_id,
                        failure,
                    }
                }
            };
            out.send(worktree(event));
        }
        Effect::ApproveWorktreeCommand {
            repository_id,
            kind,
            hash,
        } => {
            let outcome = settle(
                out,
                client
                    .worktree_approve_command(repository_id, kind, hash)
                    .await,
            );
            out.send(worktree(worktrees::Event::CommandWritten {
                repository_id,
                kind,
                approve: true,
                outcome,
            }));
        }
        Effect::RevokeWorktreeCommand {
            repository_id,
            kind,
        } => {
            let outcome = settle(
                out,
                client.worktree_revoke_command(repository_id, kind).await,
            );
            out.send(worktree(worktrees::Event::CommandWritten {
                repository_id,
                kind,
                approve: false,
                outcome,
            }));
        }
        _ => {}
    }
}
