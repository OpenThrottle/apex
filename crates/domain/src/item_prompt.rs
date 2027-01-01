//! What a prompt may say about the issue or pull request that started its run (plan a499dbeb, A12):
//! the `{{item.<name>}}` names, the prompts a new automation starts with, and how a template is read.
//! Checking a prompt on save and filling it in go through the same [`template_parts`].

use crate::AutomationSpec;

/// The `{{item.<name>}}` names every item has.
pub const ITEM_FIELDS: [&str; 7] = ["key", "title", "body", "url", "author", "labels", "tracker"];
/// The names only a pull request has.
pub const PULL_REQUEST_FIELDS: [&str; 3] = ["branch", "base", "fromFork"];

/// The prompt a new automation on new issues starts with.
pub const NEW_ISSUE_PROMPT: &str = "\
Triage a new issue in this repository.

Issue {{item.key}}: {{item.title}}
Opened by: {{item.author}}
Labels: {{item.labels}}
Link: {{item.url}}

{{item.body}}

Read the code it is about, then reply in this thread with:
- what the issue asks for or reports, in a sentence or two
- whether it is a bug, a feature request or a question, and how urgent it looks
- for a bug, the likely cause and the files involved
- the next step, or what to ask the person who opened it

Do not change any files. Reply only here: do not comment on the issue, label it, close it or post \
anything else to the service it is on.";

/// The prompt a new automation on new pull requests starts with.
pub const NEW_PULL_REQUEST_PROMPT: &str = "\
Review a new pull request in this repository.

Pull request {{item.key}}: {{item.title}}
Opened by: {{item.author}}
Merges {{item.branch}} into {{item.base}}
From a fork: {{item.fromFork}}
Labels: {{item.labels}}
Link: {{item.url}}

{{item.body}}

Read its changes and the code around them, then reply in this thread with:
- what it changes, in a sentence or two
- the problems you found, the most serious first, each with its file and line
- what is missing, such as tests or documentation
- whether you would merge it as it is

Do not change any files. Reply only here: do not comment on the pull request, review, approve or merge \
it, or post anything else to the service it is on.";

/// A piece of a prompt template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplatePart<'a> {
    Text(&'a str),
    /// What stands between `{{` and `}}`, as written.
    Placeholder(&'a str),
}

/// The pieces of `template`, in order. A `{{` that is never closed is text.
pub fn template_parts(template: &str) -> impl Iterator<Item = TemplatePart<'_>> {
    let mut rest = template;
    let mut placeholder = None;
    std::iter::from_fn(move || {
        if let Some(name) = placeholder.take() {
            return Some(TemplatePart::Placeholder(name));
        }
        if rest.is_empty() {
            return None;
        }
        let found = rest.split_once("{{").and_then(|(before, after)| {
            let (name, after) = after.split_once("}}")?;
            Some((before, name, after))
        });
        let Some((before, name, after)) = found else {
            return Some(TemplatePart::Text(std::mem::take(&mut rest)));
        };
        rest = after;
        placeholder = Some(name);
        Some(TemplatePart::Text(before))
    })
}

impl AutomationSpec {
    /// The `{{item.<name>}}` names a prompt of this spec may use; none when no item starts it.
    #[must_use]
    pub fn item_fields(&self) -> Vec<&'static str> {
        match self {
            Self::IssueOpened { .. } => ITEM_FIELDS.to_vec(),
            Self::PullRequestOpened { .. } => [&ITEM_FIELDS[..], &PULL_REQUEST_FIELDS].concat(),
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_splits_into_text_and_placeholders() {
        use TemplatePart::{Placeholder, Text};
        let parts = |template| template_parts(template).collect::<Vec<_>>();
        assert_eq!(
            parts("a {{ b }}{{c}} {{d"),
            [
                Text("a "),
                Placeholder(" b "),
                Text(""),
                Placeholder("c"),
                Text(" {{d")
            ]
        );
        assert_eq!(parts(""), []);
    }
}
