//! Performing the effects of the Issues browser and Settings > Issues (OT plan 01a2344c).

use ot_client::domain::{ChatId, CheckoutId, SettingsScope};

use super::Out;
use crate::app::Event;
use crate::client::{AppClient, ClientFailure, FailureKind, Fallible};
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
        // A project has no tracker login of its own: its lists are read with the account's.
        SettingsScope::Global | SettingsScope::Project(_) => None,
        SettingsScope::Repository(id) => Some(id),
    }
}

/// Create the plan, then link the issue to it; a plan whose link fails is deleted, so no plan
/// is left behind that does not name its issue.
async fn create_plan_from_issue<C: AppClient>(
    client: &C,
    out: &Out,
    plan: ot_client::domain::NewPlan,
    key: String,
) -> Fallible<ot_client::domain::PlanId> {
    let plan = settle(out, client.plan_create(plan).await)?;
    match settle(out, client.plan_link_issue(plan.id, key).await) {
        Ok(_) => Ok(plan.id),
        Err(failure) => {
            if let Err(failure) = client.plan_delete(plan.id).await {
                out.failed(&failure);
            }
            Err(failure)
        }
    }
}

/// Make `write` on the issue `key`.
async fn write_issue<C: AppClient>(
    client: &C,
    repository_id: ot_client::domain::RepositoryId,
    key: &str,
    write: &issues::IssueWrite,
) -> Fallible<issues::IssueWritten> {
    use issues::{IssueWrite, IssueWritten};
    let key = key.to_owned();
    Ok(match write {
        IssueWrite::Edit { title, body } => IssueWritten::Issue(Box::new(
            client
                .issues_update(repository_id, key, title.clone(), body.clone())
                .await?,
        )),
        IssueWrite::Pin => {
            IssueWritten::Issue(Box::new(client.issues_pin(repository_id, key).await?))
        }
        IssueWrite::Unpin => {
            IssueWritten::Issue(Box::new(client.issues_unpin(repository_id, key).await?))
        }
        IssueWrite::Delete => {
            client.issues_delete(repository_id, key).await?;
            IssueWritten::Deleted
        }
        IssueWrite::EditComment { comment_id, body } => IssueWritten::Comment(
            client
                .issues_update_comment(repository_id, key, comment_id.clone(), body.clone())
                .await?,
        ),
        IssueWrite::HideComment { comment_id, reason } => IssueWritten::Comment(
            client
                .issues_hide_comment(repository_id, key, comment_id.clone(), *reason)
                .await?,
        ),
        IssueWrite::UnhideComment { comment_id } => IssueWritten::Comment(
            client
                .issues_unhide_comment(repository_id, key, comment_id.clone())
                .await?,
        ),
        IssueWrite::DeleteComment { comment_id } => {
            client
                .issues_delete_comment(repository_id, key, comment_id.clone())
                .await?;
            IssueWritten::Deleted
        }
        IssueWrite::SetAssignees { assignees } => IssueWritten::Issue(Box::new(
            client
                .issues_set_assignees(repository_id, key, assignees.clone())
                .await?,
        )),
        IssueWrite::SetLabels { labels } => IssueWritten::Issue(Box::new(
            client
                .issues_set_labels(repository_id, key, labels.clone())
                .await?,
        )),
        IssueWrite::SetType { type_id } => IssueWritten::Issue(Box::new(
            client
                .issues_set_type(repository_id, key, type_id.clone())
                .await?,
        )),
        IssueWrite::SetMilestone { milestone_id } => IssueWritten::Issue(Box::new(
            client
                .issues_set_milestone(repository_id, key, milestone_id.clone())
                .await?,
        )),
        IssueWrite::SetPriority { priority_id } => IssueWritten::Issue(Box::new(
            client
                .issues_set_priority(repository_id, key, priority_id.clone())
                .await?,
        )),
    })
}

/// Read one kind of picker candidates.
async fn load_candidates<C: AppClient>(
    client: &C,
    repository_id: ot_client::domain::RepositoryId,
    kind: issues::IssueCandidateKind,
    refresh: bool,
) -> Fallible<issues::IssueCandidates> {
    use issues::{IssueCandidateKind, IssueCandidates};
    Ok(match kind {
        IssueCandidateKind::Labels => {
            IssueCandidates::Labels(client.issues_labels(repository_id, refresh).await?)
        }
        IssueCandidateKind::Users => IssueCandidates::Users(
            client
                .issues_assignable_users(repository_id, refresh)
                .await?,
        ),
        IssueCandidateKind::Milestones => {
            IssueCandidates::Milestones(client.issues_milestones(repository_id, refresh).await?)
        }
        IssueCandidateKind::Types => {
            IssueCandidates::Types(client.issues_types(repository_id, refresh).await?)
        }
        IssueCandidateKind::Priorities => {
            IssueCandidates::Priorities(client.issues_priorities(repository_id, refresh).await?)
        }
    })
}

