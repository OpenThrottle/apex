//! Skills (plan 01a256a6): every skill on this Mac, joined with how often the agents called it and
//! how those calls ended, as a list and a page per skill.
//!
//! **Where it comes from.** `skills.catalog` lists the skills and `usage.skills` counts their calls
//! over the range; the two are joined by skill name. A skill's page adds `usage.skill` (calls per
//! day) and `usage.skillCalls` (its recent calls), and reads the skill's files through the same
//! model a repository's skill screen uses ([`RepositorySkillsScreen`]). Each of the four loads has
//! its own generation, so only the newest answer is kept, and its own error, so a usage failure
//! leaves the catalog on screen.
//!
//! The list's view is built in `list`, a skill's page in `page`.

use ot_client::domain::{SkillCallEntry, SkillName};
use ot_client::{SkillCatalog, SkillUsageDetail, SkillUsageSummary};

use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::Tone;
use crate::effect::Effect;
use crate::repository_skills::{self, RepositorySkillsScreen, SKILL_FILE};
use crate::stepper::StepDirection;

mod list;
mod page;

pub use list::{
    SkillAgentBadgeView, SkillAgentCountView, SkillAttentionView, SkillCallsView, SkillCountView,
    SkillFlagView, SkillLibraryGroupBy, SkillLibraryGroupChoiceView, SkillLibraryGroupView,
    SkillLibraryInspectorView, SkillLibraryRowView, SkillLibrarySort, SkillLibrarySortChoiceView,
    SkillLibraryTab, SkillLibraryTabView, SkillLibraryView, SkillOutcomeRowView,
};
pub use page::{
    SkillActivityView, SkillAgentUsageView, SkillCallRowView, SkillChartView, SkillDayBarView,
    SkillDaySegmentView, SkillFileView, SkillLegendView, SkillLocationView, SkillPageInspectorView,
    SkillPageMetaView, SkillPageTab, SkillPageTabView, SkillPageView, SkillTileView,
};

/// How far back calls are counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SkillRange {
    Week,
    #[default]
    Month,
    Quarter,
}

impl SkillRange {
    pub const ALL: [Self; 3] = [Self::Week, Self::Month, Self::Quarter];

    #[must_use]
    pub const fn days(self) -> u32 {
        match self {
            Self::Week => 7,
            Self::Month => 30,
            Self::Quarter => 90,
        }
    }
}

/// One of the range's radio buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillRangeChoiceView {
    /// What `SetRange` takes.
    pub range: SkillRange,
    /// "30 days".
    pub label: String,
    pub selected: bool,
}

/// What the user can do on the Skills list and on a skill's page. A UI sends these through
/// `Intent::SkillLibrary`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillLibraryInput {
    SetRange {
        range: SkillRange,
    },
    SetTab {
        tab: SkillLibraryTab,
    },
    /// The filter box's text; blank matches every skill.
    SetFilter {
        text: String,
    },
    SetGroupBy {
        group_by: SkillLibraryGroupBy,
    },
    SetSort {
        sort: SkillLibrarySort,
    },
    /// Open a skill's page.
    Open {
        name: String,
    },
    /// On a page: the previous or next skill in the list's order (wrapping).
    Step {
        direction: StepDirection,
    },
    /// Hide the skill from every run, or show it again.
    SetHidden {
        name: String,
        hidden: bool,
    },
    /// Reveal the skill's `SKILL.md` in the file manager.
    RevealInFinder {
        name: String,
    },
    /// Open the skill's `SKILL.md` in the editor.
    OpenInEditor {
        name: String,
    },
    SetPageTab {
        tab: SkillPageTab,
    },
    /// On a page's Files tab: show one of the skill's files.
    SelectFile {
        path: String,
    },
    /// On a page: draw a Markdown file rendered or as source.
    SetRendered {
        rendered: bool,
    },
}

/// What can happen to the Skills screens.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The list opened: load the catalog if it is missing, and the calls again, since a scan may
    /// have read more of them since.
    Opened,
    /// A scan of the agents' transcripts finished: load the calls again.
    Scanned,
    /// Load everything again (a refresh, or after reconnecting).
    Refresh,
    /// The skills or their visibility changed: read the catalog again, if it was ever read.
    CatalogChanged,
    Input(SkillLibraryInput),
    /// `skills.catalog` answered.
    Catalog {
        generation: u64,
        outcome: Result<SkillCatalog, ClientFailure>,
    },
    /// `usage.skills` answered.
    Usage {
        generation: u64,
        outcome: Result<SkillUsageSummary, ClientFailure>,
    },
    /// `usage.skill` answered.
    Detail {
        generation: u64,
        outcome: Result<SkillUsageDetail, ClientFailure>,
    },
    /// `usage.skillCalls` answered.
    Calls {
        generation: u64,
        outcome: Result<Vec<SkillCallEntry>, ClientFailure>,
    },
    /// `repository.readSkill` answered.
    File(repository_skills::Event),
}

