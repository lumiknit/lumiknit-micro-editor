//! Live grep for the goto palette (`/pattern`). One worker thread searches the files of
//! the finder list. A new query cancels the running search by bumping a generation
//! counter, and results stream back through a channel that the main loop polls.

use super::worker::{LazyWorker, recv_batch};
use crate::config::GrepOptions;
use regex::{Regex, RegexBuilder};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

/// A NUL byte in this prefix marks a file as binary, and it is skipped.
const SNIFF_BYTES: usize = 8 * 1024;
/// Lines between two checks of whether the query was replaced, so a cancelled search
/// stops inside a long file.
const CANCEL_CHECK_LINES: usize = 256;

pub struct Match {
    pub path: PathBuf,
    /// 1-based line number.
    pub line: usize,
    /// 1-based character column where the match starts.
    pub column: usize,
    /// The line without leading whitespace, cut for display.
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Idle,
    Searching,
    Done,
    /// Stopped at the match limit. More matches exist.
    Capped,
}

struct Job {
    id: u64,
    regex: Regex,
    files: Vec<PathBuf>,
    options: GrepOptions,
}

enum Event {
    Match { job: u64, found: Match },
    Done { job: u64, capped: bool },
}

pub struct Grep {
    /// Id of the newest query. A worker drops any job whose id is no longer this.
    latest: Arc<AtomicU64>,
    next: u64,
    /// Starts the search thread on the first search.
    worker: LazyWorker<Job, Event>,
    pub matches: Vec<Match>,
    /// The match limit of the newest search.
    max_matches: usize,
    pub status: Status,
    /// Set when the pattern does not compile.
    pub error: Option<String>,
}

impl Default for Grep {
    fn default() -> Self {
        let latest = Arc::new(AtomicU64::new(0));
        let worker_latest = Arc::clone(&latest);
        Self {
            latest,
            next: 0,
            worker: LazyWorker::new("grep", move |jobs, events| {
                run_worker(jobs, events, worker_latest)
            }),
            matches: Vec::new(),
            max_matches: GrepOptions::default().max_matches,
            status: Status::Idle,
            error: None,
        }
    }
}

impl Grep {
    /// Starts a search of `files` for `pattern`, replacing any search in progress. An
    /// empty pattern only clears. Smart case: the match ignores case unless the
    /// pattern has an uppercase letter.
    pub fn search(&mut self, pattern: &str, files: Vec<PathBuf>, options: GrepOptions) {
        self.cancel();
        if pattern.is_empty() {
            return;
        }
        let case_insensitive = !pattern.chars().any(char::is_uppercase);
        let regex = match RegexBuilder::new(pattern)
            .case_insensitive(case_insensitive)
            .build()
        {
            Ok(regex) => regex,
            Err(error) => {
                self.error = Some(error.to_string());
                return;
            }
        };
        let id = self.latest.load(Ordering::SeqCst);
        self.max_matches = options.max_matches;
        self.status = Status::Searching;
        if self
            .worker
            .submit(Job {
                id,
                regex,
                files,
                options,
            })
            .is_err()
        {
            self.status = Status::Idle;
            self.error = Some("Search worker is unavailable".into());
        }
    }

    /// Stops the current search and drops its results.
    pub fn cancel(&mut self) {
        self.next += 1;
        self.latest.store(self.next, Ordering::SeqCst);
        self.matches.clear();
        self.status = Status::Idle;
        self.error = None;
    }

    pub fn is_searching(&self) -> bool {
        self.status == Status::Searching
    }

    /// Takes the results that arrived since the last call. Returns whether anything changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(event) = self.worker.results.try_recv() {
            match event {
                Event::Match { job, found } if job == self.next => {
                    if self.matches.len() < self.max_matches {
                        self.matches.push(found);
                    }
                    changed = true;
                }
                Event::Done { job, capped } if job == self.next => {
                    self.status = if capped { Status::Capped } else { Status::Done };
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }
}

fn run_worker(jobs: mpsc::Receiver<Job>, events: mpsc::Sender<Event>, latest: Arc<AtomicU64>) {
    while let Some(mut batch) = recv_batch(&jobs) {
        // Only the newest queued query is worth searching.
        let Some(job) = batch.pop() else {
            continue;
        };
        thread::sleep(Duration::from_millis(job.options.debounce_ms));
        if latest.load(Ordering::SeqCst) != job.id {
            continue;
        }
        run_job(&job, &latest, &events);
    }
}

fn run_job(job: &Job, latest: &AtomicU64, events: &mpsc::Sender<Event>) {
    let cancelled = || latest.load(Ordering::SeqCst) != job.id;
    let mut found = 0;
    let mut capped = false;
    'files: for path in &job.files {
        if cancelled() {
            return;
        }
        // One extra match is asked for, so a full list can tell it has more.
        let limit = job.options.max_matches;
        for hit in search_file(path, &job.regex, limit + 1 - found, job.options, cancelled) {
            if found == limit {
                capped = true;
                break 'files;
            }
            found += 1;
            let event = Event::Match {
                job: job.id,
                found: hit,
            };
            if crate::wake::send(events, event).is_err() {
                return;
            }
        }
    }
    let _ = crate::wake::send(
        events,
        Event::Done {
            job: job.id,
            capped,
        },
    );
}

/// Matching lines of one file, at most `limit`. Unreadable, binary, large, and
/// non-UTF-8 files have no matches.
fn search_file(
    path: &Path,
    regex: &Regex,
    limit: usize,
    options: GrepOptions,
    cancelled: impl Fn() -> bool,
) -> Vec<Match> {
    let Ok(metadata) = fs::metadata(path) else {
        return Vec::new();
    };
    if !metadata.is_file() || metadata.len() > options.max_file_bytes {
        return Vec::new();
    }
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    if bytes[..bytes.len().min(SNIFF_BYTES)].contains(&0) {
        return Vec::new();
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Vec::new();
    };
    let mut matches = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if index % CANCEL_CHECK_LINES == 0 && cancelled() {
            return Vec::new();
        }
        let Some(hit) = regex.find(line) else {
            continue;
        };
        matches.push(Match {
            path: path.to_path_buf(),
            line: index + 1,
            column: line[..hit.start()].chars().count() + 1,
            text: line
                .trim_start()
                .chars()
                .take(options.max_text_chars)
                .collect(),
        });
        if matches.len() >= limit {
            break;
        }
    }
    matches
}

#[cfg(test)]
mod tests;
