//! Skills (plan 01a256a6): every skill on this Mac, joined with how often the agents called it and
//! how those calls ended, as a list and a page per skill.
//!
//! **Where it comes from.** `skills.catalog` lists the skills and `usage.skills` counts their calls
//! over the range; the two are joined by skill name. A skill's page adds `usage.skill` (calls per
//! day) and `usage.skillCalls` (its calls, a page at a time), and reads the skill's files through the same
//! model a repository's skill screen uses ([`RepositorySkillsScreen`]). Comparing two copies of it
//! reads `skills.compareCopies`. Each of these loads has its own generation, so only the newest answer is kept, and its own error, so a usage failure
//! leaves the catalog on screen.
//!
//! The list's view is built in `list`, a skill's page in `page`.

use ot_client::domain::{RepositoryId, SkillCallEntry, SkillCallPath, SkillName};
use ot_client::{
    Page as CallsPage, SkillCatalog, SkillFileComparison, SkillUsageDetail, SkillUsageSummary,
};

use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::Tone;
use crate::effect::Effect;
use crate::repository_skills::{self, RepositorySkillsScreen, SKILL_FILE};
use crate::stepper::StepDirection;
use crate::usage_consent::HistorySwitches;

mod attention;
pub mod copy;
mod list;
mod page;

pub use list::{
    SkillAgentBadgeView, SkillAgentCountView, SkillAttentionView, SkillCallsView,
    SkillChipChoiceView, SkillChipView, SkillCountView, SkillFlagView, SkillLibraryGroupBy,
    SkillLibraryGroupChoiceView, SkillLibraryGroupView, SkillLibraryInspectorView,
    SkillLibraryRowView, SkillLibrarySort, SkillLibrarySortChoiceView, SkillLibraryTab,
    SkillLibraryTabView, SkillLibraryView, SkillOutcomeRowView,
};
pub use page::{
    SkillActivityView, SkillAgentUsageView, SkillCallRowView, SkillCallsTabView, SkillChartView,
    SkillCompareView, SkillComparedFileView, SkillCopyDifferenceView, SkillDayBarView,
    SkillDaySegmentView, SkillFileView, SkillLegendView, SkillLocationView, SkillPageInspectorView,
    SkillPageMetaView, SkillPageTab, SkillPageTabView, SkillPageView, SkillRepositoriesView,
    SkillRepositoryRowView, SkillTileView,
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

/// One of the list's filter chips.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SkillChip {
    /// The agent that called it.
    Agent,
    /// A repository whose runs can load it (its own, the user's and plugins' skills), or that it
    /// was called in.
    Repository,
    /// How it was called.
    Path,
}

/// What the list's filter chips narrow it to; the default narrows nothing. `usage.skills` takes
/// the same three.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkillFilter {
    /// `claude` or `codex`.
    pub agent: Option<String>,
    pub repository: Option<RepositoryId>,
    pub path: Option<SkillCallPath>,
}

impl SkillFilter {
    const fn any(&self) -> bool {
        self.agent.is_some() || self.repository.is_some() || self.path.is_some()
    }

