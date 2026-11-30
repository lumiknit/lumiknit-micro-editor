use super::App;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Oldest notices are dropped once this many are kept.
pub(super) const LIMIT: usize = 20;

/// How long an info notice stays before it expires.
const INFO_LIFETIME: Duration = Duration::from_secs(3);
/// How long a warning stays unless an edit or cursor move clears it first.
const WARNING_LIFETIME: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeLevel {
    /// A status message about a finished action. Expires after a few seconds.
    Info,
    /// A problem that did not fail the action. Cleared by the next edit or cursor move.
    Warning,
    /// A failure. Stays until dismissed.
    Error,
    /// A running system job. Removed when the job finishes.
    Job,
}

pub struct Notice {
    pub level: NoticeLevel,
    pub text: String,
    /// How many identical notices in a row this one stands for.
    pub count: usize,
    job: Option<u64>,
    shown_at: Instant,
}

impl NoticeLevel {
    /// The time after which a notice of this level expires on its own.
    fn lifetime(self) -> Option<Duration> {
        match self {
            Self::Info => Some(INFO_LIFETIME),
            Self::Warning => Some(WARNING_LIFETIME),
            Self::Error | Self::Job => None,
        }
    }
}

impl Notice {
    fn expires_at(&self) -> Option<Instant> {
        self.level
            .lifetime()
            .map(|lifetime| self.shown_at + lifetime)
    }
}

impl App {
    /// Reports a status message about a finished action.
    pub(super) fn info(&mut self, text: impl Into<String>) {
        self.notify(NoticeLevel::Info, text.into());
    }

    /// Reports a failure in the notification overlay.
    pub(super) fn error(&mut self, text: impl Into<String>) {
        self.notify(NoticeLevel::Error, text.into());
    }

    /// Reports a problem that did not fail the action, in the notification overlay.
    pub(super) fn warning(&mut self, text: impl Into<String>) {
        self.notify(NoticeLevel::Warning, text.into());
    }

    pub(super) fn notify(&mut self, level: NoticeLevel, text: String) {
        // The same notice repeated back to back is counted, not stacked.
        if let Some(last) = self.notices.back_mut()
            && last.job.is_none()
            && last.level == level
            && last.text == text
        {
            last.count += 1;
            last.shown_at = Instant::now();
            return;
        }
        self.push_notice(Notice {
            level,
            text,
            count: 1,
            job: None,
            shown_at: Instant::now(),
        });
    }

    pub(super) fn job_notice(&mut self, job: u64, text: String) {
        self.push_notice(Notice {
            level: NoticeLevel::Job,
            text,
            count: 1,
            job: Some(job),
            shown_at: Instant::now(),
        });
    }

    pub(super) fn remove_job_notice(&mut self, job: u64) {
        self.notices.retain(|notice| notice.job != Some(job));
    }

    fn push_notice(&mut self, notice: Notice) {
        if self.notices.len() == LIMIT {
            self.notices.pop_front();
        }
        self.notices.push_back(notice);
    }

    pub fn notices(&self) -> &VecDeque<Notice> {
        &self.notices
    }

    /// The overlay is hidden when the user toggles it off or when a popup owns the
    /// top-right corner.
    pub fn notices_visible(&self) -> bool {
        !self.notices_hidden
    }

    pub(super) fn toggle_notices(&mut self) {
        self.notices_hidden = !self.notices_hidden;
    }

    /// Removes every notice except running jobs.
    pub(super) fn clear_notices(&mut self) {
        self.notices
            .retain(|notice| notice.level == NoticeLevel::Job);
    }

    /// Removes the notices that `keep` rejects. Returns whether any were removed.
    fn retain_notices(&mut self, keep: impl FnMut(&Notice) -> bool) -> bool {
        let before = self.notices.len();
        self.notices.retain(keep);
        self.notices.len() != before
    }

    /// Clears warnings after an edit or a cursor move. Returns whether any were removed.
    pub(super) fn clear_warnings(&mut self) -> bool {
        self.retain_notices(|notice| notice.level != NoticeLevel::Warning)
    }

    /// Removes timed notices whose time has run out. Returns whether any were removed.
    pub fn expire_notices(&mut self) -> bool {
        let now = Instant::now();
        self.retain_notices(|notice| notice.expires_at().is_none_or(|time| time > now))
    }

    /// The next time a timed notice expires, or `None` when no timed notice exists.
    pub fn notice_deadline(&self) -> Option<Instant> {
        self.notices.iter().filter_map(Notice::expires_at).min()
    }

    /// The newest notice, for the status line while a popup hides the overlay.
    pub fn latest_notice(&self) -> Option<&Notice> {
        self.notices.back()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_count_up_and_timed_levels_have_deadlines() {
        let mut app = App::for_tests(vec![]);
        app.info("Saved");
        app.info("Saved");
        app.error("Saved");
        assert_eq!(app.notices().len(), 2);
        assert_eq!(app.notices()[0].count, 2);
        assert!(app.notice_deadline().is_some());
        app.job_notice(1, "running".into());
        app.error("boom");
        assert!(app.notice_deadline().is_some());
        app.clear_notices();
        assert_eq!(app.notices().len(), 1);
        assert_eq!(app.notices()[0].level, NoticeLevel::Job);
        assert!(app.notice_deadline().is_none());
    }

    #[test]
    fn edits_clear_warnings_but_keep_errors() {
        let mut app = App::for_tests(vec![]);
        app.warning("careful");
        app.error("failed");
        assert!(app.clear_warnings());
        assert_eq!(app.notices().len(), 1);
        assert_eq!(app.notices()[0].level, NoticeLevel::Error);
    }
}
