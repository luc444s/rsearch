//! On-demand search worker: one short-lived thread processes at most one job
//! at a time. Extra jobs wait in a small queue and cancelled queued jobs are
//! dropped before starting; when the queue is empty the thread exits. No
//! resident daemon is created.

use super::{RecursiveCorpus, SearchEngine};
use std::{
    collections::VecDeque,
    io::Write,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
        Arc, Mutex,
    },
    thread,
    time::Instant,
};

const STACK_BYTES: usize = 512 * 1024;
const MAX_QUEUED_JOBS: usize = 32;

pub struct JobResult {
    pub id: u64,
    pub root: PathBuf,
    pub query: String,
    pub corpus: Option<Arc<RecursiveCorpus>>,
    pub ranked: Option<Vec<super::Ranked>>,
    pub cancelled: bool,
    pub error: Option<String>,
    pub scan_us: u128,
    pub score_us: u128,
    pub incremental: bool,
}

fn finish(
    result: JobResult,
    sender: &Sender<JobResult>,
    mut wake: Box<dyn Write + Send>,
) {
    let _ = sender.send(result);
    let _ = wake.write(&[1]);
}

enum WorkerJob {
    Scan {
        sender: Sender<JobResult>,
        wake: Box<dyn Write + Send>,
        id: u64,
        root: PathBuf,
        show_hidden: bool,
        query: String,
        cancelled: Arc<AtomicBool>,
    },
    Filter {
        sender: Sender<JobResult>,
        wake: Box<dyn Write + Send>,
        id: u64,
        corpus: Arc<RecursiveCorpus>,
        query: String,
        seed: Option<Arc<Vec<super::Ranked>>>,
        cancelled: Arc<AtomicBool>,
    },
}

impl WorkerJob {
    fn is_cancelled(&self) -> bool {
        match self {
            WorkerJob::Scan { cancelled, .. } | WorkerJob::Filter { cancelled, .. } => {
                cancelled.load(Ordering::Relaxed)
            }
        }
    }

    fn run(self) {
        match self {
            WorkerJob::Scan {
                sender,
                wake,
                id,
                root,
                show_hidden,
                query,
                cancelled,
            } => {
                let scan_started = Instant::now();
                let corpus = match RecursiveCorpus::scan(&root, show_hidden, &cancelled) {
                    Ok(corpus) => Arc::new(corpus),
                    Err(error) => {
                        let is_cancel = error.kind() == std::io::ErrorKind::Interrupted;
                        finish(
                            JobResult {
                                id,
                                root,
                                query,
                                corpus: None,
                                ranked: None,
                                cancelled: is_cancel || cancelled.load(Ordering::Relaxed),
                                error: (!is_cancel).then_some(error.to_string()),
                                scan_us: scan_started.elapsed().as_micros(),
                                score_us: 0,
                                incremental: false,
                            },
                            &sender,
                            wake,
                        );
                        return;
                    }
                };
                let scan_us = scan_started.elapsed().as_micros();
                let score_started = Instant::now();
                let mut engine = SearchEngine::new();
                let completed = engine
                    .search_recursive(&corpus, &query, None, &cancelled)
                    .is_some()
                    && !cancelled.load(Ordering::Relaxed);
                let ranked = completed.then(|| engine.take_ranked());
                finish(
                    JobResult {
                        id,
                        root,
                        query,
                        corpus: Some(corpus),
                        ranked,
                        cancelled: cancelled.load(Ordering::Relaxed),
                        error: None,
                        scan_us,
                        score_us: score_started.elapsed().as_micros(),
                        incremental: false,
                    },
                    &sender,
                    wake,
                );
            }
            WorkerJob::Filter {
                sender,
                wake,
                id,
                corpus,
                query,
                seed,
                cancelled,
            } => {
                let score_started = Instant::now();
                let incremental = seed.is_some();
                let mut engine = SearchEngine::new();
                let completed = engine
                    .search_recursive(
                        &corpus,
                        &query,
                        seed.as_deref().map(Vec::as_slice),
                        &cancelled,
                    )
                    .is_some()
                    && !cancelled.load(Ordering::Relaxed);
                let ranked = completed.then(|| engine.take_ranked());
                finish(
                    JobResult {
                        id,
                        root: corpus.root.clone(),
                        query,
                        corpus: None,
                        ranked,
                        cancelled: cancelled.load(Ordering::Relaxed),
                        error: None,
                        scan_us: 0,
                        score_us: score_started.elapsed().as_micros(),
                        incremental,
                    },
                    &sender,
                    wake,
                );
            }
        }
    }
}

struct WorkerState {
    active: bool,
    jobs: VecDeque<WorkerJob>,
}

static WORKER: Mutex<WorkerState> = Mutex::new(WorkerState {
    active: false,
    jobs: VecDeque::new(),
});

/// Limit explicit concurrency to one active search worker. The thread is
/// spawned lazily and exits when the queue is empty, so idle has no worker.
fn enqueue(job: WorkerJob) -> Result<(), String> {
    let spawn = {
        let mut state = WORKER.lock().unwrap_or_else(|error| error.into_inner());
        state.jobs.retain(|queued| !queued.is_cancelled());
        if state.jobs.len() >= MAX_QUEUED_JOBS {
            return Err("search worker queue is full".into());
        }
        state.jobs.push_back(job);
        if state.active {
            false
        } else {
            state.active = true;
            true
        }
    };
    if spawn {
        let spawned = thread::Builder::new()
            .name("rsearch-worker".into())
            .stack_size(STACK_BYTES)
            .spawn(worker_main);
        if let Err(error) = spawned {
            let mut state = WORKER.lock().unwrap_or_else(|error| error.into_inner());
            state.active = false;
            state.jobs.clear();
            return Err(format!("could not start search worker: {error}"));
        }
    }
    Ok(())
}

fn worker_main() {
    loop {
        let job = {
            let mut state = WORKER.lock().unwrap_or_else(|error| error.into_inner());
            match state.jobs.pop_front() {
                Some(job) => job,
                None => {
                    state.active = false;
                    return;
                }
            }
        };
        if job.is_cancelled() {
            continue;
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run()));
    }
}

/// Scan the tree below `root`, then score it with `query`.
pub fn spawn_recursive_scan<W: Write + Send + 'static>(
    sender: Sender<JobResult>,
    wake: W,
    id: u64,
    root: PathBuf,
    show_hidden: bool,
    query: String,
    cancelled: Arc<AtomicBool>,
) -> Result<(), String> {
    enqueue(WorkerJob::Scan {
        sender,
        wake: Box::new(wake),
        id,
        root,
        show_hidden,
        query,
        cancelled,
    })
}

/// Filter an existing corpus. `seed` restricts scoring to a previous result
/// set when the new query extends the old query.
pub fn spawn_recursive_filter<W: Write + Send + 'static>(
    sender: Sender<JobResult>,
    wake: W,
    id: u64,
    corpus: Arc<RecursiveCorpus>,
    query: String,
    seed: Option<Arc<Vec<super::Ranked>>>,
    cancelled: Arc<AtomicBool>,
) -> Result<(), String> {
    enqueue(WorkerJob::Filter {
        sender,
        wake: Box::new(wake),
        id,
        corpus,
        query,
        seed,
        cancelled,
    })
}
