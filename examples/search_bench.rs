//! Reproducible rsearch benchmarks (no external dependencies).
//!
//! Run with:
//!   cargo run --release --example search_bench -- 1000 10000 100000 1000000
//!   cargo run --release --example search_bench -- --tree /path/to/tree

use rsearch::{FuzzyMatcher, Ranked, RecursiveCorpus, SearchEngine, TOP_RANKED};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Instant,
};

struct CountingAlloc;
static COUNTING: AtomicBool = AtomicBool::new(false);
static ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        System.alloc(layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        System.alloc_zeroed(layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(new_size.saturating_sub(layout.size()), Ordering::Relaxed);
        }
        System.realloc(ptr, layout, new_size)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;

fn counting<T>(f: impl FnOnce() -> T) -> (T, usize, usize) {
    ALLOC_CALLS.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);
    COUNTING.store(true, Ordering::Relaxed);
    let value = f();
    COUNTING.store(false, Ordering::Relaxed);
    (
        value,
        ALLOC_CALLS.load(Ordering::Relaxed),
        ALLOC_BYTES.load(Ordering::Relaxed),
    )
}

fn rss_snapshot() -> Option<(u64, u64, u64, u64)> {
    let text = std::fs::read_to_string("/proc/self/smaps_rollup").ok()?;
    let mut rss = 0;
    let mut pss = 0;
    let mut anon = 0;
    let mut shmem = 0;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let key = parts.next()?;
        let value = parts.next()?.parse::<u64>().ok()?;
        match key {
            "Rss:" => rss = value,
            "Pss:" => pss = value,
            "Pss_Anon:" => anon = value,
            "Pss_Shmem:" => shmem = value,
            _ => {}
        }
    }
    Some((rss, pss, anon, shmem))
}

fn peak_rss() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

fn candidate_name(i: usize) -> String {
    if i % 10 == 0 {
        format!("Folder_{i:06}_Project_Assets")
    } else if i % 17 == 0 {
        format!("Document_{i:06}_long_name_for_truncation_check.txt")
    } else {
        format!("Document_{i:06}.txt")
    }
}

fn better(a: &Ranked, b: &Ranked) -> std::cmp::Ordering {
    b.score
        .cmp(&a.score)
        .then_with(|| a.index.cmp(&b.index))
}

fn bench_memory_sets(sizes: &[usize]) {
    println!("mode\tentries\tquery\tkind\tmicros\tus_per_entry\tmatches\tfirst_match_us\talloc_calls\talloc_bytes\tpeak_rss_kb");
    for &count in sizes {
        let names: Vec<String> = (0..count).map(candidate_name).collect();
        for query in ["doc", "00042", "dcmt"] {
            // Full scoring pass, single FuzzyMatcher, no result allocation.
            let mut matcher = FuzzyMatcher::new();
            matcher.set_query(query);
            let mut matches = 0usize;
            let mut first_match_us = 0u128;
            let start = Instant::now();
            for name in &names {
                if let Some(_score) = matcher.score(name) {
                    if matches == 0 {
                        first_match_us = start.elapsed().as_nanos();
                    }
                    matches += 1;
                }
            }
            let score_us = start.elapsed().as_nanos();
            println!(
                "mem\t{}\t{}\tscore+first\t{:.0}\t{:.1}\t{}\t{:.0}\t0\t0\t{}",
                count,
                query,
                score_us as f64 / 1000.0,
                score_us as f64 / 1000.0 / count as f64,
                matches,
                first_match_us as f64 / 1000.0,
                peak_rss().unwrap_or(0)
            );

            // Full engine search (scoring + ranking + partial sort), cold and warm.
            let mut engine = SearchEngine::new();
            let start = Instant::now();
            let ranked_len = engine
                .search_indexed(query, names.len(), |m, i| m.score(&names[i]))
                .len();
            let cold_us = start.elapsed().as_nanos();
            println!(
                "mem\t{}\t{}\tsearch_cold\t{:.0}\t{:.1}\t{}\t-\t-\t-\t{}",
                count,
                query,
                cold_us as f64 / 1000.0,
                cold_us as f64 / 1000.0 / count as f64,
                ranked_len,
                peak_rss().unwrap_or(0)
            );

            // Full non-incremental scan with an already warm engine.
            let mut warm_engine = SearchEngine::new();
            warm_engine.search_indexed(query, names.len(), |m, i| m.score(&names[i]));
            let start = Instant::now();
            let (len, warm_allocs, warm_bytes) = counting(|| {
                warm_engine
                    .search_indexed(query, names.len(), |m, i| m.score(&names[i]))
                    .len()
            });
            let warm_us = start.elapsed().as_nanos();
            println!(
                "mem\t{}\t{}\tsearch_warm\t{:.0}\t{:.1}\t{}\t-\t{}\t{}\t{}",
                count,
                query,
                warm_us as f64 / 1000.0,
                warm_us as f64 / 1000.0 / count as f64,
                len,
                warm_allocs,
                warm_bytes,
                peak_rss().unwrap_or(0)
            );

            // Incremental extension when possible (drop the last char first).
            if let Some(prefix) = query.strip_suffix(char::is_alphabetic) {
                let mut inc = SearchEngine::new();
                let seed = inc
                    .search_indexed(prefix, names.len(), |m, i| m.score(&names[i]))
                    .to_vec();
                let start = Instant::now();
                let inc_len = inc
                    .search_indexed(query, names.len(), |m, i| m.score(&names[i]))
                    .len();
                let inc_us = start.elapsed().as_nanos();
                println!(
                    "mem\t{}\t{}\tincremental\t{:.0}\t{:.1}\t{}\t-\t-\t-\t{}",
                    count,
                    query,
                    inc_us as f64 / 1000.0,
                    inc_us as f64 / 1000.0 / seed.len().max(1) as f64,
                    inc_len,
                    peak_rss().unwrap_or(0)
                );
            }

            // Separated scoring and sorting, plus visible-row highlight rendering.
            let mut scored = Vec::new();
            let mut fresh = FuzzyMatcher::new();
            fresh.set_query(query);
            for (index, name) in names.iter().enumerate() {
                if let Some(score) = fresh.score(name) {
                    scored.push(Ranked { index, score });
                }
            }
            let mut full_sort = scored.clone();
            let start = Instant::now();
            full_sort.sort_unstable_by(better);
            let sort_us = start.elapsed().as_nanos();
            let mut partial = scored.clone();
            let start = Instant::now();
            if partial.len() > TOP_RANKED {
                partial.select_nth_unstable_by(TOP_RANKED, better);
                partial[..TOP_RANKED].sort_unstable_by(better);
            } else {
                partial.sort_unstable_by(better);
            }
            let partial_us = start.elapsed().as_nanos();
            println!(
                "mem\t{}\t{}\tsort_full\t{:.0}\t-\t{}\t-\t0\t0\t{}",
                count,
                query,
                sort_us as f64 / 1000.0,
                full_sort.len(),
                peak_rss().unwrap_or(0)
            );
            println!(
                "mem\t{}\t{}\tsort_partial\t{:.0}\t-\t{}\t-\t0\t0\t{}",
                count,
                query,
                partial_us as f64 / 1000.0,
                partial.len(),
                peak_rss().unwrap_or(0)
            );
            let visible = 16.min(partial.len());
            let mut hl = Vec::new();
            let start = Instant::now();
            for _ in 0..100 {
                for ranked in &partial[..visible] {
                    fresh.match_indices(&names[ranked.index], &mut hl);
                }
            }
            let render_us = start.elapsed().as_nanos() / 100;
            println!(
                "mem\t{}\t{}\trender16_hl\t{:.1}\t-\t{}\t-\t0\t0\t{}",
                count,
                query,
                render_us as f64 / 1000.0,
                visible,
                peak_rss().unwrap_or(0)
            );
        }
    }
    if let Some((rss, pss, anon, shmem)) = rss_snapshot() {
        println!(
            "snapshot\tRss={rss}kB\tPss={pss}kB\tPss_Anon={anon}kB\tPss_Shmem={shmem}kB\tVmHWM={}kB",
            peak_rss().unwrap_or(0)
        );
    }
}

