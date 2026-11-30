//! v1's hybrid search semantics, apart from any database.
//!
//! v1 ranks a query two ways and fuses them per entity: a vector ranking (the nearest stored chunk
//! vectors, mapped to the entities they belong to) and a lexical one (Postgres full text over the
//! entity, `websearch_to_tsquery`: the query's words ANDed after dropping stopwords). The fusion is
//! reciprocal rank fusion with k = 60. [`fts_query`] and [`fuse`] are the two reusable pieces; the
//! [`Index`](crate::Index) and the `v1_compare` example both run on them.

use std::collections::HashMap;
use std::hash::Hash;

/// v1's reciprocal-rank-fusion constant.
pub const RRF_K: f64 = 60.0;

/// How many candidates each ranking contributes: v1's top 100.
pub const CANDIDATES: usize = 100;

/// Words `websearch_to_tsquery('english', …)` drops.
pub const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "do", "does", "for", "from", "how", "in",
    "is", "it", "of", "on", "or", "the", "to", "what", "when", "with",
];

/// Turn free text into an FTS5 query: its lower-cased words, quoted so punctuation and the words
/// `AND`, `OR` and `NOT` are never syntax, minus stopwords and one-letter words, joined with
/// `AND`. None when no word is left, so a query of only stopwords has no lexical half.
#[must_use]
pub fn fts_query(text: &str) -> Option<String> {
    let terms: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|word| word.chars().count() > 1 && !STOPWORDS.contains(&word.as_str()))
        .map(|word| format!("\"{word}\""))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" AND "))
}

/// One fused result.
#[derive(Clone, Debug, PartialEq)]
pub struct Fused<K> {
    pub key: K,
    /// The sum of `1 / (60 + rank)` over the rankings that contain the key.
    pub score: f64,
    /// The key's rank, from 1, in each input ranking (None where it is absent), in input order.
    pub ranks: Vec<Option<usize>>,
}

/// Fuse rankings (best first) with reciprocal rank fusion: best score first, ties in order of
/// first appearance. A key repeated within one ranking counts once, at its first position among
/// the distinct keys, so a ranking of chunks can be passed as the entities they belong to.
#[must_use]
pub fn fuse<K: Clone + Eq + Hash>(lists: &[Vec<K>]) -> Vec<Fused<K>> {
    let mut fused: Vec<Fused<K>> = Vec::new();
    let mut index: HashMap<K, usize> = HashMap::new();
    for (which, list) in lists.iter().enumerate() {
        let mut seen: HashMap<&K, ()> = HashMap::new();
        for key in list {
            if seen.insert(key, ()).is_some() {
                continue;
            }
            let rank = seen.len();
            let at = *index.entry(key.clone()).or_insert_with(|| {
                fused.push(Fused {
                    key: key.clone(),
                    score: 0.0,
                    ranks: vec![None; lists.len()],
                });
                fused.len() - 1
            });
            fused[at].score += 1.0 / (RRF_K + rank as f64);
            fused[at].ranks[which] = Some(rank);
        }
    }
    fused.sort_by(|a, b| b.score.total_cmp(&a.score));
    fused
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_is_anded_without_stopwords_or_syntax() {
        assert_eq!(
            fts_query("How does the lease work?").as_deref(),
            Some("\"lease\" AND \"work\"")
        );
        assert_eq!(
            fts_query("ot-loop: \"runs\" OR (NOT x)").as_deref(),
            Some("\"ot\" AND \"loop\" AND \"runs\" AND \"not\""),
            "`or` is a stopword, `x` too short, and `not` is quoted so it is a word"
        );
        assert_eq!(
            fts_query("Café RÉSUMÉ").as_deref(),
            Some("\"café\" AND \"résumé\"")
        );
    }

    #[test]
    fn a_query_with_nothing_but_stopwords_has_no_lexical_half() {
        assert_eq!(fts_query("what is the"), None);
        assert_eq!(fts_query("  ?! a "), None);
        assert_eq!(fts_query(""), None);
    }

    fn keys(fused: &[Fused<&'static str>]) -> Vec<&'static str> {
        fused.iter().map(|f| f.key).collect()
    }

    #[test]
    fn an_entity_found_by_both_rankings_outscores_one_found_by_either() {
        let fused = fuse(&[vec!["vector", "both"], vec!["both", "text"]]);
        assert_eq!(keys(&fused), ["both", "vector", "text"]);
        assert_eq!(fused[0].ranks, [Some(2), Some(1)]);
        let expected = 1.0 / (RRF_K + 2.0) + 1.0 / (RRF_K + 1.0);
        assert!((fused[0].score - expected).abs() < 1e-12);
        assert_eq!(fused[1].ranks, [Some(1), None]);
        assert_eq!(fused[2].ranks, [None, Some(2)]);
    }

    #[test]
    fn ties_keep_first_appearance_order() {
        let fused = fuse(&[vec!["a", "b"], vec!["b", "a"]]);
        assert_eq!(
            keys(&fused),
            ["a", "b"],
            "equal scores: the first list's order"
        );
        assert!((fused[0].score - fused[1].score).abs() < 1e-12);
    }

    #[test]
    fn a_repeated_key_counts_once_at_its_best_position() {
        // Three chunks of "a" then one of "b": "b" is the second entity, not the fourth.
        let fused = fuse(&[vec!["a", "a", "a", "b"]]);
        assert_eq!(keys(&fused), ["a", "b"]);
        assert_eq!(fused[1].ranks, [Some(2)]);
        assert!((fused[0].score - 1.0 / (RRF_K + 1.0)).abs() < 1e-12);
    }

    #[test]
    fn nothing_fuses_to_nothing() {
        assert!(fuse::<&str>(&[]).is_empty());
        assert!(fuse::<&str>(&[vec![], vec![]]).is_empty());
    }
}
