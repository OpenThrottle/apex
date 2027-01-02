//! Background text generation for `otd` (plan 01a23a7f): chat titles, branch names, commit
//! messages and pull request text, written by a small model off the main agent's path.
//!
//! ```text
//! caller ── TextGen::generate(kind, context) ──▶ generator? ── none ──▶ None (caller keeps today's text)
//!                                                   │
//!                                                   ▼
//!                       Prompt (kind's instructions + context) ── Generator::complete ── timeout
//!                                                   │ error / timeout / unusable ──▶ None, logged
//!                                                   ▼
//!                                  kind::clean ──▶ Some(text), recorded in recent()
//! ```
//!
//! It **fails soft**: every path that does not produce usable text returns `None`, and the caller
//! keeps the text it would have written without this crate. A generator is anything implementing
//! [`Generator`]; the service holds at most one at a time and settings can swap it while `otd` runs.

pub mod cli;
pub mod http;
mod kind;

use ot_trace::Ending;
use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::Instrument as _;
use tracing::field::Empty;

use ot_api::domain::{BranchNaming, WorktreeSettings};
use serde::{Deserialize, Serialize};

pub use cli::CliGenerator;
pub use http::{HttpGenerator, Provider, key_ref};
pub use kind::{
    BranchStyle, MAX_BRANCH, MAX_CUSTOM_BRANCH, MAX_HEADER, MAX_SUGGESTION, MAX_TITLE, Prompt,
    PullRequestText, TextContext, TextKind, clean, clean_branch, clean_styled,
};

/// How long one generation may take before it is given up on.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a branch name may take (OT plan f2995bf7): shorter than [`DEFAULT_TIMEOUT`], because
/// it sits in front of a new worktree, and so in front of the run or turn that needs it.
pub const BRANCH_NAME_TIMEOUT: Duration = Duration::from_secs(15);
/// How many generations [`TextGen::recent`] keeps.
pub const RECENT_KEEP: usize = 20;
/// The most characters of a generation's output kept in [`Generation::output`].
const RECENT_OUTPUT: usize = 2_000;

/// A future a [`Generator`] returns: boxed, so the trait stays object safe.
pub type GenFuture<'a> = Pin<Box<dyn Future<Output = Result<String, GenError>> + Send + 'a>>;

/// Why a generator produced no text. The message is for people (settings' test button, logs),
/// never for matching, and never carries a secret.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GenError {
    /// The generator cannot run at all (its CLI is missing, its key is not set).
    #[error("{0}")]
    Unavailable(String),
    /// It ran and failed (a non-zero exit, an HTTP error, a refused request).
    #[error("{0}")]
    Failed(String),
    #[error("timed out after {0:?}")]
    TimedOut(Duration),
    /// It answered, but nothing usable was left after clean-up.
    #[error("the answer was empty or unusable")]
    Unusable,
}

/// Something that turns a [`Prompt`] into raw text: an agent CLI, an HTTP API, a test fake.
pub trait Generator: Send + Sync + fmt::Debug {
    /// What generated the text, for settings and the recent list (`claude · haiku`,
    /// `openai · gpt-5-mini`). Never contains a secret.
    fn label(&self) -> String;

    /// The model's raw answer to `prompt`.
    fn complete<'a>(&'a self, prompt: &'a Prompt) -> GenFuture<'a>;
}

/// One finished generation, for settings' "recent generations".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Generation {
    pub kind: TextKind,
    /// [`Generator::label`] of the generator that ran.
    pub generator: String,
    /// When it finished, Unix milliseconds.
    pub at: i64,
    pub elapsed_ms: u64,
    /// The cleaned text, cut to a couple of thousand characters; `None` on failure.
    pub output: Option<String>,
    /// Why it failed; `None` on success.
    pub error: Option<String>,
}

/// The text-generation service. Cheap to clone; every clone shares the generator and the log.
#[derive(Clone)]
pub struct TextGen {
    inner: Arc<Inner>,
}

