use super::*;
use std::collections::HashSet;

#[test]
fn ids_are_unique_snake_case() {
    let is_snake = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    };
    let mut seen = HashSet::new();
    for cmd in all() {
        let id = cmd.id();
        assert!(seen.insert(id), "duplicate id {id}");
        let (category, name) = id
            .split_once(':')
            .unwrap_or_else(|| panic!("id without category: {id}"));
        assert!(is_snake(category) && is_snake(name), "not snake_case: {id}");
    }
}

#[test]
fn find_takes_exact_ids_only() {
    assert_eq!(find("buffer:close").unwrap().id(), "buffer:close");
    assert!(find("close").is_err());
    assert!(find("buffer:close_buffer").is_err());
    assert!(find("buffer:close-buffer").is_err());
    assert!(find("file:reload-file").is_err());
    assert!(find("reload-file").is_err());
}

#[test]
fn labels_come_from_ids_unless_overridden() {
    let label = |id| builtin(id).label().into_owned();
    assert_eq!(label("buffer:close"), "Buffer: Close");
    assert_eq!(label("pane:split_stacked"), "Pane: Split Stacked");
    assert_eq!(label("app:palette"), "Command Palette");
    assert_eq!(label("edit:select_line_start"), "Edit: Select Line Start");
}

#[test]
fn behavior_depends_on_selection_and_falls_back_to_label() {
    assert_eq!(builtin("edit:copy").behavior(false), "Copy cursor lines");
    assert_eq!(builtin("edit:copy").behavior(true), "Copy selected ranges");
    assert_eq!(builtin("edit:backspace").behavior(false), "Edit: Backspace");
    assert_eq!(
        builtin("edit:backspace").behavior(true),
        "Delete selected ranges"
    );
}

#[test]
fn commands_compare_by_id() {
    assert!(builtin("file:save") == find("file:save").unwrap());
    assert!(builtin("file:save") != builtin("file:save_as"));
}

#[test]
fn internal_ids_exist() {
    // Every id the editor refers to internally must exist.
    for id in [
        "app:palette",
        "nav:goto_palette",
        "nav:live_grep",
        "nav:goto_line",
        "file:save_all_quit",
        "edit:complete_or_accept",
        "view:toggle_notifications",
        "shell:pipe",
        "ts:smart_expand",
        "lsp:status",
    ] {
        assert!(lookup(id).is_some(), "missing {id}");
    }
}
