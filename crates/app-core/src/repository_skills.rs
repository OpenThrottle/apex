//! A repository's skills (plan 01a23a7f): the Skills tab of its page, the summary card on Agent
//! setup, and a skill's detail screen.
//!
//! **Where it comes from.** `repository.skills` finds the skills on disk (the primary checkout,
//! this Mac, installed plugins) and `repository.readSkill` reads one skill's files. This model
//! joins them with the visibility Settings already owns (`skills.list`): choosing Inherit, Shown
//! or Hidden sends the same `McpInput::Skills(SkillsInput::SetRepository { .. })` the hide-by-name
//! box sends, so both write one override. A name with an override but no skill on disk is listed
//! under "Not found", so an override is never lost from sight.
//!
//! **What the views draw.** Every label is built here; the UIs only draw. The detail screen is
//! [`RepositoryDetailView::skill`](crate::RepositoryDetailView) while `Route::Skill` is on top.

use ot_client::domain::{RepositoryId, SkillName, SkillVisibility};
use ot_client::{
    DiscoveredSkill, RepositorySkills, SkillFileBody, SkillFileEntry, SkillFolder, SkillSource,
};
use ot_markdown::Document;

use crate::app::Intent;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::properties::PropertyRowView;
use crate::route_toolbar::{
    BreadcrumbView, CrumbView, RouteToolbarView, ToolbarActionView, ToolbarStepperView,
};
use crate::settings::SettingsPage;
use crate::skills_settings::{SkillChoiceView, SkillsInput};
use crate::stepper::{StepDirection, StepperView};
use crate::{McpInput, Tab};

/// The file a skill is read from, and the one opened first.
pub const SKILL_FILE: &str = "SKILL.md";

/// What the user can do on the Skills tab and on a skill's screen. A UI sends these through
/// `Intent::RepositorySkills`. (Choosing Inherit, Shown or Hidden is `Intent::Mcp`'s
/// `SkillsInput::SetRepository`: the options carry what to send.)
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepositorySkillsInput {
    /// The filter box's text.
    SetFilter { text: String },
    /// "Hidden only": list the skills a run here does not load.
    SetHiddenOnly { hidden_only: bool },
    /// Read the skills from disk again.
    Rescan,
    /// Open a skill's screen: `path` is a row's `key`.
    Open { path: String },
    /// On a skill's screen: the previous or next skill in the list's order (wrapping).
    Step { direction: StepDirection },
    /// On a skill's screen: show one of its files (`SKILL.md` to go back to it).
    SelectFile { path: String },
    /// On a skill's screen: draw a Markdown file rendered or as source.
    SetRendered { rendered: bool },
    /// On a skill's screen: copy the selected file's absolute path.
    CopyPath,
    /// On a skill's screen: reveal the selected file in the file manager (Finder).
    RevealInFinder,
    /// On a skill's screen: open the selected file in the editor.
    OpenInEditor,
    /// On a skill's screen: back to the Skills tab.
    BackToList,
    /// On a skill's screen: back to the repository's Agent setup tab.
    BackToRepository,
}

/// What came back for the skills of a repository.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// `repository.skills`.
    Loaded {
        repository_id: RepositoryId,
        outcome: Result<RepositorySkills, ClientFailure>,
    },
    /// `repository.readSkill`.
    FileLoaded {
        repository_id: RepositoryId,
        skill_path: String,
        file: String,
        outcome: Result<SkillFolder, ClientFailure>,
    },
}

/// The groups of the list, in the order they are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SkillGroupKind {
    Repository,
    Mac,
    Plugins,
    /// Overrides that match no skill on disk.
    NotFound,
}

impl SkillGroupKind {
    const fn of(source: SkillSource) -> Self {
        match source {
            SkillSource::Repository => Self::Repository,
            SkillSource::Mac => Self::Mac,
            SkillSource::Plugin => Self::Plugins,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Repository => "This repository",
            Self::Mac => "This Mac",
            Self::Plugins => "Plugins",
            Self::NotFound => "Not found",
        }
    }

    const fn path_hint(self) -> &'static str {
        match self {
            Self::Repository => ".claude/skills · .agents/skills",
            Self::Mac => "~/.claude/skills · ~/.agents/skills",
            Self::Plugins | Self::NotFound => "",
        }
    }
}

/// One skill (or one override with no skill) of the list and of a skill screen's rail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillRowView {
    /// What `RepositorySkillsInput::Open` takes: the skill's folder. The name for a skill that
    /// was not found.
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    /// A skill on disk; `false` for an override whose skill is not there.
    pub found: bool,
    /// Whether a run here loads it.
    pub loaded: bool,
    /// "Loaded" or "Hidden".
    pub state_label: String,
    /// "Hidden here" or "Hidden in Settings"; none when it loads.
    pub note: Option<String>,
    pub note_tone: Tone,
    /// Inherit (what Settings says), Shown, Hidden; empty without a valid name.
    pub options: Vec<SkillChoiceView>,
    pub repository_id: String,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    /// The skill this screen is about (a skill screen's rail).
    pub current: bool,
}

/// One group of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillGroupView {
    pub kind: SkillGroupKind,
    /// "This repository", "This Mac", "Plugins", "Not found".
    pub label: String,
    pub count: u32,
    /// Where they are read from: ".claude/skills · .agents/skills"; empty for none.
    pub path_hint: String,
    pub rows: Vec<SkillRowView>,
}

