//! The project badge every screen shares: the avatar when there is one, else the abbreviation on
//! the project's color (ADR-25). Views draw it and compute nothing: the abbreviation is already
//! derived, and the text color is already chosen.

use ot_client::domain::{Abbreviation, Project, ProjectColor, project_palette};

/// Which avatar image a badge shows. The view asks the app for its bytes (`Controller::avatar`,
/// `AppHandle.avatar`) and draws the abbreviation on the color until they are cached.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct AvatarRef {
    pub project_id: String,
    /// The project's `avatarVersion`: the cache key is (project id, version).
    pub version: u32,
}

/// A project's badge, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectBadge {
    /// 1 to 3 uppercase letters or digits: the pinned one, else derived from the name.
    pub abbreviation: String,
    /// `#RRGGBB`: the badge's background.
    pub color_hex: String,
    /// `#FFFFFF` or `#000000`: the abbreviation's color on `color_hex`.
    pub text_color_hex: String,
    /// Draw this image instead, when it is cached.
    pub avatar: Option<AvatarRef>,
}

/// A project named next to its badge: a row in a picker, a chip, a "projects it is in" list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRefView {
    pub id: String,
    pub name: String,
    pub badge: ProjectBadge,
}

impl ProjectRefView {
    #[must_use]
    pub fn of(project: &Project) -> Self {
        Self {
            id: project.id.to_string(),
            name: project.name.clone(),
            badge: badge_of(project),
        }
    }
}

const WHITE: &str = "#FFFFFF";
const BLACK: &str = "#000000";

/// The badge of `project`.
#[must_use]
pub fn badge_of(project: &Project) -> ProjectBadge {
    badge(
        &project.effective_abbreviation(),
        &project.color,
        project.avatar_version.map(|version| AvatarRef {
            project_id: project.id.to_string(),
            version,
        }),
    )
}

/// A badge from its parts (the editor previews one that is not saved yet).
#[must_use]
pub fn badge(
    abbreviation: &Abbreviation,
    color: &ProjectColor,
    avatar: Option<AvatarRef>,
) -> ProjectBadge {
    ProjectBadge {
        abbreviation: abbreviation.to_string(),
        color_hex: color.to_string(),
        text_color_hex: text_color(color).to_owned(),
        avatar,
    }
}

/// White on every palette color (each is contrast-checked for it); for any other color, whichever
/// of white and black reads better.
#[must_use]
pub fn text_color(color: &ProjectColor) -> &'static str {
    if project_palette().contains(color) {
        return WHITE;
    }
    let luminance = relative_luminance(color);
    // The contrast ratio against white is 1.05 / (L + 0.05); against black, (L + 0.05) / 0.05.
    if 1.05 / (luminance + 0.05) >= (luminance + 0.05) / 0.05 {
        WHITE
    } else {
        BLACK
    }
}

/// WCAG relative luminance, 0.0 (black) to 1.0 (white).
fn relative_luminance(color: &ProjectColor) -> f64 {
    let (r, g, b) = color.rgb();
    let channel = |value: u8| {
        let c = f64::from(value) / 255.0;
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ProjectId, UnixMillis, derive_abbreviation};

    use super::*;

    fn color(hex: &str) -> ProjectColor {
        hex.parse().unwrap_or_else(|err| panic!("{hex}: {err}"))
    }

    #[test]
    fn white_text_on_every_palette_color_and_the_better_of_the_two_elsewhere() {
        for palette in project_palette() {
            assert_eq!(text_color(palette), WHITE, "{palette}");
        }
        assert_eq!(text_color(&color("#FFEB3B")), BLACK);
        assert_eq!(text_color(&color("#FFFFFF")), BLACK);
        assert_eq!(text_color(&color("#101010")), WHITE);
    }

    #[test]
    fn a_badge_follows_the_name_until_an_abbreviation_is_pinned() {
        let mut project = Project {
            id: ProjectId::new_v7(),
            name: "OpenThrottle Apex".to_owned(),
            description: None,
            abbreviation: None,
            color: color("#2E7D32"),
            avatar_version: None,
            title_style: None,
            commit_instructions: None,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
            pinned_at: None,
            archived_at: None,
        };
        let plain = badge_of(&project);
        assert_eq!(plain.abbreviation, "OA");
        assert_eq!(plain.color_hex, "#2E7D32");
        assert_eq!(plain.avatar, None);

        project.abbreviation = Some(derive_abbreviation("Zed"));
        project.avatar_version = Some(3);
        let pinned = badge_of(&project);
        assert_eq!(pinned.abbreviation, "ZE");
        assert_eq!(
            pinned.avatar,
            Some(AvatarRef {
                project_id: project.id.to_string(),
                version: 3
            })
        );
    }
}
