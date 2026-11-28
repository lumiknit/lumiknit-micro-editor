//! Live grep for the goto palette (`/pattern`). One worker thread searches the files of
//! the finder list. A new query cancels the running search by bumping a generation
//! counter, and results stream back through a channel that the main loop polls.

use super::worker::{LazyWorker, recv_batch};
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

/// Matches kept per query. More matches stop the search, and the list says so.
pub const MAX_MATCHES: usize = 1000;
/// Larger files are skipped, so one huge file cannot stall the search.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// A NUL byte in this prefix marks a file as binary, and it is skipped.
const SNIFF_BYTES: usize = 8 * 1024;
/// Longer lines are cut to this many characters for display.
const MAX_TEXT_CHARS: usize = 300;
/// A query waits this long, so typing does not start one search per key.
const DEBOUNCE: Duration = Duration::from_millis(50);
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
    /// Stopped at `MAX_MATCHES`. More matches exist.
    Capped,
}

struct Job {
    id: u64,
    regex: Regex,
    files: Vec<PathBuf>,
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
            status: Status::Idle,
            error: None,
        }
    }
}

impl Grep {
    /// Starts a search of `files` for `pattern`, replacing any search in progress. An
    /// empty pattern only clears. Smart case: the match ignores case unless the
    /// pattern has an uppercase letter.
    pub fn search(&mut self, pattern: &str, files: Vec<PathBuf>) {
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
        self.status = Status::Searching;
        if self.worker.submit(Job { id, regex, files }).is_err() {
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
                    if self.matches.len() < MAX_MATCHES {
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
        thread::sleep(DEBOUNCE);
        if latest.load(Ordering::SeqCst) != job.id {
            continue;
        }
        run_job(&job, &latest, &events);
    }
}

fn run_job(job: &Job, latest: &AtomicU64, events: &mpsc::Sender<Event>) {
    let mut found = 0;
    for path in &job.files {
        if latest.load(Ordering::SeqCst) != job.id {
            return;
        }
        // One extra match is asked for, so a full list can tell it has more.
        let cancelled = || latest.load(Ordering::SeqCst) != job.id;
        for hit in search_file(path, &job.regex, MAX_MATCHES + 1 - found, cancelled) {
            if found == MAX_MATCHES {
                let _ = events.send(Event::Done {
                    job: job.id,
                    capped: true,
                });
                return;
            }
            found += 1;
            if events
                .send(Event::Match {
                    job: job.id,
                    found: hit,
                })
                .is_err()
            {
                return;
            }
        }
    }
    let _ = events.send(Event::Done {
        job: job.id,
        capped: false,
    });
}

/// Matching lines of one file, at most `limit`. Unreadable, binary, large, and
/// non-UTF-8 files have no matches.
fn search_file(
    path: &Path,
    regex: &Regex,
    limit: usize,
    cancelled: impl Fn() -> bool,
) -> Vec<Match> {
    let Ok(metadata) = fs::metadata(path) else {
        return Vec::new();
    };
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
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
            text: line.trim_start().chars().take(MAX_TEXT_CHARS).collect(),
        });
        if matches.len() >= limit {
            break;
        }
    }
    matches
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn finish(grep: &mut Grep) {
        let start = Instant::now();
        while grep.is_searching() {
            grep.poll();
            thread::sleep(Duration::from_millis(5));
            assert!(start.elapsed() < Duration::from_secs(20), "search did not finish");
        }
        grep.poll();
    }

    fn search(pattern: &str, files: Vec<PathBuf>) -> Grep {
        let mut grep = Grep::default();
        grep.search(pattern, files);
        finish(&mut grep);
        grep
    }

    #[test]
    fn finds_lines_and_skips_binary_and_invalid_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("text.txt");
        let binary = dir.path().join("bin.dat");
        let bad = dir.path().join("bad.txt");
        fs::write(&text, "first\n  Hello there\nnothing\nhello again\n").unwrap();
        fs::write(&binary, b"hello\0hello").unwrap();
        fs::write(&bad, [b'h', b'i', 0xff, b'\n']).unwrap();
        let grep = search("hello", vec![text.clone(), binary, bad]);
        assert_eq!(grep.status, Status::Done);
        let found: Vec<_> = grep
            .matches
            .iter()
            .map(|m| (m.path.clone(), m.line, m.column, m.text.clone()))
            .collect();
        assert_eq!(
            found,
            [
                (text.clone(), 2, 3, "Hello there".into()),
                (text, 4, 1, "hello again".into()),
            ]
        );
    }

    #[test]
    fn smart_case_ignores_case_only_without_uppercase() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("case.txt");
        fs::write(&file, "Hello\nhello\n").unwrap();
        assert_eq!(search("hello", vec![file.clone()]).matches.len(), 2);
        assert_eq!(search("Hello", vec![file]).matches.len(), 1);
    }

    #[test]
    fn invalid_regex_is_reported_not_searched() {
        let mut grep = Grep::default();
        grep.search("(", Vec::new());
        assert!(grep.error.is_some());
        assert!(!grep.is_searching());
        assert!(grep.matches.is_empty());
    }

    #[test]
    fn latest_query_wins_and_old_results_never_show() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("words.txt");
        fs::write(&file, "alpha\nbeta\nalpha beta\n").unwrap();
        let mut grep = Grep::default();
        grep.search("alpha", vec![file.clone()]);
        grep.search("beta", vec![file]);
        finish(&mut grep);
        assert_eq!(grep.matches.len(), 2);
        assert!(grep.matches.iter().all(|m| m.text.contains("beta")));
    }

    #[test]
    fn cancel_drops_the_search() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cancel.txt");
        fs::write(&file, "match\n").unwrap();
        let mut grep = Grep::default();
        grep.search("match", vec![file]);
        grep.cancel();
        thread::sleep(Duration::from_millis(150));
        grep.poll();
        assert_eq!(grep.status, Status::Idle);
        assert!(grep.matches.is_empty());
    }

    #[test]
    fn results_stop_at_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("many.txt");
        fs::write(&file, "x\n".repeat(MAX_MATCHES + 50)).unwrap();
        let grep = search("x", vec![file]);
        assert_eq!(grep.status, Status::Capped);
        assert_eq!(grep.matches.len(), MAX_MATCHES);
    }
}