/// "In a run here": the counts beside the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillsSummaryView {
    pub loaded: u32,
    pub hidden_here: u32,
    pub hidden_in_settings: u32,
    /// Skills on disk.
    pub total: u32,
    /// "8 of 10 load in a run here · 2 hidden".
    pub headline: String,
    /// "Loaded", "Hidden in this repository", "Hidden in Settings" with their counts.
    pub rows: Vec<PropertyRowView>,
}

/// One place skills are read from, with how many it gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillSourceView {
    /// ".claude/skills", "~/.claude/skills", "Plugins".
    pub path: String,
    /// "6 · this repository".
    pub detail: String,
}

/// The Skills tab, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositorySkillsView {
    pub repository_id: String,
    /// The skills are being read.
    pub loading: bool,
    /// Why the scan failed.
    pub error: Option<String>,
    /// Why the list is empty: "Reading skills…", "No skills found", "No skill matches “x”".
    pub empty_message: Option<String>,
    pub filter: String,
    /// "Filter by name or description".
    pub filter_placeholder: String,
    pub hidden_only: bool,
    /// "Hidden only".
    pub hidden_only_label: String,
    /// "Rescan".
    pub rescan_label: String,
    pub can_rescan: bool,
    pub summary: SkillsSummaryView,
    pub groups: Vec<SkillGroupView>,
    /// "Where skills come from": the heading over `sources`.
    pub sources_heading: String,
    pub sources: Vec<SkillSourceView>,
    /// "Read from the primary checkout, scanned 2 h ago. A skill on another branch shows up once
    /// it is checked out."
    pub scanned_note: Option<String>,
    /// "Open skill settings".
    pub settings_action: ToolbarActionView,
    pub key_hints: Vec<PropertyRowView>,
}

/// The card on Agent setup that leads to the Skills tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillsCardView {
    /// "Skills".
    pub title: String,
    /// "8 of 10 load here"; none until the skills are read.
    pub headline: Option<String>,
    /// "6 from this repository, 2 from this Mac, 2 from plugins."
    pub detail: Option<String>,
    /// "1 hidden here, 1 hidden in Settings."
    pub hidden_detail: Option<String>,
    /// "Reading skills…" or the reason the scan failed.
    pub message: Option<String>,
    /// "See all 10 skills" or "Manage skills"; switches to the Skills tab
    /// (`RepositoryDetailInput::SetTab`).
    pub action_label: String,
}

/// What a skill's file shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillContentKind {
    Loading,
    Failed,
    /// A Markdown file: `markdown` rendered, or `source_lines`.
    Markdown,
    /// Any other text file: `source_lines`.
    Source,
    TooLarge,
    NotPreviewable,
}

/// One line of a file's source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillSourceLineView {
    /// 1-based.
    pub number: u32,
    pub text: String,
}

/// Rendered / Source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillModeChoiceView {
    /// What `SetRendered` takes.
    pub rendered: bool,
    pub label: String,
    pub selected: bool,
}

/// The selected file of a skill, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillContentView {
    pub kind: SkillContentKind,
    /// The file, relative to the skill's folder.
    pub path: String,
    /// "SKILL.md · 64 lines · read from the primary checkout" or "scripts/check.sh · 24 lines ·
    /// shell script, shown as plain text".
    pub header: String,
    /// Something other than `SKILL.md`.
    pub is_other_file: bool,
    /// "Back to SKILL.md" on another file; none on `SKILL.md`.
    pub back_label: Option<String>,
    /// The file's Markdown, parsed without its frontmatter.
    pub markdown: Option<Document>,
    /// Every line of the file, numbered.
    pub source_lines: Vec<SkillSourceLineView>,
    /// Draw `markdown` (`true`) or `source_lines`; only a Markdown file can be rendered.
    pub rendered: bool,
    /// Rendered and Source, for a Markdown file; empty otherwise.
    pub modes: Vec<SkillModeChoiceView>,
    /// "This file is 1.2 MB, too large to show." / "This is not a text file (4 KB)." / the
    /// failure.
    pub notice: Option<String>,
    /// "Open in editor", for a notice that has nothing else to show.
    pub notice_action_label: Option<String>,
}

/// One file in a skill's file list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillFileRowView {
    pub path: String,
    /// "64 lines" or "4 KB".
    pub detail: String,
    pub selected: bool,
}

/// One field of `SKILL.md`'s frontmatter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillFieldView {
    pub key: String,
    pub value: String,
}

/// The three-way choice on a skill's screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillChoiceBlockView {
    /// "In this repository".
    pub heading: String,
    pub name: String,
    pub repository_id: String,
    pub options: Vec<SkillChoiceView>,
    /// `Inheriting "shown" from Settings. Hidden here means no run in any checkout of this
    /// repository loads it.`
    pub explanation: String,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
}

/// A skill's screen, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositorySkillDetailView {
    pub repository_id: String,
    /// The skill's folder (a row's `key`).
    pub path: String,
    pub name: String,
    /// Whether a run here loads it.
    pub loaded: bool,
    /// "Loads in a run here", "Hidden here" or "Hidden in Settings".
    pub state_label: String,
    pub state_tone: Tone,
    /// "From this repository", "From this Mac", "From the docs plugin".
    pub source_label: String,
    /// The folder, absolute.
    pub folder_label: String,
    /// "Invoked as /github-pull-request".
    pub slash_label: String,
    /// "2 files".
    pub files_label: String,
    /// The skills of the list, grouped, this one marked.
    pub rail: Vec<SkillGroupView>,
    pub rail_heading: String,
    pub frontmatter: Vec<SkillFieldView>,
    pub choice: SkillChoiceBlockView,
    /// Source, Settings, Slash command, Scanned, Path.
    /// "Properties": the heading over `properties`.
    pub properties_heading: String,
    pub properties: Vec<PropertyRowView>,
    /// "Files": the heading over `files`.
    pub files_heading: String,
    pub files: Vec<SkillFileRowView>,
    /// "Showing the first 200 files." when there are more.
    pub files_note: Option<String>,
    pub content: SkillContentView,
    pub loading: bool,
    pub error: Option<String>,
    /// Where it sits in the list's order.
    pub stepper: Option<StepperView>,
    /// Copy path, Reveal in Finder, Open in editor (on the selected file), the stepper and the
    /// breadcrumb "Repositories / repo / Skills / skill".
    pub toolbar: RouteToolbarView,
    pub key_hints: Vec<PropertyRowView>,
}