    /// It is about the calls, so which skills it keeps takes the usage to know.
    const fn by_calls(&self) -> bool {
        self.agent.is_some() || self.path.is_some()
    }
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
    /// Narrow the list by one of its chips; `None`, or a key no choice has, is any.
    SetChip {
        chip: SkillChip,
        key: Option<String>,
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
    /// On a page's Calls tab: the calls after the last one.
    ShowMoreCalls,
    /// On a page: hide the skill from one repository's runs, or show it there again.
    SetHiddenIn {
        /// [`SkillRepositoryRowView::repository_id`].
        repository_id: String,
        hidden: bool,
    },
    /// On a page: reveal one copy's `SKILL.md` in the file manager.
    RevealCopy {
        /// The copy's folder: [`SkillRepositoryRowView::path`].
        path: String,
    },
    /// On a page: open one copy's `SKILL.md` in the editor.
    OpenCopyInEditor {
        path: String,
    },
    /// On a page's Files tab: show one of the skill's files.
    SelectFile {
        path: String,
    },
    /// On a page: draw a Markdown file rendered or as source.
    SetRendered {
        rendered: bool,
    },
    /// On a page: compare a copy of the skill with the one the others are measured against.
    CompareCopies {
        /// The copy's folder: [`SkillCopyDifferenceView::path`].
        path: String,
    },
    /// On an open comparison: show another of the files that differ.
    CompareFile {
        file: String,
    },
    CloseComparison,
    /// Open a new thread with the skill's command in the composer. Nothing is sent.
    StartThread {
        name: String,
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
        /// It is the page after the last one, not the first.
        more: bool,
        outcome: Result<CallsPage<SkillCallEntry>, ClientFailure>,
    },
    /// `skills.compareCopies` answered.
    Comparison {
        generation: u64,
        outcome: Result<SkillFileComparison, ClientFailure>,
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
    /// What the open comparison shows.
    comparing: Option<Comparing>,
}

/// The copy being compared with the reference, and the file of it on show.
#[derive(Debug)]
struct Comparing {
    /// The copy's folder.
    copy: String,
    file: String,
}

/// What the user picked on the list. It outlives the screen, so a page steps along its order.
#[derive(Debug, Default)]
struct Choices {
    range: SkillRange,
    tab: SkillLibraryTab,
    filter: String,
    narrowed: SkillFilter,
    group_by: SkillLibraryGroupBy,
    sort: SkillLibrarySort,
}

/// The page of calls after the last one, which is read with the first page's generation.
#[derive(Debug, Default)]
struct MoreCalls {
    loading: bool,
    /// The last one could not be read.
    failed: bool,
}

/// The Skills list and the open skill's page.
#[derive(Debug, Default)]
pub struct SkillLibraryScreen {
    choices: Choices,
    catalog: Load<SkillCatalog>,
    /// The calls the chips keep.
    usage: Load<SkillUsageSummary>,
    /// The "Worth a look" count the list last showed, which the badge keeps while a new answer is
    /// read.
    worth_a_look: usize,
    page: Option<Page>,
    /// Kept while stepping from skill to skill.
    page_tab: SkillPageTab,
    detail: Load<SkillUsageDetail>,
    /// Every page read so far, as one.
    calls: Load<CallsPage<SkillCallEntry>>,
    more_calls: MoreCalls,
    comparison: Load<SkillFileComparison>,
    online: bool,
    /// Which agents' history is read: where skill calls come from.
    history: HistorySwitches,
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
            self.more_calls.loading = false;
            self.comparison.loading = false;
        }
    }

    pub(crate) fn set_history(&mut self, history: HistorySwitches) {
        self.history = history;
    }

    /// What a place with no calls says, of `agent` or of all of them: that there are none in the
    /// range, and whose history is off when that may be why.
    fn no_calls(&self, agent: Option<&str>) -> String {
        let nothing = format!("No calls in the last {} days", self.choices.range.days());
        match self.history.off(agent) {
            Some(off) if off.all => off.note,
            Some(off) => format!("{nothing}. {}", off.note),
            None => nothing,
        }
    }

    /// Whether no history at all is read, so having no calls says nothing about a skill.
    fn history_off(&self, agent: Option<&str>) -> bool {
        self.history.off(agent).is_some_and(|off| off.all)
    }

    fn load_catalog(&mut self) -> Option<Effect> {
        self.online.then(|| Effect::LoadSkillCatalog {
            generation: self.catalog.start(),
        })
    }

