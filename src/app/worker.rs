//! A background thread for one kind of job. The thread starts on the first submit, so an
//! editor session that never needs it spawns nothing. Results come back through a channel
//! that the main loop polls.

use super::App;
use std::{sync::mpsc, thread};

/// The worker thread could not be started, or has exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Unavailable;

/// The buffer state a background result was computed from: the document and its version.
/// A result is applied only while `App::is_current` accepts its ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ticket {
    pub doc: usize,
    pub version: usize,
}

impl App {
    /// The ticket of the active document as it is now.
    pub(super) fn ticket(&self) -> Ticket {
        let document = &self.documents[self.active_document()];
        Ticket {
            doc: document.id,
            version: document.buffer.version(),
        }
    }

    /// Whether the active document still has the state `ticket` was taken from.
    pub(super) fn is_current(&self, ticket: Ticket) -> bool {
        self.ticket() == ticket
    }
}

type Body<J, O> = Box<dyn FnOnce(mpsc::Receiver<J>, mpsc::Sender<O>) + Send>;

pub(super) struct LazyWorker<J, O> {
    name: &'static str,
    /// Taken by the first submit. Stays `None` after a failed spawn, so later submits
    /// report `Unavailable` instead of retrying.
    body: Option<Body<J, O>>,
    jobs: Option<mpsc::Sender<J>>,
    results_tx: mpsc::Sender<O>,
    pub(super) results: mpsc::Receiver<O>,
}

impl<J: Send + 'static, O: Send + 'static> LazyWorker<J, O> {
    /// `body` runs on the worker thread, reads jobs, and sends results until the job
    /// channel closes.
    pub(super) fn new(
        name: &'static str,
        body: impl FnOnce(mpsc::Receiver<J>, mpsc::Sender<O>) + Send + 'static,
    ) -> Self {
        let (results_tx, results) = mpsc::channel();
        Self {
            name,
            body: Some(Box::new(body)),
            jobs: None,
            results_tx,
            results,
        }
    }

    pub(super) fn submit(&mut self, job: J) -> Result<(), Unavailable> {
        if self.jobs.is_none() {
            let body = self.body.take().ok_or(Unavailable)?;
            let (tx, rx) = mpsc::channel();
            let results = self.results_tx.clone();
            thread::Builder::new()
                .name(self.name.into())
                .spawn(move || body(rx, results))
                .map_err(|_| Unavailable)?;
            self.jobs = Some(tx);
        }
        let jobs = self.jobs.as_ref().ok_or(Unavailable)?;
        jobs.send(job).map_err(|_| Unavailable)
    }
}

/// Blocks for one job, then takes every job queued behind it. Returns `None` when the
/// channel is closed. The caller decides which of the batch to run.
pub(super) fn recv_batch<J>(jobs: &mpsc::Receiver<J>) -> Option<Vec<J>> {
    let first = jobs.recv().ok()?;
    let mut batch = vec![first];
    batch.extend(jobs.try_iter());
    Some(batch)
}