/// A skill's files and the selected one, for the Skills screen's page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillReaderView {
    pub frontmatter: Vec<SkillFieldView>,
    pub files: Vec<SkillFileRowView>,
    /// "Showing the first 200 files." when there are more.
    pub files_note: Option<String>,
    pub content: SkillContentView,
}

/// The skill whose screen is open and what it read.
#[derive(Debug)]
struct Detail {
    path: String,
    /// The file shown (relative).
    file: String,
    folder: Option<SkillFolder>,
    loading: bool,
    error: Option<String>,
    rendered: bool,
}

/// One repository's skills, as read.
#[derive(Debug)]
pub struct RepositorySkillsScreen {
    repository_id: RepositoryId,
    skills: Option<RepositorySkills>,
    loading: bool,
    error: Option<String>,
    filter: String,
    hidden_only: bool,
    detail: Option<Detail>,
}

/// What a row works out to against Settings.
struct Standing {
    /// This repository's own setting.
    here: Option<bool>,
    /// Hidden in Settings.
    global: bool,
}

impl Standing {
    const fn hidden(&self) -> bool {
        match self.here {
            Some(hidden) => hidden,
            None => self.global,
        }
    }

    fn note(&self) -> Option<(&'static str, Tone)> {
        match (self.here, self.global) {
            (Some(true), _) => Some(("Hidden here", Tone::Warning)),
            (None, true) => Some(("Hidden in Settings", Tone::Neutral)),
            _ => None,
        }
    }

    fn state_label(&self) -> &'static str {
        if self.hidden() { "Hidden" } else { "Loaded" }
    }
}

