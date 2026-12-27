//! Extension point for a future persistent global index backed by `mmap`.
//!
//! Phase 1 intentionally does not create or maintain a global on-disk index.
//! A future implementation can expose a read-only mapped table implementing
//! [`GlobalIndex`]; the rest of rsearch only needs candidate text and compact
//! indices, so it can share [`crate::SearchEngine`] and the same
//! zero-allocation scorer without changing the UI or worker protocol.

use super::{Ranked, SearchEngine};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

/// Read-only candidate provider for a future mmap-backed global index.
///
/// Implementations should keep their data mapped and return borrowed text so
/// searching never clones paths. `path` is only called when a result is acted
/// upon, keeping metadata and path reconstruction lazy.
pub trait GlobalIndex: Send + Sync {
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn display(&self, index: usize) -> Option<&str>;
    fn path(&self, index: usize) -> Option<PathBuf>;
}

/// Run the shared scorer against any [`GlobalIndex`] implementation.
/// Included as the integration point for a future persistent index; phase 1
/// has no concrete mmap-backed implementation.
pub fn search_global(
    engine: &mut SearchEngine,
    index: &dyn GlobalIndex,
    query: &str,
    seed: Option<&[Ranked]>,
    cancelled: &AtomicBool,
) -> Option<Vec<Ranked>> {
    let mut scorer = |matcher: &mut super::fuzzy::FuzzyMatcher, i: usize| {
        index.display(i).and_then(|text| matcher.score(text))
    };
    engine
        .search_indexed_cancellable(query, index.len(), seed, Some(cancelled), &mut scorer)
        .map(|ranked| ranked.to_vec())
}
