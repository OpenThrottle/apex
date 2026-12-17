//! What a context item shows besides its title (plan 01a27cfe): a kept visual's HTML, drawn in the
//! chat's sandboxed frame, or a design's image. The plan page and the project's list both keep one
//! [`ContextMedia`], ask it which items still need fetching, and read each row's
//! [`ContextPreviewView`] from it.
//!
//! The HTML comes from `visual.get`; an image goes in the image cache under [`image_key`] (the key
//! has the item's `updated_at`, so a replaced picture is fetched again).

use std::collections::HashMap;

use ot_client::ContextItemSummary;
use ot_client::ContextSourceSummary;
use ot_client::domain::{ContextItemId, PlanId, ProjectId, UnixMillis};

use crate::effect::Effect;

/// Whose model the answer goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaTarget {
    Plan(PlanId),
    Project(ProjectId),
}

/// What was fetched for an item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Media {
    /// A visual's HTML, as `show_visual` drew it.
    Html(String),
    /// An image, now in the image cache under `key`.
    Image { key: String },
    /// It could not be fetched.
    Failed,
}

/// A row's preview, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextPreviewView {
    Loading,
    /// Draw `html` in the sandboxed frame, `label` as its title.
    Visual {
        label: String,
        html: String,
    },
    /// Draw the cached image `image_key`.
    Image {
        label: String,
        image_key: String,
    },
    Failed {
        message: String,
    },
}

/// The key an item's image is kept under in the image cache.
#[must_use]
pub fn image_key(id: ContextItemId, updated_at: UnixMillis) -> String {
    format!("context-image:{id}:{}", updated_at.0)
}

/// What an item needs fetched: `Some(Some(visual id))` for a visual, `Some(None)` for an image,
/// `None` for an item with neither.
fn wants(item: &ContextItemSummary) -> Option<Option<String>> {
    match &item.source {
        ContextSourceSummary::Visual { visual_id } => Some(Some(visual_id.clone())),
        ContextSourceSummary::Authored {
            has_image: true, ..
        } => Some(None),
        _ => None,
    }
}

/// The media of the items a screen shows, by item.
#[derive(Debug, Default)]
pub struct ContextMedia {
    /// The `updated_at` it was asked at, and the answer (none while it is out).
    slots: HashMap<ContextItemId, (UnixMillis, Option<Media>)>,
}

impl ContextMedia {
    /// Ask for what `items` show and has not been asked for at its current `updated_at`.
    pub fn request<'a>(
        &mut self,
        target: MediaTarget,
        items: impl IntoIterator<Item = &'a ContextItemSummary>,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        for item in items {
            let Some(visual_id) = wants(item) else {
                continue;
            };
            if self
                .slots
                .get(&item.id)
                .is_some_and(|(asked, _)| *asked == item.updated_at)
            {
                continue;
            }
            self.slots.insert(item.id, (item.updated_at, None));
            effects.push(Effect::LoadContextMedia {
                target,
                item_id: item.id,
                updated_at: item.updated_at,
                visual_id,
            });
        }
        effects
    }

    /// An answer; one for an older `updated_at` than the one asked for is dropped.
    pub fn loaded(&mut self, item_id: ContextItemId, updated_at: UnixMillis, media: Media) {
        if let Some((asked, slot)) = self.slots.get_mut(&item_id)
            && *asked == updated_at
        {
            *slot = Some(media);
        }
    }

    /// What `item` shows, if it shows anything.
    #[must_use]
    pub fn preview(&self, item: &ContextItemSummary) -> Option<ContextPreviewView> {
        let visual = wants(item)?.is_some();
        let label = if visual {
            format!("Visual: {}", item.title)
        } else {
            format!("Image: {}", item.title)
        };
        Some(match self.slots.get(&item.id) {
            Some((asked, Some(media))) if *asked == item.updated_at => match media {
                Media::Html(html) => ContextPreviewView::Visual {
                    label,
                    html: html.clone(),
                },
                Media::Image { key } => ContextPreviewView::Image {
                    label,
                    image_key: key.clone(),
                },
                Media::Failed => ContextPreviewView::Failed {
                    message: if visual {
                        "The visual could not be loaded.".to_owned()
                    } else {
                        "The image could not be loaded.".to_owned()
                    },
                },
            },
            _ => ContextPreviewView::Loading,
        })
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ContextCreator, ContextKind};

    use super::*;

    fn item(source: ContextSourceSummary, updated: i64) -> ContextItemSummary {
        ContextItemSummary {
            id: ContextItemId::new_v7(),
            owner: ProjectId::new_v7().into(),
            kind: ContextKind::Design,
            title: "Tabs".to_owned(),
            source,
            text_chars: Some(0),
            feeds_plans: false,
            created_by: ContextCreator::User,
            sort_order: 0,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(updated),
        }
    }

    fn visual(updated: i64) -> ContextItemSummary {
        item(
            ContextSourceSummary::Visual {
                visual_id: "abc".to_owned(),
            },
            updated,
        )
    }

    #[test]
    fn a_visual_and_an_image_are_fetched_once_and_a_change_fetches_again() {
        let target = MediaTarget::Project(ProjectId::new_v7());
        let mut media = ContextMedia::default();
        let design = visual(1);
        let picture = item(
            ContextSourceSummary::Authored {
                body_bytes: 0,
                has_image: true,
            },
            1,
        );
        let text = item(
            ContextSourceSummary::Authored {
                body_bytes: 4,
                has_image: false,
            },
            1,
        );
        let items = [design.clone(), picture.clone(), text.clone()];
        let effects = media.request(target, &items);
        assert_eq!(effects.len(), 2);
        assert!(media.request(target, &items).is_empty());
        assert_eq!(media.preview(&text), None);
        assert_eq!(media.preview(&design), Some(ContextPreviewView::Loading));

        media.loaded(
            design.id,
            design.updated_at,
            Media::Html("<p>hi</p>".into()),
        );
        assert_eq!(
            media.preview(&design),
            Some(ContextPreviewView::Visual {
                label: "Visual: Tabs".to_owned(),
                html: "<p>hi</p>".to_owned()
            })
        );
        let key = image_key(picture.id, picture.updated_at);
        media.loaded(
            picture.id,
            picture.updated_at,
            Media::Image { key: key.clone() },
        );
        assert_eq!(
            media.preview(&picture),
            Some(ContextPreviewView::Image {
                label: "Image: Tabs".to_owned(),
                image_key: key
            })
        );

        // The item changed: the old answer is not shown, and the new one is asked for.
        let mut changed = design.clone();
        changed.updated_at = UnixMillis(2);
        assert_eq!(media.preview(&changed), Some(ContextPreviewView::Loading));
        assert_eq!(media.request(target, [&changed]).len(), 1);
        media.loaded(design.id, UnixMillis(1), Media::Failed);
        assert_eq!(media.preview(&changed), Some(ContextPreviewView::Loading));
    }
}