fn bench_tree(root: &std::path::Path, query: &str) {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let before = rss_snapshot();
    let start = Instant::now();
    let corpus = RecursiveCorpus::scan(root, false, &cancel).expect("scan tree");
    let scan_us = start.elapsed().as_nanos();
    let after = rss_snapshot();
    let mut first_matcher = FuzzyMatcher::new();
    first_matcher.set_query(query);
    let mut first_matches = 0usize;
    let mut first_match_us = 0u128;
    let start_first = Instant::now();
    for index in 0..corpus.len() {
        if first_matcher.score(corpus.display(index).unwrap()).is_some() {
            if first_matches == 0 {
                first_match_us = start_first.elapsed().as_nanos();
            }
            first_matches += 1;
        }
    }
    let score_only_us = start_first.elapsed().as_nanos();
    let mut engine = SearchEngine::new();
    let start = Instant::now();
    let (len, allocs, bytes) = counting(|| {
        engine
            .search_recursive(&corpus, query, None, &cancel)
            .expect("search")
            .len()
    });
    let score_us = start.elapsed().as_nanos();
    let visible = 16.min(len);
    let mut hl = Vec::new();
    let start = Instant::now();
    for ranked in engine.ranked().iter().take(visible) {
        first_matcher.match_indices(corpus.display(ranked.index).unwrap(), &mut hl);
    }
    let render_us = start.elapsed().as_nanos();
    println!("tree\troot={}", root.display());
    println!("tree\tentries={}", corpus.entries.len());
    println!("tree\tquery={query}");
    println!("tree\tscan_us={:.0}", scan_us as f64 / 1000.0);
    println!("tree\tscore_only_us={:.0}", score_only_us as f64 / 1000.0);
    println!("tree\tfirst_match_us={:.0}", first_match_us as f64 / 1000.0);
    println!("tree\tscore_rank_us={:.0}", score_us as f64 / 1000.0);
    println!("tree\ttotal_us={:.0}", (scan_us + score_us) as f64 / 1000.0);
    println!("tree\trender16_us={:.1}", render_us as f64 / 1000.0);
    println!("tree\tmatches={len}");
    println!("tree\tfilter_alloc_calls={allocs}");
    println!("tree\tfilter_alloc_bytes={bytes}");
    if let (Some(a), Some(b)) = (before, after) {
        println!(
            "tree\tcorpus_rss_delta_kb={}\tcorpus_pss_delta_kb={}",
            b.0.saturating_sub(a.0),
            b.1.saturating_sub(a.1)
        );
    }
    println!("tree\tpeak_rss_kb={}", peak_rss().unwrap_or(0));
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--tree") {
        let root = args.get(1).map(std::path::PathBuf::from).unwrap_or_else(|| {
            std::env::temp_dir().join("rsearch-bench")
        });
        let query = args.get(2).map(String::as_str).unwrap_or("doc");
        bench_tree(&root, query);
        return;
    }
    let sizes: Vec<usize> = if args.is_empty() {
        vec![1_000, 10_000, 100_000, 1_000_000]
    } else {
        args.iter().filter_map(|arg| arg.parse().ok()).collect()
    };
    bench_memory_sets(&sizes);
}
