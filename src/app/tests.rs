use super::{Clipboard, builtin};

#[test]
fn opening_a_folder_shows_the_explorer_rooted_there() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = super::App::for_tests(Vec::new());
    app.open(dir.path()).unwrap();
    let Some(super::Popup::List(list)) = &app.popup else {
        panic!("expected the explorer popup");
    };
    assert!(
        matches!(&list.body, super::Body::Explorer(e) if e.root == dir.path().canonicalize().unwrap())
    );
    assert!(app.documents.iter().all(|d| d.buffer.path.is_none()));
}

#[test]
fn pieces_are_only_returned_for_the_joined_text_they_were_copied_with() {
    let mut clipboard = Clipboard {
        system: None,
        memory: None,
        pieces: None,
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
    let mut app =
        super::App::report("Report".into(), "guide.md".into(), "hello\n".into()).unwrap();
    app.run([const { builtin("edit:select_all") }]);
    app.run([const { builtin("edit:delete") }]);
    app.run([const { builtin("edit:cut") }]);
    app.run([const { builtin("edit:tab") }]);
    assert_eq!(app.buffer().text().to_string(), "hello\n");
    app.run([const { builtin("edit:copy") }]);
    assert_eq!(app.clipboard.memory.as_deref(), Some("hello\n"));
}
