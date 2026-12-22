//! The text an entity is indexed as: its Markdown turned into plain text.
//!
//! Plans, tasks, notes, chats and context items are written in Markdown, but FTS5 tokens, embeddings and snippets want
//! the words, not the syntax. Every writer of the index (the daemon's indexer and the v1 importer)
//! builds its [`Entity`] through [`Entity::from_markdown`], so they store the same text, and the
//! daemon's "is the held entity still current?" comparison holds between a stored entity and a
//! freshly built one.
//!
//! # Link URLs are dropped
//!
//! A `[label](url)` link keeps its label and loses its URL. URLs are noise to BM25 and to the
//! embedding model, and keeping them would put a list of URLs into the snippet of a short body.
//! A bare `https://…` URL is its own label, so it stays searchable.

use ot_api::domain::SearchSource;

use crate::Entity;

/// `markdown` as plain text: no markup, one line per paragraph, heading, list item, table row or
/// code line. Link labels are kept and link URLs dropped (see the module docs).
#[must_use]
pub fn plain_text(markdown: &str) -> String {
    ot_markdown::to_plain_text(&ot_markdown::parse(markdown))
}

impl Entity {
    /// An entity whose `body` is Markdown, indexed as [`plain_text`]. A note's title is the first
    /// line of its Markdown, so it is converted too; any other title is kept as written.
    #[must_use]
    pub fn from_markdown(
        source: SearchSource,
        id: String,
        plan_id: Option<String>,
        task_id: Option<String>,
        project_id: Option<String>,
        title: String,
        body: &str,
    ) -> Self {
        let title = match source {
            SearchSource::Note => plain_text(&title),
            SearchSource::Plan
            | SearchSource::Task
            | SearchSource::Chat
            | SearchSource::Context => title,
        };
        Self {
            source,
            id,
            plan_id,
            task_id,
            project_id,
            title,
            // Each section on its own: Markdown would read a section break as text.
            body: body
                .split(crate::SECTION_BREAK)
                .map(plain_text)
                .collect::<Vec<_>>()
                .join(&crate::SECTION_BREAK.to_string()),
            archived: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(source: SearchSource, title: &str, body: &str) -> Entity {
        Entity::from_markdown(
            source,
            "id".to_owned(),
            None,
            None,
            None,
            title.to_owned(),
            body,
        )
    }

    #[test]
    fn markup_is_gone_and_its_words_are_kept() {
        let body = "Fix the **retry** loop in `ot-jobs`.\n\n\
                    | a | b |\n|---|---|\n| one | two |\n\n\
                    See [the design](https://example.com/design).";
        let text = entity(SearchSource::Task, "T", body).body;
        for syntax in ["*", "`", "|", "---", "https://", "example.com"] {
            assert!(!text.contains(syntax), "{syntax:?} in {text:?}");
        }
        for word in ["retry", "ot-jobs", "one", "two", "the design"] {
            assert!(text.contains(word), "{word:?} missing from {text:?}");
        }
    }

    #[test]
    fn a_bare_url_stays_searchable() {
        let text = plain_text("Logs at https://example.com/run/7 today");
        assert!(text.contains("https://example.com/run/7"), "{text:?}");
    }

    #[test]
    fn plain_text_is_unchanged_apart_from_trimming() {
        assert_eq!(plain_text("  Ship the importer  \n"), "Ship the importer");
        assert_eq!(
            plain_text("Plan: Search plain text"),
            "Plan: Search plain text"
        );
    }

    #[test]
    fn only_a_note_title_is_converted() {
        assert_eq!(entity(SearchSource::Note, "# Heading", "").title, "Heading");
        assert_eq!(
            entity(SearchSource::Plan, "Use `ot-markdown`", "").title,
            "Use `ot-markdown`"
        );
    }
}
