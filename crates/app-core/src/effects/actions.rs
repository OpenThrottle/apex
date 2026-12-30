//! Performing the effects of project actions and their terminals (plan 69db36ec).

use ot_client::Conflict;
use ot_client::domain::{NewProjectAction, SettingKey, SettingsScope};

use super::Out;
use crate::actions::{self, ActionWrite, ConfigSources, SharedActionWrite};
use crate::app::Event;
use crate::client::{
    AppClient, BrowserTabAnswer, BrowserTabCall, ClientFailure, FailureKind, Fallible,
};
use crate::effect::Effect;
use crate::{settings, terminal, terminal_settings};

fn terminal_settings_event(event: terminal_settings::Event) -> Event {
    Event::Settings(settings::Event::Terminal(event))
}

fn terminal_event(event: terminal::Event) -> Event {
    Event::Terminal(event)
}

/// Report a terminal call's failure unless the connection is the problem, which the app handles.
fn settle<T>(out: &Out, result: Fallible<T>) -> Result<T, ClientFailure> {
    if let Err(failure) = &result {
        out.failed(failure);
    }
    result
}

/// The daemon does not know something a call named. One made from a thread is then made again
/// without it: a thread that was deleted, or is on a linked machine, must not keep a terminal from
/// opening.
fn not_found<T>(result: &Fallible<T>) -> bool {
    result
        .as_ref()
        .is_err_and(|failure| failure.kind == FailureKind::NotFound)
}

