//! Performing the effects of a project's context (plan 3ec070a7).

use ot_client::domain::{ChatListFilter, ChatListView, ContextItem, PlanId, ProjectId};
use ot_client::{FileKind, FileSearchParams};

use super::Out;
use crate::app::Event;
use crate::attachments::{AttachmentImage, AttachmentImages};
use crate::client::{AppClient, ClientFailure, Fallible};
use crate::context_media::{self, Media, MediaTarget};
use crate::detail;
use crate::effect::Effect;
use crate::plan_context;
use crate::project_context::{self, ContextImageChange, ContextSave, ContextWrite, FILE_MATCHES};
use crate::projects;

fn context(project_id: ProjectId, event: project_context::Event) -> Event {
    Event::ProjectDetail(projects::Event::Context { project_id, event })
}

fn plan_context(plan_id: PlanId, event: plan_context::Event) -> Event {
    Event::Detail(detail::Event::Context { plan_id, event })
}

/// Report a failure to the connection when the daemon is the problem, and pass the result on.
fn settle<T>(out: &Out, result: Fallible<T>) -> Fallible<T> {
    if let Err(failure) = &result {
        out.failed(failure);
    }
    result
}

/// Create or update the item, then set or clear its picture. A refused picture is not a failed
/// save: the item is saved, and the picture's failure comes back beside it.
async fn save_item<C: AppClient>(
    client: &C,
    save: ContextSave,
    image: ContextImageChange,
) -> Fallible<(Box<ContextItem>, Option<ClientFailure>)> {
    let (id, saved) = match save {
        ContextSave::Create(item) => {
            let item = client.project_context_create(item).await?;
            (item.id, Some(item))
        }
        ContextSave::Update { id, patch: None } => (id, None),
        ContextSave::Update {
            id,
            patch: Some(patch),
        } => (id, Some(client.project_context_update(id, patch).await?)),
    };
    let pictured = match image {
        ContextImageChange::Keep => None,
        ContextImageChange::Set(bytes) => Some(client.project_context_set_image(id, bytes).await),
        ContextImageChange::Remove => Some(client.project_context_clear_image(id).await),
    };
    match (saved, pictured) {
        (_, Some(Ok(item))) | (Some(item), None) => Ok((Box::new(item), None)),
        (Some(item), Some(Err(failure))) => Ok((Box::new(item), Some(failure))),
        (None, Some(Err(failure))) => Err(failure),
        // An update of nothing: the model never asks for one.
        (None, None) => client.project_context_get(id).await?.map_or_else(
            || {
                Err(ClientFailure::new(
                    crate::client::FailureKind::NotFound,
                    "the item was deleted",
                ))
            },
            |item| Ok((Box::new(item), None)),
        ),
    }
}

