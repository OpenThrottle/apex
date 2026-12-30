//! The project editor (ADR-25): name, description, abbreviation (the derived value as the
//! placeholder), color (palette swatches or a custom hex, with a shuffle) and the avatar. The
//! same screen creates a project (no id) and edits one.
//!
//! The draft lives here, so both UIs share the validation and the badge preview. Image decoding
//! and downscaling to 256 px is the view layer's job: [`Event::SetAvatar`] takes the prepared
//! bytes and MIME type, and checks them against the daemon's rules (PNG, JPEG or WebP, at most
//! 512 KB) so the view gets an error state at once instead of after an upload.

use ot_client::ProjectSummary;
use ot_client::domain::{
    Abbreviation, AvatarMime, MAX_AVATAR_BYTES, MAX_COMMIT_INSTRUCTIONS, MAX_TITLE_STYLE,
    NewProject, Patch, Project, ProjectColor, ProjectId, ProjectPatch, derive_abbreviation,
    project_color_for, project_palette,
};

use crate::actions::shared::FILE;
use crate::app::Intent;
use crate::badge::{AvatarRef, ProjectBadge, badge};
use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::toasts::{RetryTarget, Toast};

/// What to do to the project's avatar when saving.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AvatarChange {
    Keep,
    Set { mime: AvatarMime, bytes: Vec<u8> },
    Remove,
}

/// The project write of a save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectSave {
    Create(NewProject),
    /// `patch` is `None` when only the avatar changes.
    Update {
        id: ProjectId,
        patch: Option<ProjectPatch>,
    },
}

/// What can happen to the editor.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    NameChanged(String),
    DescriptionChanged(String),
    /// How generated titles of the project's threads read; empty uses the global style.
    TitleStyleChanged(String),
    CommitInstructionsChanged(String),
    /// Typed text; empty means "derive it from the name".
    AbbreviationChanged(String),
    /// A swatch's hex, or a custom one as typed (`#RRGGBB`, or the six digits).
    ColorChanged(String),
    /// A new random palette color, different from the current one. `seed` is the view's random
    /// number: the model draws none of its own.
    Shuffle {
        seed: u64,
    },
    /// An image the view has already decoded and downscaled to about 256 px.
    SetAvatar {
        mime: String,
        bytes: Vec<u8>,
    },
    RemoveAvatar,
    SaveTapped,
    /// The save went through. `avatar_failure` is set when the project was saved but its avatar
    /// was refused: the editor stays open on the saved project.
    Saved {
        summary: Box<ProjectSummary>,
        avatar_failure: Option<ClientFailure>,
    },
    SaveFailed {
        failure: ClientFailure,
    },
}

/// Where the avatar stands in the draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvatarState {
    /// The project has none and the draft adds none.
    None,
    /// The project's current avatar, unchanged.
    Current,
    /// A new image chosen, not saved yet.
    Pending,
    /// The current avatar will be removed on save.
    Removed,
}

/// One color swatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwatchView {
    pub color_hex: String,
    pub text_color_hex: String,
    pub selected: bool,
}

/// The editor, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectEditorView {
    /// `None` while creating.
    pub project_id: Option<String>,
    pub is_new: bool,
    pub name: String,
    pub description: String,
    /// How generated titles of this project's threads read; empty uses the global style
    /// (Settings › Models).
    pub title_style: String,
    /// The most characters it may have.
    pub title_style_max: u32,
    /// Shown when editing: a new project gets its style once it exists.
    pub show_title_style: bool,
    /// What generated commit messages and pull request text of this project follow; empty uses
    /// the global instructions (Settings › Models).
    pub commit_instructions: String,
    /// The most characters they may have.
    pub commit_instructions_max: u32,
    /// What was typed; empty derives it.
    pub abbreviation: String,
    /// What an empty abbreviation derives to from the current name.
    pub abbreviation_placeholder: String,
    /// The color as typed (`#RRGGBB` once valid).
    pub color_hex: String,
    pub swatches: Vec<SwatchView>,
    /// The color is valid but none of the swatches.
    pub custom_color: bool,
    /// The badge as it will look once saved (an unsaved image is not drawn: the view has it).
    pub badge: ProjectBadge,
    pub avatar: AvatarState,
    pub can_set_avatar: bool,
    /// Not for a picture that comes from the repository: there is no upload to remove.
    pub can_remove_avatar: bool,
    /// Where the current picture comes from, when it was not uploaded.
    pub avatar_note: Option<String>,
    pub name_error: Option<String>,
    pub abbreviation_error: Option<String>,
    pub color_error: Option<String>,
    pub avatar_error: Option<String>,
    pub can_save: bool,
    pub save_disabled_reason: Option<String>,
    pub saving: bool,
    pub stale: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AvatarDraft {
    Unchanged,
    Set { mime: AvatarMime, bytes: Vec<u8> },
    Removed,
}

