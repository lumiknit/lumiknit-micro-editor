use super::{
    App,
    files::git_at,
    worker::{LazyWorker, Unavailable, recv_batch},
};
use crate::{config::GitBase, diff::LineDiff, edit::ChangeSet};
use ropey::Rope;
use std::{
    collections::HashSet,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

/// Quiet period after the last edit before a diff is requested. Typing faster than this
/// does not start a diff per keystroke.
const DEBOUNCE: Duration = Duration::from_millis(100);

/// `(generation, buffer version)`. A diff is current when its key matches. The generation
/// changes when the text it is compared with changes.
type Key = (usize, usize);

/// What a diff compares the buffer with. Each kind has its own job slot per document.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum DiffKind {
    /// The git baseline, for the gutter markers.
    Gutter,
    /// The last saved text, for the markers of a modified buffer and the saved comparison.
    Saved,
    /// The other file of a two-file comparison (`lu -d`).
    Pair,
}

enum Job {
    Baseline {
        id: usize,
        request: usize,
        path: PathBuf,
        base: GitBase,
    },
    Diff {
        id: usize,
        kind: DiffKind,
        key: Key,
        base: Option<Rope>,
        text: Rope,
    },
}

impl Job {
    /// Diff jobs for the same document and kind supersede each other. Baseline jobs
    /// always run, since each one is counted in `Git::pending`.
    fn superseded_slot(&self) -> Option<(usize, DiffKind)> {
        match self {
            Self::Baseline { .. } => None,
            Self::Diff { id, kind, .. } => Some((*id, *kind)),
        }
    }
}

enum Output {
    Baseline {
        id: usize,
        request: usize,
        baseline: Option<String>,
    },
    Diff {
        id: usize,
        kind: DiffKind,
        key: Key,
        diff: LineDiff,
    },
}

/// Single long-lived worker for all git and diff work. Spawned on first use.
pub(super) struct Git {
    worker: LazyWorker<Job, Output>,
    /// Baseline requests in flight.
    pending: usize,
    next: usize,
}

impl Default for Git {
    fn default() -> Self {
        Self {
            worker: LazyWorker::new("git", run_worker),
            pending: 0,
            next: 0,
        }
    }
}

impl Git {
    fn fresh_id(&mut self) -> usize {
        self.next += 1;
        self.next
    }
}

/// A diff computed by the worker, and the key of the job that is still wanted. The shown
/// diff stays visible after edits (moved by `shift`) until a result for the current key
/// arrives. Results for other keys are dropped.
#[derive(Default)]
pub(super) struct DiffSlot {
    diff: Option<(Key, LineDiff)>,
    /// Key of the job in flight.
    requested: Option<Key>,
    /// When the current key was first observed, for debouncing.
    seen: Option<(Key, Instant)>,
}

impl DiffSlot {
    pub(super) fn diff(&self) -> Option<&LineDiff> {
        self.diff.as_ref().map(|(_, diff)| diff)
    }

    fn current(&self, key: Key) -> bool {
        self.diff.as_ref().is_some_and(|(shown, _)| *shown == key)
    }

    /// Whether a result for `key` is still pending, or about to be requested.
    fn busy(&self, key: Key) -> bool {
        self.requested.is_some() || !self.current(key)
    }

    /// Whether a job for `key` should start now. It starts once the document has been quiet
    /// for `DEBOUNCE`.
    fn due(&mut self, key: Key, now: Instant) -> bool {
        if self.current(key) || self.requested == Some(key) {
            return false;
        }
        let since = match self.seen {
            Some((seen, since)) if seen == key => since,
            _ => {
                self.seen = Some((key, now));
                now
            }
        };
        now.duration_since(since) >= DEBOUNCE
    }

    /// Stores `diff` when `key` is the key requested last. Returns whether it was stored.
    fn accept(&mut self, key: Key, diff: LineDiff) -> bool {
        if self.requested != Some(key) {
            return false;
        }
        self.requested = None;
        self.diff = Some((key, diff));
        true
    }

    fn shift(&mut self, change: &ChangeSet, after: &Rope) {
        if let Some((_, diff)) = &mut self.diff {
            diff.remap(change, after);
        }
    }
}

#[derive(Default)]
pub(super) struct DocumentGit {
    request: usize,
    path: Option<PathBuf>,
    baseline: Option<Rope>,
    /// Changes whenever the baseline changes.
    generation: usize,
    /// Diff against the git baseline, for the gutter markers.
    gutter: DiffSlot,
    /// Changes on every save, so the saved diff is recomputed against the new saved text.
    saved_generation: usize,
    /// Diff against the saved text, for a modified buffer.
    saved: DiffSlot,
    /// Diff against the other file of a two-file comparison. Kept on the second file.
    pair: DiffSlot,
}