/// One thing read from the daemon: its last answer, and the request that is out.
#[derive(Debug)]
struct Load<T> {
    value: Option<T>,
    error: Option<String>,
    loading: bool,
    /// Bumped on every request, so only the newest answer is kept.
    generation: u64,
}

impl<T> Default for Load<T> {
    fn default() -> Self {
        Self {
            value: None,
            error: None,
            loading: false,
            generation: 0,
        }
    }
}

impl<T> Load<T> {
    /// A request goes out: the generation its answer must carry.
    const fn start(&mut self) -> u64 {
        self.generation += 1;
        self.loading = true;
        self.generation
    }

    /// Drop what is held; an answer on its way is for something else.
    fn clear(&mut self) {
        self.generation += 1;
        self.value = None;
        self.error = None;
        self.loading = false;
    }

    /// Keep an answer to the newest request. A failure keeps the last value beside its error.
    fn answer(&mut self, generation: u64, outcome: Result<T, ClientFailure>) {
        if generation != self.generation {
            return;
        }
        self.loading = false;
        match outcome {
            Ok(value) => {
                self.value = Some(value);
                self.error = None;
            }
            Err(failure) => self.error = Some(failure.message),
        }
    }

    /// The value, unless the newest request failed.
    const fn good(&self) -> Option<&T> {
        if self.error.is_some() {
            None
        } else {
            self.value.as_ref()
        }
    }

    const fn missing(&self) -> bool {
        !self.loading && self.good().is_none()
    }
}

/// The skill whose page is open.
#[derive(Debug)]
struct Page {
    name: String,
    /// Reads its files, once a tab that shows them opened.
    reader: Option<RepositorySkillsScreen>,
}

/// What the user picked on the list. It outlives the screen, so a page steps along its order.
#[derive(Debug, Default)]
struct Choices {
    range: SkillRange,
    tab: SkillLibraryTab,
    filter: String,
    group_by: SkillLibraryGroupBy,
    sort: SkillLibrarySort,
}

/// The Skills list and the open skill's page.
#[derive(Debug, Default)]
pub struct SkillLibraryScreen {
    choices: Choices,
    catalog: Load<SkillCatalog>,
    usage: Load<SkillUsageSummary>,
    page: Option<Page>,
    /// Kept while stepping from skill to skill.
    page_tab: SkillPageTab,
    detail: Load<SkillUsageDetail>,
    calls: Load<Vec<SkillCallEntry>>,
    online: bool,
}

