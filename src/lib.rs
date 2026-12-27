//! rsearch — lightweight native fuzzy recursive search engine.
//!
//! The scorer is the deterministic dynamic-programming matcher from Roxi
//! with reusable buffers and zero allocations per candidate. This crate adds
//! reusable ranked results, incremental filtering when the query extends the
//! previous one, partial ordering of the best matches, a compact recursive
//! filesystem corpus and a small cancellation-aware interface for on-demand
//! workers.

pub mod corpus;
pub mod fuzzy;
pub mod global;
pub mod worker;

pub use fuzzy::FuzzyMatcher;
use std::sync::atomic::{AtomicBool, Ordering};

pub use corpus::RecursiveCorpus;
pub use global::GlobalIndex;
pub use worker::{spawn_recursive_filter, spawn_recursive_scan, JobResult};

/// Number of best matches kept in sorted order when a result set is large.
/// All matches stay available; the remainder follow in deterministic partition
/// order. This avoids paying a full `O(n log n)` sort for broad queries.
pub const TOP_RANKED: usize = 512;

/// One ranked result. `index` always refers to the original item order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ranked {
    pub index: usize,
    pub score: i64,
}

#[inline]
fn better(a: &Ranked, b: &Ranked) -> std::cmp::Ordering {
    b.score
        .cmp(&a.score)
        .then_with(|| a.index.cmp(&b.index))
}

fn finish_ranking(ranked: &mut [Ranked], empty_query: bool) {
    if empty_query {
        return;
    }
    let len = ranked.len();
    if len <= TOP_RANKED {
        ranked.sort_unstable_by(better);
    } else {
        ranked.select_nth_unstable_by(TOP_RANKED, better);
        ranked[..TOP_RANKED].sort_unstable_by(better);
    }
}

#[inline]
fn is_extension(previous: &str, next: &str) -> bool {
    !previous.is_empty() && next.len() > previous.len() && next.starts_with(previous)
}

/// Reusable search state: the matcher's dynamic-programming buffers plus the
/// ranked-result vector and an incremental scratch vector grow to their
/// high-water mark and are reused between queries.
#[derive(Debug, Default)]
pub struct SearchEngine {
    matcher: FuzzyMatcher,
    ranked: Vec<Ranked>,
    scratch: Vec<Ranked>,
    query: String,
}