impl DocumentGit {
    pub(super) fn diff(&self) -> Option<&LineDiff> {
        self.gutter.diff()
    }

    pub(super) fn saved_diff(&self) -> Option<&LineDiff> {
        self.saved.diff()
    }

    pub(super) fn pair_diff(&self) -> Option<&LineDiff> {
        self.pair.diff()
    }

    /// Moves the shown markers through an edit. The keys are kept, so the documents still read
    /// as stale and the debounced jobs replace these markers shortly after.
    pub(super) fn shift(&mut self, change: &ChangeSet, after: &Rope) {
        self.gutter.shift(change, after);
        self.saved.shift(change, after);
        self.pair.shift(change, after);
    }

    fn slot(&mut self, kind: DiffKind) -> &mut DiffSlot {
        match kind {
            DiffKind::Gutter => &mut self.gutter,
            DiffKind::Saved => &mut self.saved,
            DiffKind::Pair => &mut self.pair,
        }
    }
}

impl App {
    pub fn git_active(&self) -> bool {
        if self.git.pending != 0 {
            return true;
        }
        if self.documents.iter().any(|doc| {
            doc.git.baseline.is_some()
                && doc
                    .git
                    .gutter
                    .busy((doc.git.generation, doc.buffer.version()))
        }) {
            return true;
        }
        let shown = self.shown_documents();
        let saved_busy = self.documents.iter().enumerate().any(|(index, doc)| {
            shown.contains(&index)
                && doc.buffer.dirty()
                && doc
                    .git
                    .saved
                    .busy((doc.git.saved_generation, doc.buffer.version()))
        });
        saved_busy
            || self
                .pair_key()
                .is_some_and(|(index, key)| self.documents[index].git.pair.busy(key))
    }

    /// Indexes of the documents shown in a pane.
    fn shown_documents(&self) -> Vec<usize> {
        self.panes
            .entries
            .iter()
            .map(|entry| entry.document)
            .collect()
    }

    /// The second file of a two-file comparison, and the key of its diff against the first.
    fn pair_key(&self) -> Option<(usize, Key)> {
        let comparison = self.panes.comparison.as_ref()?;
        if comparison.saved.is_some() {
            return None;
        }
        let (old, new) = (
            self.panes.entries[0].document,
            self.panes.entries[1].document,
        );
        (old != new).then(|| {
            (
                new,
                (
                    self.documents[old].buffer.version(),
                    self.documents[new].buffer.version(),
                ),
            )
        })
    }

    pub fn poll_git(&mut self) -> bool {
        let mut changed = false;
        while let Ok(output) = self.git.worker.results.try_recv() {
            match output {
                Output::Baseline {
                    id,
                    request,
                    baseline,
                } => {
                    self.git.pending = self.git.pending.saturating_sub(1);
                    let Some(document) = self
                        .documents
                        .iter_mut()
                        .find(|doc| doc.id == id && doc.git.request == request)
                    else {
                        continue;
                    };
                    let baseline = baseline
                        .map(|text| Rope::from_str(&document.buffer.normalize_newlines(&text)));
                    if document.git.baseline != baseline {
                        document.git.generation = self.git.fresh_id();
                        document.git.gutter.requested = None;
                        if baseline.is_none() {
                            document.git.gutter.diff = None;
                        }
                        document.git.baseline = baseline;
                        changed = true;
                    }
                }
                Output::Diff {
                    id,
                    kind,
                    key,
                    diff,
                } => {
                    let Some(document) = self.documents.iter_mut().find(|doc| doc.id == id) else {
                        continue;
                    };
                    if !document.git.slot(kind).accept(key, diff) {
                        continue;
                    }
                    changed = true;
                    if kind != DiffKind::Gutter
                        && let Some(comparison) = &mut self.panes.comparison
                    {
                        // The alignment is rebuilt from the new diff.
                        comparison.alignment = None;
                    }
                }
            }
        }

        let now = Instant::now();
        let shown = self.shown_documents();
        let mut unavailable = false;
        for (index, document) in self.documents.iter_mut().enumerate() {
            let version = document.buffer.version();
            let gutter_key = (document.git.generation, version);
            if document.git.baseline.is_some() && document.git.gutter.due(gutter_key, now) {
                let job = Job::Diff {
                    id: document.id,
                    kind: DiffKind::Gutter,
                    key: gutter_key,
                    base: document.git.baseline.clone(),
                    text: document.buffer.text().clone(),
                };
                unavailable |= !request_diff(
                    &mut self.git.worker,
                    &mut document.git.gutter,
                    gutter_key,
                    job,
                );
            }
            if shown.contains(&index) && document.buffer.dirty() {
                let key = (document.git.saved_generation, version);
                if document.git.saved.due(key, now) {
                    let job = Job::Diff {
                        id: document.id,
                        kind: DiffKind::Saved,
                        key,
                        base: document.buffer.saved_text().cloned(),
                        text: document.buffer.text().clone(),
                    };
                    unavailable |=
                        !request_diff(&mut self.git.worker, &mut document.git.saved, key, job);
                }
            }
        }
        if let Some((index, key)) = self.pair_key() {
            let base = self.documents[self.panes.entries[0].document]
                .buffer
                .text()
                .clone();
            let document = &mut self.documents[index];
            if document.git.pair.due(key, now) {
                let job = Job::Diff {
                    id: document.id,
                    kind: DiffKind::Pair,
                    key,
                    base: Some(base),
                    text: document.buffer.text().clone(),
                };
                unavailable |=
                    !request_diff(&mut self.git.worker, &mut document.git.pair, key, job);
            }
        }
        if unavailable {
            self.warning(GIT_UNAVAILABLE);
        }
        changed
    }

