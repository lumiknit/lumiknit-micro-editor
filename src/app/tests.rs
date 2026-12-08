use super::{Clipboard, Cmd};

#[test]
fn opening_a_folder_shows_the_explorer_rooted_there() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = super::App::for_tests(Vec::new());
    app.open(dir.path()).unwrap();
    let Some(super::Popup::List(list)) = &app.popup else {
        panic!("expected the explorer popup");
    };
    assert!(
        matches!(&list.body, super::Body::Explorer(e) if e.root == crate::paths::canonicalize(dir.path()).unwrap())
    );
    assert!(app.documents.iter().all(|d| d.buffer.path.is_none()));
}

#[test]
fn pieces_are_only_returned_for_the_joined_text_they_were_copied_with() {
    let mut clipboard = Clipboard {
        system: None,
        memory: None,
        pieces: None,
        lines: None,
    };
    clipboard.set_with_pieces("a\nb".into(), Some(vec!["a".into(), "b".into()]));
    assert_eq!(
        clipboard.pieces_for("a\nb"),
        Some(["a".to_owned(), "b".to_owned()].as_slice())
    );
    assert_eq!(clipboard.pieces_for("other"), None);
    // A plain copy forgets the pieces.
    clipboard.set("a\nb".into());
    assert_eq!(clipboard.pieces_for("a\nb"), None);
}

#[test]
fn set_language_overrides_the_file_name_until_detect_is_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.zzz");
    std::fs::write(&path, "x\n").unwrap();
    let mut app = super::App::for_tests(vec![path]);
    assert!(app.documents[0].language(&app.config.languages).is_none());
    assert!(
        app.toggle_lsp().is_err(),
        "no language, so no server to toggle"
    );

    app.set_language(Some("go".into())).unwrap();
    let (name, rule) = app.documents[0].language(&app.config.languages).unwrap();
    assert_eq!(name, "go");
    assert!(
        rule.editing.indent_style.is_some(),
        "go's built-in settings apply"
    );

    assert!(app.set_language(Some("no-such-language".into())).is_err());
    app.set_language(None).unwrap();
    assert!(app.documents[0].language(&app.config.languages).is_none());
}

#[test]
fn read_only_report_refuses_edits_but_still_copies() {
    let mut app = super::App::report("Report".into(), "guide.md".into(), "hello\n".into()).unwrap();
    app.run([Cmd::EditSelectAll]);
    app.run([Cmd::EditDelete]);
    app.run([Cmd::EditCut]);
    app.run([Cmd::EditTab]);
    assert_eq!(app.buffer().text().to_string(), "hello\n");
    app.run([Cmd::EditCopy]);
    assert_eq!(app.clipboard.memory.as_deref(), Some("hello\n"));
}

#[test]
fn unsaved_list_puts_the_active_buffer_first_and_caps_the_count() {
    use crate::app::confirm::UNSAVED_LIST_MAX;
    let mut app = super::App::for_tests(vec![]);
    for _ in 0..10 {
        let index = app.push_document(crate::buffer::Buffer::new(None).unwrap());
        app.documents[index].buffer.type_character('a', 10);
    }
    let last = app.documents.len() - 1;
    app.select_document(last);

    let labels = app.unsaved_labels();
    assert_eq!(labels.len(), UNSAVED_LIST_MAX + 1);
    assert_eq!(labels[0], super::buffer_label(&app.documents[last]));
    assert_eq!(labels.last().unwrap(), "… and 2 more");
}

#[test]
fn folder_preview_shows_full_path_then_entries_folders_first() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("zeta")).unwrap();
    std::fs::write(dir.path().join("alpha.txt"), "").unwrap();
    let app = super::App::for_tests(vec![]);
    let text = app
        .load_preview(&super::Preview::Path(dir.path().to_owned()), None)
        .unwrap();
    let full = std::fs::canonicalize(dir.path()).unwrap();
    assert_eq!(
        text.text,
        format!("(Directory) {}\n\nzeta/\nalpha.txt\n", full.display())
    );
}