/// Perform one of the actions' or terminals' effects that needs a client.
pub(super) async fn perform<C: AppClient>(client: &C, effect: Effect, out: &Out) {
    match effect {
        Effect::LoadProjectActions { repository_id } => {
            let event = match client.actions_list(repository_id).await {
                Ok(actions) => actions::Event::Loaded {
                    repository_id,
                    actions,
                },
                Err(failure) => {
                    out.failed(&failure);
                    actions::Event::LoadFailed {
                        repository_id,
                        failure,
                    }
                }
            };
            out.send(Event::Actions(event));
        }
        Effect::LoadActionSuggestions { repository_id } => {
            let event = match client.actions_suggest(repository_id).await {
                Ok(suggestions) => actions::Event::SuggestionsLoaded {
                    repository_id,
                    suggestions,
                },
                Err(failure) => {
                    out.failed(&failure);
                    actions::Event::SuggestionsFailed {
                        repository_id,
                        failure,
                    }
                }
            };
            out.send(Event::Actions(event));
        }
        Effect::LoadActionCheckouts => {
            let event = match client.checkout_list(None).await {
                Ok(checkouts) => actions::Event::CheckoutsLoaded(checkouts),
                Err(failure) => {
                    out.failed(&failure);
                    actions::Event::CheckoutsFailed(failure)
                }
            };
            out.send(Event::Actions(event));
        }
        Effect::WriteProjectAction {
            repository_id,
            write,
        } => {
            let kind = write.kind();
            let outcome = write_action(client, repository_id, write).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::Actions(actions::Event::Written {
                repository_id,
                kind,
                outcome,
            }));
        }
        Effect::RunProjectAction {
            action_id,
            checkout_id,
            chat_id,
        } => {
            let mut run = client.actions_run(action_id, checkout_id, chat_id).await;
            if chat_id.is_some() && not_found(&run) {
                run = client.actions_run(action_id, checkout_id, None).await;
            }
            let outcome = settle(out, run);
            let unapproved = outcome.as_ref().is_err_and(|failure| {
                matches!(
                    failure.conflict.as_deref(),
                    Some(Conflict::SharedActionNotApproved { .. })
                )
            });
            out.send(if unapproved {
                Event::Actions(actions::Event::RunRefused {
                    action_id,
                    checkout_id,
                    chat_id,
                })
            } else {
                terminal_event(terminal::Event::Ran { chat_id, outcome })
            });
        }
        Effect::LoadProjectConfig { repository_id } => {
            let outcome = settle(out, client.project_config(repository_id).await);
            // Only the notes on what is overridden need these: the block works without them.
            let sources = match (
                client
                    .worktree_settings(SettingsScope::Repository(repository_id))
                    .await,
                client.chat_thread_mode_defaults().await,
            ) {
                (Ok(worktrees), Ok(modes)) => Some(ConfigSources {
                    thread_mode: modes.resolve(&[repository_id]).1,
                    start_from_remote: worktrees.sources.start_from_remote,
                    submodules: worktrees.sources.submodules,
                }),
                _ => None,
            };
            out.send(Event::Actions(actions::Event::ConfigLoaded {
                repository_id,
                outcome,
                sources,
            }));
        }
        Effect::WriteSharedAction {
            repository_id,
            write,
        } => {
            let outcome = match write.clone() {
                SharedActionWrite::Approve { name, hash } => {
                    client
                        .actions_approve_shared(repository_id, name, hash)
                        .await
                }
                SharedActionWrite::Revoke { name } => {
                    client.actions_revoke_shared(repository_id, name).await
                }
                SharedActionWrite::SetHidden { name, hidden } => {
                    client
                        .actions_set_shared_hidden(repository_id, name, hidden)
                        .await
                }
                SharedActionWrite::SetShortcut { name, shortcut } => {
                    client
                        .actions_set_shared_shortcut(repository_id, name, shortcut)
                        .await
                }
            };
            let outcome = settle(out, outcome);
            out.send(Event::Actions(actions::Event::SharedWritten {
                repository_id,
                write,
                outcome,
            }));
        }
        Effect::FindCommandPage { page, asked } => {
            let call = BrowserTabCall::List {
                chat_id: page.chat_id,
            };
            let tabs = match settle(out, client.browser_tab_call(call).await) {
                Ok(BrowserTabAnswer::Tabs(tabs)) => Some(tabs),
                _ => None,
            };
            out.send(Event::CommandPageFound { page, asked, tabs });
        }
        Effect::OpenTerminal {
            checkout_id,
            chat_id,
        } => {
            tracing::debug!(target: "ot_timing", hop = "effect.open.sent");
            let mut opened = client.terminals_open(checkout_id, chat_id).await;
            if chat_id.is_some() && not_found(&opened) {
                opened = client.terminals_open(checkout_id, None).await;
            }
            let outcome = settle(out, opened);
            tracing::debug!(target: "ot_timing", hop = "effect.open.answered");
            out.send(terminal_event(terminal::Event::Opened(outcome)));
        }
        Effect::LoadTerminals => {
            let event = match client.terminals_list().await {
                Ok(list) => terminal::Event::Loaded(list),
                Err(failure) => {
                    out.failed(&failure);
                    terminal::Event::LoadFailed(failure)
                }
            };
            out.send(terminal_event(event));
        }
        Effect::TerminalInput { terminal_id, data } => {
            tracing::debug!(target: "ot_timing", hop = "effect.input.sent");
            let outcome = settle(out, client.terminals_input(terminal_id, data).await);
            tracing::debug!(target: "ot_timing", hop = "effect.input.answered");
            if let Err(failure) = outcome {
                out.send(terminal_event(terminal::Event::WriteFailed(failure)));
            }
        }
        Effect::ResizeTerminal {
            terminal_id,
            rows,
            cols,
        } => {
            if let Err(failure) =
                settle(out, client.terminals_resize(terminal_id, rows, cols).await)
            {
                out.send(terminal_event(terminal::Event::WriteFailed(failure)));
            }
        }
        Effect::ClearTerminal { terminal_id } => {
            // The cleared screen arrives on the output stream, to every client following it.
            if let Err(failure) = settle(out, client.terminals_clear(terminal_id).await) {
                out.send(terminal_event(terminal::Event::WriteFailed(failure)));
            }
        }
        Effect::StopTerminal { terminal_id } => {
            let outcome = settle(out, client.terminals_stop(terminal_id.clone()).await);
            out.send(terminal_event(terminal::Event::Stopped {
                id: terminal_id,
                outcome,
            }));
        }
        Effect::RestartTerminal { terminal_id } => {
            let outcome = settle(out, client.terminals_restart(terminal_id.clone()).await);
            out.send(terminal_event(terminal::Event::Restarted {
                old: terminal_id,
                outcome,
            }));
        }
        Effect::DismissTerminal { terminal_id } => {
            let outcome = settle(out, client.terminals_dismiss(terminal_id.clone()).await);
            out.send(terminal_event(terminal::Event::Dismissed {
                id: terminal_id,
                outcome,
            }));
        }
        Effect::CheckTerminalForeground { terminal_id } => {
            let outcome = settle(out, client.terminals_foreground(terminal_id.clone()).await);
            out.send(terminal_event(terminal::Event::Foreground {
                id: terminal_id,
                outcome,
            }));
        }
        Effect::SearchTerminal {
            terminal_id,
            query,
            case_sensitive,
            generation,
        } => {
            let outcome = settle(
                out,
                client
                    .terminals_search(terminal_id, query, case_sensitive, None)
                    .await,
            );
            out.send(terminal_event(terminal::Event::Searched {
                generation,
                outcome,
            }));
        }
        Effect::LoadTerminalSettings => {
            let shell = client
                .get_setting(SettingsScope::Global, SettingKey::TerminalShell)
                .await;
            let args = match &shell {
                Ok(_) => {
                    client
                        .get_setting(SettingsScope::Global, SettingKey::TerminalShellArgs)
                        .await
                }
                Err(failure) => Err(failure.clone()),
            };
            // Only words for the Shell row: an older daemon, or a failure here, leaves it unnamed.
            let login_shell = match (&shell, &args) {
                (Ok(_), Ok(_)) => client.login_shell().await.ok().flatten(),
                _ => None,
            };
            // An older daemon does not know this one: its row is left out.
            let pages = match (&shell, &args) {
                (Ok(_), Ok(_)) => client
                    .get_setting(SettingsScope::Global, SettingKey::TerminalOpenPagesIn)
                    .await
                    .ok(),
                _ => None,
            };
            let event = match (settle(out, shell), args) {
                (Ok(shell), Ok(args)) => terminal_settings::Event::Loaded {
                    shell,
                    args,
                    login_shell,
                    pages,
                },
                (Err(failure), _) => terminal_settings::Event::LoadFailed(failure),
                (Ok(_), Err(failure)) => {
                    out.failed(&failure);
                    terminal_settings::Event::LoadFailed(failure)
                }
            };
            out.send(terminal_settings_event(event));
        }
        Effect::WriteTerminalSetting { key, value } => {
            let result = match value {
                Some(value) => client.set_setting(SettingsScope::Global, key, value).await,
                None => client.clear_setting(SettingsScope::Global, key).await,
            };
            let event = match settle(out, result) {
                Ok(entry) => terminal_settings::Event::Written(entry),
                Err(failure) => terminal_settings::Event::WriteFailed { key, failure },
            };
            out.send(terminal_settings_event(event));
        }
        // The driver follows the streams itself.
        _ => {}
    }
}

/// Write, then answer the repository's list as it stands.
async fn write_action<C: AppClient>(
    client: &C,
    repository_id: ot_client::domain::RepositoryId,
    write: ActionWrite,
) -> Fallible<Vec<ot_client::domain::ProjectAction>> {
    match write {
        ActionWrite::Create {
            name,
            command,
            shortcut,
            options,
        } => {
            client
                .actions_create(NewProjectAction {
                    repository_id,
                    name,
                    command,
                    shortcut,
                    run_on_settle: options.run_on_settle,
                    stop_on_settle: options.stop_on_settle,
                    preview_url: options.preview_url,
                    open_preview: options.open_preview,
                })
                .await?;
        }
        ActionWrite::Update { id, patch } => {
            client.actions_update(id, patch).await?;
        }
        ActionWrite::Delete(id) => client.actions_delete(id).await?,
        ActionWrite::Reorder(ids) => return client.actions_reorder(repository_id, ids).await,
    }
    client.actions_list(repository_id).await
}
