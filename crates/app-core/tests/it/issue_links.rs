//! Issues linked to a chat, headless over the in-memory daemon: a pasted issue URL links the
//! issue, its chip follows the daemon's changes and can be removed, and the Issues browser links
//! an issue to a chat of its repository or to a new one.

use std::sync::Arc;
use std::time::Duration;

use crate::common::Frames;
use anyhow::Context;
use ot_app_core::client::AppClient;
use ot_app_core::composer_editor::{PasteAction, PasteAllows, paste_action};
use ot_app_core::conversation::ChatView;
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{AppConfig, AppView, Intent, IssueDetailView, IssuesInput, ScreenView, Tab};
use ot_client::domain::{
    ChatId, Checkout, CheckoutKind, IssueFilter, IssueSummary, LinkedWorkEntry, NewPlan,
    RepositoryId,
};

fn start(daemon: &MemoryDaemon) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        ..AppConfig::default()
    };
    let options = Options {
        reconnect_delay: Duration::from_millis(10),
        persist_interval: Duration::from_millis(20),
        ..Options::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    (
        driver::spawn_with(daemon.clone(), config, options, sink, None),
        frames,
    )
}

fn quick() -> MemoryDaemon {
    let daemon = MemoryDaemon::new(Demo::default());
    daemon.set_chat_step(Duration::from_millis(5));
    daemon
}

fn open_chat(view: &AppView) -> Option<&ChatView> {
    match &view.screen {
        ScreenView::ChatList { selected, .. } => selected.as_ref(),
        ScreenView::Chat { view, .. } => Some(view),
        _ => None,
    }
}

fn issue_detail(view: &AppView) -> Option<&IssueDetailView> {
    match &view.screen {
        ScreenView::Issues { view } => view.detail.as_ref(),
        _ => None,
    }
}

/// The demo chat titled `title`, and the checkout it works in.
async fn seeded_chat(daemon: &MemoryDaemon, title: &str) -> anyhow::Result<(ChatId, Checkout)> {
    let page = daemon
        .chat_list(
            None,
            Some(100),
            ot_app_core::domain::ChatListView::Active,
            ot_app_core::domain::ChatListFilter::default(),
        )
        .await?;
    let chat = page
        .items
        .into_iter()
        .map(|item| item.chat)
        .find(|chat| chat.title == title)
        .with_context(|| format!("no chat {title}"))?;
    let first = *chat.targets.first().context("the chat has no target")?;
    let checkout = daemon
        .checkout_list(None)
        .await?
        .into_iter()
        .find(|c| c.id == first)
        .context("its checkout")?;
    Ok((chat.id, checkout))
}

async fn open_issues(
    daemon: &MemoryDaemon,
    repository_id: RepositoryId,
) -> anyhow::Result<Vec<IssueSummary>> {
    let filter = IssueFilter {
        limit: 10,
        ..IssueFilter::default()
    };
    let issues = daemon.issues_list(repository_id, filter).await?.issues;
    anyhow::ensure!(issues.len() >= 3, "the demo board has a few open issues");
    Ok(issues)
}