struct Inner {
    generator: RwLock<Option<Arc<dyn Generator>>>,
    recent: Mutex<VecDeque<Generation>>,
    timeout: Duration,
    /// The global title style (`TextGenConfig::title_style`), for the caller that builds a title's
    /// context.
    title_style: RwLock<Option<String>>,
    /// The global commit and pull request instructions, used when a context has none of its own.
    commit_instructions: RwLock<Option<String>>,
}

impl fmt::Debug for TextGen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextGen")
            .field("generator", &self.generator().map(|g| g.label()))
            .field("timeout", &self.inner.timeout)
            .finish_non_exhaustive()
    }
}

impl Default for TextGen {
    fn default() -> Self {
        Self::disabled()
    }
}

impl TextGen {
    /// A service with no generator: every [`Self::generate`] is `None`.
    #[must_use]
    pub fn disabled() -> Self {
        Self::with_timeout(None, DEFAULT_TIMEOUT)
    }

    #[must_use]
    pub fn new(generator: Arc<dyn Generator>) -> Self {
        Self::with_timeout(Some(generator), DEFAULT_TIMEOUT)
    }

    #[must_use]
    pub fn with_timeout(generator: Option<Arc<dyn Generator>>, timeout: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                generator: RwLock::new(generator),
                recent: Mutex::new(VecDeque::with_capacity(RECENT_KEEP)),
                timeout,
                title_style: RwLock::new(None),
                commit_instructions: RwLock::new(None),
            }),
        }
    }

    /// The generator in use, if any.
    #[must_use]
    pub fn generator(&self) -> Option<Arc<dyn Generator>> {
        self.inner
            .generator
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Use `generator` from now on (`None` turns generation off). Generations already running
    /// finish on the one they started with.
    pub fn set_generator(&self, generator: Option<Arc<dyn Generator>>) {
        *self
            .inner
            .generator
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = generator;
    }

    /// The global title style, if one is set.
    #[must_use]
    pub fn title_style(&self) -> Option<String> {
        self.inner
            .title_style
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Use `style` as the global title style from now on.
    pub fn set_title_style(&self, style: Option<String>) {
        *self
            .inner
            .title_style
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            style.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    }

    /// The global commit and pull request instructions, if any.
    #[must_use]
    pub fn commit_instructions(&self) -> Option<String> {
        self.inner
            .commit_instructions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Use `text` as the global commit and pull request instructions from now on. A context's own
    /// instructions (a project's) win over it.
    pub fn set_commit_instructions(&self, text: Option<String>) {
        *self
            .inner
            .commit_instructions
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            text.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    }

    /// Text of `kind` about `context`, or `None` when there is no generator or it failed: the
    /// caller then keeps the text it would have written anyway. Never errors, never panics.
    pub async fn generate(&self, kind: TextKind, context: &TextContext) -> Option<String> {
        self.generate_within(kind, context, self.inner.timeout)
            .await
    }

    /// The whole name of a new branch about `context`, as `settings` asks for it (OT plan
    /// 01a2bf4f): `<prefix><slug>-<id>` for generated names, `fix/<slug>-<id>` for semantic ones,
    /// and just what the user's instructions gave for custom ones. `id` is the start of the plan's
    /// or chat's id. `None`, with the model not asked, when the settings name it statically, and
    /// when no usable name came back: the caller then takes its static name.
    pub async fn branch_name(
        &self,
        context: TextContext,
        settings: &WorktreeSettings,
        prefix: &str,
        id: &str,
    ) -> Option<String> {
        if !settings.asks_for_branch_name() {
            return None;
        }
        let style = match settings.branch_naming {
            BranchNaming::StaticPrefix => return None,
            BranchNaming::Generated => BranchStyle::Slug,
            BranchNaming::Semantic => BranchStyle::Semantic,
            BranchNaming::Custom => BranchStyle::Custom(settings.branch_instructions.clone()),
        };
        let name = self
            .generate_branch_name(&context.with_branch_style(style))
            .await?;
        Some(match settings.branch_naming {
            BranchNaming::Custom => name,
            BranchNaming::Semantic => format!("{name}-{id}"),
            _ => format!("{prefix}{name}-{id}"),
        })
    }

    /// The model's part of a branch name about `context`, in its style, within
    /// [`BRANCH_NAME_TIMEOUT`] or the service's own timeout, whichever is shorter; `None` as for
    /// [`Self::generate`].
    pub async fn generate_branch_name(&self, context: &TextContext) -> Option<String> {
        let limit = BRANCH_NAME_TIMEOUT.min(self.inner.timeout);
        self.generate_within(TextKind::BranchName, context, limit)
            .await
    }

    async fn generate_within(
        &self,
        kind: TextKind,
        context: &TextContext,
        limit: Duration,
    ) -> Option<String> {
        let generator = self.generator()?;
        let global;
        let context = if context.instructions.is_none() {
            global = TextContext {
                instructions: self.commit_instructions(),
                ..context.clone()
            };
            &global
        } else {
            context
        };
        match self.run(generator.as_ref(), kind, context, limit).await {
            Ok(text) => Some(text),
            Err(error) => {
                tracing::debug!(kind = kind.as_str(), %error, "text generation fell back");
                None
            }
        }
    }

    /// Like [`Self::generate`], but with `generator` rather than the service's own, and the
    /// failure reported: settings' "test" button. Recorded in [`Self::recent`] like any other.
    ///
    /// # Errors
    /// Why `generator` produced no usable text.
    pub async fn test(
        &self,
        generator: &dyn Generator,
        kind: TextKind,
        context: &TextContext,
    ) -> Result<String, GenError> {
        self.run(generator, kind, context, self.inner.timeout).await
    }

    async fn run(
        &self,
        generator: &dyn Generator,
        kind: TextKind,
        context: &TextContext,
        limit: Duration,
    ) -> Result<String, GenError> {
        let prompt = Prompt::new(kind, context);
        let started = Instant::now();
        // The kind only: a generator's label may name an address.
        let ending = Ending::new(tracing::info_span!(
            "textgen",
            textgen.kind = kind.as_str(),
            outcome = Empty,
            error_code = Empty,
        ));
        let completed = generator
            .complete(&prompt)
            .instrument(ending.span().clone());
        let result = match tokio::time::timeout(limit, completed).await {
            Ok(Ok(raw)) => match kind {
                TextKind::BranchName => clean_branch(&raw, &context.branch),
                _ => clean_styled(kind, &raw, context.free_form),
            }
            .ok_or(GenError::Unusable),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(GenError::TimedOut(limit)),
        };
        match &result {
            Ok(_) => ending.ok(),
            Err(GenError::Unavailable(_)) => ending.error("unavailable"),
            Err(GenError::Failed(_)) => ending.error("failed"),
            Err(GenError::TimedOut(_)) => ending.error("timed_out"),
            Err(GenError::Unusable) => ending.error("unusable"),
        }
        self.record(Generation {
            kind,
            generator: generator.label(),
            at: now_millis(),
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            output: result
                .as_ref()
                .ok()
                .map(|text| text.chars().take(RECENT_OUTPUT).collect()),
            error: result.as_ref().err().map(ToString::to_string),
        });
        result
    }

    fn record(&self, generation: Generation) {
        let mut recent = self
            .inner
            .recent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if recent.len() == RECENT_KEEP {
            recent.pop_back();
        }
        recent.push_front(generation);
    }

    /// The last [`RECENT_KEEP`] generations, newest first. Kept in memory only: they go with `otd`.
    #[must_use]
    pub fn recent(&self) -> Vec<Generation> {
        self.inner
            .recent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// A generator that answers from a script, for tests here and in the crates that use the service.
#[derive(Debug, Default)]
pub struct FakeGenerator {
    answers: Mutex<VecDeque<Result<String, GenError>>>,
    prompts: Mutex<Vec<Prompt>>,
    delay: Option<Duration>,
}

impl FakeGenerator {
    /// A fake that answers `answers` in order, then fails with [`GenError::Unavailable`].
    #[must_use]
    pub fn new(answers: impl IntoIterator<Item = Result<String, GenError>>) -> Self {
        Self {
            answers: Mutex::new(answers.into_iter().collect()),
            ..Self::default()
        }
    }

    /// A fake that answers `text` once.
    #[must_use]
    pub fn answering(text: impl Into<String>) -> Self {
        Self::new([Ok(text.into())])
    }

    /// Wait `delay` before each answer (to test the timeout).
    #[must_use]
    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }

    /// Every prompt it was asked, oldest first.
    #[must_use]
    pub fn prompts(&self) -> Vec<Prompt> {
        self.prompts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl Generator for FakeGenerator {
    fn label(&self) -> String {
        "fake".to_owned()
    }

    fn complete<'a>(&'a self, prompt: &'a Prompt) -> GenFuture<'a> {
        Box::pin(async move {
            self.prompts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(prompt.clone());
            if let Some(delay) = self.delay {
                tokio::time::sleep(delay).await;
            }
            self.answers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop_front()
                .unwrap_or_else(|| Err(GenError::Unavailable("no answer scripted".to_owned())))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn no_generator_means_no_text() {
        let textgen = TextGen::disabled();
        assert_eq!(
            textgen
                .generate(TextKind::Title, &TextContext::new("hi"))
                .await,
            None
        );
        assert!(textgen.recent().is_empty());
    }

    #[tokio::test]
    async fn a_projects_instructions_win_over_the_global_ones() {
        let fake = Arc::new(FakeGenerator::new([
            Ok("feat: a".to_owned()),
            Ok("feat: b".to_owned()),
            Ok("feat: c".to_owned()),
        ]));
        let textgen = TextGen::new(fake.clone());
        textgen.set_commit_instructions(Some(" global rule ".to_owned()));
        let plain = TextContext::new("x");
        textgen.generate(TextKind::CommitMessage, &plain).await;
        textgen
            .generate(
                TextKind::PullRequest,
                &plain
                    .clone()
                    .with_instructions(Some("project rule".to_owned())),
            )
            .await;
        textgen.set_commit_instructions(None);
        textgen.generate(TextKind::CommitMessage, &plain).await;
        let prompts = fake.prompts();
        assert!(prompts[0].system.ends_with("global rule"));
        assert!(prompts[1].system.ends_with("project rule"));
        assert!(!prompts[1].system.contains("global rule"));
        assert_eq!(prompts[2].system, TextKind::CommitMessage.instructions());
    }

    #[tokio::test]
    async fn a_generation_is_cleaned_and_recorded() {
        let fake = Arc::new(FakeGenerator::answering("\"Daemon start-up.\""));
        let textgen = TextGen::new(fake.clone());
        let text = textgen
            .generate(
                TextKind::Title,
                &TextContext::new("why won't otd start").with_details("It crashed."),
            )
            .await;
        assert_eq!(text.as_deref(), Some("Daemon start-up"));
        let prompts = fake.prompts();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].system, TextKind::Title.instructions());
        assert_eq!(
            prompts[0].user,
            "why won't otd start\n\n<material>\nIt crashed.\n</material>"
        );
        let recent = textgen.recent();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].generator, "fake");
        assert_eq!(recent[0].output.as_deref(), Some("Daemon start-up"));
        assert_eq!(recent[0].error, None);
    }

    #[tokio::test]
    async fn a_failure_falls_back_and_is_recorded() {
        let textgen = TextGen::new(Arc::new(FakeGenerator::new([Err(GenError::Failed(
            "exit 1".to_owned(),
        ))])));
        assert_eq!(
            textgen
                .generate(TextKind::BranchName, &TextContext::new("x"))
                .await,
            None
        );
        assert_eq!(textgen.recent()[0].error.as_deref(), Some("exit 1"));
    }

    #[tokio::test]
    async fn an_unusable_answer_falls_back() {
        let textgen = TextGen::new(Arc::new(FakeGenerator::answering("  ")));
        assert_eq!(
            textgen
                .generate(TextKind::Title, &TextContext::new("x"))
                .await,
            None
        );
    }

    #[tokio::test]
    async fn a_slow_generator_times_out() {
        let fake = Arc::new(FakeGenerator::answering("late").delayed(Duration::from_secs(3600)));
        let textgen = TextGen::with_timeout(Some(fake), Duration::from_millis(50));
        assert_eq!(
            textgen
                .generate(TextKind::Title, &TextContext::new("x"))
                .await,
            None
        );
        assert!(
            textgen.recent()[0]
                .error
                .as_deref()
                .is_some_and(|e| e.starts_with("timed out"))
        );
    }

    #[tokio::test]
    async fn each_naming_mode_shapes_the_whole_name() {
        let name = |naming, instructions: &str, answer: &str| {
            let settings = WorktreeSettings {
                branch_naming: naming,
                branch_instructions: instructions.to_owned(),
                ..WorktreeSettings::default()
            };
            let fake = Arc::new(FakeGenerator::answering(answer));
            async move {
                let textgen = TextGen::new(fake.clone());
                let context = TextContext::new("x");
                let name = textgen.branch_name(context, &settings, "ot/", "01a2").await;
                (name, fake.prompts().len())
            }
        };
        use BranchNaming::{Custom, Generated, Semantic, StaticPrefix};
        let some = |name: &str| (Some(name.to_owned()), 1);
        assert_eq!(name(Generated, "", "fix/a b").await, some("ot/a-b-01a2"));
        assert_eq!(name(Semantic, "", "fix/a b").await, some("fix/a-b-01a2"));
        assert_eq!(name(Semantic, "", "bug/a b").await, (None, 1));
        assert_eq!(name(Custom, "mine", "me/a b").await, some("me/a-b"));
        assert_eq!(name(Custom, "mine", "?").await, (None, 1));
        assert_eq!(name(Custom, " ", "me/a b").await, (None, 0));
        assert_eq!(name(StaticPrefix, "mine", "me/a b").await, (None, 0));
    }

    #[tokio::test]
    async fn a_branch_name_is_a_slug_within_the_shorter_budget() {
        const { assert!(BRANCH_NAME_TIMEOUT.as_secs() < DEFAULT_TIMEOUT.as_secs()) };
        let textgen = TextGen::new(Arc::new(FakeGenerator::answering("Quick Fix")));
        assert_eq!(
            textgen
                .generate_branch_name(&TextContext::new("x"))
                .await
                .as_deref(),
            Some("quick-fix")
        );

        // The service's own timeout still caps it when that is the shorter one.
        let fake = Arc::new(FakeGenerator::answering("late").delayed(Duration::from_secs(3600)));
        let textgen = TextGen::with_timeout(Some(fake), Duration::from_millis(50));
        assert_eq!(
            textgen.generate_branch_name(&TextContext::new("x")).await,
            None
        );
        let error = textgen.recent()[0].error.clone().unwrap_or_default();
        assert!(error.starts_with("timed out after 50ms"), "{error}");
    }

    #[tokio::test]
    async fn the_generator_can_be_swapped_and_the_log_is_bounded() {
        let textgen = TextGen::disabled();
        textgen.set_generator(Some(Arc::new(FakeGenerator::new(
            (0..RECENT_KEEP + 5).map(|i| Ok(format!("title {i}"))),
        ))));
        for _ in 0..RECENT_KEEP + 5 {
            let _ = textgen
                .generate(TextKind::Title, &TextContext::new("x"))
                .await;
        }
        let recent = textgen.recent();
        assert_eq!(recent.len(), RECENT_KEEP);
        assert_eq!(
            recent[0].output.as_deref(),
            Some(format!("title {}", RECENT_KEEP + 4).as_str())
        );
        textgen.set_generator(None);
        assert!(textgen.generator().is_none());
    }

    #[tokio::test]
    async fn test_reports_the_failure() {
        let textgen = TextGen::disabled();
        let fake = FakeGenerator::new([Err(GenError::Unavailable("no key".to_owned()))]);
        assert_eq!(
            textgen
                .test(&fake, TextKind::Title, &TextContext::new("x"))
                .await,
            Err(GenError::Unavailable("no key".to_owned()))
        );
        assert_eq!(textgen.recent().len(), 1);
    }
}
