//! The Appearance page's Preview card: an interface sample and a code sample, drawn in the live
//! tokens so a change to the theme, palette, accent, fonts or text size shows as it is made.
//!
//! The code sample is the same short retry-with-backoff function in ten languages, so a user can
//! see the code they are used to. Which language shows is a per-device preference, kept with the
//! rest of the appearance ([`AppearancePrefs::preview_language`](crate::AppearancePrefs)). The
//! snippets live here, not in a UI, so both UIs show the same text.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// A language the code sample can be shown in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PreviewLanguage {
    #[default]
    Rust,
    TypeScript,
    Python,
    Go,
    Java,
    CSharp,
    Cpp,
    Swift,
    Kotlin,
    Ruby,
}

impl PreviewLanguage {
    /// Every language, in the order the dropdown lists them.
    pub const ALL: [Self; 10] = [
        Self::Rust,
        Self::TypeScript,
        Self::Python,
        Self::Go,
        Self::Java,
        Self::CSharp,
        Self::Cpp,
        Self::Swift,
        Self::Kotlin,
        Self::Ruby,
    ];

    /// The stored id.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Python => "python",
            Self::Go => "go",
            Self::Java => "java",
            Self::CSharp => "csharp",
            Self::Cpp => "cpp",
            Self::Swift => "swift",
            Self::Kotlin => "kotlin",
            Self::Ruby => "ruby",
        }
    }

    /// The name the dropdown shows.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::TypeScript => "TypeScript",
            Self::Python => "Python",
            Self::Go => "Go",
            Self::Java => "Java",
            Self::CSharp => "C#",
            Self::Cpp => "C++",
            Self::Swift => "Swift",
            Self::Kotlin => "Kotlin",
            Self::Ruby => "Ruby",
        }
    }

    /// The file name over the sample.
    #[must_use]
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Rust => "retry.rs",
            Self::TypeScript => "retry.ts",
            Self::Python => "retry.py",
            Self::Go => "retry.go",
            Self::Java => "Retry.java",
            Self::CSharp => "Retry.cs",
            Self::Cpp => "retry.cpp",
            Self::Swift => "Retry.swift",
            Self::Kotlin => "Retry.kt",
            Self::Ruby => "retry.rb",
        }
    }

    /// The sample's source, without a trailing newline.
    #[must_use]
    pub const fn source(self) -> &'static str {
        match self {
            Self::Rust => RUST,
            Self::TypeScript => TYPESCRIPT,
            Self::Python => PYTHON,
            Self::Go => GO,
            Self::Java => JAVA,
            Self::CSharp => CSHARP,
            Self::Cpp => CPP,
            Self::Swift => SWIFT,
            Self::Kotlin => KOTLIN,
            Self::Ruby => RUBY,
        }
    }

    /// The language for a stored id; anything unknown is [`PreviewLanguage::Rust`].
    #[must_use]
    pub fn from_id(id: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|language| language.id() == id)
            .unwrap_or_default()
    }
}

impl Serialize for PreviewLanguage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.id())
    }
}

impl<'de> Deserialize<'de> for PreviewLanguage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Value::deserialize(deserializer)?
            .as_str()
            .map_or_else(Self::default, Self::from_id))
    }
}

/// One entry in the language dropdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewLanguageChoiceView {
    pub language: PreviewLanguage,
    /// The stored id, for a select's option value.
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// The Preview card: everything it shows, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppearancePreviewView {
    pub title: String,
    pub description: String,
    /// The interface sample: a list row.
    pub row_title: String,
    /// The muted line under the title, before its link.
    pub row_detail: String,
    pub row_link: String,
    pub row_status: String,
    pub row_action: String,
    /// The code sample.
    pub language_label: String,
    pub languages: Vec<PreviewLanguageChoiceView>,
    pub file_name: String,
    /// The sample's lines, numbered from 1 by the UI.
    pub lines: Vec<String>,
}

impl AppearancePreviewView {
    /// The card with `language` showing.
    #[must_use]
    pub fn new(language: PreviewLanguage) -> Self {
        Self {
            title: "Preview".to_owned(),
            description: "Updates as you change the theme, palette, accent, fonts and size."
                .to_owned(),
            row_title: "Retry failed uploads with backoff".to_owned(),
            row_detail: "Opened 2 hours ago in".to_owned(),
            row_link: "apex#412".to_owned(),
            row_status: "In review".to_owned(),
            row_action: "Open".to_owned(),
            language_label: "Language".to_owned(),
            languages: PreviewLanguage::ALL
                .into_iter()
                .map(|choice| PreviewLanguageChoiceView {
                    language: choice,
                    id: choice.id().to_owned(),
                    label: choice.label().to_owned(),
                    selected: choice == language,
                })
                .collect(),
            file_name: language.file_name().to_owned(),
            lines: language.source().lines().map(str::to_owned).collect(),
        }
    }
}

const RUST: &str = r#"use std::{thread, time::Duration};

/// Calls `op` until it succeeds, waiting longer after each failure.
fn retry<T, E>(attempts: u32, mut op: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    let mut delay = Duration::from_millis(100);
    for _ in 1..attempts {
        match op() {
            Ok(value) => return Ok(value),
            Err(_) => thread::sleep(delay),
        }
        delay *= 2;
    }
    op()
}"#;

const TYPESCRIPT: &str = r#"const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));

/** Calls `op` until it succeeds, waiting longer after each failure. */
async function retry<T>(attempts: number, op: () => Promise<T>): Promise<T> {
  let delay = 100;
  for (let i = 1; i < attempts; i++) {
    try {
      return await op();
    } catch {
      await sleep(delay);
    }
    delay *= 2;
  }
  return op();
}"#;

