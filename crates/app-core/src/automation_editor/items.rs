//! The half of the automation editor about new issues and pull requests (plan a499dbeb): whose items
//! start it, the labels that let one through, checking out the pull request, the prompt a trigger
//! starts with and the placeholders it may use. The fixed tags are here too, though every automation
//! has them: they are typed the same way as authors and labels.
//!
//! Names are a list and the one still being typed. Saving counts that one too, so nobody has to
//! press Add first.

use ot_client::domain::{
    AutomationDraft, AutomationRunTrigger, AutomationSpec, ITEM_FIELDS, ItemAuthors, MAX_RUN_TAGS,
    NEW_ISSUE_PROMPT, NEW_PULL_REQUEST_PROMPT, PULL_REQUEST_FIELDS, RepositoryId,
};
use ot_client::{AutomationField, ItemSourceInfo};

use super::{AutomationEditorScreen, AutomationTriggerKind, WorkspaceDraft};
use crate::effect::Effect;

/// As `ot-automation` enforces.
const MAX_ITEM_NAMES: usize = 50;
const MAX_ITEM_NAME_CHARS: usize = 255;
const MAX_TAG_CHARS: usize = 50;

const CHECK_OUT_NOTE: &str =
    "The run's new worktree starts at the pull request's code instead of the base branch.";
const CHECK_OUT_BLOCK: &str = "Checking out the pull request needs a new worktree for each run";
const FORKS_WARNING: &str = "The worktree setup commands would run that person's code on this computer, before anyone has read it.";
const TAGS_NOTE: &str = "Every run gets these, so you can find its runs by them.";

/// Whose issues or pull requests start the automation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AutomationAuthorsKind {
    #[default]
    Me,
    /// The user, and the names added.
    MeAnd,
    Anyone,
}

/// A list of names the editor has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AutomationNameList {
    Authors,
    Labels,
    Tags,
}

/// What the user does on these fields (`Intent::AutomationItems`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutomationItemsInput {
    AuthorsSelected(AutomationAuthorsKind),
    /// The text of a list's box, as typed.
    NameTyped {
        list: AutomationNameList,
        text: String,
    },
    /// Return or Add: what is typed joins the list.
    NameEntered {
        list: AutomationNameList,
    },
    /// One of the offered names.
    NamePicked {
        list: AutomationNameList,
        name: String,
    },
    NameRemoved {
        list: AutomationNameList,
        name: String,
    },
    CheckOutChanged(bool),
    FromForksChanged(bool),
    /// Ask the service again, after signing in to it.
    CheckAgainTapped,
}

/// One choice of whose items count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationAuthorsChoiceView {
    pub authors: AutomationAuthorsKind,
    /// "Only me (octocat)", once the account is known.
    pub label: String,
    pub selected: bool,
}

/// A list of names and the box that adds to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationNamesView {
    pub list: AutomationNameList,
    pub names: Vec<String>,
    /// What is typed and not in the list yet.
    pub text: String,
    pub placeholder: String,
    /// What can still be picked. `None`: names are typed.
    pub options: Option<Vec<String>>,
    pub note: String,
    pub error: Option<String>,
}

/// "Check out the pull request", and "Also from forks" under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationCheckOutView {
    pub on: bool,
    pub note: String,
    /// Why it cannot be on.
    pub disabled_reason: Option<String>,
    pub from_forks: bool,
    /// What allowing forks means, shown whether or not it is on.
    pub from_forks_warning: String,
}

/// The fields of an automation that new issues or pull requests start, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationItemsView {
    /// What it watches and how often.
    pub note: String,
    /// The service is being asked for the account and the labels.
    pub loading: bool,
    /// Why the service cannot be read and what to do, in its own words.
    pub problem: Option<String>,
    pub authors_choices: Vec<AutomationAuthorsChoiceView>,
    pub authors_warning: Option<String>,
    /// The names added; only with [`AutomationAuthorsKind::MeAnd`].
    pub authors: Option<AutomationNamesView>,
    pub labels: AutomationNamesView,
    /// Only for pull requests.
    pub check_out: Option<AutomationCheckOutView>,
    /// What can be put in the prompt, as it is written there: `{{item.title}}`. Empty for a command.
    pub placeholders: Vec<String>,
}

/// Names and the one being typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Names {
    names: Vec<String>,
    text: String,
}

impl Names {
    fn set(&mut self, names: &[String]) {
        self.names = names.to_vec();
        self.text.clear();
    }