#[derive(Debug)]
pub struct ProjectEditorScreen {
    /// `None` while creating.
    project_id: Option<ProjectId>,
    /// The project as last saved, when editing.
    original: Option<Project>,
    name: String,
    description: String,
    title_style: String,
    commit_instructions: String,
    abbreviation: String,
    color: String,
    avatar: AvatarDraft,
    avatar_error: Option<String>,
    touched_name: bool,
    saving: bool,
    online: bool,
    /// Tells this editor from another opened later, for a toast's Retry.
    token: u64,
}

impl ProjectEditorScreen {
    /// An editor for a new project, starting on a palette color picked by `seed`.
    #[must_use]
    pub fn create(seed: u64) -> Self {
        Self {
            project_id: None,
            original: None,
            name: String::new(),
            description: String::new(),
            title_style: String::new(),
            commit_instructions: String::new(),
            abbreviation: String::new(),
            color: project_color_for(&seed.to_string()).to_string(),
            avatar: AvatarDraft::Unchanged,
            avatar_error: None,
            touched_name: false,
            saving: false,
            online: false,
            token: crate::toasts::next_screen_token(),
        }
    }

    pub(crate) const fn token(&self) -> u64 {
        self.token
    }

    /// An editor for `project`, or (`None`: it is not known yet) for the project `id` once it
    /// loads. Until then it cannot save.
    #[must_use]
    pub fn edit(id: ProjectId, project: Option<&Project>) -> Self {
        let mut screen = Self::create(0);
        screen.project_id = Some(id);
        if let Some(project) = project {
            screen.load(project);
        }
        screen
    }

    fn load(&mut self, project: &Project) {
        self.name.clone_from(&project.name);
        self.description = project.description.clone().unwrap_or_default();
        self.title_style = project.title_style.clone().unwrap_or_default();
        self.commit_instructions = project.commit_instructions.clone().unwrap_or_default();
        self.abbreviation = project
            .abbreviation
            .as_ref()
            .map_or_else(String::new, ToString::to_string);
        self.color = project.color.to_string();
        self.original = Some(project.clone());
    }

    #[must_use]
    pub const fn project_id(&self) -> Option<ProjectId> {
        self.project_id
    }

    /// The project arrived (or changed) in the catalog while editing it: fill in an editor that
    /// opened before it was known, and follow its picture, which can change in the repository.
    pub(crate) fn project_loaded(&mut self, project: &Project) {
        if self.project_id != Some(project.id) {
            return;
        }
        match &mut self.original {
            None => self.load(project),
            Some(original) => original.avatar_version = project.avatar_version,
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.saving = false;
        }
    }

    fn parsed_color(&self) -> Option<ProjectColor> {
        let text = self.color.trim();
        text.parse()
            .ok()
            .or_else(|| format!("#{text}").parse().ok())
    }

    /// `Ok(None)`: empty, derive it.
    fn parsed_abbreviation(&self) -> Result<Option<Abbreviation>, ()> {
        let text = self.abbreviation.trim();
        if text.is_empty() {
            Ok(None)
        } else {
            text.parse().map(Some).map_err(|_| ())
        }
    }

