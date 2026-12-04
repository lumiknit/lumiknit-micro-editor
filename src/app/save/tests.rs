use super::*;
use crate::config::Config;

#[test]
fn save_all_quit_waits_for_the_conflicting_document_even_when_another_is_active() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.txt");
    let second = dir.path().join("second.txt");
    std::fs::write(&first, "old\n").unwrap();
    std::fs::write(&second, "other\n").unwrap();
    let mut app = App::for_tests(vec![first.clone(), second.clone()]);
    app.select_document(0);
    app.paste("mine\n");
    app.select_document(1);
    app.paste("also mine\n");
    std::fs::write(&first, "external\n").unwrap();

    app.save_all_and_quit().unwrap();
    assert!(matches!(
        app.popup,
        Some(Popup::Confirm(Confirm::Overwrite(_)))
    ));
    assert!(!app.quit);
    assert_eq!(std::fs::read_to_string(&first).unwrap(), "external\n");
    assert_eq!(std::fs::read_to_string(&second).unwrap(), "other\n");
    app.key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    assert!(!app.quit);
    assert!(app.documents.iter().all(|doc| doc.buffer.dirty()));

    app.save_all_and_quit().unwrap();
    app.key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(app.quit);
    assert_eq!(std::fs::read_to_string(&first).unwrap(), "mine\nold\n");
    assert_eq!(
        std::fs::read_to_string(&second).unwrap(),
        "also mine\nother\n"
    );
}

#[test]
fn cancelling_overwrite_keeps_the_original_encoding() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    std::fs::write(&path, "old").unwrap();
    let mut app = App::for_tests(vec![path.clone()]);
    let original = app.buffer().encoding();
    let encoding = TextEncoding {
        codec: encoding_rs::UTF_16LE,
        bom: true,
    };
    app.paste("new");
    std::fs::write(&path, "external").unwrap();

    app.save_with_encoding(encoding).unwrap();
    assert!(matches!(
        app.popup,
        Some(Popup::Confirm(Confirm::Overwrite(_)))
    ));
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.buffer().encoding(), original);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "external");
}

#[test]
fn save_as_detects_language_from_the_new_path() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    std::fs::write(
        &config_path,
        "[languages.rust.lsp]\nenabled = false\n[languages.toml.lsp]\nenabled = false\n",
    )
    .unwrap();
    let config = Config::load(&config_path).unwrap();
    let mut app = App::with_config(Vec::new(), None, config, None).unwrap();
    app.set_language(Some("toml".into())).unwrap();
    assert_eq!(app.buffer().comment_tokens().0, Some("#"));
    app.paste("fn main() {}\n");

    let path = dir.path().join("main.rs");
    app.save_as(&path).unwrap();
    let document = &app.documents[app.active_document()];
    assert!(document.chosen_language.is_none());
    let (name, rule) = document.language(&app.config.languages).unwrap();
    assert_eq!(name, "rust");
    assert_eq!(rule.grammar.as_deref(), Some("rust"));
    assert_eq!(app.buffer().comment_tokens().0, Some("//"));

    app.set_language(Some("toml".into())).unwrap();
    app.save_as(&path).unwrap();
    assert_eq!(app.buffer().comment_tokens().0, Some("#"));
}

#[test]
fn save_reports_new_path_but_saves_to_the_same_path_quietly() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    let mut app = App::for_tests(vec![]);
    app.paste("notes\n");
    app.save_as(&path).unwrap();
    let path = app.buffer().path.clone().unwrap();
    assert_eq!(
        app.latest_notice().unwrap().text,
        format!("Saved {}", path.display())
    );
    app.clear_notices();

    app.paste("more\n");
    app.save_all().unwrap();
    app.paste("again\n");
    app.save_current(path).unwrap();
    assert!(!app.buffer().dirty());
    assert!(app.notices().is_empty());
}

#[test]
fn save_applies_hooks_and_still_saves_when_the_formatter_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    std::fs::write(
        &config_path,
        "[languages.default]\nformat_on_save = true\ntrim_trailing_whitespace = true\n",
    )
    .unwrap();
    let config = Config::load(&config_path).unwrap();
    let path = dir.path().join("notes.txt");
    std::fs::write(&path, "a\n").unwrap();
    let mut app = App::with_config(vec![path.clone()], None, config, None).unwrap();
    // The opened path is canonical, which can differ from the temp dir path (macOS /var).
    let path = app.buffer().path.clone().unwrap();
    app.paste("b  \n");
    app.save_current(path.clone()).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "b\na\n");
    assert!(!app.buffer().dirty());
    assert!(app.pending_save.is_none());
}

#[cfg(unix)]
#[test]
fn atomic_save_setting_reaches_the_save_path() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    std::fs::write(&config_path, "[editor]\natomic_save = false\n").unwrap();
    let config = Config::load(&config_path).unwrap();
    let path = dir.path().join("notes.txt");
    std::fs::write(&path, "a\n").unwrap();
    let inode = std::fs::metadata(&path).unwrap().ino();
    let mut app = App::with_config(vec![path.clone()], None, config, None).unwrap();
    let path = app.buffer().path.clone().unwrap();
    app.paste("b\n");
    app.save_current(path.clone()).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "b\na\n");
    assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
}

#[test]
fn raw_save_skips_save_hooks_even_when_they_are_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    std::fs::write(
        &config_path,
        "[languages.default]\ntrim_trailing_whitespace = true\nensure_final_newline = true\n",
    )
    .unwrap();
    let config = Config::load(&config_path).unwrap();
    let path = dir.path().join("notes.txt");
    std::fs::write(&path, "a\n").unwrap();
    let mut app = App::with_config(vec![path.clone()], None, config, None).unwrap();
    let path = app.buffer().path.clone().unwrap();
    app.paste("b  \n");
    app.run([crate::app::commands::Cmd::FileSaveRaw]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "b  \na\n");
}
