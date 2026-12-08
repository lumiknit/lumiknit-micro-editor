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
fn due_at_is_the_moment_due_starts_returning_true() {
    let mut git = DocumentGit {
        baseline: Some(Rope::from_str("a\n")),
        generation: 1,
        ..DocumentGit::default()
    };
    let start = Instant::now();
    assert!(!git.gutter.due((1, 3), start));
    assert_eq!(git.gutter.due_at((1, 3)), Some(start + DEBOUNCE));
    assert!(git.gutter.due((1, 3), start + DEBOUNCE));

    // Once the job is requested, nothing waits on the quiet period.
    git.gutter.requested = Some((1, 3));
    assert_eq!(git.gutter.due_at((1, 3)), None);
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