const PYTHON: &str = r#"import time
from typing import Callable, TypeVar

T = TypeVar("T")


def retry(attempts: int, op: Callable[[], T]) -> T:
    """Calls `op` until it succeeds, waiting longer after each failure."""
    delay = 0.1
    for _ in range(1, attempts):
        try:
            return op()
        except Exception:
            time.sleep(delay)
        delay *= 2
    return op()"#;

const GO: &str = r#"package retry

import "time"

// Retry calls op until it succeeds, waiting longer after each failure.
func Retry[T any](attempts int, op func() (T, error)) (T, error) {
	delay := 100 * time.Millisecond
	for i := 1; i < attempts; i++ {
		if value, err := op(); err == nil {
			return value, nil
		}
		time.Sleep(delay)
		delay *= 2
	}
	return op()
}"#;

const JAVA: &str = r#"import java.util.concurrent.Callable;

final class Retry {
    /** Calls op until it succeeds, waiting longer after each failure. */
    static <T> T retry(int attempts, Callable<T> op) throws Exception {
        long delay = 100;
        for (int i = 1; i < attempts; i++) {
            try {
                return op.call();
            } catch (Exception e) {
                Thread.sleep(delay);
            }
            delay *= 2;
        }
        return op.call();
    }
}"#;

const CSHARP: &str = r#"using System;
using System.Threading.Tasks;

static class Retry
{
    /// <summary>Calls op until it succeeds, waiting longer after each failure.</summary>
    public static async Task<T> Run<T>(int attempts, Func<Task<T>> op)
    {
        var delay = TimeSpan.FromMilliseconds(100);
        for (var i = 1; i < attempts; i++)
        {
            try { return await op(); }
            catch (Exception) { await Task.Delay(delay); }
            delay *= 2;
        }
        return await op();
    }
}"#;

const CPP: &str = r#"#include <chrono>
#include <thread>

// Calls op until it succeeds, waiting longer after each failure.
template <typename Op>
auto retry(int attempts, Op op) -> decltype(op()) {
    auto delay = std::chrono::milliseconds(100);
    for (int i = 1; i < attempts; ++i) {
        try {
            return op();
        } catch (const std::exception&) {
            std::this_thread::sleep_for(delay);
        }
        delay *= 2;
    }
    return op();
}"#;

const SWIFT: &str = r#"import Foundation

/// Calls `op` until it succeeds, waiting longer after each failure.
func retry<T>(attempts: Int, _ op: () async throws -> T) async throws -> T {
    var delay: UInt64 = 100_000_000
    for _ in 1..<attempts {
        do {
            return try await op()
        } catch {
            try await Task.sleep(nanoseconds: delay)
        }
        delay *= 2
    }
    return try await op()
}"#;

const KOTLIN: &str = r#"import kotlinx.coroutines.delay

/** Calls [op] until it succeeds, waiting longer after each failure. */
suspend fun <T> retry(attempts: Int, op: suspend () -> T): T {
    var wait = 100L
    repeat(attempts - 1) {
        try {
            return op()
        } catch (e: Exception) {
            delay(wait)
        }
        wait *= 2
    }
    return op()
}"#;

const RUBY: &str = r#"# Calls the block until it succeeds, waiting longer after each failure.
def retry(attempts)
  delay = 0.1
  (attempts - 1).times do
    begin
      return yield
    rescue StandardError
      sleep(delay)
    end
    delay *= 2
  end
  yield
end"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_languages_in_order_with_unique_ids() {
        let labels: Vec<&str> = PreviewLanguage::ALL.iter().map(|l| l.label()).collect();
        assert_eq!(
            labels,
            [
                "Rust",
                "TypeScript",
                "Python",
                "Go",
                "Java",
                "C#",
                "C++",
                "Swift",
                "Kotlin",
                "Ruby"
            ]
        );
        let mut ids: Vec<&str> = PreviewLanguage::ALL.iter().map(|l| l.id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), PreviewLanguage::ALL.len());
    }

    #[test]
    fn ids_round_trip_and_unknown_is_rust() {
        for language in PreviewLanguage::ALL {
            assert_eq!(PreviewLanguage::from_id(language.id()), language);
        }
        assert_eq!(PreviewLanguage::from_id("cobol"), PreviewLanguage::Rust);
        let stored: PreviewLanguage = serde_json::from_str("42").unwrap_or(PreviewLanguage::Go);
        assert_eq!(stored, PreviewLanguage::Rust);
    }

    #[test]
    fn every_snippet_is_a_short_retry_function() {
        for language in PreviewLanguage::ALL {
            let source = language.source();
            let lines = source.lines().count();
            assert!((10..=20).contains(&lines), "{language:?} has {lines} lines");
            assert!(
                source.to_ascii_lowercase().contains("retry"),
                "{language:?}"
            );
            assert!(!source.ends_with('\n'), "{language:?}");
            assert!(source.lines().all(|line| line.len() <= 90), "{language:?}");
        }
    }

    #[test]
    fn the_view_marks_the_chosen_language() {
        let view = AppearancePreviewView::new(PreviewLanguage::Kotlin);
        assert_eq!(view.file_name, "Retry.kt");
        assert_eq!(view.languages.len(), 10);
        let selected: Vec<&str> = view
            .languages
            .iter()
            .filter(|choice| choice.selected)
            .map(|choice| choice.label.as_str())
            .collect();
        assert_eq!(selected, ["Kotlin"]);
        assert_eq!(
            view.lines.first().map(String::as_str),
            Some("import kotlinx.coroutines.delay")
        );
    }
}