#[tokio::test]
async fn a_pasted_issue_url_links_it_and_its_chip_follows_the_daemon() -> anyhow::Result<()> {
    let daemon = quick();
    let (chat_id, checkout) = seeded_chat(&daemon, "Fix the flaky run screen test").await?;
    let issues = open_issues(&daemon, checkout.repository_id).await?;
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    controller.intent(Intent::SelectChat {
        chat_id: Some(chat_id.to_string()),
    });
    let view = frames
        .until("a chat that can link issues", |v| {
            open_chat(v).is_some_and(|c| {
                c.chat_id.as_deref() == Some(chat_id.to_string().as_str())
                    && c.composer.can_link_pasted_issues
            })
        })
        .await?;
    let chat = open_chat(&view).context("chat")?;
    assert!(chat.linked_issues.is_empty());

    // The paste links instead of inserting text.
    let url = issues[0].url.clone();
    assert_eq!(
        paste_action(
            &chat.composer.draft,
            0,
            0,
            &url,
            &chat.composer.chat_refs,
            PasteAllows {
                link_issues: true,
                ..PasteAllows::default()
            }
        ),
        PasteAction::LinkIssue { url: url.clone() }
    );
    controller.intent(Intent::LinkPastedIssue { url });
    let view = frames
        .until("the chip", |v| {
            open_chat(v).is_some_and(|c| c.linked_issues.len() == 1)
        })
        .await?;
    let chip = &open_chat(&view).context("chat")?.linked_issues[0];
    assert_eq!(chip.key, issues[0].key);
    assert_eq!(chip.display_key, issues[0].display_key());
    assert_eq!(chip.title, issues[0].title);
    assert_eq!(chip.repository_id, checkout.repository_id.to_string());
    assert_eq!(
        chip.remove_label,
        format!("Unlink {}", issues[0].display_key())
    );
    assert!(!chip.sent);
    assert_eq!(
        open_chat(&view).and_then(|c| c.composer.draft.chars().next()),
        None
    );

    // Another client links one: the chat-changed event refreshes the chips.
    daemon
        .chat_link_issue(chat_id, issues[1].key.clone())
        .await?;
    frames
        .until("the second chip", |v| {
            open_chat(v).is_some_and(|c| c.linked_issues.len() == 2)
        })
        .await?;

    // A chip's remove button unlinks it.
    controller.intent(Intent::UnlinkChatIssue {
        repository_id: checkout.repository_id.to_string(),
        key: issues[0].key.clone(),
    });
    let view = frames
        .until("one chip left", |v| {
            open_chat(v).is_some_and(|c| c.linked_issues.len() == 1)
        })
        .await?;
    assert_eq!(
        open_chat(&view).context("chat")?.linked_issues[0].key,
        issues[1].key
    );

    // A link the tracker refuses is the composer's error.
    controller.intent(Intent::LinkPastedIssue {
        url: "https://github.com/acme/apex/issues/987654".to_owned(),
    });
    frames
        .until("the composer's error", |v| {
            open_chat(v).is_some_and(|c| {
                c.composer
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("987654"))
            })
        })
        .await?;

    // Sending a turn carries it: the chip says so.
    controller.intent(Intent::SetChatDraft {
        text: "Fix it".to_owned(),
    });
    controller.intent(Intent::SendChat);
    frames
        .until("the chip sent", |v| {
            open_chat(v).is_some_and(|c| c.linked_issues.iter().all(|l| l.sent))
        })
        .await?;

    // A chip opens its issue in the Issues browser.
    controller.intent(Intent::OpenLinkedIssue {
        repository_id: checkout.repository_id.to_string(),
        key: issues[1].key.clone(),
    });
    frames
        .until("the issue", |v| {
            issue_detail(v).is_some_and(|d| d.key == issues[1].key && d.title == issues[1].title)
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_new_chat_cannot_link_a_pasted_issue() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    controller.intent(Intent::SelectChat { chat_id: None });
    let view = frames
        .until("a new chat's composer", |v| {
            open_chat(v).is_some_and(|c| c.is_new && c.composer.ready)
        })
        .await?;
    let chat = open_chat(&view).context("chat")?;
    assert!(!chat.composer.can_link_pasted_issues);
    assert_eq!(
        paste_action(
            "",
            0,
            0,
            "https://github.com/acme/apex/issues/1",
            &[],
            PasteAllows {
                link_issues: chat.composer.can_link_pasted_issues,
                ..PasteAllows::default()
            }
        ),
        PasteAction::Insert,
        "the URL stays text"
    );
    Ok(())
}

#[tokio::test]
async fn the_issues_browser_links_an_issue_to_a_chat_of_its_repository_or_a_new_one()
-> anyhow::Result<()> {
    let daemon = quick();
    let (apex_chat, apex) = seeded_chat(&daemon, "Fix the flaky run screen test").await?;
    let issues = open_issues(&daemon, apex.repository_id).await?;
    // A chat in another repository is never offered.
    let other = daemon
        .checkout_list(None)
        .await?
        .into_iter()
        .find(|c| c.repository_id != apex.repository_id)
        .context("a checkout of another repository")?;
    let elsewhere = daemon.chat_create(None, vec![other.id]).await?;
    let (controller, frames) = start(&daemon);
    frames.until("online", |v| v.connection.online).await?;
    controller.intent(Intent::OpenIssues {
        repository_id: Some(apex.repository_id.to_string()),
    });
    frames
        .until("the issues list", |v| match &v.screen {
            ScreenView::Issues { view } => view.loaded && !view.rows().is_empty(),
            _ => false,
        })
        .await?;
    controller.intent(Intent::Issues {
        input: IssuesInput::OpenIssue {
            key: issues[2].key.clone(),
        },
    });
    let view = frames
        .until("the issue's link menu", |v| {
            issue_detail(v).is_some_and(|d| {
                d.link_chat_choices
                    .iter()
                    .any(|c| c.chat_id == apex_chat.to_string())
                    && d.can_link_new_chat
            })
        })
        .await?;
    let detail = issue_detail(&view).context("detail")?;
    assert_eq!(detail.link_chat_label, "Link to chat");
    assert_eq!(detail.link_new_chat_label, "New chat");
    assert!(detail.link_chat_choices.len() <= ot_app_core::LINK_CHAT_CHOICES_MAX);
    assert!(
        detail
            .link_chat_choices
            .iter()
            .all(|c| c.chat_id != elsewhere.id.to_string()),
        "a chat of another repository is left out"
    );
    for choice in &detail.link_chat_choices {
        let chat = daemon
            .chat_get(choice.chat_id.parse()?)
            .await?
            .context("listed chat")?
            .chat;
        assert!(chat.archived_at.is_none());
        let first = chat.targets.first().context("a target")?;
        let checkout = daemon
            .checkout_list(None)
            .await?
            .into_iter()
            .find(|c| c.id == *first)
            .context("its checkout")?;
        assert_eq!(checkout.repository_id, apex.repository_id);
    }

    // Link to an existing chat.
    let title = detail
        .link_chat_choices
        .iter()
        .find(|c| c.chat_id == apex_chat.to_string())
        .map(|c| c.title.clone())
        .context("the chat's choice")?;
    controller.intent(Intent::Issues {
        input: IssuesInput::LinkToChat {
            chat_id: apex_chat.to_string(),
        },
    });
    frames
        .until("the link's feedback", |v| {
            issue_detail(v).is_some_and(|d| {
                d.link_chat_status.as_deref() == Some(format!("Linked to {title}").as_str())
                    && !d.linking_chat
            })
        })
        .await?;
    let links = daemon.chat_issue_links(apex_chat).await?;
    assert!(links.iter().any(|l| l.key == issues[2].key));

    // "New chat" makes a chat on the primary checkout, links the issue and opens the chat.
    controller.intent(Intent::Issues {
        input: IssuesInput::LinkToNewChat,
    });
    let view = frames
        .until("the new chat with its chip", |v| {
            open_chat(v).is_some_and(|c| {
                c.chat_id.is_some() && c.linked_issues.iter().any(|l| l.key == issues[2].key)
            })
        })
        .await?;
    let chat = open_chat(&view).context("chat")?;
    assert_ne!(
        chat.chat_id.as_deref(),
        Some(apex_chat.to_string().as_str())
    );
    assert!(
        chat.turns.is_empty(),
        "no turn yet: the first prompt carries it"
    );
    let created = daemon
        .chat_get(chat.chat_id.as_deref().context("id")?.parse()?)
        .await?
        .context("the new chat")?
        .chat;
    let primary = daemon
        .checkout_list(None)
        .await?
        .into_iter()
        .find(|c| c.repository_id == apex.repository_id && c.kind == CheckoutKind::Primary)
        .context("apex's primary checkout")?;
    assert_eq!(created.targets, vec![primary.id]);
    Ok(())
}

#[tokio::test]
async fn a_plan_created_for_an_issue_links_it_and_leads_its_linked_work() -> anyhow::Result<()> {
    let daemon = quick();
    let (chat_id, checkout) = seeded_chat(&daemon, "Fix the flaky run screen test").await?;
    let repository_id = checkout.repository_id;
    let issues = open_issues(&daemon, repository_id).await?;
    let issue = &issues[0];
    daemon.chat_link_issue(chat_id, issue.key.clone()).await?;

    let bare = daemon
        .plan_create(NewPlan {
            title: "No repository".to_owned(),
            author: "matt".to_owned(),
            category: "feature".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let refused = daemon.plan_link_issue(bare.id, issue.key.clone()).await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|e| e.message.contains("no repository")),
        "{refused:?}"
    );

    let plan = daemon
        .plan_create(NewPlan {
            title: issue.title.clone(),
            author: "matt".to_owned(),
            category: "feature".to_owned(),
            repository_id: Some(repository_id.to_string()),
            ..NewPlan::default()
        })
        .await?;
    let links = daemon.plan_link_issue(plan.id, issue.url.clone()).await?;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].key, issue.key);
    assert_eq!(links[0].display_key, issue.display_key());
    assert_eq!(daemon.plan_issue_links(plan.id).await?, links);

    let work = daemon
        .issues_linked_work(repository_id, vec![issue.key.clone()])
        .await?;
    let entries = &work[0].entries;
    assert_eq!(entries.len(), 2);
    assert!(
        matches!(&entries[0], LinkedWorkEntry::Plan { plan_id, total_tasks: 0, .. } if *plan_id == plan.id),
        "{entries:?}"
    );
    assert!(matches!(&entries[1], LinkedWorkEntry::Thread { .. }));

    let left = daemon
        .plan_unlink_issue(plan.id, repository_id, issue.key.clone())
        .await?;
    assert!(left.is_empty());
    Ok(())
}

