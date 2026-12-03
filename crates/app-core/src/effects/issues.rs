//! Performing the effects of the Issues browser and Settings > Issues (OT plan 01a2344c).

use ot_client::domain::SettingsScope;

use super::Out;
use crate::app::Event;
use crate::client::{AppClient, Fallible};
use crate::effect::Effect;
use crate::issue_settings;
use crate::issues;
use crate::settings;
use crate::{composer, conversation};

fn browser(out: &Out, event: issues::Event) {
    out.send(Event::Issues(event));
}

fn page(out: &Out, event: issue_settings::Event) {
    out.send(Event::Settings(settings::Event::Issues(event)));
}

/// Report a failure to the connection when the daemon is the problem, and pass the result on.
fn settle<T>(out: &Out, result: Fallible<T>) -> Fallible<T> {
    if let Err(failure) = &result {
        out.failed(failure);
    }
    result
}

const fn repository_of(scope: SettingsScope) -> Option<ot_client::domain::RepositoryId> {
    match scope {
        SettingsScope::Global => None,
        SettingsScope::Repository(id) => Some(id),
    }
}

/// Perform one of the issues effects that needs a client.
pub(super) async fn perform<C: AppClient>(client: &C, effect: Effect, out: &Out) {
    match effect {
        Effect::LoadIssues {
            token,
            repository_id,
            filter,
        } => {
            let result = settle(out, client.issues_list(repository_id, filter).await);
            browser(
                out,
                issues::Event::Listed {
                    token,
                    repository_id,
                    result,
                },
            );
        }
        Effect::LoadIssue {
            token,
            repository_id,
            key,
        } => {
            let result = settle(out, client.issues_get(repository_id, key).await);
            browser(out, issues::Event::IssueLoaded { token, result });
        }
        Effect::LoadIssueTransitions {
            token,
            repository_id,
            key,
        } => {
            let result = settle(out, client.issues_transitions(repository_id, key).await);
            browser(out, issues::Event::TransitionsLoaded { token, result });
        }
        Effect::CommentOnIssue {
            repository_id,
            key,
            body,
        } => {
            let result = settle(
                out,
                client
                    .issues_comment(repository_id, key.clone(), body)
                    .await,
            );
            browser(
                out,
                issues::Event::Commented {
                    repository_id,
                    key,
                    result,
                },
            );
        }
        Effect::TransitionIssue {
            repository_id,
            key,
            transition,
        } => {
            let result = settle(
                out,
                client
                    .issues_transition(repository_id, key.clone(), transition)
                    .await,
            );
            browser(
                out,
                issues::Event::Transitioned {
                    repository_id,
                    key,
                    result,
                },
            );
        }
        Effect::CreateIssue {
            token,
            repository_id,
            issue,
        } => {
            let result = settle(out, client.issues_create(repository_id, issue).await);
            browser(
                out,
                issues::Event::Created {
                    token,
                    repository_id,
                    result,
                },
            );
        }
        Effect::LoadChatIssueLinks { chat_id } => {
            // The chips wait for the next change on a failure; nothing else depends on them.
            if let Ok(links) = settle(out, client.chat_issue_links(chat_id).await) {
                out.send(Event::Conversation(conversation::Event::IssueLinksLoaded {
                    chat_id,
                    links,
                }));
            }
        }
        Effect::LinkChatIssue { chat_id, reference } => {
            match settle(out, client.chat_link_issue(chat_id, reference).await) {
                Ok(links) => {
                    out.send(Event::Composer(composer::Event::IssueLinkFailed {
                        message: None,
                    }));
                    out.send(Event::Conversation(conversation::Event::IssueLinksLoaded {
                        chat_id,
                        links,
                    }));
                }
                Err(failure) => out.send(Event::Composer(composer::Event::IssueLinkFailed {
                    message: failure.display(),
                })),
            }
        }
        Effect::UnlinkChatIssue {
            chat_id,
            repository_id,
            key,
        } => match settle(
            out,
            client.chat_unlink_issue(chat_id, repository_id, key).await,
        ) {
            Ok(links) => out.send(Event::Conversation(conversation::Event::IssueLinksLoaded {
                chat_id,
                links,
            })),
            Err(failure) => out.send(Event::Conversation(conversation::Event::ActionFailed {
                message: failure.display(),
            })),
        },
        Effect::LinkIssueToChat {
            token,
            chat_id,
            key,
        } => {
            let result = settle(out, client.chat_link_issue(chat_id, key).await).map(|_| {
                issues::LinkedChat {
                    chat_id,
                    created: None,
                }
            });
            browser(out, issues::Event::LinkedToChat { token, result });
        }
        Effect::LinkIssueToNewChat {
            token,
            checkout_id,
            key,
        } => {
            let result = match settle(out, client.chat_create(None, vec![checkout_id]).await) {
                Ok(chat) => match settle(out, client.chat_link_issue(chat.id, key).await) {
                    Ok(_) => Ok(issues::LinkedChat {
                        chat_id: chat.id,
                        created: Some(Box::new(chat)),
                    }),
                    Err(failure) => {
                        // Leave no empty chat behind.
                        if let Err(failure) = client.chat_delete(chat.id).await {
                            out.failed(&failure);
                        }
                        Err(failure)
                    }
                },
                Err(failure) => Err(failure),
            };
            browser(out, issues::Event::LinkedToChat { token, result });
        }
        Effect::LoadIssueSettings { scope } => {
            let event = match settle(out, client.issues_status(repository_of(scope)).await) {
                Ok(status) => issue_settings::Event::Loaded {
                    status: Box::new(status),
                },
                Err(failure) => issue_settings::Event::LoadFailed { scope, failure },
            };
            page(out, event);
        }
        Effect::WriteIssueSetting { scope, key, value } => {
            let result = match value {
                Some(value) => client.set_setting(scope, key, value).await,
                None => client.clear_setting(scope, key).await,
            };
            let event = match settle(out, result) {
                Ok(_) => issue_settings::Event::Written { scope },
                Err(failure) => issue_settings::Event::WriteFailed {
                    scope,
                    key,
                    failure,
                },
            };
            page(out, event);
        }
        Effect::SaveIssueCredential { scope, update } => {
            let kind = update.kind;
            let event = match settle(out, client.issues_set_credential(update).await) {
                Ok(status) => issue_settings::Event::CredentialChanged { scope, status },
                Err(failure) => issue_settings::Event::CredentialFailed {
                    scope,
                    kind,
                    failure,
                },
            };
            page(out, event);
        }
        Effect::ClearIssueCredential {
            scope,
            kind,
            site,
            repository_id,
        } => {
            let event = match settle(
                out,
                client
                    .issues_clear_credential(kind, site, repository_id)
                    .await,
            ) {
                Ok(status) => issue_settings::Event::CredentialChanged { scope, status },
                Err(failure) => issue_settings::Event::CredentialFailed {
                    scope,
                    kind,
                    failure,
                },
            };
            page(out, event);
        }
        Effect::LoadLinearTeams { scope } => {
            let result = settle(out, client.issues_linear_teams(repository_of(scope)).await);
            page(out, issue_settings::Event::TeamsLoaded { scope, result });
        }
        Effect::LoadJiraProjects { scope } => {
            let result = settle(out, client.issues_jira_projects(repository_of(scope)).await);
            page(out, issue_settings::Event::ProjectsLoaded { scope, result });
        }
        _ => {}
    }
}