    pub(super) fn refresh_git(&mut self, index: usize) {
        let document = &mut self.documents[index];
        let options = &self.config.settings.git;
        let path = options
            .enabled
            .then(|| document.buffer.path.clone())
            .flatten();
        if document.git.path != path || path.is_none() {
            document.git = DocumentGit {
                path: path.clone(),
                ..DocumentGit::default()
            };
        }
        // Called on every save and every open, so the saved diff starts over.
        document.git.saved_generation = self.git.fresh_id();
        let Some(path) = path else {
            return;
        };
        // The previous diff stays visible until the next result arrives.
        let request = self.git.fresh_id();
        document.git.request = request;
        let id = document.id;
        let base = options.gutter_base;
        match self.git.worker.submit(Job::Baseline {
            id,
            request,
            path,
            base,
        }) {
            Ok(()) => self.git.pending += 1,
            Err(Unavailable) => self.warning(GIT_UNAVAILABLE),
        }
    }
}

const GIT_UNAVAILABLE: &str = "Git worker is unavailable";

/// Sends a diff job and records `key` as the one in flight for `slot`. Returns false when no
/// worker thread can run.
fn request_diff(
    worker: &mut LazyWorker<Job, Output>,
    slot: &mut DiffSlot,
    key: Key,
    job: Job,
) -> bool {
    match worker.submit(job) {
        Ok(()) => {
            slot.requested = Some(key);
            true
        }
        Err(Unavailable) => false,
    }
}

fn run_worker(jobs: mpsc::Receiver<Job>, results: mpsc::Sender<Output>) {
    while let Some(batch) = recv_batch(&jobs) {
        for job in latest_only(batch) {
            let output = match job {
                Job::Baseline {
                    id,
                    request,
                    path,
                    base,
                } => Output::Baseline {
                    id,
                    request,
                    baseline: baseline(&path, base),
                },
                Job::Diff {
                    id,
                    kind,
                    key,
                    base,
                    text,
                } => Output::Diff {
                    id,
                    kind,
                    key,
                    diff: LineDiff::exact(base.as_ref(), &text),
                },
            };
            if results.send(output).is_err() {
                return;
            }
        }
    }
}

/// Drops diff jobs that a later job for the same document and kind supersedes. Keeps the
/// order of the remaining jobs.
fn latest_only(batch: Vec<Job>) -> Vec<Job> {
    let mut seen = HashSet::new();
    let mut kept: Vec<Job> = batch
        .into_iter()
        .rev()
        .filter(|job| match job.superseded_slot() {
            Some(slot) => seen.insert(slot),
            None => true,
        })
        .collect();
    kept.reverse();
    kept
}

