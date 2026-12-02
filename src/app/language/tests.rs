use super::*;
use lsp_types::{Position, Range, TextEdit};

fn replace_first(path: PathBuf, end: u32) -> lsp::FileEdits {
    lsp::FileEdits {
        path,
        version: None,
        edits: vec![TextEdit {
            range: Range::new(Position::new(0, 0), Position::new(0, end)),
            new_text: "X\n".into(),
        }],
    }
}

#[test]
fn workspace_edits_validate_every_buffer_before_applying_and_keep_the_active_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.txt");
    let second = dir.path().join("second.txt");
    std::fs::write(&first, "a\n").unwrap();
    std::fs::write(&second, "😀\r\n").unwrap();
    let mut app = App::for_tests(vec![first.clone()]);
    let changes = |end| WorkspaceChanges {
        files: vec![
            replace_first(first.clone(), 1),
            replace_first(second.clone(), end),
        ],
        ..WorkspaceChanges::default()
    };

    assert!(app.apply_changes(changes(1), Encoding::Utf16).is_err());
    assert_eq!(app.documents.len(), 1);
    assert_eq!(app.buffer().text().to_string(), "a\n");
    assert!(!app.buffer().dirty());

    app.apply_changes(changes(2), Encoding::Utf16).unwrap();
    assert_eq!(app.documents.len(), 2);
    assert_eq!(app.active_document(), 0);
    assert_eq!(app.buffer().text().to_string(), "X\n\n");
    assert_eq!(app.documents[1].buffer.text().to_string(), "X\r\n\r\n");
    assert_eq!(std::fs::read_to_string(second).unwrap(), "😀\r\n");
}
