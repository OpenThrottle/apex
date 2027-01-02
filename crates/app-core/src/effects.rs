//! Performing the effects that need a daemon client, and reporting back as events.

mod actions;
mod agent_feedback;
mod agent_switches;
mod attachment_preview;
mod automation_limit;
mod diagnostics;
mod global_settings;
mod hosts;
pub(crate) use hosts::{find_on, read_weights};
mod issues;
mod multi_repo;
mod prepare;
pub(crate) use prepare::prepare_worktree;
mod project_context;
mod retention;
mod storage;
mod thread_settings;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use ot_client::domain::{
    ATTACHMENT_CHUNK_BYTES, Attachment, AttachmentMime, ChatId, Patch, PlanId, PlanPatch,
    ProjectPatch, Repository, SearchResults, SettingKey, SettingsScope,
};
use ot_client::{
    KeepAwakeSettingUpdate, McpInstanceRef, PathUpdate, ProjectSummary, WakeSettingUpdate,
};

use crate::mcp_import::McpImportEvent;
use crate::mcp_merge::McpMergeEvent;
use crate::permission_settings;
use tokio::sync::mpsc::UnboundedSender;

use ot_client::domain::TurnEdit;

use crate::add_repository;
use crate::agent_clients_settings;
use crate::agent_models_settings;
use crate::agents;
use crate::app::{ConnectionEvent, Event};
use crate::attach_visual;
use crate::attachments::{self, AttachmentImage, AttachmentImages};
use crate::automation_detail::{
    self, CommandRunUpdate, CommandRunWrite, SavedStateUpdate, SavedStateWrite,
};
use crate::automation_editor::{self, AutomationSave};
use crate::automation_item_picker::{AutomationItemKind, AutomationItemsFound};
use crate::automation_runs;
use crate::automation_worktrees;
use crate::automations::{self, AutomationWrite, AutomationWritten};
use crate::avatars::{self, AvatarCache, AvatarImage};
use crate::browser_settings;
use crate::catalog;
use crate::chat_list;
use crate::client::{AppClient, ClientFailure, FailureKind, Fallible, OUTPUT_PAGE};
use crate::commander;
use crate::composer;
use crate::conversation;
use crate::detail;
use crate::devices_settings::{DeviceSourcesEvent, DeviceVersionsEvent};
use crate::effect::Effect;
use crate::forge_picker::{ForgeEvent, ForgeFlow};
use crate::local_models_settings;
use crate::mcp_settings as mcp;
use crate::model_fetch;
use crate::needs_you;
use crate::plans;
use crate::project_editor::{self, AvatarChange, ProjectSave};
use crate::projects::{self, ProjectWrite};
use crate::publish;
use crate::pull_request_detail;
use crate::pull_requests_page;
use crate::repositories::{self, RepositoryWrite};
use crate::repository_pull;
use crate::repository_skills;
use crate::run_config;
use crate::run_screen::{self, TaskSnapshot};
use crate::scoped_chats;
use crate::search;
use crate::secrets_settings;
use crate::session_commands::SessionCommand;
use crate::setting_inspector;
use crate::settings;
use crate::skill_library;
use crate::source_control;
use crate::task_changes;
use crate::task_panel;
use crate::textgen_settings;
use crate::usage;
use crate::worktree_settings::{self as worktrees, WorktreeField};
use ot_client::domain::AutomationRunId;

/// An answer about automation-run worktrees, to the list that asked: Settings › Worktrees, or one
/// automation's Worktrees tab.
fn automation_worktrees_event(
    scope: Option<ot_client::domain::AutomationId>,
    event: automation_worktrees::Event,
) -> Event {
    match scope {
        None => Event::Settings(settings::Event::AutomationWorktrees(event)),
        Some(automation_id) => Event::AutomationDetail(automation_detail::Event::Worktrees {
            automation_id,
            event,
        }),
    }
}

/// An answer about forges, to the flow that asked.
fn forge_event(flow: ForgeFlow, event: ForgeEvent) -> Event {
    match flow {
        ForgeFlow::Publish(repository_id) => Event::Publish {
            repository_id,
            event: publish::Event::Forge(event),
        },
        ForgeFlow::Clone | ForgeFlow::NewProject => {
            Event::AddRepository(add_repository::Event::Forge { flow, event })
        }
    }
}

/// What [`Effect::UploadAttachment`] carries.
pub(crate) struct AttachmentUpload {
    pub local: u64,
    pub file_name: String,
    pub mime: AttachmentMime,
    pub bytes: Vec<u8>,
}

/// There is no daemon to upload to: the chip says so, with its picture.
pub(crate) fn upload_unreachable(upload: AttachmentUpload, out: &Out, images: &AttachmentImages) {
    let AttachmentUpload {
        local, mime, bytes, ..
    } = upload;
    if mime.is_image() {
        let mime = mime.as_str().to_owned();
        images.put(
            attachments::local_key(local),
            AttachmentImage { mime, bytes },
        );
    }
    out.send(Event::Composer(composer::Event::AttachmentUploaded {
        local,
        result: Err(ClientFailure::unreachable("OpenThrottle is not connected")),
    }));
}

/// Send a message (`chat.send`), or start a thread with secrets (`chat.startWithSecrets`), which an
/// older daemon refuses instead of sending the message without them.
pub(crate) async fn send_chat<C: AppClient>(
    client: &C,
    (chat_id, prompt, driver, settings, attachments): (
        Option<ot_client::domain::ChatId>,
        String,
        Option<String>,
        ot_client::TurnSettings,
        Vec<ot_client::domain::AttachmentId>,
    ),
    secrets: Vec<ot_client::NewChatSecret>,
) -> Result<ot_client::ChatSent, ClientFailure> {
    if secrets.is_empty() {
        client
            .chat_send(chat_id, prompt, driver, Some(settings), attachments)
            .await
    } else {
        client
            .chat_start_with_secrets(prompt, driver, settings, attachments, secrets)
            .await
    }
}

/// Upload a composer attachment, in chunks when it is large, until `cancelled` is set.
pub(crate) async fn upload_attachment<C: AppClient>(
    client: &C,
    upload: AttachmentUpload,
    out: &Out,
    images: &AttachmentImages,
    cancelled: &AtomicBool,
) {
    let AttachmentUpload {
        local,
        file_name,
        mime,
        bytes,
    } = upload;
    let image = AttachmentImage {
        mime: mime.as_str().to_owned(),
        bytes,
    };
    // Only an image has a thumbnail.
    let cached = mime.is_image();
    if cached {
        images.put(attachments::local_key(local), image.clone());
    }
    let result = if image.bytes.len() <= ATTACHMENT_CHUNK_BYTES {
        client
            .attachment_upload(file_name, image.bytes.clone())
            .await
    } else {
        match upload_chunks(client, local, file_name, &image.bytes, out, cancelled).await {
            Some(result) => result,
            None => return,
        }
    };
    // A chip removed meanwhile wants no answer.
    if cancelled.load(Ordering::SeqCst) {
        return;
    }
    match &result {
        Ok(attachment) if cached => images.put(attachment.id.to_string(), image),
        Ok(_) => {}
        Err(failure) => out.failed(failure),
    }
    out.send(Event::Composer(composer::Event::AttachmentUploaded {
        local,
        result,
    }));
}

/// Read where new threads start, for the composer and Settings › Worktrees.
async fn load_thread_modes<C: AppClient>(client: &C, out: &Out) {
    match client.chat_thread_mode_defaults().await {
        Ok(modes) => {
            out.send(Event::Settings(settings::Event::Worktrees(
                worktrees::Event::ThreadModesLoaded(modes.clone()),
            )));
            out.send(Event::Composer(composer::Event::ThreadModesLoaded(modes)));
        }
        // Both keep the last ones.
        Err(failure) => out.failed(&failure),
    }
}

/// The chunked upload; `None` once cancelled. What was sent of an upload that does not finish is
/// dropped.
async fn upload_chunks<C: AppClient>(
    client: &C,
    local: u64,
    file_name: String,
    bytes: &[u8],
    out: &Out,
    cancelled: &AtomicBool,
) -> Option<Fallible<Attachment>> {
    let id = match client
        .attachment_upload_begin(file_name, bytes.len() as u64)
        .await
    {
        Ok(id) => id,
        Err(failure) => return Some(Err(failure)),
    };
    let mut sent = 0_u64;
    for chunk in bytes.chunks(ATTACHMENT_CHUNK_BYTES) {
        if cancelled.load(Ordering::SeqCst) {
            break;
        }
        if let Err(failure) = client
            .attachment_upload_chunk(id, sent, chunk.to_vec())
            .await
        {
            let _ = client.attachment_upload_cancel(id).await;
            return Some(Err(failure));
        }
        sent += chunk.len() as u64;
        out.send(Event::Composer(composer::Event::AttachmentProgress {
            local,
            sent,
        }));
    }
    if cancelled.load(Ordering::SeqCst) {
        let _ = client.attachment_upload_cancel(id).await;
        return None;
    }
    Some(client.attachment_upload_finish(id).await)
}

/// Where results go.
#[derive(Clone, Debug)]
pub(crate) struct Out(pub(crate) UnboundedSender<Event>);

impl Out {
    pub(crate) fn send(&self, event: Event) {
        // Gone only once the UI dropped the app; nothing to do then.
        let _ = self.0.send(event);
    }

    fn device_sources(&self, event: DeviceSourcesEvent) {
        let event = crate::devices_settings::Event::Sources(event);
        self.send(Event::Settings(settings::Event::HostDevices(event)));
    }

    fn device_versions(&self, event: DeviceVersionsEvent) {
        let event = crate::devices_settings::Event::Versions(event);
        self.send(Event::Settings(settings::Event::HostDevices(event)));
    }

    /// An unreachable daemon is the connection's business, not the screen's. A call that timed
    /// out is both: the screen says so, and the connection is checked.
    pub(crate) fn command_run(&self, run_id: AutomationRunId, update: CommandRunUpdate) {
        self.send(Event::CommandRun { run_id, update });
    }

    pub(crate) fn failed(&self, failure: &ClientFailure) {
        let reason = failure.message.clone();
        match failure.kind {
            FailureKind::Unreachable => {
                self.send(Event::Connection(ConnectionEvent::Lost { reason }));
            }
            FailureKind::TimedOut => {
                self.send(Event::Connection(ConnectionEvent::TimedOut { reason }));
            }
            _ => {}
        }
    }

    /// [`Self::failed`] for a stream or a queue of writes: with no answer, only a new connection
    /// starts the stream again or resends what waits, so a timeout counts as a lost one.
    pub(crate) fn unanswered(&self, failure: &ClientFailure) {
        if failure.is_unanswered() {
            self.send(Event::Connection(ConnectionEvent::Lost {
                reason: failure.message.clone(),
            }));
        }
    }
}

/// Perform one effect that needs a client. `Persist`, `Reconnect`, `Debounce` and `Subscribe` are
/// the driver's own.
fn continue_on_event(chat_id: ChatId, event: crate::continue_on::Event) -> Event {
    Event::Conversation(conversation::Event::ContinueOn {
        chat_id: Some(chat_id),
        event,
    })
}

fn attach_visual_event(chat_id: ChatId, event: attach_visual::Event) -> Event {
    Event::Conversation(conversation::Event::AttachVisual {
        chat_id: Some(chat_id),
        event,
    })
}

/// The plans the picker offers: those of the project called `project`, then every other plan.
async fn attach_plans<C: AppClient>(
    client: &C,
    project: Option<&str>,
) -> Fallible<Vec<attach_visual::PlanChoice>> {
    let choice =
        |item: ot_client::domain::PlanListItem, in_project: bool| attach_visual::PlanChoice {
            id: item.plan.id,
            title: item.plan.title,
            status: item.plan.status,
            in_project,
        };
    let mut plans = Vec::new();
    let project_id = match project {
        Some(name) => client
            .project_list(true)
            .await?
            .into_iter()
            .find(|summary| summary.project.name == name)
            .map(|summary| summary.project.id),
        None => None,
    };
    if let Some(project_id) = project_id {
        let page = client
            .plan_page(
                None,
                Some(attach_visual::PICKER_PLANS),
                None,
                Some(project_id),
                None,
                None,
                false,
                None,
            )
            .await?;
        plans.extend(page.page.items.into_iter().map(|item| choice(item, true)));
    }
    let page = client
        .plan_page(
            None,
            Some(attach_visual::PICKER_PLANS),
            None,
            None,
            None,
            None,
            false,
            None,
        )
        .await?;
    for item in page.page.items {
        if !plans.iter().any(|known| known.id == item.plan.id) {
            plans.push(choice(item, false));
        }
    }
    Ok(plans)
}

/// Give plan `plan_id` the visual of tool call `call_id` as a design of its own, once.
async fn attach_visual<C: AppClient>(
    client: &C,
    chat_id: ChatId,
    call_id: &str,
    plan_id: PlanId,
) -> Fallible<attach_visual::Attached> {
    let visual_id = client
        .visual_for_tool_call(chat_id, call_id.to_owned())
        .await?
        .ok_or_else(|| {
            ClientFailure::new(
                crate::client::FailureKind::NotFound,
                "that visual was not kept, so it cannot be attached",
            )
        })?;
    let context = client.plan_context(plan_id).await?;
    if attach_visual::already_attached(&context.items, plan_id, &visual_id) {
        return Ok(attach_visual::Attached::AlreadyThere);
    }
    client
        .project_context_create(attach_visual::new_item(plan_id, visual_id))
        .await?;
    Ok(attach_visual::Attached::New)
}

/// Fetch a saved draft's or a stash's images into the cache, so its chips draw them.
async fn cache_draft_images<C: AppClient>(
    client: &C,
    images: &AttachmentImages,
    out: &Out,
    entries: &[ot_client::ComposerDraftEntry],
) {
    for attachment in entries.iter().filter_map(|i| i.attachment.as_ref()) {
        let key = attachment.id.to_string();
        if !attachment.mime.is_image() || images.contains(&key) {
            continue;
        }
        match client.attachment_get(attachment.id).await {
            Ok(fetched) => images.put(
                key,
                AttachmentImage {
                    mime: attachment.mime.as_str().to_owned(),
                    bytes: fetched.data.0,
                },
            ),
            Err(failure) => out.failed(&failure),
        }
    }
}

/// The threads that need the user, then the ones working (what the sidebar lists).
pub(crate) async fn read_live_threads<C: AppClient>(
    client: &C,
) -> Result<Vec<ot_client::domain::ChatListItem>, crate::client::ClientFailure> {
    let read = |state| {
        client.chat_list(
            None,
            Some(crate::sidebar::LIVE_THREADS_PAGE),
            ot_client::domain::ChatListView::Active,
            ot_client::domain::ChatListFilter {
                state: Some(state),
                ..Default::default()
            },
        )
    };
    let (needs_you, working) = tokio::join!(
        read(ot_client::domain::ChatState::NeedsYou),
        read(ot_client::domain::ChatState::Working)
    );
    let mut items = needs_you?.items;
    items.extend(working?.items);
    Ok(items)
}

