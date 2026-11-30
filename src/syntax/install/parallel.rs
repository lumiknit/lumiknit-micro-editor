//! Bounded worker pool used to install several grammars at once.

use std::{env, num::NonZeroUsize, panic, sync::Mutex, thread};

/// Environment variable that overrides the number of parallel grammar installs.
pub const JOBS_ENV: &str = "JOBS";
/// Upper bound for the worker count, whether it comes from `JOBS` or the CPU count.
pub const MAX_JOBS: usize = 32;

/// Reads `JOBS` and falls back to the available parallelism when it is unset.
pub fn jobs_from_env() -> Result<usize, String> {
    let default = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    match env::var(JOBS_ENV) {
        Ok(value) => parse_jobs(Some(&value), default),
        Err(env::VarError::NotPresent) => parse_jobs(None, default),
        Err(error) => Err(format!("{JOBS_ENV}: {error}")),
    }
}

/// Parses a worker count. Values must be positive integers; the result is capped at `MAX_JOBS`.
pub fn parse_jobs(value: Option<&str>, default: usize) -> Result<usize, String> {
    let jobs = match value {
        None => default,
        Some(text) => match text.trim().parse::<usize>() {
            Ok(jobs) if jobs >= 1 => jobs,
            _ => {
                return Err(format!(
                    "{JOBS_ENV} must be a positive integer, got {text:?}"
                ));
            }
        },
    };
    Ok(jobs.min(MAX_JOBS))
}

/// Runs `f(index, item)` for every item on at most `jobs` threads and returns the results in
/// input order. Workers pull items from a shared queue, so a slow item does not hold up the
/// rest. A panic in `f` is propagated to the caller after all workers have stopped.
pub fn run_parallel<T, R, F>(items: Vec<T>, jobs: usize, f: F) -> Vec<R>
where
    T: Send,
    R: Send,
    F: Fn(usize, T) -> R + Sync,
{
    let workers = jobs.clamp(1, items.len().max(1));
    if workers == 1 {
        return items
            .into_iter()
            .enumerate()
            .map(|(index, item)| f(index, item))
            .collect();
    }
    let queue = Mutex::new(items.into_iter().enumerate());
    let queue = &queue;
    let f = &f;
    let mut done: Vec<(usize, R)> = thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(move || {
                    let mut done = Vec::new();
                    loop {
                        // The guard is a temporary of this statement, so the lock is released
                        // before the job runs.
                        let next = queue
                            .lock()
                            .unwrap_or_else(|poison| poison.into_inner())
                            .next();
                        let Some((index, item)) = next else { break };
                        done.push((index, f(index, item)));
                    }
                    done
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|panic| panic::resume_unwind(panic))
            })
            .collect()
    });
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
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
}