    fn has(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.names.iter().any(|held| held.to_lowercase() == name)
    }

    fn add(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() && !self.has(name) {
            self.names.push(name.to_owned());
        }
    }

    /// The list, with what is still in the box.
    fn all(&self) -> Vec<String> {
        let mut all = self.clone();
        all.add(&self.text);
        all.names
    }

    fn checked(&self, what: &str, max: usize, max_chars: usize) -> Result<Vec<String>, String> {
        let all = self.all();
        if all.len() > max {
            return Err(format!("At most {max} {what}s: remove {}", all.len() - max));
        }
        for name in &all {
            if name.chars().count() > max_chars {
                return Err(format!("A {what} is at most {max_chars} characters"));
            }
            if name.chars().any(char::is_control) {
                return Err(format!("A {what} is one line of text"));
            }
        }
        Ok(all)
    }
}

/// What `automation.itemSource` is asked about.
type Asked = (RepositoryId, AutomationRunTrigger);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ItemsDraft {
    authors: AutomationAuthorsKind,
    names: Names,
    labels: Names,
    check_out: bool,
    from_forks: bool,
    tags: Names,
    /// What the newest read asked about, its generation, and its answer once in.
    asked: Option<Asked>,
    generation: u64,
    source: Option<Result<ItemSourceInfo, String>>,
}

impl ItemsDraft {
    fn list(&mut self, list: AutomationNameList) -> &mut Names {
        match list {
            AutomationNameList::Authors => &mut self.names,
            AutomationNameList::Labels => &mut self.labels,
            AutomationNameList::Tags => &mut self.tags,
        }
    }

    pub(super) fn load(&mut self, draft: &AutomationDraft) {
        self.tags.set(&draft.tags);
        let (AutomationSpec::IssueOpened { authors, labels }
        | AutomationSpec::PullRequestOpened {
            authors, labels, ..
        }) = &draft.spec
        else {
            return;
        };
        let (kind, names): (_, &[String]) = match authors {
            ItemAuthors::MeAnd { names } if !names.is_empty() => {
                (AutomationAuthorsKind::MeAnd, names)
            }
            ItemAuthors::Me | ItemAuthors::MeAnd { .. } => (AutomationAuthorsKind::Me, &[]),
            ItemAuthors::Anyone => (AutomationAuthorsKind::Anyone, &[]),
        };
        self.authors = kind;
        self.names.set(names);
        self.labels.set(labels);
        if let AutomationSpec::PullRequestOpened {
            check_out,
            from_forks,
            ..
        } = &draft.spec
        {
            self.check_out = *check_out;
            self.from_forks = *from_forks;
        }
    }

    fn author_names(&self) -> Result<Vec<String>, String> {
        let names = self
            .names
            .checked("name", MAX_ITEM_NAMES, MAX_ITEM_NAME_CHARS)?;
        if names.is_empty() {
            return Err("Add a name, or choose Only me".to_owned());
        }
        Ok(names)
    }

    fn label_names(&self) -> Result<Vec<String>, String> {
        self.labels
            .checked("label", MAX_ITEM_NAMES, MAX_ITEM_NAME_CHARS)
    }

    pub(super) fn tag_names(&self) -> Result<Vec<String>, String> {
        self.tags.checked("tag", MAX_RUN_TAGS, MAX_TAG_CHARS)
    }

    fn info(&self) -> Option<&ItemSourceInfo> {
        self.source.as_ref()?.as_ref().ok()
    }

    /// Why the service cannot be read, as far as these settings need it.
    fn problem(&self) -> Option<String> {
        match self.source.as_ref()? {
            Err(problem) => Some(problem.clone()),
            Ok(info) => info
                .account_problem
                .clone()
                .filter(|_| self.authors != AutomationAuthorsKind::Anyone)
                .or_else(|| info.labels_problem.clone()),
        }
    }
}

impl AutomationTriggerKind {
    /// What the items that start it are, when items do.
    pub(super) const fn item_trigger(self) -> Option<AutomationRunTrigger> {
        match self {
            Self::IssueOpened => Some(AutomationRunTrigger::Issue),
            Self::PullRequestOpened => Some(AutomationRunTrigger::PullRequest),
            _ => None,
        }
    }

    /// "issue" or "pull request".
    pub(super) const fn item_word(self) -> &'static str {
        match self {
            Self::PullRequestOpened => "pull request",
            _ => "issue",
        }
    }
}