fn plan_detail(view: &AppView) -> Option<&ot_app_core::PlanDetailView> {
    match &view.screen {
        ScreenView::PlanDetail { view } => Some(view),
        _ => None,
    }
}

#[tokio::test]
async fn create_plan_from_issue_opens_the_plan_and_shows_it_on_the_issue() -> anyhow::Result<()> {
    let daemon = quick();
    let (_, checkout) = seeded_chat(&daemon, "Fix the flaky run screen test").await?;
    let repository_id = checkout.repository_id;
    let issues = open_issues(&daemon, repository_id).await?;
    let issue = daemon
        .issues_get(repository_id, issues[1].key.clone())
        .await?;
    let (controller, frames) = start(&daemon);
    frames.until("online", |v| v.connection.online).await?;
    controller.intent(Intent::OpenIssues {
        repository_id: Some(repository_id.to_string()),
    });
    frames
        .until("the issues list", |v| match &v.screen {
            ScreenView::Issues { view } => view.loaded && !view.rows().is_empty(),
            _ => false,
        })
        .await?;
    controller.intent(Intent::Issues {
        input: IssuesInput::OpenIssue {
            key: issue.summary.key.clone(),
        },
    });
    let view = frames
        .until("create plan works", |v| {
            issue_detail(v).is_some_and(|d| d.can_create_plan)
        })
        .await?;
    let detail = issue_detail(&view).context("detail")?;
    assert_eq!(detail.create_plan_label, "Create plan from issue");
    assert!(detail.create_plan_disabled_reason.is_none());
    assert!(detail.work.plans.is_empty());

    // The plan is made, linked and opened; its detail names the issue.
    controller.intent(Intent::Issues {
        input: IssuesInput::CreatePlan,
    });
    let view = frames
        .until("the new plan with its issue", |v| {
            plan_detail(v).is_some_and(|p| p.title == issue.summary.title && !p.issues.is_empty())
        })
        .await?;
    let shown = plan_detail(&view).context("plan detail")?;
    assert_eq!(
        shown.issues[0].label,
        format!("{} {}", issue.summary.display_key(), issue.summary.title)
    );
    assert_eq!(shown.issues[0].url, issue.summary.url);
    let plan = daemon
        .plan_get(shown.plan_id.parse()?)
        .await?
        .context("the plan")?;
    assert_eq!(plan.repository_id, Some(repository_id.to_string()));
    let description = plan.description.context("a description")?;
    assert!(description.starts_with(&issue.summary.url), "{description}");
    if !issue.body.trim().is_empty() {
        assert!(description.ends_with(issue.body.trim()), "{description}");
    }

    // The plan's issue opens in the Issues screen, where the plan leads its linked work.
    controller.intent(shown.issues[0].intent.clone());
    let view = frames
        .until("the issue with its plan", |v| {
            issue_detail(v).is_some_and(|d| {
                d.key == issue.summary.key && !d.work.plans.is_empty() && !d.creating_plan
            })
        })
        .await?;
    let row = &issue_detail(&view).context("detail")?.work.plans[0];
    assert_eq!(row.plan_id, plan.id.to_string());
    assert_eq!(row.progress_label, "0/0");
    assert_eq!(row.label, format!("Plan \u{b7} {} \u{b7} 0/0", plan.title));
    assert_eq!(
        row.open,
        Intent::OpenPlan {
            plan_id: plan.id.to_string()
        }
    );
    Ok(())
}