impl SkillLibraryScreen {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.catalog.loading = false;
            self.usage.loading = false;
            self.detail.loading = false;
            self.calls.loading = false;
        }
    }

    fn load_catalog(&mut self) -> Option<Effect> {
        self.online.then(|| Effect::LoadSkillCatalog {
            generation: self.catalog.start(),
        })
    }

    fn load_usage(&mut self) -> Option<Effect> {
        self.online.then(|| Effect::LoadSkillUsage {
            days: self.choices.range.days(),
            generation: self.usage.start(),
        })
    }

    fn load_page(&mut self) -> Vec<Effect> {
        let Some(skill) = self.page.as_ref().map(|p| p.name.clone()) else {
            return Vec::new();
        };
        if !self.online {
            return Vec::new();
        }
        let days = self.choices.range.days();
        vec![
            Effect::LoadSkillDetail {
                skill: skill.clone(),
                days,
                generation: self.detail.start(),
            },
            Effect::LoadSkillCalls {
                skill,
                days,
                generation: self.calls.start(),
            },
        ]
    }

    /// `repositories` finds a repository to read a skill's files through.
    pub(crate) fn update(&mut self, event: Event, repositories: &Catalog) -> Vec<Effect> {
        match event {
            Event::Opened => {
                let mut effects = Vec::new();
                if self.catalog.missing() {
                    effects.extend(self.load_catalog());
                }
                if !self.usage.loading {
                    effects.extend(self.load_usage());
                }
                effects
            }
            Event::Scanned => {
                let mut effects: Vec<Effect> = self.load_usage().into_iter().collect();
                effects.extend(self.load_page());
                effects
            }
            Event::Refresh => {
                let mut effects: Vec<Effect> = self.load_catalog().into_iter().collect();
                effects.extend(self.load_usage());
                effects.extend(self.load_page());
                effects.extend(self.read_files(repositories));
                effects
            }
            Event::CatalogChanged => {
                if self.catalog.generation == 0 {
                    Vec::new()
                } else {
                    self.load_catalog().into_iter().collect()
                }
            }
            Event::Input(input) => self.input(input, repositories),
            Event::Catalog {
                generation,
                outcome,
            } => {
                let first = self.catalog.value.is_none();
                self.catalog.answer(generation, outcome);
                // A page opened before its skill was known can read its files now.
                if first {
                    self.read_files(repositories)
                } else {
                    Vec::new()
                }
            }
            Event::Usage {
                generation,
                outcome,
            } => {
                self.usage.answer(generation, outcome);
                Vec::new()
            }
            Event::Detail {
                generation,
                outcome,
            } => {
                self.detail.answer(generation, outcome);
                Vec::new()
            }
            Event::Calls {
                generation,
                outcome,
            } => {
                self.calls.answer(generation, outcome);
                Vec::new()
            }
            Event::File(event) => {
                if let Some(reader) = self.reader_mut() {
                    reader.update(event);
                }
                Vec::new()
            }
        }
    }

    fn input(&mut self, input: SkillLibraryInput, repositories: &Catalog) -> Vec<Effect> {
        match input {
            SkillLibraryInput::SetRange { range } => {
                if range == self.choices.range {
                    return Vec::new();
                }
                self.choices.range = range;
                // Never show one range's numbers under another's label.
                self.usage.clear();
                self.detail.clear();
                self.calls.clear();
                let mut effects: Vec<Effect> = self.load_usage().into_iter().collect();
                effects.extend(self.load_page());
                effects
            }
            SkillLibraryInput::SetTab { tab } => {
                self.choices.tab = tab;
                Vec::new()
            }
            SkillLibraryInput::SetFilter { text } => {
                self.choices.filter = text;
                Vec::new()
            }
            SkillLibraryInput::SetGroupBy { group_by } => {
                self.choices.group_by = group_by;
                Vec::new()
            }
            SkillLibraryInput::SetSort { sort } => {
                self.choices.sort = sort;
                Vec::new()
            }
            SkillLibraryInput::SetPageTab { tab } => {
                self.page_tab = tab;
                self.read_files(repositories)
            }
            SkillLibraryInput::SelectFile { path } => {
                let online = self.online;
                self.reader_mut()
                    .map_or_else(Vec::new, |reader| reader.select_file(path, online))
            }
            SkillLibraryInput::SetRendered { rendered } => {
                if let Some(reader) = self.reader_mut() {
                    reader.set_rendered(rendered);
                }
                Vec::new()
            }
            SkillLibraryInput::SetHidden { name, hidden } => self.set_hidden(&name, hidden),
            SkillLibraryInput::RevealInFinder { name } => self
                .skill_file(&name)
                .map_or_else(Vec::new, |path| vec![Effect::RevealPath { path }]),
            SkillLibraryInput::OpenInEditor { name } => self
                .skill_file(&name)
                .map_or_else(Vec::new, |path| vec![Effect::OpenInEditor { path }]),
            // Navigation, which the app handles.
            SkillLibraryInput::Open { .. } | SkillLibraryInput::Step { .. } => Vec::new(),
        }
    }

    /// Nothing is applied here: the write changes the daemon's hidden skills, which reads the
    /// catalog again (`Event::CatalogChanged`).
    fn set_hidden(&self, name: &str, hidden: bool) -> Vec<Effect> {
        let known = self.skill(name).is_some_and(|skill| skill.valid_name);
        match name.parse::<SkillName>() {
            Ok(name) if known && self.online => vec![Effect::SetSkillHidden {
                name,
                scope: ot_client::domain::SkillScope::Global,
                hidden: hidden.then_some(true),
            }],
            _ => Vec::new(),
        }
    }

    /// The page of `name` opened (or was stepped to).
    pub(crate) fn open_page(&mut self, name: &str, repositories: &Catalog) -> Vec<Effect> {
        if self.page.as_ref().is_none_or(|p| p.name != name) {
            self.page = Some(Page {
                name: name.to_owned(),
                reader: None,
            });
            self.detail.clear();
            self.calls.clear();
        }
        let mut effects = Vec::new();
        if self.catalog.missing() {
            effects.extend(self.load_catalog());
        }
        if self.usage.missing() {
            effects.extend(self.load_usage());
        }
        effects.extend(self.load_page());
        effects.extend(self.read_files(repositories));
        effects
    }

    /// The list is on top again.
    pub(crate) fn close_page(&mut self) {
        self.page = None;
        self.page_tab = SkillPageTab::default();
    }

    fn reader_mut(&mut self) -> Option<&mut RepositorySkillsScreen> {
        self.page.as_mut()?.reader.as_mut()
    }

    /// Read what the page's SKILL.md or Files tab shows; nothing on another tab.
    fn read_files(&mut self, repositories: &Catalog) -> Vec<Effect> {
        if self.page_tab == SkillPageTab::Activity {
            return Vec::new();
        }
        let Some(name) = self.page.as_ref().map(|p| p.name.as_str()) else {
            return Vec::new();
        };
        let Some(copy) = self.skill(name).and_then(|skill| skill.copies.first()) else {
            return Vec::new();
        };
        // `repository.readSkill` reads through a repository: the copy's own, or for a skill of this
        // Mac any of them, since every repository's runs can load it.
        let Some(repository_id) = copy.repository_id.or_else(|| {
            repositories
                .repositories()
                .iter()
                .find(|r| r.archived_at.is_none())
                .map(|r| r.id)
        }) else {
            return Vec::new();
        };
        let path = copy.path.clone();
        let (online, skill_md) = (self.online, self.page_tab == SkillPageTab::SkillMd);
        let Some(page) = self.page.as_mut() else {
            return Vec::new();
        };
        let reader = page
            .reader
            .get_or_insert_with(|| RepositorySkillsScreen::reader(repository_id));
        if skill_md && reader.detail_path().is_some() {
            reader.select_file(SKILL_FILE.to_owned(), online)
        } else {
            reader.open_detail(&path, online)
        }
    }

    /// Where `SKILL.md` of the skill's first copy is.
    fn skill_file(&self, name: &str) -> Option<String> {
        let copy = self.skill(name)?.copies.first()?;
        Some(format!("{}/{SKILL_FILE}", copy.path.trim_end_matches('/')))
    }

    fn skill(&self, name: &str) -> Option<&ot_client::CatalogSkill> {
        self.catalog
            .value
            .as_ref()?
            .skills
            .iter()
            .find(|skill| skill.name == name)
    }

    /// Whether `name` is a skill the list knows.
    pub(crate) fn knows(&self, name: &str) -> bool {
        self.skill(name).is_some()
    }

    /// "2 to check": how many skills are worth a look; `None` for none, or before both reads.
    pub(crate) fn badge(&self) -> Option<String> {
        let count = list::worth_a_look(self);
        (count > 0).then(|| format!("{count} to check"))
    }

    fn ranges(&self) -> Vec<SkillRangeChoiceView> {
        SkillRange::ALL
            .into_iter()
            .map(|range| SkillRangeChoiceView {
                range,
                label: format!("{} days", range.days()),
                selected: range == self.choices.range,
            })
            .collect()
    }

    /// The notes about what the numbers are read from.
    fn notes(&self, now: i64) -> Vec<String> {
        let scanned = self
            .usage
            .good()
            .and_then(|usage| usage.last_scanned_at)
            .map_or_else(
                || "not scanned yet".to_owned(),
                |at| {
                    let ago = crate::scheduled::relative_time(now, at.0.min(now - 1));
                    format!("scanned {ago}")
                },
            );
        let mut notes = vec![format!(
            "Read from the agents\u{2019} transcripts on this Mac, {scanned}. An outcome shows \
             after the next scan."
        )];
        if self.choices.range.days() > 30 {
            notes.push("Transcripts only go back about 30 days.".to_owned());
        }
        notes
    }
}

/// "Claude Code" for `claude`; an unknown agent is its id.
fn agent_label(agent: &str) -> String {
    match agent {
        "claude" => "Claude Code".to_owned(),
        "codex" => "Codex".to_owned(),
        other => other.to_owned(),
    }
}

/// The four ways a call ends, in the order a bar draws them: key, label, tone.
const OUTCOMES: [(&str, &str, Tone); 4] = [
    ("success", "Success", Tone::Success),
    ("error", "Error", Tone::Danger),
    ("abandoned", "Abandoned", Tone::Warning),
    ("none", "No outcome", Tone::Neutral),
];

fn outcome_values(counts: &ot_client::domain::SkillOutcomeCounts) -> [u64; 4] {
    [counts.success, counts.error, counts.abandoned, counts.none]
}

/// `part` of `whole`, `0..=1`; zero of nothing.
fn share(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 / whole as f64
    }
}

fn clamp(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn len(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests;