impl AutomationEditorScreen {
    pub(super) const fn watches_items(&self) -> bool {
        self.kind.item_trigger().is_some()
    }

    /// The prompt a new automation of `kind` starts with.
    fn starter_prompt(&self, kind: AutomationTriggerKind) -> &str {
        match kind {
            AutomationTriggerKind::IssueOpened => NEW_ISSUE_PROMPT,
            AutomationTriggerKind::PullRequestOpened => NEW_PULL_REQUEST_PROMPT,
            _ => &self.clock_prompt,
        }
    }

    /// Change what starts it, and with it a prompt nobody has edited.
    pub(super) fn select_kind(&mut self, kind: AutomationTriggerKind) {
        let untouched = self.prompt.trim().is_empty()
            || self.prompt.trim() == self.starter_prompt(self.kind).trim();
        let starter = self.starter_prompt(kind).to_owned();
        self.kind = kind;
        if untouched && self.prompt != starter {
            self.prompt = starter;
            self.prompt_revision += 1;
            self.field_errors.remove(&AutomationField::Prompt);
        }
    }

    /// Why the pull request cannot be checked out.
    fn check_out_block(&self) -> Option<&'static str> {
        (self.workspace != WorkspaceDraft::NewWorktree).then_some(CHECK_OUT_BLOCK)
    }

    /// The trigger as the fields say it. Only for a kind that items start.
    pub(super) fn item_spec(&self) -> Result<AutomationSpec, String> {
        let draft = &self.items;
        let authors = match draft.authors {
            AutomationAuthorsKind::Me => ItemAuthors::Me,
            AutomationAuthorsKind::MeAnd => ItemAuthors::MeAnd {
                names: draft.author_names()?,
            },
            AutomationAuthorsKind::Anyone => ItemAuthors::Anyone,
        };
        let labels = draft.label_names()?;
        Ok(if self.kind == AutomationTriggerKind::PullRequestOpened {
            let check_out = draft.check_out && self.check_out_block().is_none();
            AutomationSpec::PullRequestOpened {
                authors,
                labels,
                check_out,
                from_forks: check_out && draft.from_forks,
            }
        } else {
            AutomationSpec::IssueOpened { authors, labels }
        })
    }

    /// A new `automation.itemSource` when the repository or what is watched changed since the last
    /// one; none for another trigger, while offline, or on a paired device, which may not ask.
    pub(super) fn source_effects(&mut self) -> Vec<Effect> {
        let asked = self
            .repository
            .zip(self.kind.item_trigger())
            .filter(|_| self.online && !self.remote);
        if asked == self.items.asked {
            return Vec::new();
        }
        self.items.asked = asked;
        self.items.source = None;
        self.items.generation += 1;
        asked.map_or_else(Vec::new, |(repository_id, trigger)| {
            vec![Effect::LoadItemSource {
                repository_id,
                trigger,
                generation: self.items.generation,
            }]
        })
    }

    /// Ask the service again, whatever it said before.
    pub(super) fn reload_source(&mut self) -> Vec<Effect> {
        self.items.asked = None;
        self.source_effects()
    }

    pub(super) fn source_loaded(
        &mut self,
        generation: u64,
        result: Result<ItemSourceInfo, String>,
    ) {
        if generation == self.items.generation {
            self.items.source = Some(result);
        }
    }

    pub(super) fn items_input(&mut self, input: AutomationItemsInput) -> Vec<Effect> {
        let draft = &mut self.items;
        match input {
            AutomationItemsInput::AuthorsSelected(authors) => draft.authors = authors,
            AutomationItemsInput::NameTyped { list, text } => draft.list(list).text = text,
            AutomationItemsInput::NameEntered { list } => {
                let names = draft.list(list);
                let text = std::mem::take(&mut names.text);
                names.add(&text);
            }
            AutomationItemsInput::NamePicked { list, name } => draft.list(list).add(&name),
            AutomationItemsInput::NameRemoved { list, name } => {
                draft.list(list).names.retain(|held| *held != name);
            }
            AutomationItemsInput::CheckOutChanged(on) => draft.check_out = on,
            AutomationItemsInput::FromForksChanged(on) => draft.from_forks = on,
            AutomationItemsInput::CheckAgainTapped => return self.reload_source(),
        }
        self.clear(&[AutomationField::Spec, AutomationField::Tags]);
        Vec::new()
    }

    // ----- the view -----

    pub(super) fn tags_view(&self) -> AutomationNamesView {
        AutomationNamesView {
            list: AutomationNameList::Tags,
            names: self.items.tags.names.clone(),
            text: self.items.tags.text.clone(),
            placeholder: "nightly".to_owned(),
            options: None,
            note: TAGS_NOTE.to_owned(),
            error: self
                .error_of(AutomationField::Tags)
                .or_else(|| self.items.tag_names().err()),
        }
    }

    pub(super) fn items_view(&self) -> Option<AutomationItemsView> {
        let trigger = self.kind.item_trigger()?;
        let word = self.kind.item_word();
        let draft = &self.items;
        let info = draft.info();
        let account = info.and_then(|info| info.account.as_ref());
        let service = info.map_or("the service", |info| info.service.display_name());
        let only_me = account.map_or_else(
            || "Only me".to_owned(),
            |account| format!("Only me ({})", account.login),
        );
        let reader = if self.is_command() {
            "command"
        } else {
            "agent"
        };
        let by_login = info.is_none_or(|info| info.authors_by_login);
        let pull_request = trigger == AutomationRunTrigger::PullRequest;
        let more: &[&str] = if pull_request {
            &PULL_REQUEST_FIELDS
        } else {
            &[]
        };
        let options = info.and_then(|info| info.labels.as_ref()).map(|labels| {
            labels
                .iter()
                .filter(|label| !draft.labels.has(label))
                .cloned()
                .collect()
        });
        Some(AutomationItemsView {
            note: if self.repository.is_none() {
                "Choose the repository to watch under Where it runs.".to_owned()
            } else {
                let drafts = if pull_request {
                    " A draft counts once it is ready for review."
                } else {
                    ""
                };
                format!(
                    "Looks for new {word}s in the repository every minute. Each one starts one run, and those opened before this is turned on never do.{drafts}"
                )
            },
            loading: draft.asked.is_some() && draft.source.is_none(),
            problem: draft.problem(),
            authors_choices: [
                (AutomationAuthorsKind::Me, only_me),
                (
                    AutomationAuthorsKind::MeAnd,
                    "Me and people I name".to_owned(),
                ),
                (AutomationAuthorsKind::Anyone, "Anyone".to_owned()),
            ]
            .into_iter()
            .map(|(authors, label)| AutomationAuthorsChoiceView {
                authors,
                label,
                selected: authors == draft.authors,
            })
            .collect(),
            authors_warning: (draft.authors == AutomationAuthorsKind::Anyone).then(|| {
                let mut warning = format!(
                    "Anyone who can open {} {word} here can put text in front of this {reader}.",
                    if pull_request { "a" } else { "an" }
                );
                if draft.labels.all().is_empty() {
                    warning.push_str(" Pick a label to let through only the ones that get it.");
                }
                warning
            }),
            authors: (draft.authors == AutomationAuthorsKind::MeAnd).then(|| {
                AutomationNamesView {
                    list: AutomationNameList::Authors,
                    names: draft.names.names.clone(),
                    text: draft.names.text.clone(),
                    placeholder: if by_login { "octocat" } else { "Account id" }.to_owned(),
                    options: None,
                    note: if by_login {
                        format!("Their sign-in names on {service}.")
                    } else {
                        format!(
                            "Their account ids on {service}: a display name there can be taken by anyone."
                        )
                    },
                    error: draft.author_names().err(),
                }
            }),
            labels: AutomationNamesView {
                list: AutomationNameList::Labels,
                names: draft.labels.names.clone(),
                text: draft.labels.text.clone(),
                placeholder: "bug".to_owned(),
                options,
                note: format!(
                    "{} A label added later also starts a run.",
                    if draft.labels.all().is_empty() {
                        format!("With none, every {word} counts.")
                    } else {
                        format!("Only {word}s with at least one of these.")
                    }
                ),
                error: draft.label_names().err(),
            },
            check_out: pull_request.then(|| {
                let block = self.check_out_block();
                let on = draft.check_out && block.is_none();
                AutomationCheckOutView {
                    on,
                    note: CHECK_OUT_NOTE.to_owned(),
                    disabled_reason: block.map(str::to_owned),
                    from_forks: on && draft.from_forks,
                    from_forks_warning: FORKS_WARNING.to_owned(),
                }
            }),
            placeholders: if self.is_command() {
                Vec::new()
            } else {
                ITEM_FIELDS
                    .iter()
                    .chain(more)
                    .map(|name| format!("{{{{item.{name}}}}}"))
                    .collect()
            },
        })
    }
}

#[cfg(test)]
mod tests;
