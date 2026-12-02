use crate::{app::App, buffer::Selection};

#[test]
fn auto_reload_posts_one_notice() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    std::fs::write(&path, "one\n").unwrap();
    let mut app = App::for_tests(vec![path.clone()]);
    // A longer text changes the file size, so the change shows even within one timestamp tick.
    std::fs::write(&path, "one two\n").unwrap();

    app.check_external_changes();

    assert_eq!(app.buffer().text().to_string(), "one two\n");
    let texts: Vec<String> = app
        .notices()
        .iter()
        .map(|notice| notice.text.clone())
        .collect();
    // The buffer stores the canonical path, which can differ from the temp dir path (/var).
    let shown = app.buffer().path.clone().unwrap();
    assert_eq!(texts, vec![format!("Reloaded {}", shown.display())]);
}

#[test]
fn auto_reload_keeps_cursor_clean_and_undoable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    std::fs::write(&path, "one\n").unwrap();
    let mut app = App::for_tests(vec![path.clone()]);
    app.buffer_mut().set_selections(vec![Selection::cursor(1)]);
    std::fs::write(&path, "one two\n").unwrap();

    app.check_external_changes();

    assert_eq!(app.buffer().selections(), [Selection::cursor(1)]);
    assert!(!app.buffer().dirty());
    // Undo returns to the text from before the reload, which now differs from the file.
    app.buffer_mut().history(false).unwrap();
    assert_eq!(app.buffer().text().to_string(), "one\n");
    assert!(app.buffer().dirty());
}