pub(crate) async fn perform<C: AppClient>(
    client: &C,
    effect: Effect,
    out: &Out,
    avatars: &AvatarCache,
    images: &AttachmentImages,
) {
    match effect {
        Effect::LoadLivePlans { generation } => Box::pin(async {
            let event = match client
                .plan_page(
                    None,
                    Some(crate::sidebar::LIVE_PAGE),
                    Some(crate::sidebar::LIVE_STATUSES.to_vec()),
                    None,
                    None,
                    Some(ot_client::domain::PlanSort::Updated),
                    false,
                    None,
                )
                .await
            {
                Ok(page) => crate::sidebar::Event::Loaded { generation, page },
                Err(failure) => {
                    out.failed(&failure);
                    crate::sidebar::Event::LoadFailed { generation }
                }
            };
            out.send(Event::LivePlans(event));
        })
        .await,
        Effect::LoadLiveThreads { generation } => Box::pin(async {
            let event = match read_live_threads(client).await {
                Ok(items) => crate::sidebar::ThreadEvent::Loaded { generation, items },
                Err(failure) => {
                    out.failed(&failure);
                    crate::sidebar::ThreadEvent::LoadFailed { generation }
                }
            };
            out.send(Event::LiveThreads(event));
        })
        .await,
        Effect::LoadLoops { generation } => Box::pin(async {
            let event = match client.loop_overview().await {
                Ok(overview) => crate::loops::Event::Loaded {
                    generation,
                    overview,
                },
                Err(failure) => {
                    out.failed(&failure);
                    crate::loops::Event::LoadFailed { generation }
                }
            };
            out.send(Event::Loops(event));
        })
        .await,
        Effect::WriteLoops { write } => Box::pin(async {
            let outcome = if let crate::loops::LoopsWrite::QueueMany(plans) = &write {
                // One call, one summary: the toast comes from what it answered.
                match client
                    .loop_start_many(plans.iter().map(|(id, _)| *id).collect())
                    .await
                {
                    Ok(outcomes) => {
                        out.send(Event::Loops(crate::loops::Event::Queued {
                            plans: plans.clone(),
                            outcomes,
                        }));
                        Ok(None)
                    }
                    Err(failure) => Err(failure),
                }
            } else {
                write_loops(client, &write).await
            };
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::Loops(crate::loops::Event::Written {
                write,
                outcome,
            }));
        })
        .await,
        Effect::LoadPlans {
            filter,
            project_id,
            no_project,
            title,
            sort,
            after,
            generation,
        } => Box::pin(async {
            let more = after.is_some();
            let event = match client
                .plan_page(
                    after,
                    None,
                    filter.statuses(),
                    project_id,
                    (!title.trim().is_empty()).then_some(title),
                    Some(sort),
                    no_project,
                    None,
                )
                .await
            {
                Ok(page) => plans::Event::Loaded {
                    generation,
                    more,
                    page,
                },
                Err(failure) => {
                    out.failed(&failure);
                    plans::Event::LoadFailed {
                        generation,
                        more,
                        failure,
                    }
                }
            };
            out.send(Event::Plans(event));
        })
        .await,
        Effect::LoadPlan { plan_id } => Box::pin(async {
            let (event, found) = match load_plan(client, plan_id).await {
                Ok((plan, tasks, runs)) => {
                    let found = plan.is_some();
                    let event = detail::Event::Loaded {
                        plan_id,
                        plan,
                        tasks,
                        runs,
                    };
                    (event, found)
                }
                Err(failure) => {
                    out.failed(&failure);
                    (detail::Event::LoadFailed { plan_id, failure }, false)
                }
            };
            out.send(Event::Detail(event));
            // The plan's issues follow it; a failure leaves the list as it was.
            if found {
                match client.plan_issue_links(plan_id).await {
                    Ok(links) => {
                        out.send(Event::Detail(detail::Event::IssueLinksLoaded {
                            plan_id,
                            links,
                        }));
                    }
                    Err(failure) => out.failed(&failure),
                }
            }
        })
        .await,
        Effect::ResolveItems { plan_id, ids } => match client.resolve_items(ids).await {
            Ok(items) => out.send(Event::Detail(detail::Event::ItemsResolved {
                plan_id,
                items,
            })),
            // Unresolved references stay text; the next load asks again.
            Err(failure) => {
                out.failed(&failure);
                out.send(Event::Detail(detail::Event::ResolveFailed { plan_id }));
            }
        },
        Effect::LoadRun { plan_id } => Box::pin(async {
            let event = match load_plan(client, plan_id).await {
                Ok((Some(plan), tasks, runs)) => run_screen::Event::Loaded {
                    plan_id,
                    plan_title: plan.title,
                    tasks: tasks
                        .into_iter()
                        .map(|t| TaskSnapshot {
                            id: t.id,
                            in_review: t.in_review(),
                            title: t.title,
                            status: t.status,
                            wave: t.wave,
                            sort_order: t.sort_order,
                        })
                        .collect(),
                    runs,
                },
                Ok((None, ..)) => run_screen::Event::LoadFailed {
                    plan_id,
                    failure: ClientFailure::new(
                        FailureKind::NotFound,
                        "That plan no longer exists",
                    ),
                },
                Err(failure) => {
                    out.failed(&failure);
                    run_screen::Event::LoadFailed { plan_id, failure }
                }
            };
            out.send(Event::Run(event));
        })
        .await,
        Effect::StartRun { plan_id } => {
            // The plan's run configuration names the driver and model; a plan that cannot be read
            // does not start on the wrong driver.
            let started = async {
                let plan = client.plan_get(plan_id).await?;
                let (model, driver) =
                    run_config::start_options(plan.as_ref().and_then(|p| p.run_config.as_ref()));
                client.run_start(plan_id, model, driver).await
            }
            .await;
            let event = match started {
                Ok(run) => Event::RunStarted { plan_id, run },
                Err(failure) => {
                    out.failed(&failure);
                    Event::StartFailed { plan_id, failure }
                }
            };
            out.send(event);
        }
        Effect::SavePlanRunConfig { plan_id, settings } => {
            let saved = async {
                let plan = client.plan_get(plan_id).await?.ok_or_else(|| {
                    ClientFailure::new(FailureKind::NotFound, "That plan no longer exists")
                })?;
                let patch = PlanPatch {
                    run_config: Patch::Set(settings.merged_into(plan.run_config.as_ref())),
                    ..PlanPatch::default()
                };
                client.plan_update(plan_id, patch).await
            }
            .await;
            let event = match saved {
                Ok(plan) => detail::Event::PlanUpdated { plan },
                Err(failure) => {
                    out.failed(&failure);
                    detail::Event::PlanUpdateFailed { failure }
                }
            };
            out.send(Event::Detail(event));
        }
        Effect::LoadAgents | Effect::RefreshAgents => {
            let fresh = matches!(effect, Effect::RefreshAgents);
            let loaded = async {
                let agents = if fresh {
                    client.agents_refresh().await?
                } else {
                    client.agents_list().await?
                };
                let capabilities = client.chat_capabilities().await?;
                // Read after a refresh re-resolved PATH. Why agents are missing is a nicety: a
                // daemon that cannot say keeps the note it had.
                let path = client.path_get().await.ok();
                Box::pin(agent_switches::load_off(client, out)).await;
                Ok::<_, ClientFailure>((agents, capabilities, path))
            }
            .await;
            let event = match loaded {
                Ok((agents, capabilities, path)) => agents::Event::Loaded {
                    agents,
                    capabilities,
                    path,
                },
                Err(failure) => {
                    out.failed(&failure);
                    agents::Event::Failed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Agents(event));
        }
        Effect::UpdateAgent { driver } => Box::pin(async {
            let event = match client.agents_update(driver.clone()).await {
                Ok(result) => settings::Event::AgentUpdated(result),
                Err(failure) => settings::Event::AgentUpdateFailed { driver, failure },
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::SetExtraPath { add, remove } => Box::pin(async {
            let event = match client.path_set(PathUpdate { add, remove }).await {
                Ok(path) => settings::Event::PathChanged(path),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::PathChangeFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::CancelRun { plan_id, run_id } => Box::pin(async {
            let event = match client.run_request_cancel(run_id).await {
                Ok(run) => Event::CancelRequested { run },
                Err(failure) => {
                    out.failed(&failure);
                    Event::CancelFailed { plan_id, failure }
                }
            };
            out.send(event);
        })
        .await,
        Effect::CloseOutRun { run_id, status } => Box::pin(async {
            let reason = Some("Closed out by hand from the app".to_owned());
            let event = match client.run_settle(run_id, status, reason).await {
                Ok(run) => run_screen::Event::ClosedOut { run },
                Err(failure) => {
                    out.failed(&failure);
                    run_screen::Event::CloseOutFailed { failure }
                }
            };
            out.send(Event::Run(event));
        })
        .await,
        Effect::MarkRunRecovered { run_id, pr_number } => Box::pin(async {
            let event = match client.run_mark_recovered(run_id, pr_number).await {
                Ok(settled) => run_screen::Event::Recovered {
                    run: settled.run,
                    changed: settled.changed,
                },
                Err(failure) => {
                    out.failed(&failure);
                    run_screen::Event::RecoverFailed { failure }
                }
            };
            out.send(Event::Run(event));
        })
        .await,
        Effect::LoadTaskPanel {
            plan_id,
            task_id,
            generation,
        } => {
            let loaded = async {
                let chunks = client
                    .task_output_list(plan_id, task_id, task_panel::CHUNK_LIMIT)
                    .await?;
                let messages = client.message_list(plan_id).await?;
                // The screenshots are an extra: the output still shows when they cannot be read.
                let screenshots = client.task_screenshots(task_id).await.unwrap_or_default();
                Ok::<_, ClientFailure>((chunks, messages, screenshots))
            }
            .await;
            let event = match loaded {
                Ok((chunks, messages, screenshots)) => task_panel::Event::Loaded {
                    generation,
                    chunks,
                    messages,
                    screenshots,
                },
                Err(failure) => {
                    out.failed(&failure);
                    task_panel::Event::LoadFailed {
                        generation,
                        message: failure.to_string(),
                    }
                }
            };
            out.send(Event::TaskPanel(event));
        }
        Effect::LoadTaskChanges {
            task_id,
            sha,
            ignore_whitespace,
            generation,
        } => Box::pin(async {
            let outcome = tokio::try_join!(
                client.task_changes(task_id, sha, ignore_whitespace),
                client.task_review_get(task_id)
            );
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::TaskChanges(task_changes::Event::Loaded {
                generation,
                outcome,
            }));
        })
        .await,
        Effect::AddTaskComment { task_id, comment } => Box::pin(async {
            let outcome = client.task_review_add_comment(task_id, comment).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::TaskChanges(task_changes::Event::CommentSaved {
                task_id,
                outcome,
            }));
        })
        .await,
        Effect::UpdateTaskComment { task_id, id, body } => Box::pin(async {
            let outcome = client.task_review_update_comment(id, body).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::TaskChanges(task_changes::Event::CommentSaved {
                task_id,
                outcome,
            }));
        })
        .await,
        Effect::SendTaskReview { task_id } => Box::pin(async {
            let outcome = client.task_review_send(task_id).await.map(|_| ());
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::TaskChanges(task_changes::Event::Sent {
                task_id,
                outcome,
            }));
        })
        .await,
        Effect::ApproveTaskReview { task_id } => Box::pin(async {
            let outcome = client.task_review_approve(task_id).await.map(|_| ());
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::TaskChanges(task_changes::Event::Approved {
                task_id,
                outcome,
            }));
        })
        .await,
        Effect::DeleteTaskComment { task_id, id } => Box::pin(async {
            let outcome = client.task_review_delete_comment(id).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::TaskChanges(task_changes::Event::CommentDeleted {
                task_id,
                id,
                outcome,
            }));
        })
        .await,
        Effect::SetTaskStatus {
            plan_id,
            task_id,
            status,
        } => match client.task_set_status(task_id, status).await {
            Ok(task) => out.send(Event::TaskPanel(task_panel::Event::StatusSet {
                plan_id,
                task_id,
                status: task.status,
            })),
            Err(failure) => {
                out.failed(&failure);
                out.send(Event::TaskPanel(task_panel::Event::StatusFailed {
                    message: failure.to_string(),
                }));
            }
        },
        Effect::PollOutput {
            plan_id,
            run_id,
            after,
            delay,
            generation,
        } => {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let polled = async {
                let chunks = client.output_list(plan_id, after, OUTPUT_PAGE).await?;
                let run = client.run_get(run_id).await?;
                Ok::<_, ClientFailure>((chunks, run))
            }
            .await;
            let answered = polled.is_ok();
            let event = match polled {
                Ok((chunks, run)) => run_screen::Event::OutputPolled {
                    generation,
                    run_id,
                    chunks,
                    run,
                },
                Err(failure) => {
                    out.failed(&failure);
                    run_screen::Event::PollFailed {
                        generation,
                        run_id,
                        failure,
                    }
                }
            };
            out.send(Event::Run(event));
            // For the run page's Browser fact. A failure leaves the fact as it was.
            if answered && let Ok(servers) = client.run_mcp_servers(run_id).await {
                out.send(Event::Run(run_screen::Event::McpServersLoaded {
                    run_id,
                    servers,
                }));
            }
        }
        Effect::Search {
            query,
            include_archived,
        } => Box::pin(async {
            let search = |wait| client.search_query(query.clone(), wait, include_archived);
            search_then_refine(search, out, |answer| {
                let query = query.clone();
                Event::Search(match answer {
                    Ok(results) => search::Event::Results { query, results },
                    Err(failure) => search::Event::Failed { query, failure },
                })
            })
            .await;
        })
        .await,
        Effect::LoadPullRequestsPage(ask) => Box::pin(async {
            let pull_requests_page::PullRequestsAsk {
                generation,
                part,
                filter,
                sort,
                order,
                cursor,
                refresh,
            } = *ask;
            let event = match client
                .pull_request_search(filter, sort, order, cursor, refresh)
                .await
            {
                Ok(search) => pull_requests_page::Event::Loaded {
                    generation,
                    part,
                    search: Box::new(search),
                },
                Err(failure) => {
                    out.failed(&failure);
                    pull_requests_page::Event::LoadFailed {
                        generation,
                        part,
                        failure,
                    }
                }
            };
            out.send(Event::PullRequests(event));
        })
        .await,
        Effect::LoadPullRequestDetail {
            repository_id,
            number,
            generation,
        } => Box::pin(async {
            Box::pin(async {
                let read = client.pull_request_detail(repository_id, number).await;
                let event = match read {
                    Err(failure) => {
                        // Boxed: this match is one huge future already.
                        Box::pin(signed_out_or_failed(
                            client,
                            repository_id,
                            number,
                            generation,
                            failure,
                        ))
                        .await
                    }
                    Ok(detail) => pull_request_detail::Event::Loaded {
                        generation,
                        detail: Box::new(detail),
                        // What the forge allows is a second read; the page still shows without it.
                        capabilities: client
                            .pull_request_capabilities(repository_id)
                            .await
                            .ok()
                            .map(Box::new),
                    },
                };
                if let pull_request_detail::Event::LoadFailed { failure, .. } = &event {
                    out.failed(failure);
                }
                let loaded = matches!(
                    event,
                    pull_request_detail::Event::Loaded { .. }
                        | pull_request_detail::Event::LoadedVia { .. }
                );
                out.send(Event::PullRequest(event));
                if loaded {
                    // The drafts are otd's own, so they are read apart from the forge's detail.
                    let outcome = client
                        .pull_request_drafts(repository_id, number)
                        .await
                        .map_err(|failure| failure.message);
                    out.send(Event::PullRequest(
                        pull_request_detail::Event::DraftsLoaded {
                            repository_id,
                            number,
                            outcome,
                        },
                    ));
                    send_viewed(client, out, repository_id, number).await;
                    send_guide(client, out, repository_id, number).await;
                    let outcome = client
                        .pull_request_stack(repository_id, number)
                        .await
                        .map_err(|failure| failure.message);
                    out.send(Event::PullRequest(
                        pull_request_detail::Event::StackLoaded {
                            repository_id,
                            number,
                            outcome,
                        },
                    ));
                    send_ci(client, out, repository_id, number).await;
                }
            })
            .await
        })
        .await,
        Effect::LoadPullRequestFiles {
            repository_id,
            number,
            cursor,
            via,
            ask,
        } => Box::pin(async {
            Box::pin(async {
                let outcome = match via {
                    Some(machine) => {
                        Box::pin(client.linked_pull_request_files(
                            machine,
                            repository_id,
                            number,
                            cursor,
                        ))
                        .await
                    }
                    None => client.pull_request_files(repository_id, number, cursor).await,
                }
                .map(Box::new);
                if let Err(failure) = &outcome {
                    out.failed(failure);
                }
                out.send(Event::PullRequest(
                    pull_request_detail::Event::FilesLoaded { ask, outcome },
                ));
            })
            .await
        })
        .await,
        Effect::RunPullRequestStack {
            repository_id,
            number,
            action,
        } => Box::pin(async {
            Box::pin(async {
                let outcome = client
                    .pull_request_stack_action(repository_id, number, action)
                    .await
                    .map_err(|failure| failure.message);
                out.send(Event::PullRequest(pull_request_detail::Event::StackDone {
                    merge: matches!(action, crate::client::StackActionKind::Merge { .. }),
                    outcome,
                }));
            })
            .await
        })
        .await,
        Effect::LoadPullRequestGuide {
            repository_id,
            number,
        } => send_guide(client, out, repository_id, number).await,
        Effect::GeneratePullRequestGuide {
            repository_id,
            number,
        } => Box::pin(async {
            Box::pin(async {
                let outcome = client
                    .generate_pull_request_guide(repository_id, number)
                    .await
                    .map_err(|failure| failure.message);
                out.send(Event::PullRequest(
                    pull_request_detail::Event::GuideWritten {
                        repository_id,
                        number,
                        outcome,
                    },
                ));
            })
            .await
        })
        .await,
        Effect::LoadPullRequestViewed {
            repository_id,
            number,
        } => send_viewed(client, out, repository_id, number).await,
        Effect::MarkPullRequestViewed {
            repository_id,
            number,
            path,
            hash,
        } => Box::pin(async {
            Box::pin(async {
                let done = client
                    .mark_pull_request_viewed(repository_id, number, path, hash)
                    .await;
                viewed_done(client, out, repository_id, number, done.map(|_| ())).await;
            })
            .await
        })
        .await,
        Effect::UnmarkPullRequestViewed {
            repository_id,
            number,
            path,
        } => Box::pin(async {
            Box::pin(async {
                let done = client
                    .unmark_pull_request_viewed(repository_id, number, path)
                    .await;
                viewed_done(client, out, repository_id, number, done.map(|_| ())).await;
            })
            .await
        })
        .await,
        Effect::LoadPullRequestDrafts {
            repository_id,
            number,
        } => Box::pin(async {
            Box::pin(async {
                let outcome = client
                    .pull_request_drafts(repository_id, number)
                    .await
                    .map_err(|failure| failure.message);
                out.send(Event::PullRequest(
                    pull_request_detail::Event::DraftsLoaded {
                        repository_id,
                        number,
                        outcome,
                    },
                ));
            })
            .await
        })
        .await,
        Effect::AddPullRequestDraft { draft } => Box::pin(async {
            Box::pin(async {
                let (repository_id, number) = (draft.repository_id, draft.number);
                let done = client
                    .add_pull_request_draft(draft)
                    .await
                    .map(|_| ())
                    .map_err(|failure| failure.message);
                send_drafts(client, out, repository_id, number, done).await;
            })
            .await
        })
        .await,
        Effect::EditPullRequestDraft {
            repository_id,
            number,
            id,
            body,
        } => Box::pin(async {
            Box::pin(async {
                let done = client
                    .edit_pull_request_draft(id, body)
                    .await
                    .map_err(|failure| failure.message);
                send_drafts(client, out, repository_id, number, done).await;
            })
            .await
        })
        .await,
        Effect::DeletePullRequestDraft {
            repository_id,
            number,
            id,
        } => Box::pin(async {
            Box::pin(async {
                let done = client
                    .delete_pull_request_draft(id)
                    .await
                    .map_err(|failure| failure.message);
                send_drafts(client, out, repository_id, number, done).await;
            })
            .await
        })
        .await,
        Effect::SubmitPullRequestReview {
            repository_id,
            number,
            verdict,
            body,
        } => Box::pin(async {
            Box::pin(async {
                let outcome = client
                    .pull_request_submit_review(repository_id, number, verdict, body)
                    .await
                    .map_err(|failure| failure.message);
                out.send(Event::PullRequest(pull_request_detail::Event::Written {
                    outcome,
                }));
            })
            .await
        })
        .await,
        Effect::WritePullRequest {
            repository_id,
            number,
            write,
            via,
        } => Box::pin(async {
            Box::pin(async {
                let outcome = match via {
                    Some(machine) => Box::pin(client.linked_pull_request_write(
                        machine,
                        repository_id,
                        number,
                        write,
                    ))
                    .await
                    .map_err(|failure| failure.message),
                    None => client
                        .pull_request_write(repository_id, number, write)
                        .await
                        .map_err(|failure| failure.message),
                };
                out.send(Event::PullRequest(pull_request_detail::Event::Written {
                    outcome,
                }));
            })
            .await
        })
        .await,
        Effect::LoadPullRequestCi {
            repository_id,
            number,
        } => send_ci(client, out, repository_id, number).await,
        Effect::LoadPullRequestCiLog {
            repository_id,
            number,
            job_id,
            after_ms,
        } => Box::pin(async {
            Box::pin(async {
                if after_ms > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(after_ms)).await;
                }
                let outcome = client
                    .pull_request_ci(
                        repository_id,
                        number,
                        ot_client::domain::CiAction::Log {
                            job_id: job_id.clone(),
                        },
                    )
                    .await
                    .map_err(|failure| failure.message)
                    .and_then(|outcome| match outcome {
                        ot_client::domain::CiOutcome::Log { log } => Ok(log),
                        _ => Err("otd answered a log request with something else".to_owned()),
                    });
                out.send(Event::PullRequest(
                    pull_request_detail::Event::CiLogLoaded {
                        repository_id,
                        number,
                        job_id,
                        outcome,
                    },
                ));
            })
            .await
        })
        .await,
        Effect::RetryPullRequestCiJob {
            repository_id,
            number,
            job_id,
        } => Box::pin(async {
            Box::pin(async {
                let outcome = client
                    .pull_request_ci(
                        repository_id,
                        number,
                        ot_client::domain::CiAction::Retry {
                            job_id: job_id.clone(),
                        },
                    )
                    .await
                    .map_err(|failure| failure.message)
                    .and_then(|outcome| match outcome {
                        ot_client::domain::CiOutcome::Retried { job } => Ok(job),
                        _ => Err("otd answered a retry with something else".to_owned()),
                    });
                out.send(Event::PullRequest(pull_request_detail::Event::CiRetried {
                    repository_id,
                    number,
                    job_id,
                    outcome,
                }));
            })
            .await
        })
        .await,
        Effect::RevertPullRequest {
            repository_id,
            number,
        } => Box::pin(async {
            Box::pin(async {
                let outcome = client
                    .pull_request_revert(repository_id, number)
                    .await
                    .map_err(|failure| failure.message);
                out.send(Event::PullRequest(pull_request_detail::Event::Reverted {
                    repository_id,
                    outcome,
                }));
            })
            .await
        })
        .await,
        Effect::LoadPullRequestViews => Box::pin(async {
            Box::pin(async {
                let event = match client.pull_request_views().await {
                    Ok(views) => pull_requests_page::Event::ViewsLoaded(views),
                    Err(failure) => {
                        out.failed(&failure);
                        pull_requests_page::Event::ViewsFailed(failure.message)
                    }
                };
                out.send(Event::PullRequests(event));
            })
            .await
        })
        .await,
        Effect::SavePullRequestView {
            id,
            name,
            filter,
            sort,
            order,
        } => Box::pin(async {
            Box::pin(async {
                let event = match client
                    .save_pull_request_view(id, name, filter, sort, order)
                    .await
                {
                    Ok(view) => pull_requests_page::Event::ViewSaved(Box::new(view)),
                    // Shown by the name form, beside the field.
                    Err(failure) => pull_requests_page::Event::ViewSaveFailed(failure.message),
                };
                out.send(Event::PullRequests(event));
            })
            .await
        })
        .await,
        Effect::DeletePullRequestView { id } => Box::pin(async {
            Box::pin(async {
                let event = match client.delete_pull_request_view(id).await {
                    Ok(()) => pull_requests_page::Event::ViewDeleted(id),
                    Err(failure) => {
                        out.failed(&failure);
                        pull_requests_page::Event::ViewsFailed(failure.message)
                    }
                };
                out.send(Event::PullRequests(event));
            })
            .await
        })
        .await,
        Effect::ReorderPullRequestViews { ids } => Box::pin(async {
            Box::pin(async {
                let event = match client.reorder_pull_request_views(ids).await {
                    Ok(views) => pull_requests_page::Event::ViewsReordered(views),
                    Err(failure) => {
                        out.failed(&failure);
                        pull_requests_page::Event::ViewsFailed(failure.message)
                    }
                };
                out.send(Event::PullRequests(event));
            })
            .await
        })
        .await,
        Effect::LoadUsage {
            range,
            provider,
            generation,
        } => load_usage(client, range, provider, generation, out).await,
        Effect::LoadUsageConsent => {
            let event = match client.usage_consents().await {
                Ok(consents) => crate::usage_consent::Event::Loaded(consents),
                Err(failure) => {
                    out.failed(&failure);
                    crate::usage_consent::Event::LoadFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::UsageConsent(event)));
        }
        Effect::SetUsageConsent {
            agent,
            kind,
            allowed,
        } => {
            let event = match client.set_usage_consent(agent, kind, allowed).await {
                Ok(consents) => crate::usage_consent::Event::Written {
                    kind,
                    allowed,
                    consents,
                },
                Err(failure) => {
                    out.failed(&failure);
                    crate::usage_consent::Event::WriteFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::UsageConsent(event)));
        }
        Effect::AskLimits { ask } => {
            let (event, failure) =
                Box::pin(crate::subscription_limits::perform(client, ask)).await;
            if let Some(failure) = failure {
                out.failed(&failure);
            }
            out.send(Event::SubscriptionLimits(event));
        }
        Effect::LoadUsageSources => {
            let event = match client.usage_sources().await {
                Ok(sources) => crate::usage_sources::Event::Loaded(sources),
                Err(failure) => {
                    out.failed(&failure);
                    crate::usage_sources::Event::LoadFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::UsageSources(event)));
        }
        Effect::SaveUsageSource { id, draft } => {
            usage_source_written(client.set_usage_source(id, draft).await, out);
        }
        Effect::RemoveUsageSource { id } => {
            usage_source_written(client.remove_usage_source(id).await, out);
        }
        Effect::TestUsageSource { test, id, draft } => {
            let result = client.test_usage_source(id, draft).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::Settings(settings::Event::UsageSources(
                crate::usage_sources::Event::Tested {
                    test,
                    shown: crate::usage_sources::test_view(result),
                },
            )));
        }
        Effect::LoadUsagePrices => {
            let event = match client.usage_prices().await {
                Ok(models) => crate::usage_prices::Event::Loaded(models),
                Err(failure) => {
                    out.failed(&failure);
                    crate::usage_prices::Event::LoadFailed(failure)
                }
            };
            out.send(Event::UsagePrices(event));
        }
        Effect::SetUsagePrice { model, price } => {
            let (provider, id) = (model.provider.clone(), model.model.clone());
            let answer = client
                .set_usage_price(provider, id, price.map(|price| price.0))
                .await;
            usage_price_written(model, crate::usage_prices::Part::Price, answer, out);
        }
        Effect::SetUsageMapping { model, target } => {
            let (provider, id) = (model.provider.clone(), model.model.clone());
            let answer = client.set_usage_mapping(provider, id, target).await;
            usage_price_written(model, crate::usage_prices::Part::Mapping, answer, out);
        }
        Effect::RefreshUsage {
            range,
            provider,
            generation,
        } => match client.usage_refresh().await {
            Ok(_) => load_usage(client, range, provider, generation, out).await,
            Err(failure) => {
                out.failed(&failure);
                out.send(Event::Usage(usage::Event::Failed {
                    generation,
                    failure,
                }));
            }
        },
        Effect::ResolveIds {
            query,
            limit,
            generation,
        } => Box::pin(async {
            let event = match client.resolve_ids(query, Some(limit)).await {
                Ok(matches) => commander::Event::IdsResolved {
                    generation,
                    matches,
                },
                Err(failure) => {
                    out.failed(&failure);
                    commander::Event::IdsFailed { generation }
                }
            };
            out.send(Event::Commander(event));
        })
        .await,
        Effect::CommanderSearch { query, generation } => Box::pin(async {
            // ⌘K never shows an archived thread.
            let search = |wait| client.search_query(query.clone(), wait, false);
            search_then_refine(search, out, |answer| {
                Event::Commander(match answer {
                    Ok(results) => commander::Event::SearchAnswered {
                        generation,
                        results,
                    },
                    Err(_) => commander::Event::SearchFailed { generation },
                })
            })
            .await;
        })
        .await,
        Effect::SearchChats {
            query,
            generation,
            archived,
        } => Box::pin(async {
            let search = |wait| client.search_chats(query.clone(), wait, archived);
            search_then_refine(search, out, |answer| {
                let query = query.clone();
                Event::ChatList(match answer {
                    Ok(results) => chat_list::Event::FilterAnswered {
                        generation,
                        query,
                        results,
                    },
                    Err(_) => chat_list::Event::FilterFailed { generation, query },
                })
            })
            .await;
        })
        .await,
        Effect::LoadSkillText {
            request,
            checkout_ids,
            driver,
            slug,
        } => Box::pin(async {
            let result = client.skills_read(checkout_ids, driver, slug).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::Composer(composer::Event::SkillTextLoaded {
                request,
                result,
            }));
        })
        .await,
        Effect::ForkFromComposer {
            chat_id,
            typed,
            draft,
        } => match client.chat_fork(chat_id).await {
            Ok(chat) => {
                out.send(Event::Conversation(
                    conversation::Event::SessionCommandDone { change: None },
                ));
                out.send(Event::ForkedFromComposer {
                    chat: Box::new(chat),
                    typed,
                    draft,
                });
            }
            Err(failure) => out.send(conversation_failed(out, &failure)),
        },
        Effect::ForkSideChat {
            chat_id,
            typed,
            message,
        } => match client.chat_fork(chat_id).await {
            Ok(chat) => out.send(Event::SideChatForked {
                chat: Box::new(chat),
                typed,
                message,
            }),
            Err(failure) => {
                out.failed(&failure);
                out.send(Event::SideChatRefused {
                    chat_id,
                    message: failure.message,
                });
            }
        },
        Effect::LoadParentChat { chat_id } => Box::pin(async {
            if let Ok(item) = client.chat_get(chat_id).await {
                out.send(Event::ParentChatLoaded {
                    chat_id,
                    chat: item.map(|item| Box::new(item.chat)),
                });
            }
        })
        .await,
        Effect::LoadSlashSkills {
            checkout_ids,
            driver,
        } => Box::pin(async {
            let result = client
                .skills_available(checkout_ids.clone(), driver.clone())
                .await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::Composer(composer::Event::SkillsLoaded {
                checkout_ids,
                driver,
                result,
            }));
        })
        .await,
        Effect::LoadAgentCommands {
            checkout_ids,
            driver,
        } => Box::pin(async {
            let result = client
                .commands_available(checkout_ids.clone(), driver.clone())
                .await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::Composer(composer::Event::AgentCommandsLoaded {
                checkout_ids,
                driver,
                result,
            }));
        })
        .await,
        Effect::SearchFiles {
            checkout_ids,
            query,
            limit,
            seq,
        } => Box::pin(async {
            let result = client
                .search_files(ot_client::FileSearchParams {
                    checkout_ids,
                    query,
                    limit,
                })
                .await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::Composer(composer::Event::FilesFound { seq, result }));
        })
        .await,
        Effect::LoadMentionThreads => Box::pin(async {
            let result = mention_threads(client).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::Composer(composer::Event::MentionThreadsLoaded(
                result,
            )));
        })
        .await,
        Effect::LoadPullRequests {
            repository_id,
            query,
        } => Box::pin(async {
            // A forge that cannot be asked says so in the menu, not as a failed connection.
            let result = client.pull_requests(repository_id, query.clone()).await;
            out.send(Event::Composer(composer::Event::PullRequestsFound {
                repository_id,
                query,
                result,
            }));
        })
        .await,
        Effect::LoadLinkedThreads => Box::pin(async {
            let linked = client.linked_threads().await;
            out.send(Event::Composer(composer::Event::LinkedThreadsLoaded(
                linked,
            )));
        })
        .await,
        Effect::Ping => Box::pin(async {
            let started = Instant::now();
            let event = match client.ping().await {
                Ok(()) => settings::Event::Pinged {
                    millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                },
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::PingFailed
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::LoadDevices { delay, generation } => Box::pin(async {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let event = match client.device_list().await {
                Ok(devices) => settings::Event::DevicesLoaded {
                    generation,
                    devices,
                },
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::DevicesFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::BeginPairing { preset } => Box::pin(async {
            let event = match client.pairing_begin(preset).await {
                Ok(invite) => settings::Event::PairingStarted(invite),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::PairingFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::SetDeviceAccess { device_id, preset } => Box::pin(async {
            let event = match client.device_set_access(device_id, preset).await {
                Ok(device) => settings::Event::DeviceAccessChanged(device),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::DeviceAccessFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::RenameDevice { device_id, name } => Box::pin(async {
            let event = match client.device_rename(device_id, name).await {
                Ok(device) => settings::Event::DeviceRenamed(device),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::RenameFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::LoadMachines { delay, generation } => Box::pin(async {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let event = match client.machines().await {
                Ok(machines) => settings::Event::MachinesLoaded {
                    generation,
                    machines,
                    // Only an admin sees the links being made; for the rest the list is enough.
                    pending: client.machine_links().await.unwrap_or_default(),
                },
                Err(failure) => settings::Event::MachinesUnavailable {
                    generation,
                    message: failure
                        .display()
                        .unwrap_or_else(|| "The daemon could not be reached.".to_owned()),
                },
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::LinkMachine { target, name } => Box::pin(async {
            let event = match client.machine_link(target, name).await {
                Ok(machine) => settings::Event::MachineActionDone {
                    notice: format!("Linked {}.", machine.name),
                },
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::MachineActionFailed {
                        message: failure
                            .display()
                            .unwrap_or_else(|| "The daemon could not be reached.".to_owned()),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::RequestMachineLink { address, name } => Box::pin(async {
            let event = match client.machine_request_link(address, name).await {
                Ok(link) => settings::Event::MachineActionDone {
                    notice: format!("Read {} out on {}.", link.code, link.address),
                },
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::MachineActionFailed {
                        message: failure
                            .display()
                            .unwrap_or_else(|| "The daemon could not be reached.".to_owned()),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::RenameMachine { name, new_name } => Box::pin(async {
            let event = match client.machine_rename(name, new_name).await {
                Ok(machine) => settings::Event::MachineActionDone {
                    notice: format!("Renamed to {}.", machine.name),
                },
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::MachineActionFailed {
                        message: failure
                            .display()
                            .unwrap_or_else(|| "The daemon could not be reached.".to_owned()),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::UnlinkMachine { name } => Box::pin(async {
            let event = match client.machine_unlink(name.clone()).await {
                Ok(true) => settings::Event::MachineActionDone {
                    notice: format!("Unlinked {name}, and its token no longer works there."),
                },
                Ok(false) => settings::Event::MachineActionDone {
                    notice: format!(
                        "Unlinked {name}, but it could not be reached to revoke this Mac's token there: revoke it in that machine's Devices."
                    ),
                },
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::MachineActionFailed {
                        message: failure
                            .display()
                            .unwrap_or_else(|| "The daemon could not be reached.".to_owned()),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::LoadSshAliases => Box::pin(async {
            if let Ok(aliases) = client.ssh_aliases().await {
                out.send(Event::Settings(settings::Event::SshAliasesLoaded(aliases)));
            }
        })
        .await,
        Effect::SshTest { target } => Box::pin(async {
            let outcome = match client.ssh_test(target.clone()).await {
                Ok(test) => Ok(test),
                Err(failure) => {
                    out.failed(&failure);
                    Err(failure
                        .display()
                        .unwrap_or_else(|| "The daemon could not be reached.".to_owned()))
                }
            };
            out.send(Event::Settings(settings::Event::SshTestDone {
                target,
                outcome,
            }));
        })
        .await,
        Effect::SshLogin { target } => match client.ssh_login(target.clone()).await {
            // The sign-in is a terminal the daemon announced: show it like any other.
            Ok(summary) => out.send(Event::Terminal(crate::terminal::Event::Ran {
                chat_id: None,
                outcome: Ok(summary),
            })),
            Err(failure) => {
                out.failed(&failure);
                out.send(Event::Settings(settings::Event::SshLoginFailed {
                    target,
                    message: failure
                        .display()
                        .unwrap_or_else(|| "The daemon could not be reached.".to_owned()),
                }));
            }
        },
        Effect::SshAdd { target, name } => Box::pin(async {
            let outcome = match client.ssh_add(target.clone(), name).await {
                Ok(machine) => Ok(machine),
                Err(failure) => {
                    out.failed(&failure);
                    Err(failure
                        .display()
                        .unwrap_or_else(|| "The daemon could not be reached.".to_owned()))
                }
            };
            out.send(Event::Settings(settings::Event::SshAddDone {
                target,
                outcome,
            }));
        })
        .await,
        Effect::CancelMachineLink { id } => Box::pin(async {
            let event = match client.machine_cancel_link(id).await {
                Ok(()) => settings::Event::MachineActionDone {
                    notice: "Stopped waiting.".to_owned(),
                },
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::MachineActionFailed {
                        message: failure
                            .display()
                            .unwrap_or_else(|| "The daemon could not be reached.".to_owned()),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::LoadAccessRequests { delay, generation } => Box::pin(async {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let event = match client.access_requests().await {
                Ok(requests) => settings::Event::RequestsLoaded {
                    generation,
                    requests,
                },
                // Not an admin (or an older daemon): nothing to show, and no point asking again.
                Err(_) => settings::Event::RequestsUnavailable { generation },
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::LoadOffers => Box::pin(async {
            // A local Mac or an older daemon has none to offer.
            let offers = client.machine_offers().await.unwrap_or_default();
            out.send(Event::Settings(settings::Event::OffersLoaded(offers)));
        })
        .await,
        Effect::AcceptOffers { names } => Box::pin(async {
            let event = match client.machine_accept_offers(names).await {
                Ok(results) => {
                    let mut grants = Vec::new();
                    let mut failed = Vec::new();
                    for result in results {
                        match result {
                            ot_client::OfferResult::Granted { grant } => grants.push(grant),
                            ot_client::OfferResult::Failed { name, message } => {
                                failed.push(format!("{name}: {message}"));
                            }
                        }
                    }
                    let kept = if grants.is_empty() {
                        Ok(0)
                    } else {
                        crate::environments::save(&grants)
                    };
                    match kept {
                        Ok(count) => settings::Event::OffersAnswered {
                            notice: (count > 0).then(|| {
                                format!(
                                    "Connected to {count} more {}.",
                                    if count == 1 { "machine" } else { "machines" }
                                )
                            }),
                            error: (!failed.is_empty())
                                .then(|| format!("Could not connect to {}", failed.join("; "))),
                        },
                        Err(err) => settings::Event::OffersAnswered {
                            notice: None,
                            error: Some(err.to_string()),
                        },
                    }
                }
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::OffersAnswered {
                        notice: None,
                        error: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::DeclineOffers { names } => Box::pin(async {
            let event = match client.machine_decline_offers(names).await {
                Ok(()) => settings::Event::OffersAnswered {
                    notice: Some("Left the other machines out.".to_owned()),
                    error: None,
                },
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::OffersAnswered {
                        notice: None,
                        error: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::ApproveAccess { code, preset } => Box::pin(async {
            let event = match client.access_approve(code, preset).await {
                Ok(device) => settings::Event::RequestApproved(device),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::RequestFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::DenyAccess { request_id } => Box::pin(async {
            let event = match client.access_deny(request_id.clone()).await {
                Ok(()) => settings::Event::RequestDenied { request_id },
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::RequestFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::RenameEnvironment { name } => Box::pin(async {
            let event = match client.environment_rename(name).await {
                Ok(environment) => settings::Event::EnvironmentRenamed(environment),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::RenameFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::RevokeDevice { device_id } => Box::pin(async {
            let event = match client.device_revoke(device_id).await {
                Ok(()) => settings::Event::Revoked { device_id },
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::RevokeFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::LoadPhoneAccess => Box::pin(async {
            let event = match client.phone_access().await {
                Ok(state) => settings::Event::PhoneAccessLoaded(state),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::PhoneAccessFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::SetPhoneAccess { update } => Box::pin(async {
            let event = match client.set_phone_access(update).await {
                Ok(state) => settings::Event::PhoneAccessChanged(state),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::PhoneAccessChangeFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::LoadWebhookRelay => Box::pin(async {
            let event = match client.webhook_relay().await {
                Ok(state) => settings::Event::WebhookRelayLoaded(state),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::WebhookRelayFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::SetWebhookRelay { update } => Box::pin(async {
            let event = match client.set_webhook_relay(update).await {
                Ok(state) => settings::Event::WebhookRelayChanged(state),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::WebhookRelayChangeFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::DismissWebhookRelay { automation_id } => Box::pin(async {
            let event = match client.dismiss_webhook_relay(automation_id).await {
                Ok(state) => settings::Event::WebhookRelayChanged(state),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::WebhookRelayChangeFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::LoadRelay => Box::pin(async {
            let event = match client.relay_access().await {
                Ok(state) => settings::Event::RelayLoaded(state),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::RelayFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::SetRelay { update } => {
            let turning_on = update.enabled == Some(true);
            let event = match client.set_relay(update).await {
                Ok(mut state) => {
                    // The connection takes a moment: say how it came out, not "connecting".
                    if turning_on {
                        for _ in 0..30 {
                            if state.connected || state.error.is_some() {
                                break;
                            }
                            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                            match client.relay_access().await {
                                Ok(now) => state = now,
                                Err(_) => break,
                            }
                        }
                    }
                    settings::Event::RelayChanged(state)
                }
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::RelayChangeFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        }
        Effect::LoadModelStatus => Box::pin(async {
            // A failed read leaves what the screen knows; the connection says why.
            match client.model_status().await {
                Ok(status) => out.send(Event::Model(model_fetch::Event::StatusLoaded(status))),
                Err(failure) => out.failed(&failure),
            }
        })
        .await,
        Effect::StartModelFetch => Box::pin(async {
            let event = match client.model_fetch().await {
                Ok(start) => model_fetch::Event::Started(start),
                Err(failure) => {
                    out.failed(&failure);
                    model_fetch::Event::StartFailed(failure.display())
                }
            };
            out.send(Event::Model(event));
        })
        .await,
        Effect::CancelModelFetch => match client.model_fetch_cancel().await {
            Ok(status) => out.send(Event::Model(model_fetch::Event::StatusLoaded(status))),
            Err(failure) => out.failed(&failure),
        },
        Effect::LoadTextGen => Box::pin(async {
            let event = match client.textgen().await {
                Ok(state) => textgen_settings::Event::Loaded(state),
                Err(failure) => {
                    out.failed(&failure);
                    textgen_settings::Event::LoadFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::TextGen(event)));
        })
        .await,
        Effect::SaveTextGen { update } => Box::pin(async {
            let event = match client.set_textgen(update).await {
                Ok(state) => textgen_settings::Event::Saved(state),
                Err(failure) => {
                    out.failed(&failure);
                    textgen_settings::Event::SaveFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::TextGen(event)));
        })
        .await,
        Effect::TestTextGen { config } => Box::pin(async {
            let event = match client.test_textgen(config).await {
                Ok(test) => textgen_settings::Event::Tested(test),
                Err(failure) => {
                    out.failed(&failure);
                    textgen_settings::Event::TestFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::TextGen(event)));
        })
        .await,
        Effect::LoadAgentClients { delay, generation } => Box::pin(async {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let event = match client.agent_clients().await {
                Ok(clients) => {
                    // An older daemon without the call has sign-in off, as far as the page goes.
                    let issuer = client.agent_client_issuer().await.ok().flatten();
                    agent_clients_settings::Event::Loaded {
                        generation,
                        clients,
                        issuer,
                    }
                }
                Err(failure) => {
                    out.failed(&failure);
                    agent_clients_settings::Event::LoadFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::AgentClients(event)));
        })
        .await,
        Effect::IssueAgentClient { client: new } => Box::pin(async {
            let event = match client.issue_agent_client(new).await {
                Ok(issued) => agent_clients_settings::Event::Created(issued),
                Err(failure) => {
                    out.failed(&failure);
                    agent_clients_settings::Event::ChangeFailed { id: None, failure }
                }
            };
            out.send(Event::Settings(settings::Event::AgentClients(event)));
        })
        .await,
        Effect::SetAgentClientTier { id, tier } => Box::pin(async {
            let event = match client.set_agent_client_tier(id, tier).await {
                Ok(changed) => agent_clients_settings::Event::TierSet(changed),
                Err(failure) => {
                    out.failed(&failure);
                    agent_clients_settings::Event::ChangeFailed {
                        id: Some(id),
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::AgentClients(event)));
        })
        .await,
        Effect::RenewAgentClient { id } => Box::pin(async {
            let event = match client.renew_agent_client(id).await {
                Ok(issued) => agent_clients_settings::Event::Renewed(issued),
                Err(failure) => {
                    out.failed(&failure);
                    agent_clients_settings::Event::ChangeFailed {
                        id: Some(id),
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::AgentClients(event)));
        })
        .await,
        Effect::RevokeAgentClient { id } => Box::pin(async {
            let event = match client.revoke_agent_client(id).await {
                Ok(()) => agent_clients_settings::Event::Revoked(id),
                Err(failure) => {
                    out.failed(&failure);
                    agent_clients_settings::Event::ChangeFailed {
                        id: Some(id),
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::AgentClients(event)));
        })
        .await,
        Effect::CreateBrowserPage { url } => Box::pin(async {
            let outcome = client.create_browser_page().await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::BrowserPageCreated { url, outcome });
        })
        .await,
        Effect::RemoveBrowserPage { page_id } => Box::pin(async {
            if let Err(failure) = client.remove_browser_page(page_id).await {
                out.failed(&failure);
            }
        })
        .await,
        Effect::LoadBrowser => Box::pin(async {
            let event = match client.browser_status().await {
                Ok(status) => browser_settings::Event::Loaded(status),
                Err(failure) => browser_settings::Event::LoadFailed(failure),
            };
            out.send(Event::Settings(settings::Event::Browser(event)));
        })
        .await,
        Effect::LoadBrowserPages => {
            let mut entries = Vec::new();
            let mut failed = None;
            for key in crate::browser_pages::PAGE_KEYS {
                match client.get_setting(SettingsScope::Global, key).await {
                    Ok(entry) => entries.push(entry),
                    Err(failure) => {
                        failed = Some(failure);
                        break;
                    }
                }
            }
            let event = match failed {
                None => browser_settings::Event::PagesLoaded(entries),
                Some(failure) => browser_settings::Event::PagesLoadFailed(failure),
            };
            out.send(Event::Settings(settings::Event::Browser(event)));
        }
        Effect::WriteBrowserPageSetting { key, value } => Box::pin(async {
            let event = match client.set_setting(SettingsScope::Global, key, value).await {
                Ok(entry) => browser_settings::Event::PageWritten(entry),
                Err(failure) => {
                    out.failed(&failure);
                    browser_settings::Event::PageWriteFailed { key, failure }
                }
            };
            out.send(Event::Settings(settings::Event::Browser(event)));
        })
        .await,
        Effect::SaveBrowserLocation { value } => Box::pin(async {
            let scope = SettingsScope::Global;
            let key = SettingKey::BrowserLocation;
            let saved = match value {
                Some(text) => client
                    .set_setting(scope, key, serde_json::Value::String(text))
                    .await
                    .map(drop),
                None => client.clear_setting(scope, key).await.map(drop),
            };
            let state = match saved {
                Ok(()) => client.browser_status().await,
                Err(failure) => Err(failure),
            };
            let event = match state {
                Ok(status) => browser_settings::Event::Saved(status),
                Err(failure) => {
                    out.failed(&failure);
                    browser_settings::Event::SaveFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::Browser(event)));
        })
        .await,
        Effect::SaveBrowserSites { sites } => Box::pin(async {
            let scope = SettingsScope::Global;
            let key = SettingKey::BrowserAllowedSites;
            let saved = if sites.is_empty() {
                client.clear_setting(scope, key).await.map(drop)
            } else {
                client
                    .set_setting(
                        scope,
                        key,
                        serde_json::Value::Array(
                            sites.into_iter().map(serde_json::Value::String).collect(),
                        ),
                    )
                    .await
                    .map(drop)
            };
            let state = match saved {
                Ok(()) => client.browser_status().await,
                Err(failure) => Err(failure),
            };
            let event = match state {
                Ok(status) => browser_settings::Event::SitesSaved(status),
                Err(failure) => {
                    out.failed(&failure);
                    browser_settings::Event::SitesSaveFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::Browser(event)));
        })
        .await,
        Effect::OpenBrowser { profile } => Box::pin(async {
            let event = match client.open_browser(Some(profile)).await {
                Ok(opened) => browser_settings::Event::BrowserOpened {
                    id: profile,
                    opened,
                },
                Err(failure) => browser_settings::Event::OpenFailed(failure),
            };
            out.send(Event::Settings(settings::Event::Browser(event)));
        })
        .await,
        Effect::ClearBrowserProfile { profile } => Box::pin(async {
            let event = match client.clear_browser_profile(Some(profile)).await {
                Ok(status) => browser_settings::Event::Cleared {
                    id: profile,
                    status,
                },
                Err(failure) => browser_settings::Event::ClearFailed(failure),
            };
            out.send(Event::Settings(settings::Event::Browser(event)));
        })
        .await,
        Effect::LoadImportSources => Box::pin(async {
            let event = match client.browser_import_sources().await {
                Ok(sources) => browser_settings::Event::ImportSourcesLoaded(sources),
                Err(failure) => browser_settings::Event::ImportSourcesFailed(failure),
            };
            out.send(Event::Settings(settings::Event::Browser(event)));
        })
        .await,
        Effect::LoadImportSites { browser, profile } => Box::pin(async {
            let key = format!("{browser}/{profile}");
            let event = match client.browser_import_sites(browser, profile).await {
                Ok(sites) => browser_settings::Event::ImportSitesLoaded { key, sites },
                Err(failure) => browser_settings::Event::ImportSitesFailed { key, failure },
            };
            out.send(Event::Settings(settings::Event::Browser(event)));
        })
        .await,
        Effect::ImportSignIns {
            profile,
            browser,
            source_profile,
            hosts,
        } => Box::pin(async {
            let event = match client
                .browser_import_cookies(profile, browser, source_profile, hosts)
                .await
            {
                Ok(imported) => browser_settings::Event::Imported { profile, imported },
                Err(failure) => browser_settings::Event::ImportFailed(failure),
            };
            out.send(Event::Settings(settings::Event::Browser(event)));
        })
        .await,
        Effect::LoadBrowserProfiles => Box::pin(async {
            let event = match browser_profiles_running(client).await {
                Ok((profiles, running)) => {
                    browser_settings::Event::ProfilesLoaded { profiles, running }
                }
                Err(failure) => browser_settings::Event::ProfilesLoadFailed(failure),
            };
            out.send(Event::Settings(settings::Event::Browser(event)));
        })
        .await,
        Effect::ChangeBrowserProfile { change } => Box::pin(async {
            let changed = match client.change_browser_profile(change).await {
                Ok(profiles) => Ok(with_running(client, profiles).await),
                Err(failure) => Err(failure),
            };
            let event = match changed {
                Ok((profiles, running)) => {
                    browser_settings::Event::ProfilesChanged { profiles, running }
                }
                Err(failure) => {
                    out.failed(&failure);
                    browser_settings::Event::ProfileChangeFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::Browser(event)));
        })
        .await,
        Effect::LoadAgentModels => Box::pin(async {
            let event = match client.agent_models().await {
                Ok(agents) => agent_models_settings::Event::Loaded(agents),
                Err(failure) => {
                    out.failed(&failure);
                    agent_models_settings::Event::LoadFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::AgentModels(event)));
        })
        .await,
        Effect::SaveAgentModel {
            driver,
            id,
            name,
            context_window,
        } => Box::pin(async {
            let saved = client
                .save_agent_model(driver, id, name, context_window)
                .await;
            let event = match saved {
                Ok(agents) => agent_models_settings::Event::Saved(agents),
                Err(failure) => {
                    out.failed(&failure);
                    agent_models_settings::Event::SaveFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::AgentModels(event)));
        })
        .await,
        Effect::RemoveAgentModel { driver, id } => Box::pin(async {
            let event = match client.remove_agent_model(driver, id).await {
                Ok(agents) => agent_models_settings::Event::Saved(agents),
                Err(failure) => {
                    out.failed(&failure);
                    agent_models_settings::Event::SaveFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::AgentModels(event)));
        })
        .await,
        Effect::LoadLocalModels => Box::pin(async {
            let event = match client.local_models().await {
                Ok(state) => local_models_settings::Event::Loaded(state),
                Err(failure) => {
                    out.failed(&failure);
                    local_models_settings::Event::LoadFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::LocalModels(event)));
        })
        .await,
        Effect::SaveLocalModels { update } => Box::pin(async {
            let event = match client.set_local_models(update).await {
                Ok(state) => local_models_settings::Event::Saved(state),
                Err(failure) => {
                    out.failed(&failure);
                    local_models_settings::Event::SaveFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::LocalModels(event)));
        })
        .await,
        Effect::TestLocalModels { config } => Box::pin(async {
            let event = match client.test_local_models(config).await {
                Ok(test) => local_models_settings::Event::Tested(test),
                Err(failure) => {
                    out.failed(&failure);
                    local_models_settings::Event::TestFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::LocalModels(event)));
        })
        .await,
        Effect::LoadLicenses => Box::pin(async {
            let loaded = tokio::task::spawn_blocking(crate::licenses::load)
                .await
                .unwrap_or_else(|error| Err(error.to_string()));
            let event = crate::licenses::Event::Loaded(loaded);
            out.send(Event::Settings(settings::Event::Licenses(event)));
        })
        .await,
        Effect::Diagnostics(effect) => Box::pin(diagnostics::perform(client, effect, out)).await,
        Effect::LoadStorage => Box::pin(storage::load(client, out)).await,
        Effect::StopHostRun { pid, name } => Box::pin(async move {
            let result = client.stop_host_run(pid).await;
            out.send(Event::HostRunStopped { name, result });
        })
        .await,
        Effect::ReclaimStorage => Box::pin(storage::reclaim(client, out)).await,
        Effect::PreviewRetention { kind, days } => {
            retention::preview(client, kind, days, out).await;
        }
        Effect::SaveRetention { kind, days } => retention::save(client, kind, days, out).await,
        Effect::LoadRemovedCaptures { chat_id } => {
            retention::removed_captures(client, chat_id, out).await;
        }
        Effect::LoadWelcome => Box::pin(async {
            let key = ot_client::domain::SettingKey::AppWelcomeDone;
            let event = match client.get_setting(SettingsScope::Global, key).await {
                Ok(entry) => crate::welcome::Event::Loaded {
                    done: entry.value.as_bool().unwrap_or(false),
                },
                Err(failure) => {
                    out.failed(&failure);
                    crate::welcome::Event::LoadFailed(failure)
                }
            };
            out.send(Event::Welcome(event));
        })
        .await,
        Effect::MarkWelcomeDone => Box::pin(async {
            let key = ot_client::domain::SettingKey::AppWelcomeDone;
            // A failure only means the page comes back on the next launch.
            if let Err(failure) = client
                .set_setting(SettingsScope::Global, key, serde_json::Value::Bool(true))
                .await
            {
                out.failed(&failure);
            }
        })
        .await,
        Effect::PlanUpdateEverything => Box::pin(async {
            let event = crate::updates::Event::Planned {
                agents: client.agents_list().await,
                machines: client
                    .machines()
                    .await
                    .map(|all| all.into_iter().map(|machine| machine.name).collect()),
            };
            out.send(Event::Settings(settings::Event::Updates(event)));
        })
        .await,
        Effect::UpdateEverythingAgent { driver } => Box::pin(async {
            let result = client.agents_update(driver.clone()).await;
            out.send(Event::Settings(settings::Event::Updates(
                crate::updates::Event::AgentDone { driver, result },
            )));
        })
        .await,
        Effect::UpdateLinkedMachine { name, track } => Box::pin(async {
            let (out, machine) = (out.clone(), name.clone());
            client
                .update_machine(
                    name,
                    track,
                    Box::new(move |progress| {
                        out.send(Event::Settings(settings::Event::Updates(
                            crate::updates::Event::MachineProgress {
                                name: machine.clone(),
                                progress,
                            },
                        )));
                    }),
                )
                .await;
        })
        .await,
        Effect::PushUpdateTrack { track, only } => Box::pin(async {
            let names = match only {
                Some(names) => names,
                // No list (a phone, an older daemon) is no linked machine to tell.
                None => client.machines().await.map_or_else(
                    |_| Vec::new(),
                    |all| all.into_iter().map(|machine| machine.name).collect(),
                ),
            };
            // All at once: one that does not answer must not hold the others back.
            futures_util::future::join_all(names.into_iter().map(|name| {
                let track = track.clone();
                async move {
                    let reached = client
                        .push_update_track(name.clone(), track)
                        .await
                        .is_ok();
                    out.send(Event::Settings(settings::Event::Updates(
                        crate::updates::Event::TrackPushed { name, reached },
                    )));
                }
            }))
            .await;
        })
        .await,
        Effect::CheckUpdatesForRun => Box::pin(async {
            let result = client.updates_check(None).await;
            out.send(Event::Settings(settings::Event::Updates(
                crate::updates::Event::LocalChecked(result),
            )));
        })
        .await,
        Effect::LoadUpdates => Box::pin(async {
            let event = match client.updates_status().await {
                Ok(status) => crate::updates::Event::Status(status),
                Err(failure) => crate::updates::Event::Failed(failure),
            };
            out.send(Event::Settings(settings::Event::Updates(event)));
        })
        .await,
        Effect::CheckUpdates { track } => Box::pin(async {
            let event = match client.updates_check(track).await {
                Ok(status) => crate::updates::Event::Status(status),
                Err(failure) => {
                    out.failed(&failure);
                    crate::updates::Event::Failed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::Updates(event)));
        })
        .await,
        Effect::InstallUpdate { now } => Box::pin(async {
            let event = match client.updates_apply(now).await {
                Ok(status) => crate::updates::Event::Status(status),
                Err(failure) => {
                    out.failed(&failure);
                    crate::updates::Event::Failed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::Updates(event)));
        })
        .await,
        Effect::WriteUpdateSetting { key, value } => Box::pin(async {
            if let Err(failure) = client.set_setting(SettingsScope::Global, key, value).await {
                out.failed(&failure);
                out.send(Event::Settings(settings::Event::Updates(
                    crate::updates::Event::Failed(failure),
                )));
            }
        })
        .await,
        Effect::LoadWake => Box::pin(async {
            let event = match client.wake_setting().await {
                Ok(state) => settings::Event::WakeLoaded(state),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::WakeFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::SetWake { enabled } => Box::pin(async {
            let update = WakeSettingUpdate {
                enabled: Some(enabled),
            };
            let event = match client.set_wake_setting(update).await {
                Ok(state) => settings::Event::WakeChanged(state),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::WakeChangeFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        effect @ (Effect::LoadAgentFeedback { .. }
        | Effect::LoadAgentFeedbackMode
        | Effect::ApproveAgentFeedback { .. }
        | Effect::DeclineAgentFeedback { .. }
        | Effect::SetAgentFeedbackMode { .. }) => agent_feedback::perform(client, effect, out).await,
        Effect::LoadAutomationLimit => automation_limit::load(client, out).await,
        Effect::SaveAutomationLimit { most } => automation_limit::save(client, most, out).await,
        Effect::LoadPower { delay, generation } => Box::pin(async {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let event = match client.power_status().await {
                Ok(status) => crate::power_settings::Event::Loaded { generation, status },
                Err(failure) => {
                    out.failed(&failure);
                    crate::power_settings::Event::LoadFailed {
                        generation,
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::Power(event)));
        })
        .await,
        Effect::SetPowerProfile { profile } => Box::pin(async {
            let value = serde_json::Value::String(profile.as_str().to_owned());
            let saved = client
                .set_setting(SettingsScope::Global, SettingKey::PowerProfile, value)
                .await
                .map(drop)
                .inspect_err(|failure| out.failed(failure));
            out.send(Event::Settings(settings::Event::Power(
                crate::power_settings::Event::Saved(saved),
            )));
        })
        .await,
        Effect::SetAwakeDuringTurns { on } => Box::pin(async {
            let update = KeepAwakeSettingUpdate {
                during_turns: Some(on),
                ..KeepAwakeSettingUpdate::default()
            };
            let saved = client
                .set_keep_awake_setting(update)
                .await
                .map(drop)
                .inspect_err(|failure| out.failed(failure));
            out.send(Event::Settings(settings::Event::Power(
                crate::power_settings::Event::Saved(saved),
            )));
        })
        .await,
        Effect::LoadKeepAwake => Box::pin(async {
            let event = match client.keep_awake_setting().await {
                Ok(state) => settings::Event::KeepAwakeLoaded(state),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::KeepAwakeFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::SetKeepAwake { enabled } => Box::pin(async {
            let update = KeepAwakeSettingUpdate {
                enabled: Some(enabled),
                ..KeepAwakeSettingUpdate::default()
            };
            let event = match client.set_keep_awake_setting(update).await {
                Ok(state) => settings::Event::KeepAwakeChanged(state),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::KeepAwakeChangeFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::LoadPermissions => Box::pin(async {
            let event = match client.permissions().await {
                Ok(statuses) => settings::Event::PermissionsLoaded(statuses),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::PermissionsFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::RequestScreenRecording => Box::pin(async {
            let event = match client
                .request_permission(ot_client::Permission::ScreenRecording)
                .await
            {
                Ok(status) => settings::Event::ScreenRecordingAsked(status),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::ScreenRecordingAskFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::LoadPermissionSettings { scope } => {
            let key = ot_client::domain::SettingKey::ChatDefaultAccess;
            let loaded = thread_settings::own_and_inherited(client, scope, key).await;
            let event = match loaded {
                Ok((own, inherited)) => permission_settings::Event::Loaded { own, inherited },
                Err(failure) => {
                    out.failed(&failure);
                    permission_settings::Event::LoadFailed { scope, failure }
                }
            };
            out.send(Event::Settings(settings::Event::Permissions(event)));
        }
        Effect::LoadSessionImportScan => Box::pin(async {
            let event = match client.session_import_scan().await {
                Ok(scan) => crate::session_import::Event::Scanned(Box::new(scan)),
                Err(failure) => crate::session_import::Event::ScanFailed(failure),
            };
            out.send(Event::Settings(settings::Event::Import(event)));
        })
        .await,
        Effect::StartSessionImport { folders } => Box::pin(async {
            let request = ot_client::SessionImportRequest {
                folders,
                all: false,
                sources: Vec::new(),
            };
            let event = match client.session_import_start(request).await {
                Ok(progress) => crate::session_import::Event::Progress(Box::new(progress)),
                Err(failure) => {
                    out.failed(&failure);
                    crate::session_import::Event::StartFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::Import(event)));
        })
        .await,
        Effect::PollSessionImport { delay } => Box::pin(async {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let event = match client.session_import_progress().await {
                Ok(progress) => crate::session_import::Event::Progress(Box::new(progress)),
                Err(failure) => crate::session_import::Event::ProgressFailed(failure),
            };
            out.send(Event::Settings(settings::Event::Import(event)));
        })
        .await,
        Effect::CancelSessionImport => Box::pin(async {
            let event = match client.session_import_cancel().await {
                Ok(progress) => crate::session_import::Event::Progress(Box::new(progress)),
                Err(failure) => crate::session_import::Event::ProgressFailed(failure),
            };
            out.send(Event::Settings(settings::Event::Import(event)));
        })
        .await,
        Effect::DismissSessionImportCard => Box::pin(async {
            // Remembered here at once; a failure only means the card may come back next run.
            let _ = client.session_import_dismiss_card().await;
        })
        .await,
        Effect::LoadSecretsStatus => Box::pin(async {
            let event = match client.secrets_status().await {
                Ok(status) => secrets_settings::Event::Loaded(status),
                Err(failure) => {
                    out.failed(&failure);
                    secrets_settings::Event::LoadFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::Secrets(event)));
        })
        .await,
        Effect::SaveSecretsSettings { update } => Box::pin(async {
            let event = match client.set_secrets(update).await {
                Ok(status) => secrets_settings::Event::Saved(status),
                Err(failure) => {
                    out.failed(&failure);
                    secrets_settings::Event::SaveFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::Secrets(event)));
        })
        .await,
        Effect::RefreshSecrets => Box::pin(async {
            let event = match client.refresh_secrets().await {
                Ok(status) => secrets_settings::Event::Saved(status),
                Err(failure) => {
                    out.failed(&failure);
                    secrets_settings::Event::SaveFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::Secrets(event)));
        })
        .await,
        Effect::CheckSecretReference { reference } => Box::pin(async {
            let result = client.check_secret_reference(reference.clone()).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            let event = secrets_settings::Event::Checked { reference, result };
            out.send(Event::Settings(settings::Event::Secrets(event)));
        })
        .await,
        Effect::LoadDevicesStatus => Box::pin(async {
            let event = match client.devices_status().await {
                Ok(status) => crate::devices_settings::Event::StatusLoaded(status),
                Err(failure) => {
                    out.failed(&failure);
                    crate::devices_settings::Event::StatusFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::HostDevices(event)));
        })
        .await,
        Effect::LoadAgentsUseDevices => Box::pin(async {
            let event = match client
                .get_setting(SettingsScope::Global, crate::devices_settings::KEY)
                .await
            {
                Ok(entry) => crate::devices_settings::Event::AllowedLoaded(entry),
                Err(failure) => {
                    out.failed(&failure);
                    crate::devices_settings::Event::AllowedLoadFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::HostDevices(event)));
        })
        .await,
        Effect::WriteAgentsUseDevices { on } => Box::pin(async {
            let event = match client
                .set_setting(
                    SettingsScope::Global,
                    crate::devices_settings::KEY,
                    serde_json::Value::Bool(on),
                )
                .await
            {
                Ok(entry) => crate::devices_settings::Event::AllowedLoaded(entry),
                Err(failure) => {
                    out.failed(&failure);
                    crate::devices_settings::Event::AllowedWriteFailed(failure)
                }
            };
            out.send(Event::Settings(settings::Event::HostDevices(event)));
        })
        .await,
        Effect::LoadDeviceSources => Box::pin(async {
            let event = match client.device_sources().await {
                Ok(sources) => DeviceSourcesEvent::Loaded(sources),
                Err(failure) => {
                    out.failed(&failure);
                    DeviceSourcesEvent::LoadFailed(failure)
                }
            };
            out.device_sources(event);
        })
        .await,
        Effect::TestDeviceSource { target } => Box::pin(async {
            let result = client.test_device_source(target.clone()).await;
            let result = result.inspect_err(|failure| out.failed(failure));
            out.device_sources(DeviceSourcesEvent::Tested { target, result });
        })
        .await,
        Effect::AddDeviceSource { target } => Box::pin(async {
            let result = client.add_device_source(target).await;
            let result = result.inspect_err(|failure| out.failed(failure));
            out.device_sources(DeviceSourcesEvent::Added { result });
        })
        .await,
        Effect::RemoveDeviceSource { target } => Box::pin(async {
            let result = client.remove_device_source(target.clone()).await;
            let result = result.inspect_err(|failure| out.failed(failure));
            out.device_sources(DeviceSourcesEvent::Removed { target, result });
        })
        .await,
        Effect::CheckDeviceVersions => Box::pin(async {
            let result = client.device_versions().await;
            let result = result.inspect_err(|failure| out.failed(failure));
            out.device_versions(DeviceVersionsEvent::Checked(result));
        })
        .await,
        Effect::UpdateDeviceHelper { place } => Box::pin(async {
            let result = client.update_device_helper(place.clone()).await;
            let result = result.inspect_err(|failure| out.failed(failure));
            out.device_versions(DeviceVersionsEvent::Updated { place, result });
        })
        .await,
        Effect::InspectSetting { setting, scope } => Box::pin(async {
            let event = match client.inspect_setting(setting.clone(), scope).await {
                Ok(inspection) => setting_inspector::Event::Loaded(inspection),
                Err(failure) => {
                    out.failed(&failure);
                    setting_inspector::Event::LoadFailed {
                        setting,
                        scope,
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::Inspector(event)));
        })
        .await,
        Effect::LoadGlobalSettings { settings: wanted } => Box::pin(async {
            let read = global_settings::load(client, wanted, out).await;
            out.send(Event::Settings(settings::Event::GlobalSettingsLoaded(read)));
        })
        .await,
        Effect::WriteGlobalSetting { setting, value } => Box::pin(async {
            let result = global_settings::write(client, setting.clone(), value).await;
            let result = result.inspect_err(|failure| out.failed(failure));
            let event = settings::Event::GlobalSettingWritten { setting, result };
            out.send(Event::Settings(event));
        })
        .await,
        Effect::ClearSettingOverrides { setting } => Box::pin(async {
            let event = match client.clear_setting_overrides(setting.clone()).await {
                Ok(_) => setting_inspector::Event::Cleared { setting },
                Err(failure) => {
                    out.failed(&failure);
                    setting_inspector::Event::ClearFailed { setting, failure }
                }
            };
            out.send(Event::Settings(settings::Event::Inspector(event)));
        })
        .await,
        Effect::LoadAgentSwitches { scope } => {
            Box::pin(agent_switches::load(client, scope, out)).await;
        }
        Effect::WriteAgentSwitch { scope, driver, on } => Box::pin(async {
            let result = agent_switches::write(client, scope, &driver, on).await;
            agent_switches::written(out, scope, result);
        })
        .await,
        Effect::ResetAgentSwitches { scope } => Box::pin(async {
            let key = ot_client::domain::SettingKey::AgentsEnabled;
            let result = client.clear_setting(scope, key).await;
            agent_switches::written(out, scope, result.map(drop));
        })
        .await,
        Effect::LoadThreadSettings { scope } => Box::pin(async {
            let event = match thread_settings::load(client, scope).await {
                Ok(loaded) => loaded,
                Err(failure) => {
                    out.failed(&failure);
                    crate::thread_settings::Event::LoadFailed { scope, failure }
                }
            };
            out.send(Event::Settings(settings::Event::Threads(event)));
        })
        .await,
        Effect::WriteThreadSetting { scope, key, value } => Box::pin(async {
            let result = match value {
                Some(value) => client.set_setting(scope, key, value).await,
                None => client.clear_setting(scope, key).await,
            };
            thread_settings::written(out, scope, result.map(|_| ()));
        })
        .await,
        Effect::ResetThreadSettings { scope } => Box::pin(async {
            let mut result = Ok(());
            for key in crate::thread_settings::KEYS {
                // Clearing what a scope does not store is not an error.
                result = result.and(client.clear_setting(scope, key).await.map(|_| ()));
            }
            thread_settings::written(out, scope, result);
        })
        .await,
        Effect::WritePermissionSetting { scope, value } => Box::pin(async {
            let key = ot_client::domain::SettingKey::ChatDefaultAccess;
            let result = match value {
                Some(value) => client.set_setting(scope, key, value).await,
                None => client.clear_setting(scope, key).await,
            };
            let event = match result {
                Ok(_) => permission_settings::Event::Written { scope },
                Err(failure) => {
                    out.failed(&failure);
                    permission_settings::Event::WriteFailed { scope, failure }
                }
            };
            out.send(Event::Settings(settings::Event::Permissions(event)));
        })
        .await,
        Effect::LoadNewThreadDefaults => Box::pin(async {
            let (access, agents, (), ()) = tokio::join!(
                client.chat_access_defaults(),
                client.chat_agent_defaults(),
                agent_switches::load_off(client, out),
                load_thread_modes(client, out)
            );
            match access {
                Ok(defaults) => out.send(Event::Composer(composer::Event::AccessDefaultsLoaded(
                    defaults,
                ))),
                // The composer keeps the last ones; the daemon applies the current ones anyway.
                Err(failure) => out.failed(&failure),
            }
            if let Ok(defaults) = agents {
                out.send(Event::Composer(composer::Event::AgentDefaultsLoaded(
                    defaults,
                )));
            }
        })
        .await,
        Effect::SaveDefaultThreadMode { scope, mode, token } => Box::pin(async {
            let key = SettingKey::ChatDefaultThreadMode;
            let saved = match mode {
                Some(mode) => client
                    .set_setting(scope, key, serde_json::Value::from(mode.as_str()))
                    .await
                    .map(drop),
                None => client.clear_setting(scope, key).await.map(drop),
            };
            let state = match saved {
                Ok(()) => {
                    load_thread_modes(client, out).await;
                    client.worktree_settings(scope).await
                }
                Err(failure) => Err(failure),
            };
            let event = match state {
                Ok(state) => worktrees::Event::Saved { token, state },
                Err(failure) => {
                    out.failed(&failure);
                    worktrees::Event::Failed {
                        token,
                        scope,
                        field: Some(WorktreeField::ThreadMode),
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::Worktrees(event)));
        })
        .await,
        Effect::LoadSettingsOverrides => Box::pin(async {
            match client.settings_overrides().await {
                Ok(overrides) => {
                    out.send(Event::Settings(settings::Event::OverridesLoaded(overrides)))
                }
                // The status line goes without its count; the page itself still works.
                Err(failure) => out.failed(&failure),
            }
        })
        .await,
        Effect::LoadWorktreeSettings { scope } => Box::pin(async {
            load_thread_modes(client, out).await;
            let event = match client.worktree_settings(scope).await {
                Ok(state) => worktrees::Event::Loaded { state },
                Err(failure) => {
                    out.failed(&failure);
                    worktrees::Event::LoadFailed { scope, failure }
                }
            };
            out.send(Event::Settings(settings::Event::Worktrees(event)));
        })
        .await,
        Effect::SaveWorktreeSettings {
            scope,
            patch,
            field,
            token,
        } => Box::pin(async {
            let event = match client.set_worktree_settings(scope, patch).await {
                Ok(state) => worktrees::Event::Saved { token, state },
                Err(failure) => {
                    out.failed(&failure);
                    worktrees::Event::Failed {
                        token,
                        scope,
                        field,
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::Worktrees(event)));
        })
        .await,
        Effect::SaveRepositoriesLocation { value, token } => Box::pin(async {
            let scope = SettingsScope::Global;
            let key = SettingKey::RepositoriesLocation;
            let saved = match value {
                Some(text) => client
                    .set_setting(scope, key, serde_json::Value::String(text))
                    .await
                    .map(drop),
                None => client.clear_setting(scope, key).await.map(drop),
            };
            let state = match saved {
                Ok(()) => client.worktree_settings(scope).await,
                Err(failure) => Err(failure),
            };
            let event = match state {
                Ok(state) => worktrees::Event::Saved { token, state },
                Err(failure) => {
                    out.failed(&failure);
                    worktrees::Event::Failed {
                        token,
                        scope,
                        field: Some(WorktreeField::RepositoriesLocation),
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::Worktrees(event)));
        })
        .await,
        Effect::ResetWorktreeSettings {
            scope,
            thread_mode,
            token,
        } => Box::pin(async {
            let cleared = if thread_mode {
                let key = SettingKey::ChatDefaultThreadMode;
                let cleared = client.clear_setting(scope, key).await.map(drop);
                load_thread_modes(client, out).await;
                cleared
            } else {
                Ok(())
            };
            let reset = match cleared {
                Ok(()) => client.reset_worktree_settings(scope).await,
                Err(failure) => Err(failure),
            };
            let event = match reset {
                Ok(state) => worktrees::Event::Saved { token, state },
                Err(failure) => {
                    out.failed(&failure);
                    worktrees::Event::Failed {
                        token,
                        scope,
                        field: None,
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::Worktrees(event)));
        })
        .await,
        Effect::PreviewWorktreeCleanup { scope, token } => Box::pin(async {
            let event = match client.worktree_cleanup_preview(scope).await {
                Ok(entries) => worktrees::Event::PreviewLoaded {
                    token,
                    scope,
                    entries,
                },
                Err(failure) => {
                    out.failed(&failure);
                    worktrees::Event::PreviewFailed { token, failure }
                }
            };
            out.send(Event::Settings(settings::Event::Worktrees(event)));
        })
        .await,
        Effect::RunWorktreeCleanup { scope, token } => Box::pin(async {
            let event = match client.worktree_cleanup_now(scope).await {
                Ok(entries) => worktrees::Event::CleanupRan {
                    token,
                    scope,
                    entries,
                },
                Err(failure) => {
                    out.failed(&failure);
                    worktrees::Event::CleanupFailed { token, failure }
                }
            };
            out.send(Event::Settings(settings::Event::Worktrees(event)));
        })
        .await,
        Effect::LoadWorktreeCleanupLog {
            scope,
            token,
            after,
        } => Box::pin(async {
            let append = after.is_some();
            let event = match client.worktree_cleanup_log(scope, after, None).await {
                Ok(page) => worktrees::Event::CleanupLogLoaded {
                    token,
                    scope,
                    page,
                    append,
                },
                Err(failure) => {
                    out.failed(&failure);
                    worktrees::Event::CleanupLogFailed { token, failure }
                }
            };
            out.send(Event::Settings(settings::Event::Worktrees(event)));
        })
        .await,
        Effect::LoadSourceControl { scope, refresh } => Box::pin(async {
            let event = match client.source_control_status(scope, refresh).await {
                Ok(status) => source_control::Event::Loaded { status },
                Err(failure) => {
                    out.failed(&failure);
                    source_control::Event::LoadFailed { scope, failure }
                }
            };
            out.send(Event::Settings(settings::Event::SourceControl(event)));
        })
        .await,
        Effect::WriteSourceControl { scope, key, value } => Box::pin(async {
            let result = match value {
                Some(value) => client.set_setting(scope, key, value).await,
                None => client.clear_setting(scope, key).await,
            };
            let event = match result {
                Ok(_) => source_control::Event::Written { scope },
                Err(failure) => {
                    out.failed(&failure);
                    source_control::Event::WriteFailed {
                        scope,
                        key,
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::SourceControl(event)));
        })
        .await,
        Effect::SaveForgeCredential { scope, update } => Box::pin(async {
            let kind = update.kind;
            let event = match client.set_forge_credential(update).await {
                Ok(status) => source_control::Event::CredentialChanged { scope, status },
                Err(failure) => {
                    out.failed(&failure);
                    source_control::Event::CredentialFailed {
                        scope,
                        kind,
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::SourceControl(event)));
        })
        .await,
        Effect::ClearForgeCredential {
            scope,
            kind,
            host,
            repository_id,
        } => Box::pin(async {
            let event = match client
                .clear_forge_credential(kind, host, repository_id)
                .await
            {
                Ok(status) => source_control::Event::CredentialChanged { scope, status },
                Err(failure) => {
                    out.failed(&failure);
                    source_control::Event::CredentialFailed {
                        scope,
                        kind,
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::SourceControl(event)));
        })
        .await,
        Effect::LoadAutomationWorktrees { token, scope } => Box::pin(async {
            let event = match client.automation_worktrees().await {
                Ok(rows) => automation_worktrees::Event::Loaded { token, rows },
                Err(failure) => {
                    out.failed(&failure);
                    automation_worktrees::Event::LoadFailed { token, failure }
                }
            };
            out.send(automation_worktrees_event(scope, event));
        })
        .await,
        Effect::LoadAutomationWorktreeSizes { token, ids, scope } => Box::pin(async {
            // A size that cannot be had is just left as "Calculating".
            if let Ok(sizes) = client.automation_worktree_sizes(ids).await {
                out.send(automation_worktrees_event(
                    scope,
                    automation_worktrees::Event::SizesLoaded { token, sizes },
                ));
            }
        })
        .await,
        Effect::RemoveAutomationWorktrees {
            token,
            ids,
            force,
            scope,
        } => Box::pin(async {
            let event = match client.remove_automation_worktrees(ids, force).await {
                Ok(report) => automation_worktrees::Event::Removed { token, report },
                Err(failure) => {
                    out.failed(&failure);
                    automation_worktrees::Event::ActionFailed { token, failure }
                }
            };
            out.send(automation_worktrees_event(scope, event));
        })
        .await,
        Effect::RemoveCleanAutomationWorktrees { token, scope } => Box::pin(async {
            let event = match client.remove_clean_automation_worktrees(scope).await {
                Ok(report) => automation_worktrees::Event::Removed { token, report },
                Err(failure) => {
                    out.failed(&failure);
                    automation_worktrees::Event::ActionFailed { token, failure }
                }
            };
            out.send(automation_worktrees_event(scope, event));
        })
        .await,
        Effect::PruneAutomationBranches { token } => Box::pin(async {
            let event = match client.prune_automation_branches().await {
                Ok(branches) => automation_worktrees::Event::Pruned { token, branches },
                Err(failure) => {
                    out.failed(&failure);
                    automation_worktrees::Event::ActionFailed { token, failure }
                }
            };
            out.send(Event::Settings(settings::Event::AutomationWorktrees(event)));
        })
        .await,
        Effect::LoadMcpServers => Box::pin(async {
            let event = match client.mcp_list_servers().await {
                Ok(instances) => match client.mcp_list_catalog().await {
                    Ok(catalog) => mcp::Event::Loaded { instances, catalog },
                    Err(failure) => {
                        out.failed(&failure);
                        mcp::Event::LoadFailed { failure }
                    }
                },
                Err(failure) => {
                    out.failed(&failure);
                    mcp::Event::LoadFailed { failure }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(event)));
        })
        .await,
        Effect::AddMcpServer { new, secrets } => Box::pin(async {
            let event = match client.mcp_add_server(new).await {
                Ok(state) => {
                    let id = McpInstanceRef::Id(state.instance.id);
                    let mut saved = Vec::new();
                    let mut failures = Vec::new();
                    for (field, value) in secrets {
                        match client
                            .mcp_save_secret(id.clone(), field.clone(), value.expose().to_owned())
                            .await
                        {
                            Ok(done) => saved.push(done),
                            Err(failure) => {
                                out.failed(&failure);
                                failures.push(mcp::McpSecretFailure {
                                    field,
                                    message: failure.message,
                                });
                            }
                        }
                    }
                    mcp::Event::Added {
                        state,
                        saved,
                        failures,
                    }
                }
                Err(failure) => {
                    out.failed(&failure);
                    mcp::Event::AddFailed { failure }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(event)));
        })
        .await,
        Effect::UpdateMcpServer { instance, patch } => Box::pin(async {
            let event = match client.mcp_update_server(instance.into(), patch).await {
                Ok(state) => mcp::Event::Written { state },
                Err(failure) => {
                    out.failed(&failure);
                    mcp::Event::WriteFailed { failure }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(event)));
        })
        .await,
        Effect::SetMcpEnabled {
            instance,
            scope,
            enabled,
        } => Box::pin(async {
            let event = match client
                .mcp_set_server_enabled(instance.into(), scope, enabled)
                .await
            {
                Ok(state) => mcp::Event::Written { state },
                Err(failure) => {
                    out.failed(&failure);
                    mcp::Event::WriteFailed { failure }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(event)));
        })
        .await,
        Effect::SaveMcpSecret {
            instance,
            field,
            value,
        } => Box::pin(async {
            let event = match client
                .mcp_save_secret(instance.into(), field.clone(), value.expose().to_owned())
                .await
            {
                Ok(saved) => mcp::Event::SecretSaved {
                    instance_id: instance,
                    saved,
                },
                Err(failure) => {
                    out.failed(&failure);
                    mcp::Event::SecretFailed {
                        instance_id: instance,
                        field,
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(event)));
        })
        .await,
        Effect::StartMcpSignIn { instance } => Box::pin(async {
            let event = match client.mcp_start_sign_in(instance.into()).await {
                Ok(started) => mcp::Event::SignInStarted {
                    instance_id: instance,
                    started,
                },
                Err(failure) => {
                    out.failed(&failure);
                    mcp::Event::SignInFailed {
                        instance_id: instance,
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(event)));
        })
        .await,
        Effect::SignOutMcp { instance } => Box::pin(async {
            let event = match client.mcp_sign_out(instance.into()).await {
                Ok(state) => mcp::Event::Written { state },
                Err(failure) => {
                    out.failed(&failure);
                    mcp::Event::WriteFailed { failure }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(event)));
        })
        .await,
        Effect::SaveMcpOAuthClient {
            instance,
            client_id,
            client_secret,
        } => Box::pin(async {
            let secret = client_secret.map(|secret| secret.expose().to_owned());
            let event = match client
                .mcp_set_oauth_client(instance.into(), client_id, secret)
                .await
            {
                Ok(state) => mcp::Event::Written { state },
                Err(failure) => {
                    out.failed(&failure);
                    mcp::Event::WriteFailed { failure }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(event)));
        })
        .await,
        Effect::RemoveMcpServer { instance } => Box::pin(async {
            let event = match client.mcp_remove_server(instance.into()).await {
                Ok(()) => mcp::Event::Removed {
                    instance_id: instance,
                },
                Err(failure) => {
                    out.failed(&failure);
                    mcp::Event::WriteFailed { failure }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(event)));
        })
        .await,
        Effect::SetMcpRepositoryTransport {
            instance,
            repository,
            transport,
        } => Box::pin(async {
            let event = match client
                .mcp_set_repository_transport(instance.into(), repository, transport)
                .await
            {
                Ok(state) => mcp::Event::Written { state },
                Err(failure) => {
                    out.failed(&failure);
                    mcp::Event::WriteFailed { failure }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(event)));
        })
        .await,
        Effect::LoadSkillCatalog { generation } => Box::pin(async {
            let outcome = client.skills_catalog().await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::SkillLibrary(skill_library::Event::Catalog {
                generation,
                outcome,
            }));
        })
        .await,
        Effect::LoadSkillUsage {
            days,
            filter,
            generation,
        } => Box::pin(async {
            let outcome = client
                .usage_skills(days, filter.agent, filter.repository, filter.path)
                .await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::SkillLibrary(skill_library::Event::Usage {
                generation,
                outcome,
            }));
        })
        .await,
        Effect::LoadSkillDetail {
            skill,
            days,
            generation,
        } => Box::pin(async {
            let outcome = client.usage_skill(skill, days).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::SkillLibrary(skill_library::Event::Detail {
                generation,
                outcome,
            }));
        })
        .await,
        Effect::LoadSkillCalls {
            skill,
            days,
            after,
            generation,
        } => Box::pin(async {
            let more = after.is_some();
            let outcome = client.usage_skill_calls(skill, days, after).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::SkillLibrary(skill_library::Event::Calls {
                generation,
                more,
                outcome,
            }));
        })
        .await,
        Effect::CompareSkillCopies {
            skill,
            from,
            to,
            file,
            generation,
        } => Box::pin(async {
            let outcome = client.skills_compare_copies(skill, from, to, file).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::SkillLibrary(skill_library::Event::Comparison {
                generation,
                outcome,
            }));
        })
        .await,
        Effect::LoadSkills => Box::pin(async {
            let event = match client.skills_list().await {
                Ok(skills) => mcp::Event::SkillsLoaded { skills },
                Err(failure) => {
                    out.failed(&failure);
                    mcp::Event::SkillsLoadFailed { failure }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(event)));
        })
        .await,
        Effect::SetSkillHidden {
            name,
            scope,
            hidden,
        } => Box::pin(async {
            let event = match client.skills_set_hidden(name, scope, hidden).await {
                Ok(skills) => mcp::Event::SkillsLoaded { skills },
                Err(failure) => {
                    out.failed(&failure);
                    mcp::Event::SkillsWriteFailed { failure }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(event)));
        })
        .await,
        Effect::ScanMcpImport { repository } => Box::pin(async {
            let event = match client.mcp_import_scan(repository).await {
                Ok(scan) => McpImportEvent::Scanned {
                    repository_id: repository,
                    scan,
                },
                Err(failure) => {
                    out.failed(&failure);
                    McpImportEvent::ScanFailed {
                        repository_id: repository,
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(mcp::Event::Import(
                event,
            ))));
        })
        .await,
        Effect::FindMcpDuplicates => Box::pin(async {
            let event = match client.mcp_find_duplicates().await {
                Ok(found) => McpMergeEvent::Found { found },
                // Reading is quiet: the action simply does not show.
                Err(failure) => McpMergeEvent::FindFailed { failure },
            };
            out.send(Event::Settings(settings::Event::Mcp(mcp::Event::Merge(
                event,
            ))));
        })
        .await,
        Effect::MergeMcpDuplicates => Box::pin(async {
            let event = match client.mcp_merge_duplicates().await {
                Ok(merged) => McpMergeEvent::Merged { merged },
                Err(failure) => {
                    out.failed(&failure);
                    McpMergeEvent::MergeFailed { failure }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(mcp::Event::Merge(
                event,
            ))));
        })
        .await,
        Effect::ImportMcpServers { repository, picks } => Box::pin(async {
            let event = match client.mcp_import_servers(repository, picks).await {
                Ok(imported) => McpImportEvent::Imported {
                    repository_id: repository,
                    imported,
                },
                Err(failure) => {
                    out.failed(&failure);
                    McpImportEvent::ImportFailed {
                        repository_id: repository,
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::Mcp(mcp::Event::Import(
                event,
            ))));
        })
        .await,
        Effect::LoadChats {
            after,
            generation,
            view,
            filter,
        } => Box::pin(async {
            let more = after.is_some();
            use ot_client::domain::ChatListView as View;
            let event = match (client.chat_list(after, None, view, filter).await, view) {
                (Ok(page), View::Settled) => chat_list::Event::SettledLoaded {
                    generation,
                    more,
                    page,
                },
                (Ok(page), View::Snoozed) => chat_list::Event::SnoozedLoaded {
                    generation,
                    more,
                    page,
                },
                (Ok(page), View::Active | View::Archived) => chat_list::Event::Loaded {
                    generation,
                    more,
                    page,
                },
                (Err(failure), view) => {
                    out.failed(&failure);
                    match view {
                        View::Settled => chat_list::Event::SettledLoadFailed {
                            generation,
                            more,
                            failure,
                        },
                        View::Snoozed => chat_list::Event::SnoozedLoadFailed {
                            generation,
                            more,
                            failure,
                        },
                        View::Active | View::Archived => chat_list::Event::LoadFailed {
                            generation,
                            more,
                            failure,
                        },
                    }
                }
            };
            out.send(Event::ChatList(event));
        })
        .await,
        Effect::CountChatStates {
            token,
            title,
            project_id,
        } => Box::pin(async {
            if let Ok(counts) = client.chat_counts(title, project_id, None).await {
                out.send(Event::ChatList(chat_list::Event::StateCountsLoaded {
                    token,
                    counts,
                }));
            }
        })
        .await,
        Effect::CountChats { token } => Box::pin(async {
            if let Ok(total) = client.chat_count().await {
                out.send(Event::ChatList(chat_list::Event::Counted { token, total }));
            }
        })
        .await,
        Effect::RenameChat { chat_id, title } => Box::pin(async {
            let result = client.chat_rename(chat_id, title).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::Updated { chat }
            })));
        })
        .await,
        Effect::RegenerateTitle { chat_id } => Box::pin(async {
            let event = match client.chat_regenerate_title(chat_id).await {
                Ok(chat) => chat_list::Event::TitleRegenerated { chat },
                Err(failure) => {
                    out.failed(&failure);
                    chat_list::Event::TitleRegenerateFailed {
                        chat_id,
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::ChatList(event));
        })
        .await,
        Effect::UnlinkPullRequest { chat_id, url } => Box::pin(async {
            // The daemon publishes the chat as changed; only a refusal needs saying.
            if let Err(failure) = client.chat_unlink_pull_request(chat_id, url).await {
                out.send(Event::ChatList(chat_list::Event::ActionFailed {
                    message: failure.display(),
                }));
            }
        })
        .await,
        Effect::PinChat { chat_id, pinned } => Box::pin(async {
            let result = client.chat_pin(chat_id, pinned).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                if pinned {
                    chat_list::Event::Updated { chat }
                } else {
                    chat_list::Event::Unpinned { chat }
                }
            })));
        })
        .await,
        Effect::PlacePins { token, pin, ids } => {
            if let Some(chat_id) = pin
                && let Err(failure) = client.chat_pin(chat_id, true).await
            {
                out.send(Event::ChatList(group_failed(out, token, &failure)));
                return;
            }
            let event = match client.chat_pin_reorder(ids).await {
                Ok(_) => chat_list::Event::PinsReordered { token },
                Err(failure) => group_failed(out, token, &failure),
            };
            out.send(Event::ChatList(event));
        }
        Effect::RepinChat { chat_id, ids } => Box::pin(async {
            let result = client.chat_pin(chat_id, true).await;
            let event = chat_action(out, result, |chat| chat_list::Event::Repinned { chat });
            let pinned = matches!(event, chat_list::Event::Repinned { .. });
            out.send(Event::ChatList(event));
            if pinned && let Err(failure) = client.chat_pin_reorder(ids).await {
                out.failed(&failure);
            }
        })
        .await,
        Effect::LoadChatGroups => Box::pin(async {
            let event = match client.chat_groups().await {
                Ok(groups) => chat_list::Event::GroupsLoaded { groups },
                Err(failure) => {
                    out.failed(&failure);
                    chat_list::Event::GroupsLoadFailed
                }
            };
            out.send(Event::ChatList(event));
        })
        .await,
        Effect::CreateChatGroup {
            token,
            name,
            then_move,
        } => Box::pin(async {
            let event = match client.chat_group_create(name).await {
                Ok(group) => chat_list::Event::GroupCreated { group, then_move },
                Err(failure) => group_failed(out, token, &failure),
            };
            out.send(Event::ChatList(event));
        })
        .await,
        Effect::RenameChatGroup {
            token,
            group_id,
            name,
        } => Box::pin(async {
            let event = match client.chat_group_rename(group_id, name).await {
                Ok(group) => chat_list::Event::GroupRenamed { token, group },
                Err(failure) => group_failed(out, token, &failure),
            };
            out.send(Event::ChatList(event));
        })
        .await,
        Effect::DeleteChatGroup { token, group_id } => Box::pin(async {
            let event = match client.chat_group_delete(group_id).await {
                Ok(()) => chat_list::Event::GroupSettled { token },
                Err(failure) => group_failed(out, token, &failure),
            };
            out.send(Event::ChatList(event));
        })
        .await,
        Effect::ReorderChatGroups { token, ids } => Box::pin(async {
            let event = match client.chat_group_reorder(ids).await {
                Ok(groups) => chat_list::Event::GroupsReordered { token, groups },
                Err(failure) => group_failed(out, token, &failure),
            };
            out.send(Event::ChatList(event));
        })
        .await,
        Effect::PinChatGroup {
            token,
            group_id,
            pinned,
        } => Box::pin(async {
            let event = match client.chat_group_pin(group_id, pinned).await {
                Ok(group) => chat_list::Event::GroupPinned { token, group },
                Err(failure) => group_failed(out, token, &failure),
            };
            out.send(Event::ChatList(event));
        })
        .await,
        Effect::SetChatGroup {
            token,
            chat_id,
            group_id,
        } => Box::pin(async {
            let event = match client.chat_set_group(chat_id, group_id).await {
                Ok(chat) => chat_list::Event::ChatMoved { token, chat },
                Err(failure) => group_failed(out, token, &failure),
            };
            out.send(Event::ChatList(event));
        })
        .await,
        Effect::DeleteChat { chat_id } => Box::pin(async {
            let event = match client.chat_delete(chat_id).await {
                Ok(chat) => chat_list::Event::Deleted { chat },
                Err(failure) => {
                    out.failed(&failure);
                    chat_list::Event::DeleteFailed {
                        chat_id,
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::ChatList(event));
        })
        .await,
        Effect::RestoreChat { chat_id } => Box::pin(async {
            let result = client.chat_restore(chat_id).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::Restored { chat }
            })));
        })
        .await,
        Effect::ArchiveChat { chat_id } => Box::pin(async {
            let result = client.chat_archive(chat_id).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::Archived { chat }
            })));
        })
        .await,
        Effect::UnarchiveChat { chat_id } => Box::pin(async {
            let result = client.chat_unarchive(chat_id).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::Unarchived { chat }
            })));
        })
        .await,
        Effect::SettleChat { chat_id } => Box::pin(async {
            let result = client.chat_settle(chat_id, None).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::ChatSettled { chat }
            })));
        })
        .await,
        Effect::UnsettleChat { chat_id } => Box::pin(async {
            let result = client.chat_unsettle(chat_id, None).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::ChatUnsettled { chat }
            })));
        })
        .await,
        Effect::SnoozeChat { chat_id, until } => Box::pin(async {
            let result = client.chat_snooze(chat_id, until, None).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::ChatSnoozed { chat }
            })));
        })
        .await,
        Effect::WakeChat { chat_id } => Box::pin(async {
            let result = client.chat_wake(chat_id, None).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::ChatWoken { chat }
            })));
        })
        .await,
        Effect::ResumeChatAtReset { chat_id } => Box::pin(async {
            let result = client.chat_resume_at_reset(chat_id).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::Updated { chat }
            })));
        })
        .await,
        Effect::CancelChatResume { chat_id } => Box::pin(async {
            let result = client.chat_cancel_resume(chat_id).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::Updated { chat }
            })));
        })
        .await,
        Effect::SetAutoSettle {
            chat_id,
            auto_settle,
        } => Box::pin(async {
            let result = client.chat_set_auto_settle(chat_id, auto_settle).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::Updated { chat }
            })));
        })
        .await,
        Effect::SetChatBrowserProfile { chat_id, profile } => Box::pin(async {
            let event = match client.chat_set_browser_profile(chat_id, profile).await {
                Ok(chat) => composer::Event::BrowserProfileSaved(chat),
                Err(failure) => {
                    out.failed(&failure);
                    composer::Event::BrowserProfileSaveFailed { chat_id, failure }
                }
            };
            out.send(Event::Composer(event));
        })
        .await,
        Effect::SetChatBrowser { chat_id, browser } => Box::pin(async {
            let event = match client.chat_set_browser(chat_id, browser).await {
                Ok(chat) => composer::Event::BrowserSaved(chat),
                Err(failure) => {
                    out.failed(&failure);
                    composer::Event::BrowserSaveFailed { chat_id, failure }
                }
            };
            out.send(Event::Composer(event));
        })
        .await,
        Effect::SetChatDevices { chat_id, devices } => Box::pin(async {
            let event = match client.chat_set_devices(chat_id, devices).await {
                Ok(chat) => composer::Event::DevicesSaved(chat),
                Err(failure) => {
                    out.failed(&failure);
                    composer::Event::DevicesSaveFailed { chat_id, failure }
                }
            };
            out.send(Event::Composer(event));
        })
        .await,
        Effect::ResolveChatHits { ids } => Box::pin(async {
            let mut chats = Vec::new();
            for id in ids {
                if let Ok(Some(item)) = client.chat_get(id).await {
                    chats.push(item.chat);
                }
            }
            out.send(Event::ChatList(chat_list::Event::HitsResolved { chats }));
        })
        .await,
        Effect::MarkChatRead { chat_id } => Box::pin(async {
            let result = client.chat_mark_read(chat_id).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::Updated { chat }
            })));
        })
        .await,
        Effect::BulkChats {
            ids,
            action,
            group_id,
            until,
            from_group_id,
        } => Box::pin(async {
            let event = match client
                .chat_bulk(ids, action, group_id, until, from_group_id)
                .await
            {
                Ok(result) => chat_list::Event::BulkDone { action, result },
                Err(failure) => {
                    out.failed(&failure);
                    chat_list::Event::BulkFailed { action, failure }
                }
            };
            out.send(Event::ChatList(event));
        })
        .await,
        Effect::RestoreChats { token, chats } => Box::pin(async {
            let result = restore_chats(client, out, chats).await;
            out.send(Event::ChatList(chat_list::Event::BulkUndone {
                token,
                result,
            }));
        })
        .await,
        Effect::MarkChatUnread { chat_id } => Box::pin(async {
            let result = client.chat_mark_unread(chat_id).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::Updated { chat }
            })));
        })
        .await,
        Effect::ForkChat { chat_id } => Box::pin(async {
            let result = client.chat_fork(chat_id).await;
            out.send(Event::ChatList(chat_action(out, result, |chat| {
                chat_list::Event::Forked { chat }
            })));
        })
        .await,
        Effect::LoadConversation {
            chat_id,
            before,
            generation,
        } => Box::pin(async {
            let loaded = async {
                let row = async {
                    match before {
                        None => client.chat_get(chat_id).await,
                        Some(_) => Ok(None),
                    }
                };
                tokio::try_join!(row, client.chat_turns(chat_id, before, None))
            }
            .await;
            let event = match loaded {
                Ok((chat, page)) => conversation::Event::Loaded {
                    generation,
                    before,
                    chat: chat.map(Box::new),
                    page,
                },
                Err(failure) => {
                    out.failed(&failure);
                    conversation::Event::LoadFailed {
                        generation,
                        failure,
                    }
                }
            };
            out.send(Event::Conversation(event));
        })
        .await,
        Effect::LoadConversationPage {
            chat_id,
            before,
            limit,
            generation,
        } => Box::pin(async {
            let event = match client.chat_turns(chat_id, Some(before), Some(limit)).await {
                Ok(page) => conversation::Event::Loaded {
                    generation,
                    before: Some(before),
                    chat: None,
                    page,
                },
                Err(failure) => {
                    out.failed(&failure);
                    conversation::Event::LoadFailed {
                        generation,
                        failure,
                    }
                }
            };
            out.send(Event::Conversation(event));
        })
        .await,
        Effect::FindPause { generation, delay } => Box::pin(async {
            tokio::time::sleep(delay).await;
            out.send(Event::Conversation(conversation::Event::Find(
                conversation::FindEvent::PauseDue { generation },
            )));
        })
        .await,
        Effect::FindInThread {
            chat_id,
            query,
            generation,
        } => Box::pin(async {
            let event = match client.chat_find(chat_id, query).await {
                Ok(result) => conversation::FindEvent::Answered {
                    chat_id,
                    generation,
                    result,
                },
                Err(failure) => {
                    out.failed(&failure);
                    conversation::FindEvent::Failed {
                        chat_id,
                        generation,
                    }
                }
            };
            out.send(Event::Conversation(conversation::Event::Find(event)));
        })
        .await,
        Effect::LoadChatSession {
            chat_id,
            generation,
        } => match client.chat_session(chat_id).await {
            Ok(session) => out.send(Event::Conversation(conversation::Event::SessionLoaded {
                generation,
                session,
            })),
            // The drawer waits for the next `sessionChanged`; nothing else depends on it.
            Err(failure) => out.failed(&failure),
        },
        Effect::LoadChildren {
            chat_id,
            generation,
        } => match client.chat_children(chat_id).await {
            Ok(children) => out.send(Event::Conversation(conversation::Event::ChildrenLoaded {
                generation,
                children,
            })),
            // The Agents list waits for the next child event or tick.
            Err(failure) => out.failed(&failure),
        },
        Effect::TickChat { generation, delay } => Box::pin(async {
            tokio::time::sleep(delay).await;
            out.send(Event::Conversation(conversation::Event::Ticked {
                generation,
            }));
        })
        .await,
        Effect::AnnounceChat { generation, delay } => Box::pin(async {
            tokio::time::sleep(delay).await;
            out.send(Event::Conversation(conversation::Event::AnnouncementDue {
                generation,
            }));
        })
        .await,
        Effect::RunSessionCommand { chat_id, command } => Box::pin(async {
            let result = match command {
                SessionCommand::Clear => client.chat_clear(chat_id).await.map(Some),
                SessionCommand::Restart => client.chat_restart(chat_id).await.map(Some),
                // Its turn arrives on the stream; the session change follows when it succeeds.
                SessionCommand::Compact => client.chat_compact(chat_id).await.map(|_| None),
                // The app runs it as `Effect::ForkFromComposer`, which opens the fork.
                SessionCommand::Fork => client.chat_fork(chat_id).await.map(|_| None),
            };
            match result {
                Ok(change) => out.send(Event::Conversation(
                    conversation::Event::SessionCommandDone { change },
                )),
                Err(failure) => out.send(conversation_failed(out, &failure)),
            }
        })
        .await,
        Effect::CancelChat { chat_id } => match client.chat_cancel(chat_id).await {
            Ok(Some(turn)) => out.send(Event::Conversation(conversation::Event::TurnChanged {
                turn,
            })),
            Ok(None) => {}
            Err(failure) => out.send(conversation_failed(out, &failure)),
        },
        Effect::LoadNeedsYou { chat_id, token } => Box::pin(async {
            let event = match client.chat_turns(chat_id, None, Some(1)).await {
                Ok(page) => needs_you::Event::Loaded {
                    chat_id,
                    token,
                    page,
                },
                Err(_) => needs_you::Event::LoadFailed { chat_id, token },
            };
            out.send(Event::ChatList(chat_list::Event::NeedsYou(event)));
        })
        .await,
        Effect::LoadAutomationOffer {
            chat_id,
            turn_id,
            request_id,
        } => Box::pin(async {
            // A failed read offers nothing: the card keeps its other answers.
            let offer = client
                .chat_permission_automation_offer(chat_id, turn_id, request_id.clone())
                .await
                .ok()
                .flatten();
            out.send(Event::ChatList(chat_list::Event::NeedsYou(
                needs_you::Event::OfferLoaded {
                    chat_id,
                    turn_id,
                    request_id: request_id.clone(),
                    offer: offer.clone(),
                },
            )));
            out.send(Event::Conversation(
                conversation::Event::AutomationOfferLoaded {
                    turn_id,
                    request_id,
                    offer,
                },
            ));
        })
        .await,
        Effect::LoadPushHooks {
            chat_id,
            turn_id,
            request_id,
        } => Box::pin(async {
            // A failed read names no hook: the card is as it was.
            let hooks = client
                .chat_permission_push_hooks(chat_id, turn_id, request_id.clone())
                .await
                .unwrap_or_default();
            out.send(Event::ChatList(chat_list::Event::NeedsYou(
                needs_you::Event::PushHooksLoaded {
                    chat_id,
                    turn_id,
                    request_id: request_id.clone(),
                    hooks: hooks.clone(),
                },
            )));
            out.send(Event::Conversation(conversation::Event::PushHooksLoaded {
                turn_id,
                request_id,
                hooks,
            }));
        })
        .await,
        Effect::LoadRepositoryOffer {
            chat_id,
            turn_id,
            request_id,
        } => Box::pin(async {
            // A failed read offers nothing: the card keeps its other answers.
            let offer = client
                .chat_permission_repository_offer(chat_id, turn_id, request_id.clone())
                .await
                .ok()
                .flatten();
            out.send(Event::ChatList(chat_list::Event::NeedsYou(
                needs_you::Event::RepositoryOfferLoaded {
                    chat_id,
                    turn_id,
                    request_id: request_id.clone(),
                    offer: offer.clone(),
                },
            )));
            out.send(Event::Conversation(
                conversation::Event::RepositoryOfferLoaded {
                    turn_id,
                    request_id,
                    offer,
                },
            ));
        })
        .await,
        Effect::LoadRepositoryRules { repository_id } => Box::pin(async {
            let event = match client.repository_rules_list(repository_id).await {
                Ok(rules) => permission_settings::Event::RulesLoaded {
                    repository_id,
                    rules,
                },
                Err(failure) => {
                    out.failed(&failure);
                    permission_settings::Event::LoadFailed {
                        scope: ot_client::domain::SettingsScope::Repository(repository_id),
                        failure,
                    }
                }
            };
            out.send(Event::Settings(settings::Event::Permissions(event)));
        })
        .await,
        Effect::RevokeRepositoryRule {
            repository_id,
            rule_id,
        } => Box::pin(async {
            let scope = ot_client::domain::SettingsScope::Repository(repository_id);
            let event = match client.repository_rules_revoke(repository_id, rule_id).await {
                Ok(()) => permission_settings::Event::Written { scope },
                Err(failure) => {
                    out.failed(&failure);
                    permission_settings::Event::WriteFailed { scope, failure }
                }
            };
            out.send(Event::Settings(settings::Event::Permissions(event)));
        })
        .await,
        Effect::RespondPermission {
            chat_id,
            turn_id,
            request_id,
            choice,
            message,
            rule,
        } => Box::pin(async {
            // On success the stored `permissionResolved` event arrives on the stream and settles
            // the prompt; only a failure needs reporting.
            if let Err(failure) = client
                .chat_permission_respond(
                    chat_id,
                    turn_id,
                    request_id.clone(),
                    choice,
                    message,
                    rule,
                )
                .await
            {
                out.failed(&failure);
                // The Needs-you panel offers the request again, as the thread does.
                out.send(Event::ChatList(chat_list::Event::NeedsYou(
                    needs_you::Event::AnswerFailed {
                        chat_id,
                        request_id: request_id.clone(),
                    },
                )));
                out.send(Event::Conversation(
                    conversation::Event::PermissionAnswerFailed {
                        turn_id,
                        request_id,
                        message: failure.display(),
                    },
                ));
            }
        })
        .await,
        Effect::LoadWakeOnPr { chat_id } => Box::pin(async {
            // A failed read leaves the switch as it was: the next stream reads it again.
            match client.chat_wake_on_pr(chat_id).await {
                Ok(on) => out.send(Event::Conversation(conversation::Event::WakeOnPrLoaded {
                    chat_id,
                    on,
                })),
                Err(failure) => out.failed(&failure),
            }
        })
        .await,
        Effect::SetWakeOnPr { chat_id, on } => Box::pin(async {
            let event = match client.chat_set_wake_on_pr(chat_id, on).await {
                Ok(_) => conversation::Event::WakeOnPrSaved { chat_id },
                Err(failure) => {
                    out.failed(&failure);
                    conversation::Event::WakeOnPrSaveFailed {
                        chat_id,
                        on,
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Conversation(event));
        })
        .await,
        Effect::RevokeChatRule { chat_id, rule_id } => Box::pin(async {
            // On success the thread's session arrives again without the rule.
            if let Err(failure) = client.chat_rules_revoke(chat_id, rule_id).await {
                out.failed(&failure);
            }
        })
        .await,
        Effect::AnswerSecret {
            chat_id,
            turn_id,
            request_id,
            answer,
        } => Box::pin(async {
            // As with a permission answer, the stored `secretResolved` event settles the card.
            let declining = matches!(answer, ot_client::SecretAnswer::Decline { .. });
            let answered =
                client.chat_secrets_answer(chat_id, turn_id, request_id.clone(), answer);
            if let Err(failure) = answered.await {
                out.failed(&failure);
                out.send(Event::Conversation(
                    conversation::Event::SecretAnswerFailed {
                        turn_id,
                        request_id,
                        problem: conversation::not_sent(&failure, declining),
                    },
                ));
            }
        })
        .await,
        Effect::SecureKeys {
            chat_id,
            locals,
            secrets,
        } => Box::pin(async {
            let result = client.chat_secrets_add(chat_id, secrets).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::Composer(composer::Event::KeysSecured {
                locals,
                result,
            }));
        })
        .await,
        Effect::RemoveSecret { secret_id } => Box::pin(async {
            if let Err(failure) = client.chat_secrets_remove(secret_id).await {
                out.failed(&failure);
                if let Some(message) = failure.display() {
                    out.send(Event::Conversation(
                        conversation::Event::SecretRemoveFailed { message },
                    ));
                }
            }
        })
        .await,
        Effect::AnswerQuestion {
            chat_id,
            turn_id,
            request_id,
            answers,
            attachments,
        } => Box::pin(async {
            // As with a permission answer, the stored `questionAnswered` event settles the card.
            if let Err(failure) = client
                .chat_question_answer(chat_id, turn_id, request_id.clone(), answers, attachments)
                .await
            {
                out.failed(&failure);
                // The Needs-you panel offers the request again, as the thread does.
                out.send(Event::ChatList(chat_list::Event::NeedsYou(
                    needs_you::Event::AnswerFailed {
                        chat_id,
                        request_id: request_id.clone(),
                    },
                )));
                out.send(Event::Conversation(
                    conversation::Event::PermissionAnswerFailed {
                        turn_id,
                        request_id,
                        message: failure.display(),
                    },
                ));
            }
        })
        .await,
        Effect::ResolveApps {
            chat_id,
            calls,
            generation,
        } => Box::pin(async {
            let asked: Vec<ot_client::ChatAppCall> = calls
                .into_iter()
                .map(|(turn_id, call_id)| ot_client::ChatAppCall { turn_id, call_id })
                .collect();
            let answers = match client.chat_app_resolve_many(chat_id, asked.clone()).await {
                Ok(answers) => answers,
                // The whole ask failed: so did each call in it.
                Err(failure) => {
                    out.failed(&failure);
                    let message = failure.display().unwrap_or(failure.message);
                    asked
                        .into_iter()
                        .map(|call| ot_client::ChatAppResolution {
                            call_id: call.call_id,
                            app: None,
                            error: Some(message.clone()),
                        })
                        .collect()
                }
            };
            out.send(Event::Conversation(conversation::Event::AppsResolved {
                generation,
                answers,
            }));
        })
        .await,
        Effect::CallAppTool {
            chat_id,
            turn_id,
            call_id,
            request_id,
            tool,
            arguments,
        } => Box::pin(async {
            let result = client
                .chat_app_call_tool(chat_id, turn_id, call_id.clone(), tool, arguments)
                .await
                .map_err(|failure| {
                    out.failed(&failure);
                    failure.display().unwrap_or(failure.message)
                });
            out.send(Event::Conversation(conversation::Event::AppToolAnswered {
                call_id,
                request_id,
                result,
            }));
        })
        .await,
        Effect::SaveAppFile {
            call_id,
            request_id,
            name,
            bytes,
        } => Box::pin(async {
            let result = match crate::downloads::downloads_dir() {
                Some(dir) => tokio::task::spawn_blocking(move || {
                    crate::downloads::save(&dir, &name, &bytes)
                        .map_err(|err| format!("the file could not be saved: {err}"))
                })
                .await
                .unwrap_or_else(|err| Err(format!("the file could not be saved: {err}"))),
                None => Err("files cannot be saved on this device".to_owned()),
            };
            out.send(Event::Conversation(conversation::Event::AppFileSaved {
                call_id,
                request_id,
                result,
            }));
        })
        .await,
        Effect::EditQueuedTurn { turn_id, prompt } => Box::pin(async {
            let edit = TurnEdit {
                prompt: Some(prompt),
                ..TurnEdit::default()
            };
            out.send(match client.chat_queue_edit(turn_id, edit).await {
                Ok(turn) => Event::Conversation(conversation::Event::TurnChanged { turn }),
                Err(failure) => conversation_failed(out, &failure),
            });
        })
        .await,
        Effect::RemoveQueuedTurn { turn_id } => Box::pin(async {
            out.send(match client.chat_queue_remove(turn_id).await {
                Ok(()) => Event::Conversation(conversation::Event::QueueRemoved { turn_id }),
                Err(failure) => conversation_failed(out, &failure),
            });
        })
        .await,
        Effect::SteerQueuedTurn { turn_id } => Box::pin(async {
            out.send(match client.chat_steer(turn_id).await {
                Ok(turn) => Event::Conversation(conversation::Event::TurnChanged { turn }),
                Err(failure) => conversation_failed(out, &failure),
            });
        })
        .await,
        Effect::SendQueuedTurnNow { turn_id } => Box::pin(async {
            out.send(match client.chat_queue_send_now(turn_id).await {
                Ok(turn) => Event::Conversation(conversation::Event::TurnChanged { turn }),
                Err(failure) => conversation_failed(out, &failure),
            });
        })
        .await,
        Effect::LoadPlanChat { plan_id } => Box::pin(async {
            let outcome = client.chat_for_plan(plan_id).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::PlanChatLoaded { plan_id, outcome });
        })
        .await,
        Effect::LoadChatSetup => {
            let loaded = async {
                let capabilities = client.chat_capabilities().await?;
                let checkouts = client.checkout_list(None).await?;
                let repositories = client.repository_list(true).await?;
                let defaults = client.chat_access_defaults().await?;
                Ok::<_, ClientFailure>((capabilities, checkouts, repositories, defaults))
            }
            .await;
            // Which CLIs can run is a nicety here: a daemon that cannot say leaves every driver
            // selectable.
            if loaded.is_ok()
                && let Ok(agents) = client.agents_list().await
            {
                out.send(Event::Composer(composer::Event::AgentsLoaded(agents)));
            }
            if loaded.is_ok() {
                Box::pin(agent_switches::load_off(client, out)).await;
            }
            // The default agents of new threads; a daemon without them leaves the device's choice.
            if loaded.is_ok()
                && let Ok(defaults) = client.chat_agent_defaults().await
            {
                out.send(Event::Composer(composer::Event::AgentDefaultsLoaded(
                    defaults,
                )));
            }
            // The Browser toggle's disabled reasons; a daemon that cannot say leaves it usable.
            if loaded.is_ok()
                && let Ok(status) = client.browser_status().await
            {
                out.send(Event::Composer(composer::Event::BrowserStatusLoaded(
                    status,
                )));
            }
            // Whether a pasted key can be kept in a file; an older daemon pastes it as text.
            if loaded.is_ok() {
                let takes = client.takes_secrets().await.unwrap_or(false);
                out.send(Event::Composer(composer::Event::TakesSecrets(takes)));
            }
            // Whether agents may use devices at all, which the Devices switch says.
            if loaded.is_ok()
                && let Ok(entry) = client
                    .get_setting(SettingsScope::Global, crate::devices_settings::KEY)
                    .await
            {
                let allowed = crate::devices_settings::Event::AllowedLoaded(entry);
                out.send(Event::Settings(settings::Event::HostDevices(allowed)));
            }
            // The profiles a thread may pick beside its Browser switch.
            if loaded.is_ok()
                && let Ok(profiles) = client.browser_profiles().await
            {
                out.send(Event::Composer(composer::Event::BrowserProfilesLoaded(
                    profiles,
                )));
            }
            // Before the setup, so a new thread is drawn once, already where it starts.
            if loaded.is_ok() {
                load_thread_modes(client, out).await;
            }
            let event = match loaded {
                Ok((capabilities, checkouts, repositories, defaults)) => {
                    out.send(Event::Composer(composer::Event::AccessDefaultsLoaded(
                        defaults,
                    )));
                    composer::Event::SetupLoaded {
                        capabilities,
                        checkouts,
                        repositories,
                    }
                }
                Err(failure) => {
                    out.failed(&failure);
                    composer::Event::SetupFailed { failure }
                }
            };
            out.send(Event::Composer(event));
        }
        Effect::SendChat {
            token,
            chat_id,
            prompt,
            driver,
            settings,
            attachments,
            secrets,
            environment: _,
        } => Box::pin(async {
            let result = send_chat(
                client,
                (chat_id, prompt, driver, settings, attachments),
                secrets,
            )
            .await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::ChatSendFinished { token, result });
        })
        .await,
        Effect::EditFrom {
            chat_id,
            turn_id,
            stash,
            restore,
        } => Box::pin(async {
            let result = client
                .chat_edit_from(chat_id, turn_id, stash, restore)
                .await;
            match &result {
                Ok(edited) => cache_draft_images(client, images, out, &edited.draft.items).await,
                Err(failure) => out.failed(failure),
            }
            // The composer first: the conversation's reload follows.
            out.send(Event::Composer(composer::Event::EditFinished {
                chat_id,
                result: result.as_ref().ok().filter(|r| r.applied).cloned(),
            }));
            out.send(Event::Conversation(conversation::Event::Rewind {
                chat_id: Some(chat_id),
                event: crate::rewind::Event::Edited {
                    turn_id,
                    outcome: result,
                },
            }));
        })
        .await,
        Effect::ControlGoal { chat_id, action } => Box::pin(async {
            match client.chat_goal_control(chat_id, action).await {
                Ok(goal) => out.send(Event::Conversation(conversation::Event::GoalControlled {
                    chat_id,
                    goal,
                })),
                Err(failure) => out.send(conversation_failed(out, &failure)),
            }
        })
        .await,
        Effect::UndoEdit { chat_id } => Box::pin(async {
            let outcome = client.chat_undo_edit(chat_id).await;
            match &outcome {
                Ok(()) => out.send(Event::Composer(composer::Event::EditUndone { chat_id })),
                Err(failure) => out.failed(failure),
            }
            out.send(Event::Conversation(conversation::Event::UndoEditDone {
                chat_id,
                outcome,
            }));
        })
        .await,
        Effect::SaveSentDraft { turn_id, content } => Box::pin(async {
            // Best effort: without it an edit puts back the sent prompt as text.
            if let Err(failure) = client.composer_sent_save(turn_id, content).await {
                out.failed(&failure);
            }
        })
        .await,
        Effect::LoadCatalog => {
            let loaded = async {
                let projects = client.project_list(true).await?;
                let repositories = client.repository_list(true).await?;
                Ok::<_, ClientFailure>((projects, repositories))
            }
            .await;
            let event = match loaded {
                Ok((projects, repositories)) => {
                    // Images of deleted projects, and old versions, are not kept.
                    let current: Vec<_> = projects
                        .iter()
                        .filter_map(|p| p.project.avatar_version.map(|v| (p.project.id, v)))
                        .collect();
                    avatars.retain(&current);
                    catalog::Event::Loaded {
                        projects,
                        repositories,
                    }
                }
                Err(failure) => {
                    out.failed(&failure);
                    catalog::Event::LoadFailed { failure }
                }
            };
            let loaded_ok = matches!(event, catalog::Event::Loaded { .. });
            out.send(Event::Catalog(event));
            if loaded_ok {
                // A failed activity load is not a failed catalog: the list just shows no counts.
                let activity = client.repository_activity().await.unwrap_or_default();
                out.send(Event::Catalog(catalog::Event::ActivityLoaded { activity }));
                // An older daemon has no name to give: the screens fall back to the host's.
                if let Ok(environment) = client.environment_get().await {
                    out.send(Event::Catalog(catalog::Event::EnvironmentLoaded {
                        environment,
                    }));
                }
            }
        }
        Effect::LoadCheckouts { repository_id } => Box::pin(async {
            let event = match client.checkout_list(Some(repository_id)).await {
                Ok(checkouts) => repositories::Event::CheckoutsLoaded {
                    repository_id,
                    checkouts,
                },
                Err(failure) => {
                    out.failed(&failure);
                    repositories::Event::LoadFailed {
                        repository_id,
                        failure,
                    }
                }
            };
            out.send(Event::Repository(event));
        })
        .await,
        Effect::LoadRepositoryPull { repository_id } => {
            // An older daemon has no answer to give: the page then shows no section.
            if let Ok(status) = client.repository_pull_status(repository_id).await {
                out.send(Event::Repository(repositories::Event::Pull {
                    repository_id,
                    event: repository_pull::Event::Loaded { status },
                }));
            }
        }
        Effect::PullRepositoryNow { repository_id } => {
            let event = match client.repository_pull_now(repository_id).await {
                Ok(status) => repository_pull::Event::Loaded { status },
                Err(failure) => {
                    out.failed(&failure);
                    repository_pull::Event::PullFailed { failure }
                }
            };
            out.send(Event::Repository(repositories::Event::Pull {
                repository_id,
                event,
            }));
        }
        Effect::LoadRepositorySkills { repository_id } => Box::pin(async {
            let outcome = client.repository_skills(repository_id).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::RepositorySkills(repository_skills::Event::Loaded {
                repository_id,
                outcome,
            }));
        })
        .await,
        Effect::ReadRepositorySkill {
            repository_id,
            skill_path,
            file,
        } => Box::pin(async {
            let outcome = client
                .repository_read_skill(repository_id, skill_path.clone(), file.clone())
                .await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::RepositorySkills(
                repository_skills::Event::FileLoaded {
                    repository_id,
                    skill_path,
                    file: file.unwrap_or_else(|| repository_skills::SKILL_FILE.to_owned()),
                    outcome,
                },
            ));
        })
        .await,
        Effect::WriteRepository {
            repository_id,
            write,
        } => {
            let outcome: Fallible<Option<Repository>> = match write {
                RepositoryWrite::Rename(name) => client
                    .repository_update(repository_id, RepositoryWrite::patch(&name))
                    .await
                    .map(Some),
                RepositoryWrite::Archive => {
                    client.repository_archive(repository_id).await.map(Some)
                }
                RepositoryWrite::Unarchive => {
                    client.repository_unarchive(repository_id).await.map(Some)
                }
                RepositoryWrite::Delete => {
                    client.repository_delete(repository_id).await.map(|()| None)
                }
                RepositoryWrite::MakePrimary { checkout_id } => {
                    // The repository itself is unchanged: the screen reads its checkouts again.
                    let event = match client.checkout_make_primary(checkout_id).await {
                        Ok(_) => repositories::Event::Written,
                        Err(failure) => {
                            out.failed(&failure);
                            repositories::Event::WriteFailed { failure }
                        }
                    };
                    out.send(Event::Repository(event));
                    return;
                }
            };
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::RepositoryWritten {
                repository_id,
                outcome,
            });
        }
        Effect::LoadProjectPlans { project_id } => Box::pin(async {
            let event = match client
                .plan_page(None, None, None, Some(project_id), None, None, false, None)
                .await
            {
                Ok(page) => projects::Event::PlansLoaded {
                    project_id,
                    items: page.page.items,
                },
                Err(failure) => {
                    out.failed(&failure);
                    projects::Event::LoadFailed {
                        project_id,
                        failure,
                    }
                }
            };
            out.send(Event::ProjectDetail(event));
        })
        .await,
        Effect::LoadRepositoryPlans { repository_id } => Box::pin(async {
            let event = match client
                .plan_page(
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    false,
                    Some(repository_id),
                )
                .await
            {
                Ok(page) => repositories::Event::PlansLoaded {
                    repository_id,
                    total: page.counts.iter().map(|(_, n)| n).sum(),
                    items: page.page.items,
                },
                Err(failure) => {
                    out.failed(&failure);
                    repositories::Event::PlansLoadFailed {
                        repository_id,
                        failure,
                    }
                }
            };
            out.send(Event::Repository(event));
        })
        .await,
        Effect::LoadScopedChats {
            scope,
            token,
            after,
        } => Box::pin(async {
            let kind = ot_client::domain::ChatListView::Active;
            let event = match after {
                Some(after) => match client
                    .chat_list(Some(after), None, kind, scope.filter())
                    .await
                {
                    Ok(page) => scoped_chats::Event::Loaded {
                        token,
                        more: true,
                        page,
                        counts: None,
                    },
                    Err(failure) => {
                        out.failed(&failure);
                        scoped_chats::Event::LoadFailed {
                            token,
                            more: true,
                            failure,
                        }
                    }
                },
                None => {
                    let filter = scope.filter();
                    let (page, counts) = tokio::join!(
                        client.chat_list(None, None, kind, filter.clone()),
                        client.chat_counts(None, filter.project_id, filter.repository_id),
                    );
                    match page {
                        Ok(page) => scoped_chats::Event::Loaded {
                            token,
                            more: false,
                            page,
                            counts: counts.ok(),
                        },
                        Err(failure) => {
                            out.failed(&failure);
                            scoped_chats::Event::LoadFailed {
                                token,
                                more: false,
                                failure,
                            }
                        }
                    }
                }
            };
            out.send(scope.route(event));
        })
        .await,
        Effect::WriteProject { project_id, write } => Box::pin(async {
            let outcome: Fallible<Option<ProjectSummary>> = match write {
                ProjectWrite::Link(repository_id) => client
                    .project_link_repository(project_id, repository_id)
                    .await
                    .map(Some),
                ProjectWrite::Unlink(repository_id) => client
                    .project_unlink_repository(project_id, repository_id)
                    .await
                    .map(Some),
                ProjectWrite::Delete => client.project_delete(project_id).await.map(|()| None),
                ProjectWrite::SetPinned(pinned) => client
                    .project_set_pinned(project_id, pinned)
                    .await
                    .map(Some),
                ProjectWrite::SetArchived(archived) => client
                    .project_set_archived(project_id, archived)
                    .await
                    .map(Some),
            };
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::ProjectWritten {
                project_id,
                outcome,
            });
        })
        .await,
        Effect::SaveProject { save, avatar } => Box::pin(async {
            let event = match save_project(client, save, avatar).await {
                Ok((summary, avatar_failure)) => {
                    if let Some(failure) = &avatar_failure {
                        out.failed(failure);
                    }
                    project_editor::Event::Saved {
                        summary: Box::new(summary),
                        avatar_failure,
                    }
                }
                Err(failure) => {
                    out.failed(&failure);
                    project_editor::Event::SaveFailed { failure }
                }
            };
            out.send(Event::Editor(event));
        })
        .await,
        Effect::UpdatePlanProject {
            plan_id,
            project_id,
            repository_id,
        } => Box::pin(async {
            let patch = PlanPatch {
                project_id: project_id.map_or(Patch::Clear, Patch::Set),
                repository_id: repository_id.map_or(Patch::Clear, |id| Patch::Set(id.to_string())),
                ..PlanPatch::default()
            };
            let event = match client.plan_update(plan_id, patch).await {
                Ok(plan) => detail::Event::PlanUpdated { plan },
                Err(failure) => {
                    out.failed(&failure);
                    detail::Event::PlanUpdateFailed { failure }
                }
            };
            out.send(Event::Detail(event));
        })
        .await,
        Effect::LoadRecentPrompts => Box::pin(async {
            let result = client.composer_prompts_recent().await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::Composer(composer::Event::RecentPromptsLoaded(
                result,
            )));
        })
        .await,
        Effect::SuggestNextPrompt { turn_id } => Box::pin(async {
            // A suggestion that cannot be had is no error to show.
            let text = client.composer_suggest(turn_id).await.ok().flatten();
            out.send(Event::Composer(composer::Event::Suggested {
                turn_id,
                text,
            }));
        })
        .await,
        Effect::ListStashes => Box::pin(async {
            let result = client.composer_stash_list().await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::Composer(composer::Event::StashesListed(result)));
        })
        .await,
        Effect::AddStash { content } => Box::pin(async {
            let result = client.composer_stash_add(content).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::Composer(composer::Event::StashAdded(result)));
        })
        .await,
        Effect::TakeStash { id, replacement } => Box::pin(async {
            let result = client.composer_stash_take(id, replacement).await;
            match &result {
                Ok(stash) => cache_draft_images(client, images, out, &stash.items).await,
                Err(failure) => out.failed(failure),
            }
            out.send(Event::Composer(composer::Event::StashTaken(result)));
        })
        .await,
        Effect::DeleteStash { id } => Box::pin(async {
            if let Err(failure) = client.composer_stash_delete(id).await {
                out.failed(&failure);
                out.send(Event::Composer(composer::Event::StashDeleteFailed(failure)));
            }
        })
        .await,
        Effect::LoadDraft { target } => Box::pin(async {
            let result = client.composer_draft_get(target).await;
            match &result {
                // Its images are cached before the chips are drawn.
                Ok(Some(draft)) => cache_draft_images(client, images, out, &draft.items).await,
                Ok(None) => {}
                Err(failure) => out.failed(failure),
            }
            out.send(Event::Composer(composer::Event::DraftLoaded {
                target,
                result,
            }));
        })
        .await,
        Effect::PrepareWorktree {
            draft,
            worktree,
            environment,
        } => Box::pin(prepare_worktree(
            client,
            draft,
            worktree,
            environment,
            out,
        ))
        .await,
        Effect::SaveDraft {
            target,
            text,
            items,
            worktree,
        } => Box::pin(async {
            if let Err(failure) = client
                .composer_draft_save(target, text.clone(), items.clone(), worktree.clone())
                .await
            {
                out.failed(&failure);
                out.send(Event::Composer(composer::Event::DraftSaveFailed {
                    target,
                    text,
                    items,
                    worktree,
                }));
            }
        })
        .await,
        Effect::UploadAttachment {
            local,
            file_name,
            mime,
            bytes,
        } => {
            let upload = AttachmentUpload {
                local,
                file_name,
                mime,
                bytes,
            };
            upload_attachment(client, upload, out, images, &AtomicBool::new(false)).await;
        }
        // The driver holds the uploads and stops them itself.
        Effect::CancelAttachmentUpload { .. } => {}
        Effect::LoadVisual { id } => Box::pin(async {
            let html = match client.visual_get(id.clone()).await {
                Ok(html) => Some(html),
                Err(failure) => {
                    out.failed(&failure);
                    None
                }
            };
            out.send(Event::Conversation(conversation::Event::VisualLoaded {
                id,
                html,
            }));
        })
        .await,
        Effect::LoadAttachPlans {
            chat_id,
            call_id,
            project,
        } => Box::pin(async {
            let outcome = attach_plans(client, project.as_deref()).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(attach_visual_event(
                chat_id,
                attach_visual::Event::PlansLoaded { call_id, outcome },
            ));
        })
        .await,
        Effect::AttachVisual {
            chat_id,
            call_id,
            plan_id,
            plan_title,
        } => Box::pin(async {
            let outcome = attach_visual(client, chat_id, &call_id, plan_id).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(attach_visual_event(
                chat_id,
                attach_visual::Event::Done {
                    call_id,
                    plan_id,
                    plan_title,
                    outcome,
                },
            ));
        })
        .await,
        Effect::LoadContinuation { chat_id } => {
            let outcome = async {
                let continuation = client.chat_continuation(chat_id).await?;
                let machines = client
                    .machines()
                    .await?
                    .into_iter()
                    .map(|machine| machine.name)
                    .collect();
                Ok(crate::continue_on::Known {
                    continuation,
                    machines,
                })
            }
            .await;
            // A daemon that cannot say (an older one, a device without access) offers nothing.
            out.send(continue_on_event(
                chat_id,
                crate::continue_on::Event::Known(outcome),
            ));
        }
        Effect::LoadContinueTargets { chat_id } => Box::pin(async {
            let outcome = client.chat_continue_targets(chat_id).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(continue_on_event(
                chat_id,
                crate::continue_on::Event::TargetsLoaded(outcome),
            ));
        })
        .await,
        Effect::ContinueOn { chat_id, machine } => Box::pin(async {
            let outcome = client.chat_continue_on(chat_id, machine.clone()).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(continue_on_event(
                chat_id,
                crate::continue_on::Event::Moved { machine, outcome },
            ));
        })
        .await,
        Effect::LoadAttachment { id } => Box::pin(async {
            let key = id.to_string();
            let loaded = if images.contains(&key) {
                true
            } else {
                match client.attachment_get(id).await {
                    Ok(fetched) => {
                        images.put(
                            key,
                            AttachmentImage {
                                mime: fetched.attachment.mime.as_str().to_owned(),
                                bytes: fetched.data.0,
                            },
                        );
                        true
                    }
                    Err(failure) => {
                        out.failed(&failure);
                        false
                    }
                }
            };
            out.send(Event::Conversation(conversation::Event::AttachmentLoaded {
                id,
                loaded,
            }));
        })
        .await,
        Effect::LoadMarkupImage { id } => Box::pin(async {
            let result = attachment_preview::load_whole(client, images, id).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::Composer(composer::Event::MarkupImageLoaded {
                id,
                result,
            }));
        })
        .await,
        Effect::LoadPreview { generation, id } => Box::pin(async {
            let result = attachment_preview::load(client, images, id).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::Preview(crate::attachment_preview::Event::Loaded {
                generation,
                result,
            }));
        })
        .await,
        Effect::PreviewChatFile {
            chat_id,
            checkout_id,
            path,
        } => Box::pin(async {
            out.send(Event::Preview(crate::attachment_preview::Event::OpenFile {
                chat_id,
                checkout_id,
                path,
            }));
        })
        .await,
        Effect::LoadFilePreview {
            generation,
            key,
            chat_id,
            checkout_id,
            path,
        } => Box::pin(async {
            let result =
                attachment_preview::load_file(client, images, key, chat_id, checkout_id, path)
                    .await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::Preview(crate::attachment_preview::Event::Loaded {
                generation,
                result,
            }));
        })
        .await,
        Effect::OpenAttachment { id, reveal } => Box::pin(async {
            if let Err(failure) = attachment_preview::open(client, id, reveal).await {
                out.failed(&failure);
                out.send(Event::Preview(
                    crate::attachment_preview::Event::ExternalFailed(failure),
                ));
            }
        })
        .await,
        Effect::LoadScreenshot { id } => Box::pin(async {
            let key = task_panel::screenshot_key(id);
            let loaded = if images.contains(&key) {
                true
            } else {
                match client.screenshot_get(id).await {
                    Ok(fetched) => {
                        images.put(
                            key,
                            AttachmentImage {
                                mime: fetched.mime.as_str().to_owned(),
                                bytes: fetched.data.0,
                            },
                        );
                        true
                    }
                    Err(failure) => {
                        out.failed(&failure);
                        false
                    }
                }
            };
            out.send(Event::TaskPanel(task_panel::Event::ScreenshotLoaded {
                id,
                loaded,
            }));
        })
        .await,
        Effect::LoadAvatar {
            project_id,
            version,
        } => match client.project_avatar(project_id).await {
            Ok(Some(avatar)) => {
                let fetched = avatar.version;
                avatars.put(
                    project_id,
                    fetched,
                    AvatarImage {
                        mime: avatar.mime.as_str().to_owned(),
                        bytes: avatar.data.0,
                    },
                );
                out.send(Event::Avatar(avatars::Event::Loaded((project_id, fetched))));
                if fetched != version {
                    // The avatar moved on while this was asked for: the catalog will ask again.
                    out.send(Event::Avatar(avatars::Event::Failed((project_id, version))));
                }
            }
            Ok(None) => out.send(Event::Avatar(avatars::Event::Failed((project_id, version)))),
            Err(failure) => {
                out.failed(&failure);
                out.send(Event::Avatar(avatars::Event::Failed((project_id, version))));
            }
        },
        Effect::LoadAutomations { generation } => Box::pin(async {
            let event = match client.automation_list().await {
                Ok(items) => automations::Event::Loaded { generation, items },
                Err(failure) => {
                    out.failed(&failure);
                    automations::Event::LoadFailed {
                        generation,
                        failure,
                    }
                }
            };
            out.send(Event::Automations(event));
        })
        .await,
        Effect::LoadAutomation { automation_id } => Box::pin(async {
            let outcome = client.automation_get(automation_id).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::AutomationLoaded {
                automation_id,
                outcome,
            });
        })
        .await,
        Effect::LoadAutomationRuns {
            automation_id,
            after,
            generation,
        } => Box::pin(async {
            let more = after.is_some();
            let event = match client.automation_runs(automation_id, after, None).await {
                Ok(page) => automation_detail::Event::RunsLoaded {
                    generation,
                    more,
                    page,
                },
                Err(failure) => {
                    out.failed(&failure);
                    automation_detail::Event::RunsFailed {
                        generation,
                        failure,
                    }
                }
            };
            out.send(Event::AutomationDetail(event));
        })
        .await,
        Effect::LoadRunsWhere {
            reader,
            query,
            after,
            limit,
            generation,
        } => Box::pin(async {
            let more = after.is_some();
            let outcome = client
                .automation_runs_where(query.subject.clone(), query.tag.clone(), after, limit)
                .await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::AutomationRuns(automation_runs::Event::Loaded {
                reader,
                query,
                generation,
                more,
                outcome,
            }));
        })
        .await,
        Effect::LoadAutomationRunTags => Box::pin(async {
            // The menu keeps what it had.
            match client.automation_run_tags().await {
                Ok(tags) => out.send(Event::AutomationRuns(automation_runs::Event::TagsLoaded {
                    tags,
                })),
                Err(failure) => out.failed(&failure),
            }
        })
        .await,
        Effect::LoadAutomationItems {
            automation_id,
            query,
            delay,
        } => Box::pin(async {
            tokio::time::sleep(delay).await;
            // A service that cannot be asked says so in the picker, not as a failed connection.
            let outcome = match query.kind {
                AutomationItemKind::Issue => client
                    .issues_list(query.repository_id, query.issue_filter())
                    .await
                    .map(AutomationItemsFound::Issues),
                AutomationItemKind::PullRequest => client
                    .pull_requests(query.repository_id, query.text.clone())
                    .await
                    .map(AutomationItemsFound::PullRequests),
            };
            out.send(Event::AutomationItemsFound {
                automation_id,
                query,
                outcome,
            });
        })
        .await,
        Effect::TickAutomation {
            automation_id,
            token,
            delay,
        } => Box::pin(async {
            tokio::time::sleep(delay).await;
            out.send(Event::AutomationDetail(automation_detail::Event::Ticked {
                automation_id,
                token,
            }));
        })
        .await,
        Effect::LoadCommandRun { run_id } => Box::pin(async {
            let outcome = client.command_run(run_id).await.map(Box::new);
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.command_run(run_id, CommandRunUpdate::Loaded(outcome));
        })
        .await,
        Effect::LoadCommandRunEvent { run_id } => Box::pin(async {
            let outcome = client.command_run_event(run_id).await;
            out.command_run(run_id, CommandRunUpdate::EventLoaded(outcome));
        })
        .await,
        Effect::LoadStepOutput { run_id, name } => Box::pin(async {
            let outcome = client.command_step_output(run_id, name.clone()).await;
            out.command_run(run_id, CommandRunUpdate::StepOutput { name, outcome });
        })
        .await,
        Effect::LoadRunLogBefore { run_id, before } => Box::pin(async {
            let outcome = client.command_run_log(run_id, before).await;
            out.command_run(run_id, CommandRunUpdate::EarlierLog(outcome));
        })
        .await,
        Effect::WriteCommandRun { run_id, write } => Box::pin(async {
            let outcome = match write {
                CommandRunWrite::Cancel => client.cancel_automation_run(run_id).await,
                CommandRunWrite::Resume => client.resume_command_run(run_id).await,
                CommandRunWrite::StartOver => client.start_command_run_over(run_id).await,
            }
            .map(Box::new);
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.command_run(run_id, CommandRunUpdate::Wrote { write, outcome });
        })
        .await,
        Effect::TickCommandRun {
            run_id,
            token,
            delay,
        } => Box::pin(async {
            tokio::time::sleep(delay).await;
            out.command_run(run_id, CommandRunUpdate::Ticked { token });
        })
        .await,
        Effect::AnswerCommandQuestion {
            run_id,
            name,
            choice,
            note,
        } => Box::pin(async {
            let outcome = client
                .answer_command_question(run_id, name.clone(), choice, note)
                .await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::RunQuestionAnswered {
                run_id,
                name,
                outcome,
            });
        })
        .await,
        Effect::LoadAutomationSetup => {
            let loaded = async {
                let capabilities = client.chat_capabilities().await?;
                let checkouts = client.checkout_list(None).await?;
                Box::pin(agent_switches::load_off(client, out)).await;
                Ok::<_, ClientFailure>((capabilities, checkouts))
            }
            .await;
            out.send(match loaded {
                Ok((capabilities, checkouts)) => Event::AutomationSetupLoaded {
                    capabilities,
                    checkouts,
                },
                Err(failure) => {
                    out.failed(&failure);
                    Event::AutomationSetupFailed { failure }
                }
            });
        }
        Effect::WriteAutomation { automation_id, write } => Box::pin(async {
            let outcome: Fallible<AutomationWritten> = match write {
                AutomationWrite::SetEnabled(enabled) => client
                    .automation_set_enabled(automation_id, enabled)
                    .await
                    .map(AutomationWritten::Item),
                AutomationWrite::Approve => client
                    .automation_approve(automation_id)
                    .await
                    .map(AutomationWritten::Item),
                AutomationWrite::Duplicate => client
                    .automation_duplicate(automation_id)
                    .await
                    .map(AutomationWritten::Duplicated),
                AutomationWrite::Delete => client
                    .automation_delete(automation_id)
                    .await
                    .map(|_| AutomationWritten::Deleted),
                AutomationWrite::RunNow { item } => client
                    .automation_run_now(automation_id, item)
                    .await
                    .map(|_| AutomationWritten::RunStarted),
            };
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::AutomationWritten {
                automation_id,
                outcome,
            });
        })
        .await,
        Effect::PreviewAutomation {
            spec,
            timezone,
            generation,
        } => Box::pin(async {
            let event = match client.automation_preview(spec, timezone).await {
                Ok(preview) => automation_editor::Event::PreviewLoaded {
                    generation,
                    preview,
                },
                Err(failure) => {
                    out.failed(&failure);
                    automation_editor::Event::PreviewFailed {
                        generation,
                        failure,
                    }
                }
            };
            out.send(Event::AutomationEditor(event));
        })
        .await,
        Effect::AllowedCommandForms {
            driver,
            commands,
            generation,
        } => Box::pin(async {
            let event = match client
                .automation_allowed_command_forms(driver, commands)
                .await
            {
                Ok(forms) => {
                    automation_editor::Event::AllowedCommandFormsLoaded { generation, forms }
                }
                Err(failure) => {
                    out.failed(&failure);
                    automation_editor::Event::AllowedCommandFormsFailed { generation }
                }
            };
            out.send(Event::AutomationEditor(event));
        })
        .await,
        Effect::PreviewAutomationRuns {
            automation_id: _,
            spec,
            timezone,
        } => Box::pin(async {
            let event = match client
                .automation_preview(spec.clone(), timezone.clone())
                .await
            {
                Ok(preview) => automation_detail::Event::NextRunsLoaded {
                    spec,
                    timezone,
                    fires: preview.next_fires.into_iter().map(|t| t.0).collect(),
                },
                Err(failure) => {
                    out.failed(&failure);
                    automation_detail::Event::NextRunsFailed { spec, timezone }
                }
            };
            out.send(Event::AutomationDetail(event));
        })
        .await,
        Effect::LoadWebhookEditor { automation_id } => Box::pin(async {
            let relay = client.webhook_relay().await.ok();
            let event = match automation_id {
                Some(id) => match client.automation_webhook(id).await {
                    Ok(info) => automation_editor::WebhookEvent::Loaded {
                        automation_id,
                        info: info.map(Box::new),
                        relay: relay.map(Box::new),
                    },
                    Err(failure) => {
                        out.failed(&failure);
                        automation_editor::WebhookEvent::LoadFailed {
                            message: failure.display(),
                        }
                    }
                },
                None => automation_editor::WebhookEvent::Loaded {
                    automation_id,
                    info: None,
                    relay: relay.map(Box::new),
                },
            };
            out.send(Event::AutomationEditor(automation_editor::Event::Webhook(Box::new(event))));
        })
        .await,
        Effect::LoadItemSource {
            repository_id,
            trigger,
            generation,
        } => Box::pin(async {
            let result = client.automation_item_source(repository_id, trigger).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::AutomationEditor(
                automation_editor::Event::ItemSourceLoaded {
                    generation,
                    result: result.map_err(|failure| {
                        failure
                            .display()
                            .unwrap_or_else(|| "The repository's service could not be read".to_owned())
                    }),
                },
            ));
        })
        .await,
        Effect::RotateWebhook {
            automation_id,
            rotation,
        } => Box::pin(async {
            let result = match rotation {
                automation_editor::WebhookRotation::Token => {
                    client.automation_rotate_webhook_token(automation_id).await
                }
                automation_editor::WebhookRotation::Secret => {
                    client.automation_rotate_webhook_secret(automation_id).await
                }
            };
            let event = match result {
                Ok(rotated) => automation_editor::WebhookEvent::Rotated { rotation, rotated },
                Err(failure) => {
                    out.failed(&failure);
                    automation_editor::WebhookEvent::RotateFailed { rotation, failure }
                }
            };
            out.send(Event::AutomationEditor(automation_editor::Event::Webhook(Box::new(event))));
        })
        .await,
        Effect::TestWebhookDelivery {
            automation_id,
            headers,
            payload,
            generation,
        } => Box::pin(async {
            let event = match client
                .automation_test_delivery(automation_id, headers, payload)
                .await
            {
                Ok(result) => automation_editor::WebhookEvent::TestLoaded { generation, result },
                Err(failure) => automation_editor::WebhookEvent::TestFailed {
                    generation,
                    message: failure.display(),
                },
            };
            out.send(Event::AutomationEditor(automation_editor::Event::Webhook(Box::new(event))));
        })
        .await,
        Effect::LoadDeliveries { automation_id } => Box::pin(async {
            let event = match client.automation_deliveries(automation_id).await {
                Ok(rows) => automation_detail::Event::DeliveriesLoaded { rows },
                Err(failure) => {
                    out.failed(&failure);
                    automation_detail::Event::DeliveriesFailed { failure }
                }
            };
            out.send(Event::AutomationDetail(event));
        })
        .await,
        Effect::LoadSavedState {
            automation_id,
            token,
        } => Box::pin(async {
            let outcome = client.automation_saved_state(automation_id).await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::AutomationDetail(automation_detail::Event::SavedState {
                automation_id,
                update: SavedStateUpdate::Listed { token, outcome },
            }));
        })
        .await,
        Effect::LoadSavedValue {
            automation_id,
            key,
            token,
        } => Box::pin(async {
            let outcome = client
                .automation_saved_value(automation_id, key.clone())
                .await;
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::AutomationDetail(automation_detail::Event::SavedState {
                automation_id,
                update: SavedStateUpdate::Value {
                    key,
                    token,
                    outcome,
                },
            }));
        })
        .await,
        Effect::WriteSavedState {
            automation_id,
            write,
        } => Box::pin(async {
            let outcome = match &write {
                SavedStateWrite::Delete { key } => {
                    client
                        .delete_automation_saved_value(automation_id, key.clone())
                        .await
                }
                SavedStateWrite::Clear => client.clear_automation_saved_state(automation_id).await,
            };
            if let Err(failure) = &outcome {
                out.failed(failure);
            }
            out.send(Event::AutomationDetail(automation_detail::Event::SavedState {
                automation_id,
                update: SavedStateUpdate::Wrote { write, outcome },
            }));
        })
        .await,
        Effect::SaveAutomation { save } => {
            let saved = match save {
                AutomationSave::CreateWebhook { new, webhook } => {
                    let event = match client.automation_create_webhook(new, webhook).await {
                        Ok(created) => automation_editor::Event::WebhookCreated {
                            item: Box::new(created.item),
                            url: created.url,
                            secret: created.secret,
                        },
                        Err(failure) => {
                            out.failed(&failure);
                            automation_editor::Event::SaveFailed { failure }
                        }
                    };
                    out.send(Event::AutomationEditor(event));
                    return;
                }
                AutomationSave::Create(new) => client.automation_create(new).await,
                AutomationSave::Update { id, draft, enabled } => {
                    match client.automation_update(id, draft).await {
                        Ok(item) => match enabled {
                            Some(enabled) => client.automation_set_enabled(id, enabled).await,
                            None => Ok(item),
                        },
                        Err(failure) => Err(failure),
                    }
                }
                AutomationSave::UpdateWebhook {
                    id,
                    draft,
                    webhook,
                    enabled,
                } => match client.automation_update_webhook(id, draft, webhook).await {
                    Ok(item) => match enabled {
                        Some(enabled) => client.automation_set_enabled(id, enabled).await,
                        None => Ok(item),
                    },
                    Err(failure) => Err(failure),
                },
            };
            let event = match saved {
                Ok(item) => automation_editor::Event::Saved {
                    item: Box::new(item),
                },
                Err(failure) => {
                    out.failed(&failure);
                    automation_editor::Event::SaveFailed { failure }
                }
            };
            out.send(Event::AutomationEditor(event));
        }
        // The driver's own: streams and files.
        Effect::LoadForges { flow } => Box::pin(async {
            let result = client.source_control_status(SettingsScope::Global, false).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(forge_event(flow, ForgeEvent::Status(result)));
        })
        .await,
        Effect::LoadOwners { flow, kind } => Box::pin(async {
            let result = client.list_owners(kind, None).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(forge_event(flow, ForgeEvent::Owners { kind, result }));
        })
        .await,
        Effect::ListRemoteRepositories {
            token,
            kind,
            owner,
            query,
        } => Box::pin(async {
            let result = client
                .list_remote_repositories(kind, None, owner, query)
                .await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::AddRepository(add_repository::Event::RemotesLoaded {
                token,
                result,
            }));
        })
        .await,
        Effect::ListDirectories { token, path } => Box::pin(async {
            let result = client.list_directories(path).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::AddRepository(
                add_repository::Event::DirectoryLoaded { token, result },
            ));
        })
        .await,
        Effect::AddFolder {
            token,
            path,
            initialise,
        } => Box::pin(async {
            let result = client.repository_add_folder(path, initialise).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::AddRepository(add_repository::Event::FolderAdded {
                token,
                result,
            }));
        })
        .await,
        Effect::StartClone {
            token,
            source,
            destination,
        } => Box::pin(async {
            let result = client.repository_clone(source, destination).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::AddRepository(add_repository::Event::CloneStarted {
                token,
                result,
            }));
        })
        .await,
        Effect::LoadCloneStatus { job_id } => Box::pin(async {
            let result = client.repository_clone_status(job_id).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::AddRepository(
                add_repository::Event::CloneStatusLoaded { job_id, result },
            ));
        })
        .await,
        Effect::CancelClone { job_id } => Box::pin(async {
            let result = client.repository_clone_cancel(job_id).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::AddRepository(
                add_repository::Event::CloneCancelled { job_id, result },
            ));
        })
        .await,
        Effect::CreateRepository {
            token,
            name,
            destination,
            remote,
        } => Box::pin(async {
            let result = client.repository_create(name, destination, remote).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(Event::AddRepository(
                add_repository::Event::ProjectCreated { token, result },
            ));
        })
        .await,
        Effect::PublishRepository {
            flow,
            token,
            repository_id,
            target,
        } => {
            let result = client.repository_publish(repository_id, target).await;
            if let Err(failure) = &result {
                out.failed(failure);
            }
            out.send(match flow {
                ForgeFlow::Publish(id) => Event::Publish {
                    repository_id: id,
                    event: publish::Event::Finished { token, result },
                },
                ForgeFlow::Clone | ForgeFlow::NewProject => {
                    Event::AddRepository(add_repository::Event::ProjectPublished { token, result })
                }
            });
        }
        effect @ (Effect::LoadProjectActions { .. }
        | Effect::LoadActionSuggestions { .. }
        | Effect::LoadActionCheckouts
        | Effect::WriteProjectAction { .. }
        | Effect::RunProjectAction { .. }
        | Effect::LoadProjectConfig { .. }
        | Effect::WriteSharedAction { .. }
        | Effect::OpenTerminal { .. }
        | Effect::FindCommandPage { .. }
        | Effect::LoadTerminals
        | Effect::TerminalInput { .. }
        | Effect::ResizeTerminal { .. }
        | Effect::ClearTerminal { .. }
        | Effect::StopTerminal { .. }
        | Effect::RestartTerminal { .. }
        | Effect::DismissTerminal { .. }
        | Effect::CheckTerminalForeground { .. }
        | Effect::SearchTerminal { .. }
        | Effect::LoadTerminalSettings
        | Effect::WriteTerminalSetting { .. }) => actions::perform(client, effect, out).await,
        effect @ (Effect::LoadProjectContext { .. }
        | Effect::LoadPlanContext { .. }
        | Effect::SetPlanContext { .. }
        | Effect::PromotePlanContext { .. }
        | Effect::LoadContextMedia { .. }
        | Effect::LoadContextItem { .. }
        | Effect::SearchContextFiles { .. }
        | Effect::SearchContextChats { .. }
        | Effect::SaveContextItem { .. }
        | Effect::WriteProjectContext { .. }
        | Effect::AttachContextThread { .. }) => {
            project_context::perform(client, images, effect, out).await;
        }
        effect @ (Effect::LoadProjectFolders { .. }
        | Effect::AddProjectFolder { .. }
        | Effect::ImportProjectWorkspace { .. }
        | Effect::RemoveProjectFolder { .. }
        | Effect::RescanProjectFolders { .. }
        | Effect::LoadChatChanges { .. }
        | Effect::LoadChatCommits { .. }
        | Effect::LoadChatFileList { .. }
        | Effect::ReadChatFile { .. }
        | Effect::WriteChatFile { .. }
        | Effect::LoadChatCommit { .. }
        | Effect::MarkChatFile { .. }
        | Effect::UnmarkChatFile { .. }
        | Effect::CommitChat { .. }
        | Effect::PushChat { .. }
        | Effect::OpenChatPullRequest { .. }
        | Effect::ShipChat { .. }
        | Effect::AddChatRepositories { .. }
        | Effect::RemovePendingChatRepository { .. }
        | Effect::PreviewRewind { .. }
        | Effect::RewindChat { .. }
        | Effect::LoadRepositoryBrowser { .. }
        | Effect::ApproveBrowserSites { .. }
        | Effect::RevokeBrowserSites { .. }
        | Effect::LoadLoopCommands { .. }
        | Effect::SetLoopCommands { .. }
        | Effect::ApproveLoopCommands { .. }
        | Effect::WithdrawLoopCommands { .. }
        | Effect::ApproveLoopVerify { .. }
        | Effect::WithdrawLoopVerify { .. }
        | Effect::LoadWorktreeCommands { .. }
        | Effect::ApproveWorktreeCommand { .. }
        | Effect::RevokeWorktreeCommand { .. }) => multi_repo::perform(client, effect, out).await,
        effect @ (Effect::LoadHostWeights { .. } | Effect::SetHostWeights { .. }) => {
            hosts::perform(client, effect, out).await;
        }
        effect @ (Effect::LoadIssues { .. }
        | Effect::LoadNewThreadIssues { .. }
        | Effect::LoadIssue { .. }
        | Effect::LoadIssueTransitions { .. }
        | Effect::CommentOnIssue { .. }
        | Effect::TransitionIssue { .. }
        | Effect::LoadIssueCandidates { .. }
        | Effect::CreateIssue { .. }
        | Effect::FileFeedback { .. }
        | Effect::PrepareTriage { .. }
        | Effect::WriteIssue { .. }
        | Effect::LoadIssueCounts { .. }
        | Effect::LoadIssueLinkedWork { .. }
        | Effect::LoadIssueSettings { .. }
        | Effect::WriteIssueSetting { .. }
        | Effect::SaveIssueCredential { .. }
        | Effect::ClearIssueCredential { .. }
        | Effect::LoadLinearTeams { .. }
        | Effect::LoadJiraProjects { .. }
        | Effect::LoadChatIssueLinks { .. }
        | Effect::LinkChatIssue { .. }
        | Effect::UnlinkChatIssue { .. }
        | Effect::LinkIssueToChat { .. }
        | Effect::LinkIssueToNewChat { .. }
        | Effect::CreatePlanFromIssue { .. }
        | Effect::AskAgentAboutIssue { .. }) => issues::perform(client, effect, out).await,
        Effect::Persist
        | Effect::ConnectSettingsEnvironments
        | Effect::OnEnvironment { .. }
        | Effect::RepositoryDebounce { .. }
        | Effect::PlansTitleDebounce { .. }
        | Effect::SubscribeClone { .. }
        | Effect::UnsubscribeClone
        | Effect::SubscribeModelFetch
        | Effect::SubscribeUpdates
        | Effect::SubscribeThemes
        | Effect::SubscribeHost { .. }
        | Effect::SubscribeHostNotices
        | Effect::NotifyHost { .. }
        | Effect::UnsubscribeHost
        | Effect::NotifyUpdate { .. }
        | Effect::InstallCliTools
        | Effect::ReloadPlans
        | Effect::Toast(_)
        | Effect::ToastTimer { .. }
        | Effect::CopyText { .. }
        | Effect::CopyImage { .. }
        | Effect::SaveTextFile { .. }
        | Effect::DownloadChatFile { .. }
        | Effect::RevealPath { .. }
        | Effect::OpenInEditor { .. }
        | Effect::OpenUrl { .. }
        | Effect::OpenInPreviousBrowser { .. }
        | Effect::CycleAppearance
        | Effect::ToggleBroadcastMode
        | Effect::Reconnect
        | Effect::CheckConnection { .. }
        | Effect::TestConnection
        | Effect::ForwardPort { .. }
        | Effect::StopForward { .. }
        | Effect::RetryPace { .. }
        | Effect::StartingDeadline { .. }
        | Effect::SettleRefresh { .. }
        | Effect::Debounce { .. }
        | Effect::ExpireUndo { .. }
        | Effect::ChangeOfflineQueue(_)
        | Effect::SendOfflineQueue { .. }
        | Effect::SavePullRequestQueue(_)
        | Effect::SendPullRequestQueue(_)
        | Effect::Subscribe { .. }
        | Effect::SubscribeChatList { .. }
        | Effect::SubscribeAutomationList { .. }
        | Effect::SubscribeDeliveries { .. }
        | Effect::FollowRunLog { .. }
        | Effect::UnfollowRunLog
        | Effect::SubscribeTerminals { .. }
        | Effect::SubscribeTerminalOutput { .. }
        | Effect::UnsubscribeTerminalOutput
        | Effect::BrowserPane(_)
        | Effect::DevicesPane(_)
        | Effect::AgentTabs { .. }
        | Effect::SubscribeChat { .. }
        | Effect::UnsubscribeChat
        | Effect::SaveChatPrefs { .. }
        | Effect::SaveIssuesPrefs { .. }
        | Effect::SaveNotifyPrefs { .. }
        | Effect::SaveLinkPrefs { .. }
        | Effect::SaveEnvironmentPrefs { .. }
        | Effect::LoadHostOptions { .. }
        | Effect::Notify { .. }
        | Effect::NewsToast(_)
        | Effect::OpenLink(_)
        | Effect::RouteCommandPage(_)
        | Effect::OpenWindow(_)
        | Effect::MoveTab { .. }
        | Effect::CloseWindow
        | Effect::BringForward
        | Effect::ShowInWindow { .. }
        | Effect::PrepareNotifications
        | Effect::CommanderDebounce { .. }
        | Effect::ChatFilterDebounce { .. }
        | Effect::LivePlansDebounce { .. }
        | Effect::ScopedChatsDebounce { .. }
        | Effect::FileMentionDebounce { .. }
        | Effect::PullRequestDebounce { .. }
        | Effect::DraftDebounce { .. }
        | Effect::PrepareDebounce { .. }
        | Effect::TerminalSearchDebounce { .. }
        | Effect::SaveCommanderPrefs { .. }
        | Effect::StartDictation { .. }
        | Effect::StopDictation { .. }
        | Effect::CancelDictation { .. }
        | Effect::CheckDictationModel { .. }
        | Effect::InstallDictationModel { .. }
        | Effect::RecordDictation { .. }
        | Effect::WatchSnapShots { .. }
        | Effect::PauseSnapShots { .. }
        | Effect::CaptureSnapShot { .. }
        | Effect::TestSnapShot { .. }
        | Effect::OpenSnapShotSettings { .. }
        | Effect::CheckSnapShotPermission { .. }
        | Effect::AskSnapShotPermission { .. }
        | Effect::ResetSnapShotScreenRecording
        | Effect::RouteChat { .. } => {}
    }
}

/// Read the review guide otd keeps for a pull request.
/// The newest pipeline's CI jobs of a pull request, as the page's `CiLoaded`.
async fn send_ci<C: AppClient>(
    client: &C,
    out: &Out,
    repository_id: ot_client::domain::RepositoryId,
    number: u64,
) {
    let outcome = client
        .pull_request_ci(repository_id, number, ot_client::domain::CiAction::Jobs)
        .await
        .map_err(|failure| failure.message)
        .and_then(|outcome| match outcome {
            ot_client::domain::CiOutcome::Jobs { pipeline } => Ok(pipeline),
            _ => Err("otd answered a job list request with something else".to_owned()),
        });
    out.send(Event::PullRequest(pull_request_detail::Event::CiLoaded {
        repository_id,
        number,
        outcome,
    }));
}

async fn send_guide<C: AppClient>(
    client: &C,
    out: &Out,
    repository_id: ot_client::domain::RepositoryId,
    number: u64,
) {
    let outcome = client
        .pull_request_guide(repository_id, number)
        .await
        .map_err(|failure| failure.message);
    out.send(Event::PullRequest(
        pull_request_detail::Event::GuideLoaded {
            repository_id,
            number,
            outcome,
        },
    ));
}

/// After a draft line comment was added, changed or deleted: read the drafts again. A refusal is
/// shown as the page's error, and the drafts are read again by the page.
async fn send_viewed<C: AppClient>(
    client: &C,
    out: &Out,
    repository_id: ot_client::domain::RepositoryId,
    number: u64,
) {
    let outcome = client
        .pull_request_viewed(repository_id, number)
        .await
        .map_err(|failure| failure.message);
    out.send(Event::PullRequest(
        pull_request_detail::Event::ViewedLoaded {
            repository_id,
            number,
            outcome,
        },
    ));
}

/// A mark or unmark was answered: say so if it failed, and read the marks either way, so the page
/// shows what otd holds.
async fn viewed_done<C: AppClient>(
    client: &C,
    out: &Out,
    repository_id: ot_client::domain::RepositoryId,
    number: u64,
    done: Result<(), ClientFailure>,
) {
    if let Err(failure) = done {
        out.failed(&failure);
        out.send(Event::PullRequest(pull_request_detail::Event::Written {
            outcome: Err(failure.message),
        }));
    }
    send_viewed(client, out, repository_id, number).await;
}

async fn send_drafts<C: AppClient>(
    client: &C,
    out: &Out,
    repository_id: ot_client::domain::RepositoryId,
    number: u64,
    done: Result<(), String>,
) {
    if let Err(message) = done {
        out.send(Event::PullRequest(pull_request_detail::Event::Written {
            outcome: Err(message),
        }));
        return;
    }
    let outcome = client
        .pull_request_drafts(repository_id, number)
        .await
        .map_err(|failure| failure.message);
    out.send(Event::PullRequest(
        pull_request_detail::Event::DraftsLoaded {
            repository_id,
            number,
            outcome,
        },
    ));
}

/// Undo a batch: each chat's steps in order. A chat whose step fails is left there and named;
/// once the daemon cannot be reached, so are the rest.
async fn restore_chats<C: AppClient>(
    client: &C,
    out: &Out,
    chats: Vec<chat_list::ChatRestore>,
) -> ot_client::domain::ChatBulkResult {
    use chat_list::RestoreStep;
    let mut result = ot_client::domain::ChatBulkResult::default();
    let mut lost: Option<ClientFailure> = None;
    for chat_list::ChatRestore { chat_id: id, steps } in chats {
        let mut restored = None;
        let mut failure = lost.clone();
        for step in steps {
            if failure.is_some() {
                break;
            }
            let answer = match step {
                RestoreStep::Unarchive => client.chat_unarchive(id).await,
                RestoreStep::Pin => client.chat_pin(id, true).await,
                RestoreStep::Settle => client.chat_settle(id, None).await,
                RestoreStep::Unsettle => client.chat_unsettle(id, None).await,
                RestoreStep::Snooze(until) => client.chat_snooze(id, until, None).await,
                RestoreStep::Wake => client.chat_wake(id, None).await,
            };
            match answer {
                Ok(chat) => restored = Some(chat),
                Err(err) => {
                    if err.is_unanswered() {
                        out.failed(&err);
                        lost = Some(err.clone());
                    }
                    failure = Some(err);
                }
            }
        }
        match (failure, restored) {
            (Some(failure), _) => result.failed.push(ot_client::domain::ChatBulkFailure {
                id,
                message: failure.message,
            }),
            (None, Some(chat)) => result.changed.push(chat),
            (None, None) => {}
        }
    }
    result
}

/// A sidebar action's outcome as a list event.
fn chat_action(
    out: &Out,
    result: Result<ot_client::domain::Chat, ClientFailure>,
    ok: impl FnOnce(ot_client::domain::Chat) -> chat_list::Event,
) -> chat_list::Event {
    match result {
        Ok(chat) => ok(chat),
        Err(failure) => {
            out.failed(&failure);
            chat_list::Event::ActionFailed {
                message: failure.display(),
            }
        }
    }
}

/// A group change's failure: its optimistic change rolls back.
fn group_failed(out: &Out, token: u64, failure: &ClientFailure) -> chat_list::Event {
    out.failed(failure);
    chat_list::Event::GroupFailed {
        token,
        message: failure.display(),
    }
}

/// A conversation action's failure as an event.
fn conversation_failed(out: &Out, failure: &ClientFailure) -> Event {
    out.failed(failure);
    Event::Conversation(conversation::Event::ActionFailed {
        message: failure.display(),
    })
}

type Loaded = (
    Option<ot_client::domain::Plan>,
    Vec<ot_client::domain::Task>,
    Vec<ot_client::domain::PlanRun>,
);

/// Carry out one write to the loops and chains: a chain write answers with the whole chain.
pub(crate) async fn write_loops<C: AppClient>(
    client: &C,
    write: &crate::loops::LoopsWrite,
) -> Result<Option<ot_client::ChainDetail>, ClientFailure> {
    use crate::loops::{ChainWrite as C, LoopsWrite as W};
    Ok(match write {
        W::StartLoop(plan) => {
            client.loop_start(*plan).await?;
            None
        }
        // Answered by the effect, which needs what the call returned.
        W::QueueMany(_) => None,
        W::ResumeLoop(id) => {
            client.loop_resume(*id).await?;
            None
        }
        W::Restart(restart) => {
            restart_loops(client, restart).await?;
            None
        }
        W::StopLoop { id, stop_children } => {
            client.loop_stop(*id, *stop_children).await?;
            None
        }
        W::DeleteLoop(id) => {
            client.loop_delete(*id).await?;
            None
        }
        W::LoopSettings(id, patch) => {
            client.loop_update_settings(*id, patch.clone()).await?;
            None
        }
        W::DelegatePlan { parent, plan_id } => {
            client.loop_delegate(*parent, *plan_id).await?;
            None
        }
        W::DelegateChain {
            parent,
            name,
            plan_ids,
        } => Some(
            client
                .chain_delegate(*parent, name.clone(), plan_ids.clone())
                .await?,
        ),
        W::CreateChain { name, plan_ids } => {
            Some(client.chain_create(name.clone(), plan_ids.clone()).await?)
        }
        W::DeleteChain(id) => {
            client.chain_delete(*id).await?;
            None
        }
        W::MaxConcurrent(slots) => {
            client
                .set_setting(
                    SettingsScope::Global,
                    SettingKey::LoopsMaxConcurrent,
                    serde_json::Value::from(*slots),
                )
                .await?;
            None
        }
        W::Chain(id, write) => Some(match write {
            C::Add(ids) => client.chain_add(*id, ids.clone()).await?,
            C::AddUnder(ids, parent) => client.chain_add_under(*id, ids.clone(), *parent).await?,
            C::SetParent(plan, parent) => client.chain_set_parent(*id, *plan, *parent).await?,
            C::Remove(plan) => client.chain_remove(*id, *plan).await?,
            C::Reorder(ids) => client.chain_reorder(*id, ids.clone()).await?,
            C::Retry(plan) => client.chain_retry(*id, *plan).await?,
            C::ClearFinished => client.chain_clear_finished(*id).await?,
            C::Settings(patch) => client.chain_update_settings(*id, patch.clone()).await?,
            C::Start => client.chain_start(*id).await?,
            C::Pause => client.chain_pause(*id).await?,
            C::Stop => client.chain_stop(*id).await?,
        }),
    })
}

/// Start a stack's loops again: one refusal does not keep the others from starting; the first
/// is returned once all were tried.
async fn restart_loops<C: AppClient>(
    client: &C,
    restart: &crate::loops::StackRestart,
) -> Result<(), ClientFailure> {
    let mut first = None;
    for (chain_id, plans) in &restart.chains {
        let mut queued = plans.is_empty();
        for plan in plans {
            match client.chain_retry(*chain_id, *plan).await {
                Ok(_) => queued = true,
                Err(failure) => {
                    first.get_or_insert(failure);
                }
            }
        }
        // Starting a chain that already runs changes nothing.
        if queued && let Err(failure) = client.chain_start(*chain_id).await {
            first.get_or_insert(failure);
        }
    }
    for id in &restart.loops {
        if let Err(failure) = client.loop_resume(*id).await {
            first.get_or_insert(failure);
        }
    }
    first.map_or(Ok(()), Err)
}

async fn load_plan<C: AppClient>(client: &C, plan_id: PlanId) -> Result<Loaded, ClientFailure> {
    let plan = client.plan_get(plan_id).await?;
    if plan.is_none() {
        return Ok((None, Vec::new(), Vec::new()));
    }
    let tasks = client.task_list_by_plan(plan_id).await?;
    let runs = client.run_list(plan_id).await?;
    Ok((plan, tasks, runs))
}

/// Create or update the project, then set or clear its avatar. A refused avatar is not a failed
/// save: the project is saved, and the avatar's failure comes back beside it.
async fn save_project<C: AppClient>(
    client: &C,
    save: ProjectSave,
    avatar: AvatarChange,
) -> Result<(ProjectSummary, Option<ClientFailure>), ClientFailure> {
    let (id, mut summary) = match save {
        ProjectSave::Create(new) => {
            let summary = client.project_create(new).await?;
            (summary.project.id, Some(summary))
        }
        ProjectSave::Update { id, patch } => match patch {
            Some(patch) if patch != ProjectPatch::default() => {
                (id, Some(client.project_update(id, patch).await?))
            }
            _ => (id, None),
        },
    };
    let mut avatar_failure = None;
    match avatar {
        AvatarChange::Keep => {}
        AvatarChange::Set { mime, bytes } => match client.project_set_avatar(id, mime, bytes).await
        {
            Ok(updated) => summary = Some(updated),
            Err(failure) => avatar_failure = Some(failure),
        },
        AvatarChange::Remove => match client.project_clear_avatar(id).await {
            // Read back below: the repository's icon may show again.
            Ok(()) => summary = None,
            Err(failure) => avatar_failure = Some(failure),
        },
    }
    let summary = match summary {
        Some(summary) => summary,
        // Only the avatar changed, or it was removed: read the project back.
        None => client
            .project_list(true)
            .await?
            .into_iter()
            .find(|p| p.project.id == id)
            .ok_or_else(|| {
                ClientFailure::new(FailureKind::NotFound, "That project no longer exists")
            })?,
    };
    Ok((summary, avatar_failure))
}

/// Search and send the answer. When it is keyword-only because the embedding model is still
/// loading, ask again, waiting for the model, and send that answer too: the screens drop it if the
/// query has changed since. If asking again fails, the keyword answer stands.
async fn search_then_refine<F: Future<Output = Fallible<SearchResults>>>(
    search: impl Fn(bool) -> F,
    out: &Out,
    event: impl Fn(Fallible<SearchResults>) -> Event,
) {
    let answer = search(false).await;
    if let Err(failure) = &answer {
        out.failed(failure);
    }
    let loading = matches!(&answer, Ok(results) if results.model_loading);
    out.send(event(answer));
    if !loading {
        return;
    }
    match search(true).await {
        Ok(results) => out.send(event(Ok(results))),
        Err(failure) => out.failed(&failure),
    }
}

fn usage_source_written(
    answer: crate::client::Fallible<Vec<ot_client::domain::UsageSource>>,
    out: &Out,
) {
    let event = match answer {
        Ok(sources) => crate::usage_sources::Event::Written(sources),
        Err(failure) => {
            out.failed(&failure);
            crate::usage_sources::Event::WriteFailed(failure)
        }
    };
    out.send(Event::Settings(settings::Event::UsageSources(event)));
}

fn usage_price_written(
    model: crate::usage_prices::UsageModelRef,
    part: crate::usage_prices::Part,
    answer: crate::client::Fallible<Vec<ot_client::domain::UsageModelPricing>>,
    out: &Out,
) {
    out.send(Event::UsagePrices(match answer {
        Ok(models) => crate::usage_prices::Event::Written {
            model,
            part,
            models,
        },
        Err(failure) => {
            out.failed(&failure);
            crate::usage_prices::Event::WriteFailed {
                model,
                part,
                failure,
            }
        }
    }));
}

async fn load_usage<C: AppClient>(
    client: &C,
    range: ot_client::domain::UsageRange,
    provider: Option<String>,
    generation: u64,
    out: &Out,
) {
    let event = match client.usage_summary(range, provider).await {
        Ok(summary) => usage::Event::Loaded {
            generation,
            summary: Box::new(summary),
        },
        Err(failure) => {
            out.failed(&failure);
            usage::Event::Failed {
                generation,
                failure,
            }
        }
    };
    out.send(Event::Usage(event));
}

/// Every browser profile, with whether each one's browser runs.
async fn browser_profiles_running<C: AppClient>(
    client: &C,
) -> Fallible<(
    Vec<ot_client::BrowserProfile>,
    Vec<(ot_client::domain::BrowserProfileId, bool)>,
)> {
    let profiles = client.browser_profiles().await?;
    Ok(with_running(client, profiles).await)
}

/// `profiles` with whether each one's browser runs; one whose status cannot be read is left out.
async fn with_running<C: AppClient>(
    client: &C,
    profiles: Vec<ot_client::BrowserProfile>,
) -> (
    Vec<ot_client::BrowserProfile>,
    Vec<(ot_client::domain::BrowserProfileId, bool)>,
) {
    let mut running = Vec::with_capacity(profiles.len());
    for profile in &profiles {
        if let Ok(status) = client.browser_profile_status(profile.id).await {
            running.push((profile.id, status.running));
        }
    }
    (profiles, running)
}

#[cfg(test)]
mod upload_tests {
    use super::*;
    use crate::memory::MemoryDaemon;

    async fn run(cancelled: bool) -> Vec<String> {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let upload = AttachmentUpload {
            local: 1,
            file_name: "big.zip".to_owned(),
            mime: AttachmentMime::File,
            bytes: vec![0; 2 * ATTACHMENT_CHUNK_BYTES + 1],
        };
        upload_attachment(
            &MemoryDaemon::empty(),
            upload,
            &Out(tx),
            &AttachmentImages::default(),
            &AtomicBool::new(cancelled),
        )
        .await;
        let mut seen = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                Event::Composer(composer::Event::AttachmentProgress { sent, .. }) => {
                    seen.push(format!("sent {sent}"));
                }
                Event::Composer(composer::Event::AttachmentUploaded { result, .. }) => {
                    seen.push(format!("stored {}", result.is_ok_and(|a| a.byte_size > 0)));
                }
                _ => {}
            }
        }
        seen
    }

    #[tokio::test]
    async fn a_large_file_goes_in_chunks_and_a_cancelled_one_reports_nothing() {
        assert_eq!(
            run(false).await,
            [
                "sent 1048576",
                "sent 2097152",
                "sent 2097153",
                "stored true"
            ]
        );
        assert!(run(true).await.is_empty());
    }
}

#[cfg(test)]
mod search_tests {
    use std::cell::RefCell;

    use ot_client::domain::SearchMode;

    use super::*;

    fn results(mode: SearchMode, model_loading: bool) -> SearchResults {
        SearchResults {
            mode,
            reason: None,
            model_loading,
            hits: Vec::new(),
        }
    }

    /// The modes sent to the screen and the `wait` of each call made.
    async fn run(
        mode: SearchMode,
        model_loading: bool,
        refined: Fallible<SearchResults>,
    ) -> (Vec<SearchMode>, Vec<bool>) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let calls = RefCell::new(Vec::new());
        let search = |wait| {
            calls.borrow_mut().push(wait);
            let answer = if wait {
                refined.clone()
            } else {
                Ok(results(mode, model_loading))
            };
            async move { answer }
        };
        search_then_refine(search, &Out(tx), |answer| {
            Event::Search(search::Event::Results {
                query: "q".to_owned(),
                results: answer.expect("only successes are sent"),
            })
        })
        .await;
        let mut sent = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let Event::Search(search::Event::Results { results, .. }) = event {
                sent.push(results.mode);
            }
        }
        (sent, calls.into_inner())
    }

    #[tokio::test]
    async fn a_keyword_answer_while_the_model_loads_is_followed_by_the_full_one() {
        use SearchMode::{Hybrid, Lexical};
        let hybrid = || Ok(results(Hybrid, false));
        assert_eq!(
            run(Lexical, true, hybrid()).await,
            (vec![Lexical, Hybrid], vec![false, true])
        );
        assert_eq!(
            run(Hybrid, false, hybrid()).await,
            (vec![Hybrid], vec![false]),
            "nothing to refine"
        );
        assert_eq!(
            run(Lexical, false, hybrid()).await,
            (vec![Lexical], vec![false]),
            "no model to wait for"
        );
        let failed = Err(ClientFailure {
            kind: FailureKind::Other,
            message: "broken".to_owned(),
            field: None,
            conflict: None,
        });
        assert_eq!(
            run(Lexical, true, failed).await,
            (vec![Lexical], vec![false, true]),
            "the keyword answer stands"
        );
    }
}
/// The most threads of each list the `@` menu matches against.
const MENTION_THREADS: u32 = 200;

/// The threads the `@` menu offers: the active ones, then the snoozed and the settled.
async fn mention_threads<C: AppClient>(client: &C) -> Fallible<Vec<composer::MentionThread>> {
    use ot_client::domain::{ChatListFilter, ChatListView};
    let mut threads: Vec<composer::MentionThread> = Vec::new();
    for view in [
        ChatListView::Active,
        ChatListView::Snoozed,
        ChatListView::Settled,
    ] {
        let page = client
            .chat_list(None, Some(MENTION_THREADS), view, ChatListFilter::default())
            .await?;
        for item in page.items {
            if threads.iter().all(|t| t.id != item.chat.id) {
                threads.push(composer::MentionThread {
                    id: item.chat.id,
                    title: item.chat.title,
                });
            }
        }
    }
    Ok(threads)
}

/// A pull request that could not be read here: when this machine holds no sign-in for its forge,
/// read it through a linked machine that does (plan 01a2a1b0), or say how to sign in.
async fn signed_out_or_failed<C: AppClient>(
    client: &C,
    repository_id: ot_client::domain::RepositoryId,
    number: u64,
    generation: u64,
    failure: crate::client::ClientFailure,
) -> pull_request_detail::Event {
    let access = client.pull_request_access(repository_id).await;
    let Ok(access) = access else {
        return pull_request_detail::Event::LoadFailed {
            generation,
            failure,
        };
    };
    if access.signed_in {
        return pull_request_detail::Event::LoadFailed {
            generation,
            failure,
        };
    }
    match client.linked_pull_request(repository_id, number).await {
        Ok(Some(linked)) => pull_request_detail::Event::LoadedVia {
            generation,
            machine: linked.machine,
            detail: Box::new(linked.detail),
            capabilities: linked.capabilities.map(Box::new),
        },
        Ok(None) => pull_request_detail::Event::SignedOut {
            generation,
            hint: crate::pull_request_route::sign_in_hint(access.hint.as_deref()),
        },
        Err(failure) => pull_request_detail::Event::LoadFailed {
            generation,
            failure,
        },
    }
}