    fn effective_abbreviation(&self) -> Abbreviation {
        match self.parsed_abbreviation() {
            Ok(Some(pinned)) => pinned,
            _ => derive_abbreviation(self.name.trim()),
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::NameChanged(name) => {
                self.name = name;
                self.touched_name = true;
            }
            Event::DescriptionChanged(description) => self.description = description,
            Event::TitleStyleChanged(style) => {
                self.title_style = style.chars().take(MAX_TITLE_STYLE).collect();
            }
            Event::CommitInstructionsChanged(text) => {
                self.commit_instructions = text.chars().take(MAX_COMMIT_INSTRUCTIONS).collect();
            }
            Event::AbbreviationChanged(text) => self.abbreviation = text,
            Event::ColorChanged(text) => self.color = text,
            Event::Shuffle { seed } => {
                let current = self.parsed_color();
                let candidates: Vec<&ProjectColor> = project_palette()
                    .iter()
                    .filter(|c| Some(*c) != current.as_ref())
                    .collect();
                if let Ok(len) = u64::try_from(candidates.len())
                    && len > 0
                    && let Ok(index) = usize::try_from(seed % len)
                    && let Some(color) = candidates.get(index)
                {
                    self.color = color.to_string();
                }
            }
            Event::SetAvatar { mime, bytes } => self.set_avatar(&mime, bytes),
            Event::RemoveAvatar => {
                self.avatar_error = None;
                self.avatar = if self
                    .original
                    .as_ref()
                    .is_some_and(|p| p.avatar_version.is_some() && !p.avatar_from_file())
                {
                    AvatarDraft::Removed
                } else {
                    AvatarDraft::Unchanged
                };
            }
            Event::SaveTapped => return self.save(),
            Event::Saved {
                summary,
                avatar_failure,
            } => {
                self.saving = false;
                self.project_id = Some(summary.project.id);
                self.load(&summary.project);
                if let Some(failure) = avatar_failure {
                    // Saved, but the image was refused: stay, on the project as saved.
                    self.avatar_error = failure.display();
                } else {
                    self.avatar = AvatarDraft::Unchanged;
                    self.avatar_error = None;
                }
            }
            Event::SaveFailed { failure } => {
                self.saving = false;
                return Toast::action_failed_retry(
                    "Could not save the project",
                    &failure,
                    Intent::SaveProject,
                    RetryTarget::ProjectEditor(self.token),
                );
            }
        }
        Vec::new()
    }

    fn set_avatar(&mut self, mime: &str, bytes: Vec<u8>) {
        let Ok(mime) = mime.parse::<AvatarMime>() else {
            self.avatar_error = Some("Use a PNG, JPEG or WebP image.".to_owned());
            return;
        };
        if bytes.is_empty() {
            self.avatar_error = Some("That image is empty.".to_owned());
        } else if bytes.len() > MAX_AVATAR_BYTES {
            self.avatar_error = Some(format!(
                "That image is {} KB; the most allowed is {} KB. Pick a smaller one.",
                bytes.len().div_ceil(1024),
                MAX_AVATAR_BYTES / 1024
            ));
        } else {
            self.avatar_error = None;
            self.avatar = AvatarDraft::Set { mime, bytes };
        }
    }

    fn name_error(&self) -> Option<String> {
        (self.touched_name && self.name.trim().is_empty())
            .then(|| "Give the project a name.".to_owned())
    }

    fn abbreviation_error(&self) -> Option<String> {
        self.parsed_abbreviation()
            .is_err()
            .then(|| "Use 1 to 3 letters or digits.".to_owned())
    }

    fn color_error(&self) -> Option<String> {
        self.parsed_color()
            .is_none()
            .then(|| "Use a color like #1565C0.".to_owned())
    }

    /// The write a save would make, or why there is none.
    fn plan(&self) -> Result<(ProjectSave, AvatarChange), String> {
        if !self.online {
            return Err(OFFLINE_REASON.to_owned());
        }
        if self.saving {
            return Err("Saving…".to_owned());
        }
        if self.name.trim().is_empty() {
            return Err("Give the project a name".to_owned());
        }
        let Ok(abbreviation) = self.parsed_abbreviation() else {
            return Err("Fix the abbreviation".to_owned());
        };
        let Some(color) = self.parsed_color() else {
            return Err("Fix the color".to_owned());
        };
        let name = self.name.trim().to_owned();
        let title_style = Some(self.title_style.trim().to_owned()).filter(|s| !s.is_empty());
        let commit_instructions =
            Some(self.commit_instructions.trim().to_owned()).filter(|s| !s.is_empty());
        let description = Some(self.description.trim().to_owned()).filter(|d| !d.is_empty());
        let avatar = match &self.avatar {
            AvatarDraft::Unchanged => AvatarChange::Keep,
            AvatarDraft::Set { mime, bytes } => AvatarChange::Set {
                mime: *mime,
                bytes: bytes.clone(),
            },
            AvatarDraft::Removed => AvatarChange::Remove,
        };
        let Some(id) = self.project_id else {
            return Ok((
                ProjectSave::Create(NewProject {
                    id: None,
                    name,
                    description,
                    abbreviation,
                    color: Some(color),
                }),
                avatar,
            ));
        };
        let Some(original) = &self.original else {
            return Err("The project has not loaded".to_owned());
        };
        let mut patch = ProjectPatch::default();
        let mut changed = false;
        if name != original.name {
            patch.name = Some(name);
            changed = true;
        }
        if description != original.description {
            patch.description = description.map_or(Patch::Clear, Patch::Set);
            changed = true;
        }
        if title_style != original.title_style {
            patch.title_style = title_style.map_or(Patch::Clear, Patch::Set);
            changed = true;
        }
        if commit_instructions != original.commit_instructions {
            patch.commit_instructions = commit_instructions.map_or(Patch::Clear, Patch::Set);
            changed = true;
        }
        if abbreviation != original.abbreviation {
            patch.abbreviation = abbreviation.map_or(Patch::Clear, Patch::Set);
            changed = true;
        }
        if color != original.color {
            patch.color = Some(color);
            changed = true;
        }
        if !changed && avatar == AvatarChange::Keep {
            return Err("No changes to save".to_owned());
        }
        Ok((
            ProjectSave::Update {
                id,
                patch: changed.then_some(patch),
            },
            avatar,
        ))
    }

