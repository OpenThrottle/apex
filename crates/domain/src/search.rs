//! Search: what is indexed and what a query returns.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{PlanId, ProjectId, TaskId};

/// What kind of entity a search hit is. Stored and sent as the lower-case name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchSource {
    Plan,
    Task,
    Note,
    Chat,
    /// A project's context item.
    Context,
}

impl SearchSource {
    /// Every source, in the order the index lists them.
    pub const ALL: [Self; 5] = [
        Self::Chat,
        Self::Context,
        Self::Note,
        Self::Plan,
        Self::Task,
    ];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Task => "task",
            Self::Note => "note",
            Self::Chat => "chat",
            Self::Context => "context",
        }
    }
}

impl fmt::Display for SearchSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A search source name that is not one.
#[derive(Debug, thiserror::Error)]
#[error("not a search source: {0:?}")]
pub struct SearchSourceParseError(String);

impl FromStr for SearchSource {
    type Err = SearchSourceParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "plan" => Ok(Self::Plan),
            "task" => Ok(Self::Task),
            "note" => Ok(Self::Note),
            "chat" => Ok(Self::Chat),
            "context" => Ok(Self::Context),
            other => Err(SearchSourceParseError(other.to_owned())),
        }
    }
}

/// How a query was answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchMode {
    /// Vector and full-text rankings fused.
    Hybrid,
    /// Full-text only: the embedding model was not available or not loaded yet (see `reason`).
    Lexical,
}

/// One matching entity, with how it matched.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub source: SearchSource,
    /// The entity's id: a plan, task, note, chat or context item id by `source`.
    pub id: String,
    /// The plan the entity belongs to: the plan itself, or a task's plan. None for the others.
    pub plan_id: Option<PlanId>,
    /// The task itself, for a task hit.
    pub task_id: Option<TaskId>,
    /// The project the entity belongs to, for a context item hit.
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    pub title: String,
    /// The best-matching chunk of text, cut to a few hundred characters.
    pub snippet: String,
    /// For a chat hit found by its branch, a pull request or its project rather than its title:
    /// that field as the hit's detail line names it (the branch, `#123`, the project's name).
    /// None for every other hit (OT plan 01a29ab9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched: Option<String>,
    /// An archived chat, which only a search with `includeArchived` finds (OT plan 01a29ab9).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    /// The fused score: the sum of `1 / (60 + rank)` over the rankings that found the entity.
    pub score: f64,
    /// Cosine similarity of the best chunk to the query; None when only the full-text ranking
    /// found the entity.
    pub similarity: Option<f64>,
    /// Rank in the full-text ranking, from 1.
    pub text_rank: Option<u32>,
    /// Rank in the vector ranking (entities ordered by their best chunk), from 1.
    pub vector_rank: Option<u32>,
}

/// What `search.query` returns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResults {
    pub mode: SearchMode,
    /// Why the search was lexical-only, when it was.
    pub reason: Option<String>,
    /// The search was lexical-only because the embedding model is still loading: the same query
    /// answers with vectors once it has.
    #[serde(default)]
    pub model_loading: bool,
    /// Best first.
    pub hits: Vec<SearchHit>,
}
