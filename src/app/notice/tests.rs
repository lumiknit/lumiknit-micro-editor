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
