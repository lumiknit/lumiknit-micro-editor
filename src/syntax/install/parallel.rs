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
mod tests;
