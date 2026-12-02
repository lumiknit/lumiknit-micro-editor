use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

fn fake_job(index: usize, item: usize, calls: &AtomicUsize) -> Result<usize, String> {
    calls.fetch_add(1, Ordering::SeqCst);
    if item % 3 == 2 {
        Err(format!("job {index} failed"))
    } else {
        Ok(item * 10)
    }
}

#[test]
fn runs_every_job_once_with_one_and_four_workers() {
    for jobs in [1, 4] {
        let calls = AtomicUsize::new(0);
        let items: Vec<usize> = (0..10).collect();
        let results = run_parallel(items, jobs, |index, item| fake_job(index, item, &calls));
        assert_eq!(calls.load(Ordering::SeqCst), 10, "jobs={jobs}");
        assert_eq!(results.len(), 10, "jobs={jobs}");
        // Results stay in input order regardless of completion order.
        for (item, result) in results.iter().enumerate() {
            match result {
                Ok(value) => assert_eq!(*value, item * 10),
                Err(error) => assert_eq!(error, &format!("job {item} failed")),
            }
        }
    }
}

#[test]
fn collects_failures_without_stopping_other_jobs() {
    let items: Vec<usize> = (0..8).collect();
    let results = run_parallel(items, 4, |index, item| {
        if item == 3 {
            Err(format!("{index}"))
        } else {
            Ok(item)
        }
    });
    let failed: Vec<usize> = results
        .iter()
        .enumerate()
        .filter_map(|(index, result)| result.is_err().then_some(index))
        .collect();
    assert_eq!(failed, vec![3]);
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 7);
}

#[test]
fn handles_empty_input() {
    let results: Vec<usize> = run_parallel(Vec::<usize>::new(), 4, |_, item| item);
    assert!(results.is_empty());
}

#[test]
fn parses_jobs_values() {
    assert_eq!(parse_jobs(None, 6), Ok(6));
    assert_eq!(parse_jobs(Some("3"), 6), Ok(3));
    assert_eq!(parse_jobs(Some(" 2 "), 6), Ok(2));
    assert_eq!(parse_jobs(Some("1000"), 6), Ok(MAX_JOBS));
    assert_eq!(parse_jobs(None, 100), Ok(MAX_JOBS));
    assert!(parse_jobs(Some("0"), 6).is_err());
    assert!(parse_jobs(Some("-1"), 6).is_err());
    assert!(parse_jobs(Some("many"), 6).is_err());
}