/// Message the agent about an issue: the most recent linked thread, or a new one made for it.
async fn ask_agent<C: AppClient>(
    client: &C,
    out: &Out,
    chat_id: Option<ChatId>,
    checkout_id: Option<CheckoutId>,
    key: String,
    prompt: String,
) -> Fallible<issues::LinkedChat> {
    if let Some(chat_id) = chat_id {
        settle(
            out,
            client
                .chat_send(Some(chat_id), prompt, None, None, Vec::new())
                .await,
        )?;
        return Ok(issues::LinkedChat {
            chat_id,
            created: None,
        });
    }
    let Some(checkout_id) = checkout_id else {
        return Err(ClientFailure::new(
            FailureKind::Invalid,
            "this repository has no primary checkout to start a thread in",
        ));
    };
    let chat = settle(out, client.chat_create(None, vec![checkout_id]).await)?;
    // The issue goes to the agent with the first turn; a chat that cannot be set up is not left
    // behind empty.
    let sent = async {
        client.chat_link_issue(chat.id, key).await?;
        client
            .chat_send(Some(chat.id), prompt, None, None, Vec::new())
            .await
    }
    .await;
    match settle(out, sent) {
        Ok(sent) => Ok(issues::LinkedChat {
            chat_id: sent.chat.id,
            created: Some(Box::new(sent.chat)),
        }),
        Err(failure) => {
            if let Err(failure) = client.chat_delete(chat.id).await {
                out.failed(&failure);
            }
            Err(failure)
        }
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
        Effect::LoadIssueCounts {
            token,
            repository_id,
        } => {
            // Counts are an extra: a failure is not shown, and not the connection's business.
            let result = client.issues_counts(repository_id).await;
            browser(
                out,
                issues::Event::CountsLoaded {
                    token,
                    repository_id,
                    result,
                },
            );
        }
        Effect::LoadIssueLinkedWork {
            token,
            repository_id,
            keys,
        } => {
            let result = client.issues_linked_work(repository_id, keys).await;
            browser(
                out,
                issues::Event::LinkedWorkLoaded {
                    token,
                    repository_id,
                    result,
                },
            );
        }
        Effect::LoadNewThreadIssues {
            token,
            repository_id,
            limit,
        } => {
            let filter = ot_client::domain::IssueFilter {
                limit,
                ..ot_client::domain::IssueFilter::default()
            };
            // A tracker that is not set up is not an error here: the card is just absent.
            let result = client
                .issues_list(repository_id, filter)
                .await
                .map(|list| list.issues);
            out.send(Event::NewThreadIssues {
                token,
                repository_id,
                result,
            });
        }
        Effect::LoadIssue {
            token,
            repository_id,
            key,
        } => {
            let result = settle(
                out,
                client.issues_get(repository_id, key).await.map(Box::new),
            );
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
            reason,
            duplicate_of,
        } => {
            let result = settle(
                out,
                client
                    .issues_transition(repository_id, key.clone(), transition, reason, duplicate_of)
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
        Effect::LoadIssueCandidates {
            repository_id,
            kind,
            refresh,
        } => {
            let result = settle(
                out,
                load_candidates(client, repository_id, kind, refresh).await,
            );
            browser(
                out,
                issues::Event::CandidatesLoaded {
                    repository_id,
                    kind,
                    refresh,
                    result,
                },
            );
        }
        Effect::FileFeedback { token, feedback } => {
            let result = settle(out, client.feedback_file(feedback).await);
            out.send(Event::Feedback(crate::feedback::FeedbackEvent::Filed {
                token,
                result,
            }));
        }
        Effect::PrepareTriage {
            token,
            title,
            body,
            driver,
        } => {
            let result = settle(out, client.triage_prepare(title, body, driver).await);
            out.send(Event::Feedback(crate::feedback::FeedbackEvent::Triaged {
                token,
                result: result.map(Box::new),
            }));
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
        Effect::WriteIssue {
            repository_id,
            key,
            write,
        } => {
            let result = settle(out, write_issue(client, repository_id, &key, &write).await);
            browser(
                out,
                issues::Event::Written {
                    repository_id,
                    key,
                    write,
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
        Effect::CreatePlanFromIssue { token, plan, key } => {
            let result = create_plan_from_issue(client, out, *plan, key).await;
            browser(out, issues::Event::PlanCreated { token, result });
        }
        Effect::AskAgentAboutIssue {
            token,
            chat_id,
            checkout_id,
            key,
            prompt,
        } => {
            let result = ask_agent(client, out, chat_id, checkout_id, key, prompt).await;
            browser(out, issues::Event::Asked { token, result });
        }
        Effect::LoadIssueSettings { scope } => {
            let event = match settle(out, client.issues_status(scope).await) {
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
            let result = settle(out, client.issues_jira_projects(scope).await);
            page(out, issue_settings::Event::ProjectsLoaded { scope, result });
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::NewPlan;
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;
    use crate::driver::Demo;
    use crate::memory::MemoryDaemon;

    async fn plans_titled(daemon: &MemoryDaemon, title: &str) -> usize {
        daemon
            .plan_page(
                None,
                Some(50),
                None,
                None,
                Some(title.to_owned()),
                None,
                false,
                None,
            )
            .await
            .map_or(0, |page| page.page.items.len())
    }

    async fn create(daemon: &MemoryDaemon, key: &str) -> Vec<Event> {
        let checkouts = daemon.checkout_list(None).await.unwrap_or_default();
        let repository_id = checkouts.first().map(|c| c.repository_id.to_string());
        let (tx, mut rx) = unbounded_channel();
        let effect = Effect::CreatePlanFromIssue {
            token: 7,
            plan: Box::new(NewPlan {
                title: "From an issue".to_owned(),
                author: "openthrottle".to_owned(),
                category: "feature".to_owned(),
                repository_id,
                ..NewPlan::default()
            }),
            key: key.to_owned(),
        };
        perform(daemon, effect, &Out(tx)).await;
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        events
    }

    #[tokio::test]
    async fn a_plan_whose_issue_will_not_link_is_deleted() {
        let daemon = MemoryDaemon::new(Demo::default());
        let events = create(&daemon, "no-such-issue-404").await;
        assert!(
            matches!(
                events.as_slice(),
                [Event::Issues(issues::Event::PlanCreated {
                    token: 7,
                    result: Err(_)
                })]
            ),
            "{events:?}"
        );
        assert_eq!(plans_titled(&daemon, "From an issue").await, 0);
    }
}
