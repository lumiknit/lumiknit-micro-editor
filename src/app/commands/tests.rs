use super::*;
use crate::app::Popup;
use std::collections::HashSet;

#[test]
fn ids_are_unique_snake_case_and_resolve_to_their_command() {
    let is_snake = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    };
    let mut seen = HashSet::new();
    for &cmd in Cmd::ALL {
        let id = cmd.id();
        assert!(seen.insert(id), "duplicate id {id}");
        let (category, name) = id
            .split_once(':')
            .unwrap_or_else(|| panic!("id without category: {id}"));
        assert!(is_snake(category) && is_snake(name), "not snake_case: {id}");
        assert_eq!(lookup(id), Some(cmd), "lookup({id})");
    }
}

#[test]
fn find_takes_exact_ids_only() {
    assert_eq!(find("buffer:close"), Ok(Cmd::BufferClose));
    assert!(find("close").is_err());
    assert!(find("buffer:close_buffer").is_err());
    assert!(find("buffer:close-buffer").is_err());
    assert!(find("file:reload-file").is_err());
    assert!(find("reload-file").is_err());
}

#[test]
fn labels_come_from_ids_unless_overridden() {
    let label = |cmd: Cmd| cmd.label().into_owned();
    assert_eq!(label(Cmd::BufferClose), "Buffer: Close");
    assert_eq!(label(Cmd::PaneSplitStacked), "Pane: Split Stacked");
    assert_eq!(label(Cmd::AppPalette), "Command Palette");
    assert_eq!(label(Cmd::EditSelectLineStart), "Edit: Select Line Start");
}

#[test]
fn behavior_depends_on_selection_and_falls_back_to_label() {
    assert_eq!(Cmd::EditCopy.behavior(false), "Copy cursor lines");
    assert_eq!(Cmd::EditCopy.behavior(true), "Copy selected ranges");
    assert_eq!(Cmd::EditBackspace.behavior(false), "Edit: Backspace");
    assert_eq!(Cmd::EditBackspace.behavior(true), "Delete selected ranges");
}

#[test]
fn buffer_next_moves_to_the_following_buffer_and_wraps() {
    let mut app = App::for_tests(Vec::new());
    app.run([Cmd::BufferScratch]);
    let count = app.documents.len();
    assert!(count >= 2);
    let start = app.active_document();
    app.run([Cmd::BufferNext]);
    assert_eq!(app.active_document(), (start + 1) % count);
}

#[test]
fn search_regex_opens_the_search_bar() {
    let mut app = App::for_tests(Vec::new());
    app.run([Cmd::SearchRegex]);
    assert!(app.search.is_some());
}

#[test]
fn shell_run_asks_for_a_command_in_a_prompt() {
    let mut app = App::for_tests(Vec::new());
    app.run([Cmd::ShellRun]);
    assert!(matches!(app.popup, Some(Popup::Prompt(_))));
}

#[test]
fn toggle_wrap_flips_the_wrap_setting() {
    let mut app = App::for_tests(Vec::new());
    let before = app.config.settings.view.wrap;
    app.run([Cmd::ViewToggleWrap]);
    assert_eq!(app.config.settings.view.wrap, !before);
}

#[test]
fn diagnostics_without_a_language_server_report_none() {
    let mut app = App::for_tests(Vec::new());
    app.run([Cmd::LspDiagnostics]);
    assert_eq!(
        app.latest_notice().map(|notice| notice.text.as_str()),
        Some("No diagnostics for this buffer")
    );
}