fn baseline(path: &Path, base: GitBase) -> Option<String> {
    let directory = path.parent()?;
    let name = path.file_name()?;
    // Git resolves :./path and HEAD:./path relative to this file's directory.
    let repo = git_at(directory)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .ok()?;
    if !repo.status.success() || repo.stdout != b"true\n" {
        return None;
    }
    let mut object = OsString::from(match base {
        GitBase::Head => "HEAD:./",
        GitBase::Index => ":./",
    });
    object.push(name);
    let result = git_at(directory)
        .arg("show")
        .arg(object)
        .arg("--")
        .output()
        .ok()?;
    if result.status.success() {
        String::from_utf8(result.stdout).ok()
    } else {
        // Missing from the chosen base (including new files in an unborn branch).
        Some(String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff_job(id: usize, key: Key, text: &str) -> Job {
        Job::Diff {
            id,
            kind: DiffKind::Gutter,
            key,
            base: Some(Rope::from_str("a\nb\n")),
            text: Rope::from_str(text),
        }
    }

    #[test]
    fn worker_returns_only_latest_diff_per_document_and_kind() {
        let (jobs_tx, jobs_rx) = mpsc::channel();
        let (results_tx, results_rx) = mpsc::channel();
        jobs_tx.send(diff_job(1, (1, 1), "a\n")).unwrap();
        jobs_tx.send(diff_job(1, (1, 2), "a\nc\n")).unwrap();
        jobs_tx.send(diff_job(2, (2, 5), "x\n")).unwrap();
        jobs_tx
            .send(Job::Diff {
                id: 1,
                kind: DiffKind::Saved,
                key: (3, 3),
                base: None,
                text: Rope::from_str("z\n"),
            })
            .unwrap();
        drop(jobs_tx);
        // Everything is queued before the worker runs, so it sees one batch.
        run_worker(jobs_rx, results_tx);
        let mut keys: Vec<(usize, Key)> = results_rx
            .try_iter()
            .map(|output| match output {
                Output::Diff { id, key, .. } => (id, key),
                Output::Baseline { .. } => panic!("unexpected baseline result"),
            })
            .collect();
        keys.sort();
        assert_eq!(keys, [(1, (1, 2)), (1, (3, 3)), (2, (2, 5))]);
    }

    #[test]
    fn gutter_diff_waits_for_debounce_and_tracks_staleness() {
        let mut git = DocumentGit {
            baseline: Some(Rope::from_str("a\n")),
            generation: 1,
            ..DocumentGit::default()
        };
        let start = Instant::now();
        assert!(!git.gutter.due((1, 3), start));
        assert!(!git.gutter.due((1, 3), start + Duration::from_millis(50)));
        assert!(git.gutter.due((1, 3), start + DEBOUNCE));

        git.gutter.requested = Some((1, 3));
        assert!(!git.gutter.due((1, 3), start + DEBOUNCE * 2));
        assert!(git.gutter.busy((1, 3)));

        git.gutter.requested = None;
        git.gutter.diff = Some(((1, 3), LineDiff::exact(None, &Rope::from_str("a\n"))));
        assert!(!git.gutter.busy((1, 3)));
        assert!(git.gutter.busy((1, 4)));
    }

    #[test]
    fn result_for_an_old_key_is_discarded() {
        let mut slot = DiffSlot::default();
        let start = Instant::now();
        assert!(!slot.due((1, 4), start));
        assert!(slot.due((1, 4), start + DEBOUNCE));
        slot.requested = Some((1, 4));
        // The text changed while the job ran, so the old result must not be shown.
        assert!(slot.busy((1, 5)));
        assert!(!slot.accept((1, 3), LineDiff::exact(None, &Rope::from_str("a\n"))));
        assert!(slot.diff().is_none());
        assert!(slot.accept((1, 4), LineDiff::exact(None, &Rope::from_str("a\n"))));
        assert!(slot.current((1, 4)));
        assert!(!slot.busy((1, 4)));
        assert!(slot.busy((1, 5)));
    }

    #[test]
    fn shown_saved_diff_keeps_its_markers_on_the_same_lines_after_edits() {
        use crate::buffer::Buffer;
        let mut buffer = Buffer::from_input("a\nb\nc\n");
        buffer.set_selections(vec![crate::buffer::Selection::cursor(0)]);
        let base = Rope::from_str("a\nb\nc\n");
        let mut slot = DiffSlot {
            requested: Some((0, buffer.version())),
            ..DiffSlot::default()
        };
        let shown = LineDiff::exact(Some(&base), &Rope::from_str("a\nX\nc\n"));
        assert!(slot.accept((0, buffer.version()), shown));
        assert_eq!(
            slot.diff().unwrap().change_at(1),
            Some(crate::diff::LineChange::Modified)
        );

        // Insert a line above; the modified line moves down by one.
        let change = buffer
            .type_text("0\n", crate::buffer::Edit::Command, 10)
            .unwrap();
        slot.shift(&change, buffer.text());
        assert_eq!(slot.diff().unwrap().change_at(1), None);
        assert_eq!(
            slot.diff().unwrap().change_at(2),
            Some(crate::diff::LineChange::Modified)
        );
    }
}
