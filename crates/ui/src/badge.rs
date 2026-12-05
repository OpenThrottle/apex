//! The project badge: the avatar picture when the app holds it, else the abbreviation on the
//! project's colour. One component for every place a project shows (lists, detail, editor
//! preview, plan rows, pickers). Its size is a step times the text size, so it follows text zoom.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use dioxus::prelude::*;
use ot_app_core::ProjectBadge;
use ot_app_core::driver::Controller;

/// How big a badge is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BadgeSize {
    /// Beside a line of text (plan rows, chips).
    Small,
    /// A list row's leading badge.
    #[default]
    Medium,
    /// A detail header or the editor's preview.
    Large,
}

impl BadgeSize {
    const fn class(self) -> &'static str {
        match self {
            Self::Small => "badge s",
            Self::Medium => "badge m",
            Self::Large => "badge l",
        }
    }
}

/// The picture for `data:` URLs from the app's avatar cache, `None` until it has arrived.
fn avatar_src(badge: &ProjectBadge) -> Option<String> {
    let avatar = badge.avatar.as_ref()?;
    let controller: Controller = consume_context();
    let image = controller.avatar(&avatar.project_id, avatar.version)?;
    Some(format!(
        "data:{};base64,{}",
        image.mime,
        STANDARD.encode(&image.bytes)
    ))
}

/// A project's badge. `preview` is a picture the user just picked and has not saved: it wins over
/// the stored one.
#[component]
pub fn Badge(badge: ProjectBadge, size: Option<BadgeSize>, preview: Option<String>) -> Element {
    let size = size.unwrap_or_default();
    let class = size.class();
    // A small badge has room for two characters; a third would be clipped.
    let initials: String = if size == BadgeSize::Small {
        badge.abbreviation.chars().take(2).collect()
    } else {
        badge.abbreviation.clone()
    };
    let src = preview.or_else(|| avatar_src(&badge));
    // The colours are the project's own data, not the app's styling.
    let style = format!(
        "background: {}; color: {};",
        badge.color_hex, badge.text_color_hex
    );
    rsx! {
        span { class: "{class}", style: "{style}", aria_hidden: "true",
            if let Some(src) = src {
                img { class: "badge-img", src: "{src}", alt: "" }
            } else {
                "{initials}"
            }
        }
    }
}
