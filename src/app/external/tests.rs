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

#[test]
fn auto_reload_redetects_indentation_from_updated_file() {
    use crate::editing::{DetectedIndent, Indentation};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.md");
    std::fs::write(&path, "fn main() {\n    hello();\n}\n").unwrap();
    let mut app = App::for_tests(vec![path.clone()]);
    assert_eq!(
        app.buffer().detected_indentation(),
        Some(DetectedIndent::Spaces(4))
    );
    assert_eq!(
        app.buffer().indentation(),
        Indentation {
            tabs: false,
            width: 4
        }
    );

    // File changes on disk to 2-space Markdown lists.
    std::fs::write(&path, "- item\n  - sub 1\n  - sub 2\n").unwrap();
    app.check_external_changes();
    assert_eq!(
        app.buffer().detected_indentation(),
        Some(DetectedIndent::Spaces(2))
    );
    assert_eq!(
        app.buffer().indentation(),
        Indentation {
            tabs: false,
            width: 2
        }
    );

    // File changes on disk to tabs.
    std::fs::write(&path, "main:\n\techo hi\n\techo bye\n").unwrap();
    app.check_external_changes();
    assert_eq!(
        app.buffer().detected_indentation(),
        Some(DetectedIndent::Tabs)
    );
    assert_eq!(
        app.buffer().indentation(),
        Indentation {
            tabs: true,
            width: 4
        }
    );
}

#[test]
fn editor_auto_detect_indent_false_disables_auto_detection_globally() {
    use crate::{
        config::Config,
        editing::{DetectedIndent, Indentation},
    };

    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    std::fs::write(&config_path, "[editor]\nauto_detect_indent = false\n").unwrap();
    let config = Config::load(&config_path).unwrap();
    assert!(!config.settings.editor.auto_detect_indent);

    let go_path = dir.path().join("main.go");
    std::fs::write(&go_path, "func main() {\n  println(1)\n}\n").unwrap();

    let mut app = App::with_config(vec![go_path.clone()], None, config, None).unwrap();
    assert_eq!(
        app.buffer().detected_indentation(),
        Some(DetectedIndent::Spaces(2))
    );
    assert_eq!(
        app.buffer().indentation(),
        Indentation {
            tabs: true,
            width: 4
        }
    );

    // Reloading from disk with 2-space indent still honors auto_detect_indent = false.
    std::fs::write(&go_path, "func main() {\n  println(1)\n  println(2)\n}\n").unwrap();
    app.check_external_changes();
    assert_eq!(
        app.buffer().indentation(),
        Indentation {
            tabs: true,
            width: 4
        }
    );
}
