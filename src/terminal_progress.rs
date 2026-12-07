//! The terminal's own progress indicator (OSC 9;4), shown while the editor is busy. Terminals
//! that do not know the sequence ignore it.

use std::{
    io::{self, Write},
    time::{Duration, Instant},
};

/// Work must stay busy this long before the indicator shows, so short jobs do not flicker.
const SHOW_AFTER: Duration = Duration::from_millis(300);

/// When busy work started, and whether the terminal was last told to show the indicator.
#[derive(Default)]
pub struct Progress {
    since: Option<Instant>,
    shown: bool,
}

impl Progress {
    /// Feeds in whether the editor is busy at `now`. Returns the new state when it changes
    /// (`true` shows the indicator), and the next time the state may change. Nothing
    /// wakes the editor when the state is steady.
    pub fn poll(&mut self, busy: bool, now: Instant) -> (Option<bool>, Option<Instant>) {
        if !busy {
            self.since = None;
            return self.change(false);
        }
        let since = *self.since.get_or_insert(now);
        let due = since + SHOW_AFTER;
        if now < due && !self.shown {
            return (None, Some(due));
        }
        self.change(true)
    }

    fn change(&mut self, shown: bool) -> (Option<bool>, Option<Instant>) {
        if self.shown == shown {
            return (None, None);
        }
        self.shown = shown;
        (Some(shown), None)
    }
}

/// Writes the indicator on or off. State 3 is indeterminate; the value is ignored for it.
pub fn write(out: &mut impl Write, shown: bool) -> io::Result<()> {
    let state = if shown { "3;0" } else { "0;0" };
    write!(out, "\x1b]9;4;{state}\x07")?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_work_never_shows_and_long_work_shows_after_the_delay() {
        let start = Instant::now();
        let mut progress = Progress::default();
        // Busy starts: nothing shown yet, and the next check is when the delay ends.
        assert_eq!(progress.poll(true, start), (None, Some(start + SHOW_AFTER)));
        // Work ends before the delay: nothing was shown, so nothing changes.
        assert_eq!(
            progress.poll(false, start + Duration::from_millis(100)),
            (None, None)
        );
        // Busy again, and still busy after the delay: shown once.
        let again = start + Duration::from_millis(200);
        assert_eq!(progress.poll(true, again), (None, Some(again + SHOW_AFTER)));
        let later = again + SHOW_AFTER;
        assert_eq!(progress.poll(true, later), (Some(true), None));
        assert_eq!(progress.poll(true, later), (None, None));
        // Idle again: turned off.
        assert_eq!(progress.poll(false, later), (Some(false), None));
    }
}