    fn load_usage(&mut self) -> Option<Effect> {
        self.online.then(|| Effect::LoadSkillUsage {
            days: self.choices.range.days(),
            filter: self.choices.narrowed.clone(),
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
        self.more_calls = MoreCalls::default();
        vec![
            Effect::LoadSkillDetail {
                skill: skill.clone(),
                days,
                generation: self.detail.start(),
            },
            Effect::LoadSkillCalls {
                skill,
                days,
                after: None,
                generation: self.calls.start(),
            },
        ]
    }

    /// `repositories` finds a repository to read a skill's files through.
    pub(crate) fn update(&mut self, event: Event, repositories: &Catalog) -> Vec<Effect> {
        let effects = self.apply(event, repositories);
        if let Some(count) = list::worth_a_look(self) {
            self.worth_a_look = count;
        }
        effects
    }

    fn apply(&mut self, event: Event, repositories: &Catalog) -> Vec<Effect> {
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
                let fresh = generation == self.catalog.generation && outcome.is_ok();
                self.catalog.answer(generation, outcome);
                let mut effects = Vec::new();
                // A page opened before its skill was known can read its files now.
                if first {
                    effects.extend(self.read_files(repositories));
                }
                // The copies may have changed under an open comparison.
                if fresh {
                    effects.extend(self.compare_again());
                }
                effects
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
                more: true,
                outcome,
            } => {
                self.more_calls_answer(generation, outcome);
                Vec::new()
            }
            Event::Calls {
                generation,
                more: false,
                outcome,
            } => {
                self.calls.answer(generation, outcome);
                Vec::new()
            }
            Event::Comparison {
                generation,
                outcome,
            } => {
                self.comparison.answer(generation, outcome);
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
            SkillLibraryInput::SetChip { chip, key } => self.set_chip(chip, key),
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
                self.close_comparison();
                self.read_files(repositories)
            }
            SkillLibraryInput::ShowMoreCalls => self.load_more_calls().into_iter().collect(),
            SkillLibraryInput::SetHiddenIn {
                repository_id,
                hidden,
            } => self.set_hidden_in(&repository_id, hidden),
            SkillLibraryInput::RevealCopy { path } => self
                .copy_file(&path)
                .map_or_else(Vec::new, |path| vec![Effect::RevealPath { path }]),
            SkillLibraryInput::OpenCopyInEditor { path } => self
                .copy_file(&path)
                .map_or_else(Vec::new, |path| vec![Effect::OpenInEditor { path }]),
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
            SkillLibraryInput::CompareCopies { path } => {
                self.open_comparison(path).into_iter().collect()
            }
            SkillLibraryInput::CompareFile { file } => {
                self.compare_file(file).into_iter().collect()
            }
            SkillLibraryInput::CloseComparison => {
                self.close_comparison();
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
            SkillLibraryInput::Open { .. }
            | SkillLibraryInput::Step { .. }
            | SkillLibraryInput::StartThread { .. } => Vec::new(),
        }
    }

    fn set_chip(&mut self, chip: SkillChip, key: Option<String>) -> Vec<Effect> {
        let mut narrowed = self.choices.narrowed.clone();
        match chip {
            SkillChip::Agent => {
                narrowed.agent = key.filter(|key| AGENTS.contains(&key.as_str()));
            }
            SkillChip::Repository => narrowed.repository = key.and_then(|key| key.parse().ok()),
            SkillChip::Path => narrowed.path = key.and_then(|key| key.parse().ok()),
        }
        if narrowed == self.choices.narrowed {
            return Vec::new();
        }
        self.choices.narrowed = narrowed;
        // Never show some calls' numbers as another choice's.
        self.usage.clear();
        self.load_usage().into_iter().collect()
    }

    /// How the copy at `path` differs from the reference, for the page's skill.
    fn difference(
        &self,
        path: &str,
    ) -> Option<(
        &ot_client::SkillDifferences,
        &ot_client::SkillCopyDifference,
    )> {
        let differences = self
            .skill(&self.page.as_ref()?.name)?
            .differences
            .as_ref()?;
        let copy = differences.copies.iter().find(|copy| copy.path == path)?;
        (!compared_files(copy).is_empty()).then_some((differences, copy))
    }

    fn open_comparison(&mut self, path: String) -> Option<Effect> {
        if !self.online {
            return None;
        }
        let file = {
            let (_, copy) = self.difference(&path)?;
            (*compared_files(copy).first()?).to_owned()
        };
        self.comparison.clear();
        self.page.as_mut()?.comparing = Some(Comparing { copy: path, file });
        self.load_comparison()
    }

    fn compare_file(&mut self, file: String) -> Option<Effect> {
        let comparing = self.page.as_ref()?.comparing.as_ref()?;
        let (_, copy) = self.difference(&comparing.copy)?;
        if !self.online || comparing.file == file || !compared_files(copy).contains(&file.as_str())
        {
            return None;
        }
        self.page.as_mut()?.comparing.as_mut()?.file = file;
        self.comparison.clear();
        self.load_comparison()
    }

    /// Read the open comparison again after the catalog was; it closes once the copies are alike.
    fn compare_again(&mut self) -> Option<Effect> {
        let comparing = self.page.as_ref()?.comparing.as_ref()?;
        let file = self.difference(&comparing.copy).and_then(|(_, copy)| {
            let files = compared_files(copy);
            let kept = files.iter().find(|file| **file == comparing.file);
            kept.or(files.first()).map(|file| (*file).to_owned())
        });
        let Some(file) = file else {
            self.close_comparison();
            return None;
        };
        if comparing.file != file {
            self.comparison.clear();
        }
        self.page.as_mut()?.comparing.as_mut()?.file = file;
        self.load_comparison()
    }

    /// The change that would make the copy's file the reference's.
    fn load_comparison(&mut self) -> Option<Effect> {
        if !self.online {
            return None;
        }
        let page = self.page.as_ref()?;
        let comparing = page.comparing.as_ref()?;
        let (differences, _) = self.difference(&comparing.copy)?;
        let (skill, to) = (page.name.clone(), differences.reference.clone());
        let (from, file) = (comparing.copy.clone(), comparing.file.clone());
        Some(Effect::CompareSkillCopies {
            skill,
            from,
            to,
            file,
            generation: self.comparison.start(),
        })
    }

    fn close_comparison(&mut self) {
        if let Some(page) = &mut self.page {
            page.comparing = None;
        }
        self.comparison.clear();
    }

    fn load_more_calls(&mut self) -> Option<Effect> {
        if !self.online || self.calls.loading || self.more_calls.loading {
            return None;
        }
        let skill = self.page.as_ref()?.name.clone();
        let after = self.calls.value.as_ref()?.next.clone()?;
        self.more_calls = MoreCalls {
            loading: true,
            failed: false,
        };
        Some(Effect::LoadSkillCalls {
            skill,
            days: self.choices.range.days(),
            after: Some(after),
            generation: self.calls.generation,
        })
    }

    /// The next page of calls arrived: it is added, unless the first was asked for again since.
    fn more_calls_answer(
        &mut self,
        generation: u64,
        outcome: Result<CallsPage<SkillCallEntry>, ClientFailure>,
    ) {
        if generation != self.calls.generation || !self.more_calls.loading {
            return;
        }
        self.more_calls.loading = false;
        match (outcome, self.calls.value.as_mut()) {
            (Ok(page), Some(held)) => {
                held.next = page.next;
                for call in page.items {
                    if !held.items.iter().any(|c| c.id == call.id) {
                        held.items.push(call);
                    }
                }
            }
            _ => self.more_calls.failed = true,
        }
    }

    /// As [`Self::set_hidden`], for the page's skill in one repository that carries it. What the
    /// other repositories get is written as no setting of its own.
    fn set_hidden_in(&self, repository_id: &str, hidden: bool) -> Vec<Effect> {
        let Ok(id) = repository_id.parse::<RepositoryId>() else {
            return Vec::new();
        };
        let skill = self.page.as_ref().and_then(|page| self.skill(&page.name));
        let Some(skill) = skill
            .filter(|skill| self.online && skill.valid_name && skill.repository_ids.contains(&id))
        else {
            return Vec::new();
        };
        let Ok(name) = skill.name.parse::<SkillName>() else {
            return Vec::new();
        };
        vec![Effect::SetSkillHidden {
            name,
            scope: ot_client::domain::SkillScope::Repository(id),
            hidden: (hidden != skill.hidden_globally).then_some(hidden),
        }]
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
                comparing: None,
            });
            self.comparison.clear();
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
        self.comparison.clear();
        self.page_tab = SkillPageTab::default();
    }

    fn reader_mut(&mut self) -> Option<&mut RepositorySkillsScreen> {
        self.page.as_mut()?.reader.as_mut()
    }

    /// Read what the page's SKILL.md or Files tab shows; nothing on another tab.
    fn read_files(&mut self, repositories: &Catalog) -> Vec<Effect> {
        if !self.page_tab.reads_files() {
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
        Some(skill_file_in(&self.skill(name)?.copies.first()?.path))
    }

    /// Where `SKILL.md` of the page's copy at `path` is.
    fn copy_file(&self, path: &str) -> Option<String> {
        let skill = self.skill(&self.page.as_ref()?.name)?;
        let copy = skill.copies.iter().find(|copy| copy.path == path)?;
        Some(skill_file_in(&copy.path))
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

    /// "2 to check": the "Worth a look" tab's count under the chips, so it matches the list; while
    /// a new answer is read, the count last shown. `None` for none, or before both reads.
    pub(crate) fn badge(&self) -> Option<String> {
        let count = list::worth_a_look(self).unwrap_or(self.worth_a_look);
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
                    let ago = crate::automations::relative_time(now, at.0.min(now - 1));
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

/// The agents whose calls are counted.
const AGENTS: [&str; 2] = ["claude", "codex"];

/// The files a comparison of `copy` with the reference can show.
fn compared_files(copy: &ot_client::SkillCopyDifference) -> Vec<&str> {
    [&copy.differing, &copy.missing, &copy.extra]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect()
}

/// The `SKILL.md` of a skill's folder.
fn skill_file_in(folder: &str) -> String {
    format!("{}/{SKILL_FILE}", folder.trim_end_matches('/'))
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