fn standing(name: &str, repository: RepositoryId, visibility: &[SkillVisibility]) -> Standing {
    let found = visibility.iter().find(|v| v.name.as_str() == name);
    Standing {
        here: found.and_then(|v| {
            v.repository_overrides
                .iter()
                .find(|o| o.repository_id == repository)
                .map(|o| o.hidden)
        }),
        global: found.is_some_and(|v| v.hidden_globally),
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// "just now", "5 min ago", "2 h ago", "3 d ago".
fn ago(now_ms: i64, then_ms: i64) -> String {
    let minutes = now_ms.saturating_sub(then_ms).max(0) / 60_000;
    match minutes {
        0 => "just now".to_owned(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    }
}

fn bytes_label(bytes: u64) -> String {
    const KIB: u64 = 1024;
    if bytes < KIB {
        format!("{bytes} B")
    } else if bytes < KIB * KIB {
        format!("{} KB", bytes.div_ceil(KIB))
    } else {
        format!("{:.1} MB", bytes as f64 / (KIB * KIB) as f64)
    }
}

fn lines_label(lines: u32) -> String {
    plural(lines as usize, "line", "lines")
}

/// What kind of file `path` is, for the line above plain text.
fn kind_of(path: &str) -> &'static str {
    let ext = path
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    match ext.as_deref() {
        Some("sh" | "bash" | "zsh") => "shell script",
        Some("py") => "Python script",
        Some("js" | "mjs" | "cjs") => "JavaScript file",
        Some("ts") => "TypeScript file",
        Some("rb") => "Ruby script",
        Some("rs") => "Rust file",
        Some("json") => "JSON file",
        Some("toml") => "TOML file",
        Some("yml" | "yaml") => "YAML file",
        Some("md" | "markdown") => "Markdown file",
        _ => "text file",
    }
}

fn is_markdown(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown")
}

/// `text` without a leading `---` frontmatter block.
fn strip_frontmatter(text: &str) -> &str {
    let rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(after) = rest
        .strip_prefix("---\n")
        .or_else(|| rest.strip_prefix("---\r\n"))
    else {
        return text;
    };
    let mut offset = 0;
    for line in after.split_inclusive('\n') {
        offset += line.len();
        if line.trim_end() == "---" {
            return &after[offset..];
        }
    }
    text
}

fn source_lines(text: &str) -> Vec<SkillSourceLineView> {
    text.lines()
        .enumerate()
        .map(|(i, line)| SkillSourceLineView {
            number: u32::try_from(i + 1).unwrap_or(u32::MAX),
            text: if line.is_empty() {
                " ".to_owned()
            } else {
                line.to_owned()
            },
        })
        .collect()
}

fn join_path(folder: &str, file: &str) -> String {
    format!("{}/{file}", folder.trim_end_matches('/'))
}

impl RepositorySkillsScreen {
    #[must_use]
    pub fn new(repository_id: RepositoryId) -> Self {
        Self {
            repository_id,
            skills: None,
            loading: false,
            error: None,
            filter: String::new(),
            hidden_only: false,
            detail: None,
        }
    }

    /// Reads one skill's files through `repository_id`, without listing that repository's skills.
    pub(crate) fn reader(repository_id: RepositoryId) -> Self {
        Self {
            skills: Some(RepositorySkills {
                skills: Vec::new(),
                scanned_at: ot_client::domain::UnixMillis(0),
            }),
            ..Self::new(repository_id)
        }
    }

    #[must_use]
    pub const fn repository_id(&self) -> RepositoryId {
        self.repository_id
    }

    /// Read the skills (the page opened, or Rescan).
    pub(crate) fn load(&mut self, online: bool) -> Vec<Effect> {
        if !online {
            self.error = Some(OFFLINE_REASON.to_owned());
            self.loading = false;
            return Vec::new();
        }
        self.loading = true;
        vec![Effect::LoadRepositorySkills {
            repository_id: self.repository_id,
        }]
    }

    /// Read what the skill screen shows, and the list if it has none yet.
    fn read(&mut self, online: bool, file: Option<String>) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.skills.is_none() && !self.loading {
            effects.extend(self.load(online));
        }
        let Some(detail) = self.detail.as_mut() else {
            return effects;
        };
        if !online {
            detail.error = Some(OFFLINE_REASON.to_owned());
            return effects;
        }
        if let Some(file) = file {
            detail.file = file;
        }
        detail.loading = true;
        detail.error = None;
        effects.push(Effect::ReadRepositorySkill {
            repository_id: self.repository_id,
            skill_path: detail.path.clone(),
            file: Some(detail.file.clone()),
        });
        effects
    }

    /// The skill screen opened on `path` (or moved to another skill).
    pub(crate) fn open_detail(&mut self, path: &str, online: bool) -> Vec<Effect> {
        let same = self.detail.as_ref().is_some_and(|d| d.path == path);
        if !same {
            self.detail = Some(Detail {
                path: path.to_owned(),
                file: SKILL_FILE.to_owned(),
                folder: None,
                loading: false,
                error: None,
                rendered: true,
            });
        }
        self.read(online, None)
    }

    /// The skill screen was left.
    pub(crate) fn close_detail(&mut self) {
        self.detail = None;
    }

    pub(crate) fn select_file(&mut self, path: String, online: bool) -> Vec<Effect> {
        self.read(online, Some(path))
    }

    pub(crate) fn set_rendered(&mut self, rendered: bool) {
        if let Some(detail) = self.detail.as_mut() {
            detail.rendered = rendered;
        }
    }

    pub(crate) fn set_filter(&mut self, text: String) {
        self.filter = text;
    }

    pub(crate) fn set_hidden_only(&mut self, hidden_only: bool) {
        self.hidden_only = hidden_only;
    }

    /// The skill screen's file's absolute path, for copy, reveal and open.
    pub(crate) fn selected_path(&self) -> Option<String> {
        let detail = self.detail.as_ref()?;
        Some(join_path(&detail.path, &detail.file))
    }

    /// The folder paths in the list's order (discovery order, grouped by source).
    pub(crate) fn order(&self) -> Vec<String> {
        self.skills
            .iter()
            .flat_map(|s| s.skills.iter().map(|skill| skill.path.clone()))
            .collect()
    }

    pub(crate) fn detail_path(&self) -> Option<&str> {
        self.detail.as_ref().map(|d| d.path.as_str())
    }

    pub(crate) fn update(&mut self, event: Event) {
        match event {
            Event::Loaded {
                repository_id,
                outcome,
            } if repository_id == self.repository_id => {
                self.loading = false;
                match outcome {
                    Ok(skills) => {
                        self.skills = Some(skills);
                        self.error = None;
                    }
                    Err(failure) => self.error = failure.display(),
                }
            }
            Event::FileLoaded {
                repository_id,
                skill_path,
                file,
                outcome,
            } if repository_id == self.repository_id => {
                let Some(detail) = self
                    .detail
                    .as_mut()
                    .filter(|d| d.path == skill_path && d.file == file)
                else {
                    return;
                };
                detail.loading = false;
                match outcome {
                    Ok(folder) => {
                        detail.folder = Some(folder);
                        detail.error = None;
                    }
                    Err(failure) => detail.error = failure.display(),
                }
            }
            Event::Loaded { .. } | Event::FileLoaded { .. } => {}
        }
    }

    fn found(&self, path: &str) -> Option<&DiscoveredSkill> {
        self.skills
            .as_ref()?
            .skills
            .iter()
            .find(|skill| skill.path == path)
    }

    fn row(
        &self,
        skill: &DiscoveredSkill,
        visibility: &[SkillVisibility],
        block: Option<&str>,
    ) -> SkillRowView {
        let state = standing(&skill.name, self.repository_id, visibility);
        let (note, note_tone) = state
            .note()
            .map_or((None, Tone::Neutral), |(n, t)| (Some(n.to_owned()), t));
        let valid = skill.valid_name;
        let reason = if valid {
            block.map(str::to_owned)
        } else {
            Some(
                "Its name is not a valid skill name, so it cannot be hidden or shown here"
                    .to_owned(),
            )
        };
        SkillRowView {
            key: skill.path.clone(),
            name: skill.name.clone(),
            description: skill.description.clone(),
            found: true,
            loaded: !state.hidden(),
            state_label: state.state_label().to_owned(),
            note,
            note_tone,
            options: if valid { options(&state) } else { Vec::new() },
            repository_id: self.repository_id.to_string(),
            can_change: reason.is_none(),
            disabled_reason: reason,
            current: self.detail_path() == Some(skill.path.as_str()),
        }
    }

    /// Every row in its group, filters not applied: found skills in discovery order, then the
    /// overrides that match none.
    fn groups(&self, visibility: &[SkillVisibility], block: Option<&str>) -> Vec<SkillGroupView> {
        let mut groups: Vec<SkillGroupView> = Vec::new();
        let mut put = |kind: SkillGroupKind, row: SkillRowView| {
            if let Some(group) = groups.iter_mut().find(|g| g.kind == kind) {
                group.rows.push(row);
                group.count += 1;
            } else {
                groups.push(SkillGroupView {
                    kind,
                    label: kind.label().to_owned(),
                    count: 1,
                    path_hint: kind.path_hint().to_owned(),
                    rows: vec![row],
                });
            }
        };
        let discovered: &[DiscoveredSkill] =
            self.skills.as_ref().map_or(&[], |s| s.skills.as_slice());
        for skill in discovered {
            put(
                SkillGroupKind::of(skill.source),
                self.row(skill, visibility, block),
            );
        }
        if self.skills.is_some() {
            let mut missing: Vec<&SkillVisibility> = visibility
                .iter()
                .filter(|v| {
                    v.repository_overrides
                        .iter()
                        .any(|o| o.repository_id == self.repository_id)
                        && !discovered.iter().any(|s| s.name == v.name.as_str())
                })
                .collect();
            missing.sort_by(|a, b| a.name.cmp(&b.name));
            for v in missing {
                let state = standing(v.name.as_str(), self.repository_id, visibility);
                let (note, note_tone) = state
                    .note()
                    .map_or((None, Tone::Neutral), |(n, t)| (Some(n.to_owned()), t));
                put(
                    SkillGroupKind::NotFound,
                    SkillRowView {
                        key: v.name.to_string(),
                        name: v.name.to_string(),
                        description: Some("No skill with this name was found".to_owned()),
                        found: false,
                        loaded: !state.hidden(),
                        state_label: state.state_label().to_owned(),
                        note,
                        note_tone,
                        options: options(&state),
                        repository_id: self.repository_id.to_string(),
                        can_change: block.is_none(),
                        disabled_reason: block.map(str::to_owned),
                        current: false,
                    },
                );
            }
        }
        groups
    }

    fn summary(&self, groups: &[SkillGroupView]) -> SkillsSummaryView {
        let (mut loaded, mut here, mut settings, mut total) = (0u32, 0u32, 0u32, 0u32);
        for row in groups
            .iter()
            .flat_map(|g| g.rows.iter())
            .filter(|r| r.found)
        {
            total += 1;
            if row.loaded {
                loaded += 1;
            } else if row.note.as_deref() == Some("Hidden here") {
                here += 1;
            } else {
                settings += 1;
            }
        }
        let hidden = total - loaded;
        let headline = if hidden == 0 {
            format!("{loaded} of {total} load in a run here")
        } else {
            format!("{loaded} of {total} load in a run here · {hidden} hidden")
        };
        SkillsSummaryView {
            loaded,
            hidden_here: here,
            hidden_in_settings: settings,
            total,
            headline,
            rows: vec![
                PropertyRowView::new("Loaded", loaded.to_string()),
                PropertyRowView::new("Hidden in this repository", here.to_string()).with_tone(
                    if here > 0 {
                        Tone::Warning
                    } else {
                        Tone::Neutral
                    },
                ),
                PropertyRowView::new("Hidden in Settings", settings.to_string()),
            ],
        }
    }

    fn sources(&self) -> Vec<SkillSourceView> {
        let Some(skills) = &self.skills else {
            return Vec::new();
        };
        let count =
            |source: SkillSource| skills.skills.iter().filter(|s| s.source == source).count();
        let mut out = Vec::new();
        for (path, source, owner) in [
            (
                ".claude/skills · .agents/skills",
                SkillSource::Repository,
                "this repository",
            ),
            (
                "~/.claude/skills · ~/.agents/skills",
                SkillSource::Mac,
                "this Mac",
            ),
        ] {
            out.push(SkillSourceView {
                path: path.to_owned(),
                detail: format!("{} · {owner}", count(source)),
            });
        }
        let plugins: Vec<&str> = {
            let mut names: Vec<&str> = skills
                .skills
                .iter()
                .filter_map(|s| s.plugin.as_deref())
                .collect();
            names.sort_unstable();
            names.dedup();
            names
        };
        out.push(SkillSourceView {
            path: "Plugins".to_owned(),
            detail: if plugins.is_empty() {
                format!("{}", count(SkillSource::Plugin))
            } else {
                format!("{} · {}", count(SkillSource::Plugin), plugins.join(", "))
            },
        });
        out
    }

    /// The Skills tab. `online` and `block`: why nothing can be changed now.
    pub(crate) fn list_view(
        &self,
        visibility: &[SkillVisibility],
        block: Option<&str>,
        now_ms: i64,
    ) -> RepositorySkillsView {
        let mut groups = self.groups(visibility, block);
        let summary = self.summary(&groups);
        let needle = self.filter.trim().to_lowercase();
        for group in &mut groups {
            group.rows.retain(|row| {
                (needle.is_empty()
                    || row.name.to_lowercase().contains(&needle)
                    || row
                        .description
                        .as_deref()
                        .is_some_and(|d| d.to_lowercase().contains(&needle)))
                    && (!self.hidden_only || !row.loaded)
            });
            group.count = u32::try_from(group.rows.len()).unwrap_or(u32::MAX);
        }
        groups.retain(|g| !g.rows.is_empty());
        let empty_message = if !groups.is_empty() {
            None
        } else if self.skills.is_none() {
            if self.loading {
                Some("Reading skills…".to_owned())
            } else {
                self.error
                    .is_none()
                    .then(|| "Skills have not been read yet".to_owned())
            }
        } else if !needle.is_empty() {
            Some(format!("No skill matches “{}”", self.filter.trim()))
        } else if self.hidden_only {
            Some("No skill is hidden here".to_owned())
        } else {
            Some("No skills found for this repository".to_owned())
        };
        RepositorySkillsView {
            repository_id: self.repository_id.to_string(),
            loading: self.loading,
            error: self.error.clone(),
            empty_message,
            filter: self.filter.clone(),
            filter_placeholder: "Filter by name or description".to_owned(),
            hidden_only: self.hidden_only,
            hidden_only_label: "Hidden only".to_owned(),
            rescan_label: "Rescan".to_owned(),
            can_rescan: !self.loading,
            summary,
            sources_heading: "Where skills come from".to_owned(),
            sources: self.sources(),
            scanned_note: self.skills.as_ref().map(|s| {
                format!(
                    "Read from the primary checkout, scanned {}. A skill on another branch shows \
                     up once it is checked out.",
                    ago(now_ms, s.scanned_at.0)
                )
            }),
            groups,
            settings_action: ToolbarActionView::new(
                "Open skill settings",
                Intent::OpenSettingsPage {
                    page: SettingsPage::Mcp,
                },
            ),
            key_hints: vec![
                PropertyRowView::shortcut("Move", "J / K"),
                PropertyRowView::shortcut("Open the skill", "↵"),
                PropertyRowView::shortcut("Hide or show here", "H"),
                PropertyRowView::shortcut("Back to inherit", "I"),
            ],
        }
    }

    /// The count beside the tab, once read.
    pub(crate) fn count(&self) -> Option<u32> {
        self.skills
            .as_ref()
            .map(|s| u32::try_from(s.skills.len()).unwrap_or(u32::MAX))
    }

    /// The card on Agent setup.
    pub(crate) fn card_view(&self, visibility: &[SkillVisibility]) -> SkillsCardView {
        let groups = self.groups(visibility, None);
        let summary = self.summary(&groups);
        let ready = self.skills.is_some();
        let count = |kind: SkillGroupKind| {
            groups
                .iter()
                .find(|g| g.kind == kind)
                .map_or(0, |g| g.rows.len())
        };
        let parts: Vec<String> = [
            (SkillGroupKind::Repository, "from this repository"),
            (SkillGroupKind::Mac, "from this Mac"),
            (SkillGroupKind::Plugins, "from plugins"),
        ]
        .into_iter()
        .filter(|(kind, _)| count(*kind) > 0)
        .map(|(kind, label)| format!("{} {label}", count(kind)))
        .collect();
        let hidden: Vec<String> = [
            (summary.hidden_here, "hidden here"),
            (summary.hidden_in_settings, "hidden in Settings"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, label)| format!("{n} {label}"))
        .collect();
        SkillsCardView {
            title: "Skills".to_owned(),
            headline: ready.then(|| format!("{} of {} load here", summary.loaded, summary.total)),
            detail: (ready && !parts.is_empty()).then(|| format!("{}.", parts.join(", "))),
            hidden_detail: (ready && !hidden.is_empty()).then(|| format!("{}.", hidden.join(", "))),
            message: if ready {
                None
            } else if self.loading {
                Some("Reading skills…".to_owned())
            } else {
                Some(
                    self.error
                        .clone()
                        .unwrap_or_else(|| "Skills have not been read yet".to_owned()),
                )
            },
            action_label: if ready {
                if summary.total == 1 {
                    "See the skill".to_owned()
                } else {
                    format!("See all {} skills", summary.total)
                }
            } else {
                "Manage skills".to_owned()
            },
        }
    }

    /// The skill screen, or `None` when no skill is open.
    pub(crate) fn detail_view(
        &self,
        visibility: &[SkillVisibility],
        block: Option<&str>,
        repository_name: &str,
        now_ms: i64,
    ) -> Option<RepositorySkillDetailView> {
        let detail = self.detail.as_ref()?;
        let skill = self.found(&detail.path);
        let name = skill.map_or_else(
            || {
                detail
                    .path
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            },
            |s| s.name.clone(),
        );
        let state = standing(&name, self.repository_id, visibility);
        let mut rail = self.groups(visibility, block);
        rail.retain(|g| g.kind != SkillGroupKind::NotFound);
        for row in rail.iter_mut().flat_map(|g| g.rows.iter_mut()) {
            row.current = row.key == detail.path;
        }
        let order = self.order();
        let stepper = order
            .iter()
            .position(|p| *p == detail.path)
            .and_then(|at| StepperView::around(&order, at, "K", "J"));
        let source_label = skill.map_or_else(String::new, |s| match s.source {
            SkillSource::Repository => "From this repository".to_owned(),
            SkillSource::Mac => "From this Mac".to_owned(),
            SkillSource::Plugin => format!(
                "From the {} plugin",
                s.plugin.as_deref().unwrap_or("installed")
            ),
        });
        let valid = skill.is_none_or(|s| s.valid_name);
        let reason = if !valid {
            Some(
                "Its name is not a valid skill name, so it cannot be hidden or shown here"
                    .to_owned(),
            )
        } else {
            block.map(str::to_owned)
        };
        let inherits = match (state.global, state.here) {
            (true, _) => "hidden",
            (false, _) => "shown",
        };
        let explanation = format!(
            "Inheriting “{inherits}” from Settings. Hidden here means no run in any checkout of \
             this repository loads it."
        );
        let explanation = if state.here.is_some() {
            format!(
                "Settings says “{inherits}”; this repository overrides it. Hidden here means no \
                 run in any checkout of this repository loads it."
            )
        } else {
            explanation
        };
        let (state_label, state_tone) = match state.note() {
            Some((note, tone)) => (note.to_owned(), tone),
            None => ("Loads in a run here".to_owned(), Tone::Success),
        };
        let folder = detail.folder.as_ref();
        let content = self.content_view(detail, folder);
        let selected_path = join_path(&detail.path, &detail.file);
        let files: Vec<SkillFileRowView> = file_rows(folder, &detail.file);
        let frontmatter = frontmatter_fields(folder);
        let toolbar = {
            let action = |label: &str, input: RepositorySkillsInput| {
                ToolbarActionView::new(label, Intent::RepositorySkills { input })
            };
            let secondary = vec![
                action("Copy path", RepositorySkillsInput::CopyPath),
                action("Reveal in Finder", RepositorySkillsInput::RevealInFinder),
                action("Open in editor", RepositorySkillsInput::OpenInEditor),
            ];
            RouteToolbarView {
                breadcrumb: Some(BreadcrumbView::new(
                    vec![
                        CrumbView::new(
                            "Repositories",
                            Intent::OpenTab {
                                tab: Tab::Repositories,
                            },
                        ),
                        CrumbView::new(
                            repository_name,
                            Intent::RepositorySkills {
                                input: RepositorySkillsInput::BackToRepository,
                            },
                        ),
                        CrumbView::new(
                            "Skills",
                            Intent::RepositorySkills {
                                input: RepositorySkillsInput::BackToList,
                            },
                        ),
                    ],
                    name.clone(),
                )),
                stepper: stepper.as_ref().filter(|s| s.can_step()).map(skill_stepper),
                secondary,
                ..RouteToolbarView::default()
            }
        };
        let properties = vec![
            PropertyRowView::new("Source", source_label.trim_start_matches("From ")),
            PropertyRowView::new("Settings", if state.global { "Hidden" } else { "Shown" }),
            PropertyRowView::new("Slash command", format!("/{name}")),
            PropertyRowView::new(
                "Scanned",
                self.skills
                    .as_ref()
                    .map_or_else(String::new, |s| ago(now_ms, s.scanned_at.0)),
            ),
            PropertyRowView::new("Path", selected_path),
        ];
        let file_count = folder.map_or(0, |f| f.files.len());
        Some(RepositorySkillDetailView {
            repository_id: self.repository_id.to_string(),
            path: detail.path.clone(),
            loaded: !state.hidden(),
            state_label,
            state_tone,
            source_label,
            folder_label: detail.path.clone(),
            slash_label: format!("Invoked as /{name}"),
            files_label: if folder.is_some() {
                plural(file_count, "file", "files")
            } else {
                String::new()
            },
            rail,
            rail_heading: "Skills".to_owned(),
            frontmatter,
            choice: SkillChoiceBlockView {
                heading: "In this repository".to_owned(),
                name: name.clone(),
                repository_id: self.repository_id.to_string(),
                options: if valid { options(&state) } else { Vec::new() },
                explanation,
                can_change: reason.is_none(),
                disabled_reason: reason,
            },
            properties_heading: "Properties".to_owned(),
            properties,
            files_heading: "Files".to_owned(),
            files,
            files_note: files_note(folder),
            content,
            loading: detail.loading || (self.skills.is_none() && self.loading),
            error: detail.error.clone().or_else(|| {
                (self.skills.is_some() && skill.is_none())
                    .then(|| "This skill is no longer on disk. Rescan the list.".to_owned())
            }),
            stepper,
            toolbar,
            key_hints: vec![
                PropertyRowView::shortcut("Previous / next skill", "K / J"),
                PropertyRowView::shortcut("Hide or show here", "H"),
                PropertyRowView::shortcut("Open in editor", "O"),
                PropertyRowView::shortcut("Back to the list", "Esc"),
            ],
            name,
        })
    }

    /// The open skill's files, without the list around them; `None` when no skill is open.
    pub(crate) fn reader_view(&self) -> Option<SkillReaderView> {
        let detail = self.detail.as_ref()?;
        let folder = detail.folder.as_ref();
        Some(SkillReaderView {
            frontmatter: frontmatter_fields(folder),
            files: file_rows(folder, &detail.file),
            files_note: files_note(folder),
            content: self.content_view(detail, folder),
        })
    }

    fn content_view(&self, detail: &Detail, folder: Option<&SkillFolder>) -> SkillContentView {
        let other = detail.file != SKILL_FILE;
        let mut view = SkillContentView {
            kind: SkillContentKind::Loading,
            path: detail.file.clone(),
            header: detail.file.clone(),
            is_other_file: other,
            back_label: other.then(|| format!("Back to {SKILL_FILE}")),
            markdown: None,
            source_lines: Vec::new(),
            rendered: false,
            modes: Vec::new(),
            notice: None,
            notice_action_label: None,
        };
        if let Some(error) = &detail.error {
            view.kind = SkillContentKind::Failed;
            view.notice = Some(error.clone());
            return view;
        }
        // A folder read for another file is not this file's content.
        let Some(read) = folder.filter(|f| f.file.path == detail.file) else {
            return view;
        };
        let file = &read.file;
        let lines = file.lines.map(lines_label);
        let describe = |tail: String| {
            let mut parts = vec![file.path.clone()];
            parts.extend(lines.clone());
            parts.push(tail);
            parts.join(" · ")
        };
        match &file.body {
            SkillFileBody::Text { text } => {
                let markdown = is_markdown(&file.path);
                view.source_lines = source_lines(text);
                if markdown {
                    view.kind = SkillContentKind::Markdown;
                    view.markdown = Some(ot_markdown::parse_for_view(strip_frontmatter(text)));
                    view.rendered = detail.rendered;
                    view.modes = [(true, "Rendered"), (false, "Source")]
                        .into_iter()
                        .map(|(rendered, label)| SkillModeChoiceView {
                            rendered,
                            label: label.to_owned(),
                            selected: rendered == detail.rendered,
                        })
                        .collect();
                    view.header = describe(if other {
                        "Markdown file".to_owned()
                    } else {
                        "read from the primary checkout".to_owned()
                    });
                } else {
                    view.kind = SkillContentKind::Source;
                    view.header = describe(format!("{}, shown as plain text", kind_of(&file.path)));
                }
            }
            SkillFileBody::TooLarge => {
                view.kind = SkillContentKind::TooLarge;
                view.header = describe(bytes_label(file.bytes));
                view.notice = Some(format!(
                    "This file is {}, too large to show here.",
                    bytes_label(file.bytes)
                ));
                view.notice_action_label = Some("Open in editor".to_owned());
            }
            SkillFileBody::NotPreviewable => {
                view.kind = SkillContentKind::NotPreviewable;
                view.header = describe(bytes_label(file.bytes));
                view.notice = Some(format!(
                    "This is not a text file ({}), so it is not shown here.",
                    bytes_label(file.bytes)
                ));
                view.notice_action_label = Some("Open in editor".to_owned());
            }
        }
        view
    }
}

fn skill_stepper(stepper: &StepperView) -> ToolbarStepperView {
    stepper.toolbar("skill", |direction| Intent::RepositorySkills {
        input: RepositorySkillsInput::Step { direction },
    })
}

fn file_rows(folder: Option<&SkillFolder>, selected: &str) -> Vec<SkillFileRowView> {
    folder
        .map(|f| f.files.iter().map(|e| file_row(e, selected)).collect())
        .unwrap_or_default()
}

fn files_note(folder: Option<&SkillFolder>) -> Option<String> {
    folder
        .filter(|f| f.truncated)
        .map(|f| format!("Showing the first {} files.", f.files.len()))
}

/// The frontmatter's `name` and `description` first, the other keys as written.
fn frontmatter_fields(folder: Option<&SkillFolder>) -> Vec<SkillFieldView> {
    let mut fields: Vec<SkillFieldView> = folder
        .iter()
        .flat_map(|f| &f.frontmatter)
        .map(|field| SkillFieldView {
            key: field.key.clone(),
            value: field.value.clone(),
        })
        .collect();
    fields.sort_by_key(|f| match f.key.as_str() {
        "name" => 0,
        "description" => 1,
        _ => 2,
    });
    fields
}

fn file_row(entry: &SkillFileEntry, selected: &str) -> SkillFileRowView {
    SkillFileRowView {
        path: entry.path.clone(),
        detail: entry
            .lines
            .map_or_else(|| bytes_label(entry.bytes), lines_label),
        selected: entry.path == selected,
    }
}

/// Inherit (what Settings says), Shown, Hidden, with the current one selected.
fn options(state: &Standing) -> Vec<SkillChoiceView> {
    let inherit = if state.global {
        "Inherit (hidden)"
    } else {
        "Inherit (shown)"
    };
    [
        (None, inherit),
        (Some(false), "Shown"),
        (Some(true), "Hidden"),
    ]
    .into_iter()
    .map(|(hidden, label)| SkillChoiceView {
        hidden,
        label: label.to_owned(),
        selected: hidden == state.here,
    })
    .collect()
}

/// The intent a choice of a row sends: the same one the hide-by-name box writes.
#[must_use]
pub fn choice_intent(name: &str, repository_id: &str, hidden: Option<bool>) -> Intent {
    Intent::Mcp {
        input: McpInput::Skills(SkillsInput::SetRepository {
            name: name.to_owned(),
            repository_id: repository_id.to_owned(),
            hidden,
        }),
    }
}

/// Whether `name` could be an override (kept for the views' disabled state in tests).
#[must_use]
pub fn is_valid_name(name: &str) -> bool {
    name.parse::<SkillName>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_is_left_out_of_the_rendered_body_only() {
        assert_eq!(strip_frontmatter("---\nname: a\n---\n# Hi\n"), "# Hi\n");
        assert_eq!(strip_frontmatter("# No front\n"), "# No front\n");
        assert_eq!(strip_frontmatter("---\nunclosed\n"), "---\nunclosed\n");
    }

    #[test]
    fn labels_say_sizes_times_and_kinds() {
        assert_eq!(bytes_label(512), "512 B");
        assert_eq!(bytes_label(2048), "2 KB");
        assert_eq!(bytes_label(3 * 1024 * 1024), "3.0 MB");
        assert_eq!(ago(10 * 60_000, 0), "10 min ago");
        assert_eq!(ago(3 * 3_600_000, 0), "3 h ago");
        assert_eq!(kind_of("scripts/check.sh"), "shell script");
        assert!(is_markdown("references/Guide.MD"));
        assert!(is_valid_name("plugin:skill") && !is_valid_name("Bad Name"));
    }
}