/// Perform one of the project context effects.
pub(super) async fn perform<C: AppClient>(
    client: &C,
    images: &AttachmentImages,
    effect: Effect,
    out: &Out,
) {
    match effect {
        Effect::LoadProjectContext {
            project_id,
            generation,
        } => {
            let outcome = settle(out, client.project_context_list(project_id).await);
            out.send(context(
                project_id,
                project_context::Event::Loaded {
                    generation,
                    outcome,
                },
            ));
        }
        Effect::LoadPlanContext {
            plan_id,
            project_id,
            generation,
        } => {
            let outcome = async {
                let context = client.plan_context(plan_id).await?;
                let library = match project_id {
                    Some(project_id) => client.project_context_list(project_id).await?,
                    None => Vec::new(),
                };
                Ok((context, library))
            }
            .await;
            let outcome = settle(out, outcome);
            out.send(plan_context(
                plan_id,
                plan_context::Event::Loaded {
                    generation,
                    outcome,
                },
            ));
        }
        Effect::SetPlanContext {
            plan_id,
            item_id,
            mode,
            seq,
        } => {
            let outcome = client.plan_context_override(plan_id, item_id, mode).await;
            let outcome = settle(out, outcome);
            out.send(plan_context(
                plan_id,
                plan_context::Event::Wrote { seq, outcome },
            ));
        }
        Effect::PromotePlanContext {
            plan_id,
            item_id,
            seq,
        } => {
            let outcome = client.plan_context_promote(plan_id, item_id).await;
            let outcome = settle(out, outcome);
            out.send(plan_context(
                plan_id,
                plan_context::Event::Wrote { seq, outcome },
            ));
        }
        Effect::LoadContextMedia {
            target,
            item_id,
            updated_at,
            visual_id,
        } => {
            let media = match visual_id {
                Some(id) => client.visual_get(id).await.map(Media::Html),
                None => client
                    .project_context_image(item_id)
                    .await
                    .and_then(|image| {
                        let image = image.ok_or_else(|| {
                            ClientFailure::new(
                                crate::client::FailureKind::NotFound,
                                "the design has no image",
                            )
                        })?;
                        let key = context_media::image_key(item_id, updated_at);
                        images.put(
                            key.clone(),
                            AttachmentImage {
                                mime: image.mime.as_str().to_owned(),
                                bytes: image.data.0,
                            },
                        );
                        Ok(Media::Image { key })
                    }),
            };
            let media = settle(out, media).unwrap_or(Media::Failed);
            out.send(match target {
                MediaTarget::Plan(plan_id) => plan_context(
                    plan_id,
                    plan_context::Event::MediaLoaded {
                        item_id,
                        updated_at,
                        media,
                    },
                ),
                MediaTarget::Project(project_id) => context(
                    project_id,
                    project_context::Event::MediaLoaded {
                        item_id,
                        updated_at,
                        media,
                    },
                ),
            });
        }
        Effect::LoadContextItem {
            project_id,
            item_id,
            seq,
        } => {
            let outcome = settle(out, client.project_context_get(item_id).await)
                .map(|item| item.map(Box::new));
            out.send(context(
                project_id,
                project_context::Event::ItemLoaded { seq, outcome },
            ));
        }
        Effect::SearchContextFiles {
            project_id,
            checkout_id,
            query,
            generation,
        } => {
            let found = client
                .search_files(FileSearchParams {
                    checkout_ids: vec![checkout_id],
                    query,
                    limit: FILE_MATCHES,
                })
                .await;
            // Suggestions only: the path can still be typed.
            let paths = settle(out, found).map_or_else(
                |_| Vec::new(),
                |found| {
                    found
                        .entries
                        .into_iter()
                        .filter(|e| e.kind == FileKind::File)
                        .map(|e| e.path)
                        .collect()
                },
            );
            out.send(context(
                project_id,
                project_context::Event::FilesFound { generation, paths },
            ));
        }
        Effect::SearchContextChats {
            project_id,
            title,
            generation,
        } => {
            let filter = ChatListFilter {
                title: Some(title).filter(|t| !t.is_empty()),
                ..ChatListFilter::default()
            };
            let found = client
                .chat_list(None, None, ChatListView::Active, filter)
                .await;
            let outcome = settle(out, found).map(|page| {
                page.items
                    .into_iter()
                    .map(|item| (item.chat.id, item.chat.title))
                    .collect()
            });
            out.send(context(
                project_id,
                project_context::Event::ChatsFound {
                    generation,
                    outcome,
                },
            ));
        }
        Effect::SaveContextItem {
            project_id,
            seq,
            save,
            image,
        } => {
            let outcome = settle(out, save_item(client, *save, image).await);
            out.send(context(
                project_id,
                project_context::Event::Saved { seq, outcome },
            ));
        }
        Effect::WriteProjectContext { project_id, write } => {
            let outcome = match &write {
                ContextWrite::SetFeedsPlans { id, on } => client
                    .project_context_update(
                        *id,
                        ot_client::domain::ContextItemPatch {
                            feeds_plans: Some(*on),
                            ..Default::default()
                        },
                    )
                    .await
                    .map(drop),
                ContextWrite::Reorder { ids } => client
                    .project_context_reorder(project_id, ids.clone())
                    .await
                    .map(drop),
                ContextWrite::Delete { id } => client.project_context_delete(*id).await,
                ContextWrite::Refresh { id } => client.project_context_refresh(*id).await.map(drop),
                ContextWrite::CancelRefresh { id } => {
                    client.project_context_cancel_refresh(*id).await.map(drop)
                }
            };
            let outcome = settle(out, outcome);
            out.send(context(
                project_id,
                project_context::Event::Wrote { write, outcome },
            ));
        }
        Effect::AttachContextThread { item } => {
            let (Some(project_id), ot_client::domain::NewContextSource::Thread { chat_id }) =
                (item.owner.project_id(), &item.source)
            else {
                return;
            };
            let chat_id = *chat_id;
            let outcome = settle(out, client.project_context_create(*item).await).map(drop);
            out.send(Event::ContextAttached {
                chat_id,
                project_id,
                outcome,
            });
        }
        _ => {}
    }
}