    fn save(&mut self) -> Vec<Effect> {
        match self.plan() {
            Ok((save, avatar)) => {
                self.saving = true;
                vec![Effect::SaveProject { save, avatar }]
            }
            Err(_) => Vec::new(),
        }
    }

    /// The title of the screen.
    pub(crate) fn title(&self) -> String {
        match (&self.project_id, &self.original) {
            (None, _) => "New project".to_owned(),
            (Some(_), Some(original)) => format!("Edit {}", original.name),
            (Some(_), None) => "Edit project".to_owned(),
        }
    }

    #[must_use]
    pub fn view(&self, stale: bool) -> ProjectEditorView {
        let color = self.parsed_color();
        let had_avatar = self.original.as_ref().and_then(|p| p.avatar_version);
        let avatar = match (&self.avatar, had_avatar) {
            (AvatarDraft::Set { .. }, _) => AvatarState::Pending,
            (AvatarDraft::Removed, _) => AvatarState::Removed,
            (AvatarDraft::Unchanged, Some(_)) => AvatarState::Current,
            (AvatarDraft::Unchanged, None) => AvatarState::None,
        };
        let preview_color = color
            .clone()
            .or_else(|| self.original.as_ref().map(|p| p.color.clone()))
            .unwrap_or_else(|| project_color_for("preview"));
        let save_disabled_reason = self.plan().err();
        let placeholder = derive_abbreviation(self.name.trim());
        let swatches: Vec<SwatchView> = project_palette()
            .iter()
            .map(|c| SwatchView {
                color_hex: c.to_string(),
                text_color_hex: crate::badge::text_color(c).to_owned(),
                selected: color.as_ref() == Some(c),
            })
            .collect();
        let avatar_ref = if avatar == AvatarState::Current {
            self.project_id
                .zip(had_avatar)
                .map(|(id, version)| AvatarRef {
                    project_id: id.to_string(),
                    version,
                })
        } else {
            None
        };
        let editable = self.online && !self.saving;
        let from_file = avatar == AvatarState::Current
            && self
                .original
                .as_ref()
                .is_some_and(Project::avatar_from_file);
        ProjectEditorView {
            project_id: self.project_id.map(|id| id.to_string()),
            is_new: self.project_id.is_none(),
            name: self.name.clone(),
            description: self.description.clone(),
            title_style: self.title_style.clone(),
            title_style_max: u32::try_from(MAX_TITLE_STYLE).unwrap_or(300),
            show_title_style: self.project_id.is_some(),
            commit_instructions: self.commit_instructions.clone(),
            commit_instructions_max: u32::try_from(MAX_COMMIT_INSTRUCTIONS).unwrap_or(1000),
            abbreviation: self.abbreviation.clone(),
            abbreviation_placeholder: placeholder.to_string(),
            color_hex: self.color.clone(),
            custom_color: color.is_some() && !swatches.iter().any(|s| s.selected),
            swatches,
            badge: badge(&self.effective_abbreviation(), &preview_color, avatar_ref),
            avatar,
            can_set_avatar: editable,
            can_remove_avatar: editable
                && !from_file
                && matches!(avatar, AvatarState::Current | AvatarState::Pending),
            avatar_note: from_file.then(|| {
                format!("This picture comes from the repository's {FILE}. An image you choose here replaces it.")
            }),
            name_error: self.name_error(),
            abbreviation_error: self.abbreviation_error(),
            color_error: self.color_error(),
            avatar_error: self.avatar_error.clone(),
            can_save: save_disabled_reason.is_none(),
            save_disabled_reason,
            saving: self.saving,
            stale: stale || !self.online,
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::UnixMillis;

    use super::*;
    use crate::client::FailureKind;

    fn color(hex: &str) -> ProjectColor {
        hex.parse().unwrap_or_else(|err| panic!("{hex}: {err}"))
    }

    fn project(name: &str) -> Project {
        Project {
            id: ProjectId::new_v7(),
            name: name.to_owned(),
            description: Some("About".to_owned()),
            abbreviation: None,
            color: project_palette()[0].clone(),
            avatar_version: None,
            title_style: None,
            commit_instructions: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            pinned_at: None,
            archived_at: None,
        }
    }

    fn online(mut editor: ProjectEditorScreen) -> ProjectEditorScreen {
        editor.set_online(true);
        editor
    }

    fn saved(project: Project) -> ProjectSummary {
        ProjectSummary {
            project,
            repository_ids: Vec::new(),
            plan_count: 0,
            activity: ot_client::PlanActivity::default(),
        }
    }

    #[test]
    fn a_new_project_needs_a_name_and_shows_the_derived_abbreviation_as_the_placeholder() {
        let mut editor = online(ProjectEditorScreen::create(7));
        let view = editor.view(false);
        assert!(view.is_new && view.project_id.is_none());
        assert_eq!(view.abbreviation_placeholder, "P");
        assert!(
            project_palette()
                .iter()
                .any(|c| c.as_str() == view.color_hex)
        );
        assert!(!view.can_save);
        assert_eq!(
            view.save_disabled_reason.as_deref(),
            Some("Give the project a name")
        );
        assert_eq!(
            view.name_error, None,
            "not nagging before the first keystroke"
        );

        editor.update(Event::NameChanged("OpenThrottle Apex".to_owned()));
        let view = editor.view(false);
        assert_eq!(view.abbreviation_placeholder, "OA");
        assert_eq!(view.badge.abbreviation, "OA");
        assert!(view.can_save);

        editor.update(Event::NameChanged("  ".to_owned()));
        assert_eq!(
            editor.view(false).name_error.as_deref(),
            Some("Give the project a name.")
        );
    }

    #[test]
    fn saving_a_new_project_sends_what_was_typed() {
        let mut editor = online(ProjectEditorScreen::create(1));
        editor.update(Event::NameChanged(" Web platform ".to_owned()));
        editor.update(Event::DescriptionChanged("The site".to_owned()));
        editor.update(Event::AbbreviationChanged("wp".to_owned()));
        editor.update(Event::ColorChanged("1565c0".to_owned()));
        let effects = editor.update(Event::SaveTapped);
        assert_eq!(
            effects,
            [Effect::SaveProject {
                save: ProjectSave::Create(NewProject {
                    id: None,
                    name: "Web platform".to_owned(),
                    description: Some("The site".to_owned()),
                    abbreviation: Some("WP".parse().unwrap_or_else(|e| panic!("{e}"))),
                    color: Some(color("#1565C0")),
                }),
                avatar: AvatarChange::Keep,
            }]
        );
        assert!(editor.view(false).saving);
        assert_eq!(editor.update(Event::SaveTapped), [], "once");
    }

    #[test]
    fn colors_come_from_swatches_or_a_custom_hex() {
        let mut editor = online(ProjectEditorScreen::create(1));
        let swatch = project_palette()[3].to_string();
        editor.update(Event::ColorChanged(swatch.clone()));
        let view = editor.view(false);
        assert_eq!(
            view.swatches
                .iter()
                .filter(|s| s.selected)
                .map(|s| &s.color_hex)
                .collect::<Vec<_>>(),
            [&swatch]
        );
        assert!(!view.custom_color);
        assert!(view.swatches.iter().all(|s| s.text_color_hex == "#FFFFFF"));

        editor.update(Event::ColorChanged("#FFEB3B".to_owned()));
        let view = editor.view(false);
        assert!(view.custom_color && view.swatches.iter().all(|s| !s.selected));
        assert_eq!(
            view.badge.text_color_hex, "#000000",
            "dark text on a light custom color"
        );

        editor.update(Event::ColorChanged("#12".to_owned()));
        let view = editor.view(false);
        assert_eq!(
            view.color_error.as_deref(),
            Some("Use a color like #1565C0.")
        );
        assert!(!view.can_save);
    }

    #[test]
    fn shuffle_picks_another_palette_color_from_the_seed_alone() {
        let mut editor = online(ProjectEditorScreen::create(1));
        let palette = project_palette();
        editor.update(Event::ColorChanged(palette[0].to_string()));
        for seed in 0..40 {
            let before = editor.view(false).color_hex;
            editor.update(Event::Shuffle { seed });
            let after = editor.view(false).color_hex;
            assert_ne!(before, after, "seed {seed}");
            assert!(palette.iter().any(|c| c.as_str() == after));
        }
        // The same seed from the same color gives the same pick.
        let pick = |seed| {
            let mut e = online(ProjectEditorScreen::create(1));
            e.update(Event::ColorChanged(palette[2].to_string()));
            e.update(Event::Shuffle { seed });
            e.view(false).color_hex
        };
        assert_eq!(pick(9), pick(9));
        assert_ne!(pick(0), pick(1));
        // From a custom color any palette color may come up.
        editor.update(Event::ColorChanged("#123456".to_owned()));
        editor.update(Event::Shuffle { seed: 0 });
        assert_eq!(editor.view(false).color_hex, palette[0].to_string());
    }

    #[test]
    fn an_avatar_is_checked_before_it_is_kept() {
        let mut editor = online(ProjectEditorScreen::create(1));
        editor.update(Event::NameChanged("X".to_owned()));
        editor.update(Event::SetAvatar {
            mime: "image/gif".to_owned(),
            bytes: vec![1],
        });
        let view = editor.view(false);
        assert_eq!(
            view.avatar_error.as_deref(),
            Some("Use a PNG, JPEG or WebP image.")
        );
        assert_eq!(view.avatar, AvatarState::None);

        editor.update(Event::SetAvatar {
            mime: "image/png".to_owned(),
            bytes: vec![0; MAX_AVATAR_BYTES + 1],
        });
        assert_eq!(
            editor.view(false).avatar_error.as_deref(),
            Some("That image is 513 KB; the most allowed is 512 KB. Pick a smaller one.")
        );
        editor.update(Event::SetAvatar {
            mime: "image/png".to_owned(),
            bytes: Vec::new(),
        });
        assert_eq!(
            editor.view(false).avatar_error.as_deref(),
            Some("That image is empty.")
        );

        editor.update(Event::SetAvatar {
            mime: "image/webp".to_owned(),
            bytes: vec![1, 2, 3],
        });
        let view = editor.view(false);
        assert_eq!(
            (view.avatar, view.avatar_error),
            (AvatarState::Pending, None)
        );
        assert!(view.can_remove_avatar);
        let effects = editor.update(Event::SaveTapped);
        assert!(matches!(
            effects.as_slice(),
            [Effect::SaveProject {
                avatar: AvatarChange::Set {
                    mime: AvatarMime::Webp,
                    ..
                },
                ..
            }]
        ));
    }

    #[test]
    fn a_picture_from_the_repository_says_so_and_cannot_be_removed() {
        let mut original = project("Apex");
        original.avatar_version = Some(ot_client::domain::file_avatar_version(7));
        let mut editor = online(ProjectEditorScreen::edit(original.id, Some(&original)));
        let view = editor.view(false);
        assert_eq!(view.avatar, AvatarState::Current);
        assert_eq!(
            view.badge.avatar.map(|a| a.version),
            original.avatar_version
        );
        assert!(!view.can_remove_avatar && view.can_set_avatar);
        assert!(view.avatar_note.is_some_and(|note| note.contains(FILE)));

        // Taking back a chosen image leaves the repository's; there is nothing to clear.
        editor.update(Event::SetAvatar {
            mime: "image/png".to_owned(),
            bytes: vec![1],
        });
        let view = editor.view(false);
        assert_eq!((view.avatar_note, view.can_remove_avatar), (None, true));
        editor.update(Event::RemoveAvatar);
        let view = editor.view(false);
        assert_eq!((view.avatar, view.can_save), (AvatarState::Current, false));

        // The file changed while the editor is open: the picture follows, what was typed stays.
        editor.update(Event::NameChanged("Mine".to_owned()));
        original.avatar_version = Some(3);
        editor.project_loaded(&original);
        let view = editor.view(false);
        assert_eq!(view.badge.avatar.map(|a| a.version), Some(3));
        assert_eq!((view.name.as_str(), view.avatar_note), ("Mine", None));
        assert!(view.can_remove_avatar);
    }

    #[test]
    fn editing_sends_only_what_changed_and_unpins_with_an_empty_abbreviation() {
        let mut original = project("Apex");
        original.abbreviation = Some("QQ".parse().unwrap_or_else(|e| panic!("{e}")));
        let mut editor = online(ProjectEditorScreen::edit(original.id, Some(&original)));
        assert_eq!(editor.title(), "Edit Apex");
        assert!(!editor.view(false).can_save, "nothing changed");
        assert_eq!(
            editor.view(false).save_disabled_reason.as_deref(),
            Some("No changes to save")
        );

        editor.update(Event::AbbreviationChanged(String::new()));
        editor.update(Event::DescriptionChanged(String::new()));
        let effects = editor.update(Event::SaveTapped);
        assert_eq!(
            effects,
            [Effect::SaveProject {
                save: ProjectSave::Update {
                    id: original.id,
                    patch: Some(ProjectPatch {
                        description: Patch::Clear,
                        abbreviation: Patch::Clear,
                        ..ProjectPatch::default()
                    }),
                },
                avatar: AvatarChange::Keep,
            }]
        );
    }

    #[test]
    fn an_avatar_alone_is_a_save_and_removing_needs_one_to_remove() {
        let mut original = project("Apex");
        original.avatar_version = Some(4);
        let mut editor = online(ProjectEditorScreen::edit(original.id, Some(&original)));
        let view = editor.view(false);
        assert_eq!(view.avatar, AvatarState::Current);
        assert_eq!(
            view.badge.avatar.map(|a| a.version),
            Some(4),
            "the current image stays in the preview"
        );
        editor.update(Event::RemoveAvatar);
        assert_eq!(editor.view(false).avatar, AvatarState::Removed);
        assert_eq!(editor.view(false).badge.avatar, None);
        assert_eq!(
            editor.update(Event::SaveTapped),
            [Effect::SaveProject {
                save: ProjectSave::Update {
                    id: original.id,
                    patch: None
                },
                avatar: AvatarChange::Remove,
            }]
        );

        let plain = project("Plain");
        let mut editor = online(ProjectEditorScreen::edit(plain.id, Some(&plain)));
        editor.update(Event::RemoveAvatar);
        assert_eq!(editor.view(false).avatar, AvatarState::None);
    }

    #[test]
    fn a_refused_avatar_leaves_the_saved_project_open_for_another_try() {
        let mut editor = online(ProjectEditorScreen::create(1));
        editor.update(Event::NameChanged("Apex".to_owned()));
        editor.update(Event::SetAvatar {
            mime: "image/png".to_owned(),
            bytes: vec![1],
        });
        editor.update(Event::SaveTapped);
        let created = project("Apex");
        editor.update(Event::Saved {
            summary: Box::new(saved(created.clone())),
            avatar_failure: Some(ClientFailure::new(
                FailureKind::Conflict,
                "Use a PNG, JPEG or WebP image.",
            )),
        });
        let view = editor.view(false);
        assert!(!view.is_new, "it is now the saved project");
        assert_eq!(view.project_id, Some(created.id.to_string()));
        assert_eq!(
            view.avatar,
            AvatarState::Pending,
            "the image is still to retry"
        );
        assert_eq!(
            view.avatar_error.as_deref(),
            Some("Use a PNG, JPEG or WebP image.")
        );
        assert!(view.can_save);

        let effects = editor.update(Event::SaveFailed {
            failure: ClientFailure::new(FailureKind::Other, "boom"),
        });
        assert_eq!(
            effects,
            [Effect::Toast(
                Toast::error("Could not save the project", "boom").with_retry(
                    "Retry",
                    Intent::SaveProject,
                    RetryTarget::ProjectEditor(editor.token())
                )
            )]
        );
    }

    #[test]
    fn it_cannot_save_offline() {
        let mut editor = ProjectEditorScreen::create(1);
        editor.update(Event::NameChanged("Apex".to_owned()));
        let view = editor.view(false);
        assert_eq!(view.save_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert!(!view.can_set_avatar && view.stale);
        assert_eq!(editor.update(Event::SaveTapped), []);
    }
}
