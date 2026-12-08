//! The main loop's wake-up. The loop blocks on one channel that carries terminal input and
//! wake-up signals from background threads, so an idle editor does not poll.

use crossterm::event::{self, Event};
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SendError, Sender},
    },
    thread,
};

/// What the main loop receives.
pub enum Msg {
    Input(Event),
    /// A background thread has a result to look at. The results are read by the loop.
    Wake,
}

static SENDER: OnceLock<Sender<Msg>> = OnceLock::new();

/// Set while a `Wake` is queued and not yet taken. A burst of results queues one wake.
static QUEUED: AtomicBool = AtomicBool::new(false);

/// Creates the loop's channel and starts the thread that reads terminal input into it.
/// Call once, from the main loop. `notify` does nothing before this.
pub fn start() -> Receiver<Msg> {
    let (tx, rx) = mpsc::channel();
    let _ = SENDER.set(tx.clone());
    thread::spawn(move || {
        // crossterm's read blocks, so it runs here. An error means the terminal is gone.
        while let Ok(input) = event::read() {
            if tx.send(Msg::Input(input)).is_err() {
                break;
            }
        }
    });
    rx
}

/// Wakes the main loop. Background threads call this after each result.
pub fn notify() {
    if let Some(tx) = SENDER.get()
        && !QUEUED.swap(true, Ordering::AcqRel)
    {
        let _ = tx.send(Msg::Wake);
    }
}

/// Called by the loop when it takes a `Wake`, before it reads the results. A result that
/// arrives after this call queues a new wake.
pub fn taken() {
    QUEUED.store(false, Ordering::Release);
}

/// Sends `value` on `results`, then wakes the loop.
pub fn send<T>(results: &Sender<T>, value: T) -> Result<(), SendError<T>> {
    let sent = results.send(value);
    notify();
    sent
}