impl SearchEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Release cached query and result storage when search is no longer used.
    pub fn release(&mut self) {
        *self = Self::new();
    }

    /// Replace only the query, without running a search.
    pub fn set_query(&mut self, query: &str) {
        self.query.clear();
        self.query.push_str(query);
        self.matcher.set_query(query);
    }

    /// Whether the stored query equals `query`.
    pub fn query_eq(&self, query: &str) -> bool {
        self.query == query
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// Shared matcher for highlighting visible rows.
    pub fn matcher(&self) -> &FuzzyMatcher {
        &self.matcher
    }

    /// Results of the most recent search call.
    pub fn ranked(&self) -> &[Ranked] {
        &self.ranked
    }

    /// Incremental filter over a length-indexed source.
    ///
    /// When `query` extends the previous query, only the previous matches are
    /// rescored: every match of the longer query must already contain the
    /// shorter query as a subsequence. Otherwise all `len` candidates are
    /// scanned. `scorer` returns `None` for non-matches.
    pub fn search_indexed<F>(&mut self, query: &str, len: usize, mut scorer: F) -> &[Ranked]
    where
        F: FnMut(&mut FuzzyMatcher, usize) -> Option<i64>,
    {
        self.search_indexed_cancellable(query, len, None, None, &mut scorer)
            .expect("uncancellable search")
    }

    /// Move the ranked results out without another allocation; the engine
    /// remains usable and will refill its vector on the next search.
    pub fn take_ranked(&mut self) -> Vec<Ranked> {
        std::mem::take(&mut self.ranked)
    }

    /// Cancellable variant of [`Self::search_indexed`]. Returns `None` when
    /// `cancelled` became set while scoring.
    pub fn search_indexed_cancellable<F>(
        &mut self,
        query: &str,
        len: usize,
        seed: Option<&[Ranked]>,
        cancelled: Option<&AtomicBool>,
        scorer: &mut F,
    ) -> Option<&[Ranked]>
    where
        F: FnMut(&mut FuzzyMatcher, usize) -> Option<i64>,
    {
        let extend = seed.is_none() && is_extension(&self.query, query);
        let empty_query = query.is_empty();
        self.query.clear();
        self.query.push_str(query);
        self.matcher.set_query(query);

        if empty_query {
            self.ranked.clear();
            self.ranked.reserve(len.saturating_sub(self.ranked.capacity()));
            for index in 0..len {
                self.ranked.push(Ranked { index, score: 0 });
            }
            return Some(&self.ranked);
        }

        let previous: Option<&[Ranked]> = if extend {
            // Keep the old vector intact while writing the new one.
            std::mem::swap(&mut self.ranked, &mut self.scratch);
            self.ranked.clear();
            self.ranked
                .reserve(self.scratch.len().saturating_sub(self.ranked.capacity()));
            Some(&self.scratch)
        } else {
            self.ranked.clear();
            seed
        };

        if let Some(previous) = previous {
            for (step, ranked) in previous.iter().enumerate() {
                if step & 1023 == 1023
                    && cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed))
                {
                    if extend {
                        std::mem::swap(&mut self.ranked, &mut self.scratch);
                    }
                    return None;
                }
                if let Some(score) = scorer(&mut self.matcher, ranked.index) {
                    self.ranked.push(Ranked {
                        index: ranked.index,
                        score,
                    });
                }
            }
        } else {
            for index in 0..len {
                if index & 1023 == 1023
                    && cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed))
                {
                    return None;
                }
                if let Some(score) = scorer(&mut self.matcher, index) {
                    self.ranked.push(Ranked { index, score });
                }
            }
        }
        if extend {
            self.scratch.clear();
        }

        finish_ranking(&mut self.ranked, false);
        if cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return None;
        }
        Some(&self.ranked)
    }

    /// Replace ranked results with pre-computed matches, for example when a
    /// worker completed a recursive query. Keeps the matcher in sync for
    /// highlighting visible rows.
    pub fn set_results<I>(&mut self, query: &str, results: I)
    where
        I: IntoIterator<Item = Ranked>,
    {
        self.query.clear();
        self.query.push_str(query);
        self.matcher.set_query(query);
        self.ranked.clear();
        self.ranked.extend(results);
    }

    /// Score a recursive corpus, optionally restricted to a previous result
    /// set (incremental query extension). Returns `None` if cancelled.
    pub fn search_recursive(
        &mut self,
        corpus: &RecursiveCorpus,
        query: &str,
        seed: Option<&[Ranked]>,
        cancelled: &AtomicBool,
    ) -> Option<&[Ranked]> {
        self.ranked.clear();
        self.query.clear();
        let len = corpus.entries.len();
        if query.is_empty() {
            self.matcher.set_query(query);
            self.ranked.reserve(len.saturating_sub(self.ranked.capacity()));
            for index in 0..len {
                if index & 1023 == 1023 && cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                self.ranked.push(Ranked { index, score: 0 });
            }
            return Some(&self.ranked);
        }
        let mut scorer = |matcher: &mut FuzzyMatcher, index: usize| {
            corpus.display(index).and_then(|text| matcher.score(text))
        };
        self.search_indexed_cancellable(query, len, seed, Some(cancelled), &mut scorer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
        fn below(&mut self, n: usize) -> usize {
            if n == 0 {
                0
            } else {
                (self.next() as usize) % n
            }
        }
        fn pick<T: Copy>(&mut self, items: &[T]) -> T {
            items[self.below(items.len())]
        }
    }

    #[test]
    fn empty_query_keeps_everything_in_source_order() {
        let items = ["b", "a", "c"];
        let mut engine = SearchEngine::new();
        let ranked = engine.search_indexed("", items.len(), |m, i| m.score(items[i]));
        let indices: Vec<usize> = ranked.iter().map(|r| r.index).collect();
        assert_eq!(indices, vec![0, 1, 2]);
    }

    #[test]
    fn incremental_search_matches_full_search() {
        let items: Vec<String> = (0..300)
            .map(|i| format!("Document_{i:05}_file.tar.gz"))
            .collect();
        let mut incremental = SearchEngine::new();
        for query in ["d", "do", "doc", "docu", "dock"] {
            let ranked = incremental
                .search_indexed(query, items.len(), |m, i| m.score(&items[i]))
                .to_vec();
            let mut fresh = SearchEngine::new();
            let expected = fresh
                .search_indexed(query, items.len(), |m, i| m.score(&items[i]));
            assert_eq!(ranked, expected, "query {query}");
        }
    }

    #[test]
    fn partial_ranking_keeps_all_matches_and_sorts_best() {
        let items: Vec<String> = (0..2000).map(|i| format!("file-{i:05}.txt")).collect();
        let mut engine = SearchEngine::new();
        let ranked = engine
            .search_indexed("file", items.len(), |m, i| m.score(&items[i]))
            .to_vec();
        assert_eq!(ranked.len(), items.len());
        let mut sorted = ranked.clone();
        sorted.sort_unstable_by(better);
        assert_eq!(&ranked[..TOP_RANKED], &sorted[..TOP_RANKED]);
    }

    #[test]
    fn cancellation_stops_scoring() {
        let cancelled = AtomicBool::new(true);
        let items = ["alpha", "beta"];
        let mut engine = SearchEngine::new();
        let mut scorer = |m: &mut FuzzyMatcher, i: usize| m.score(items[i]);
        assert!(engine
            .search_indexed_cancellable("a", items.len(), None, Some(&cancelled), &mut scorer)
            .is_none());
    }

    #[test]
    fn randomized_matches_reference_ranking_for_small_sets() {
        let mut rng = Rng(0xA5A5_5A5A_1234_9876);
        let alphabet = ['a', 'b', 'C', 'd', '-', 'ñ', 'é'];
        let items: Vec<String> = (0..160)
            .map(|_| (0..rng.below(10)).map(|_| rng.pick(&alphabet)).collect())
            .collect();
        let mut engine = SearchEngine::new();
        for case in 0..250 {
            let query: String = (0..rng.below(5)).map(|_| rng.pick(&alphabet)).collect();
            let ranked = engine
                .search_indexed(&query, items.len(), |m, i| m.score(&items[i]))
                .to_vec();
            let mut reference = FuzzyMatcher::new();
            reference.set_query(&query);
            let mut expected: Vec<Ranked> = (0..items.len())
                .filter_map(|index| {
                    reference
                        .score(&items[index])
                        .map(|score| Ranked { index, score })
                })
                .collect();
            expected.sort_unstable_by(|a, b| {
                b.score
                    .cmp(&a.score)
                    .then_with(|| a.index.cmp(&b.index))
            });
            assert_eq!(ranked, expected, "case {case} query {query:?}");
        }
    }

    #[test]
    fn recursive_search_matches_paths_and_seed_extension() {
        let root = std::env::temp_dir().join(format!(
            "rsearch-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("Report.txt"), b"x").unwrap();
        std::fs::write(root.join("sub/notes.md"), b"x").unwrap();
        let cancel = AtomicBool::new(false);
        let corpus = Arc::new(RecursiveCorpus::scan(&root, false, &cancel).unwrap());
        let displays: Vec<&str> = (0..corpus.len())
            .filter_map(|index| corpus.display(index))
            .collect();
        assert!(displays.contains(&"Report.txt"));
        assert!(displays.contains(&"sub/notes.md"));
        let mut engine = SearchEngine::new();
        let first = engine
            .search_recursive(&corpus, "rep", None, &cancel)
            .unwrap()
            .to_vec();
        assert_eq!(first.len(), 1);
        let second = engine
            .search_recursive(&corpus, "report", Some(&first), &cancel)
            .unwrap()
            .to_vec();
        assert_eq!(second.len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
