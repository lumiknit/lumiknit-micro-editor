use super::{App, PREVIEW_CONTEXT, buffer_preview, split_lines};
use crate::{
    syntax::{Syntax, install::Store},
    theme::Theme,
};
use ropey::Rope;

#[test]
fn highlights_split_into_per_line_runs_inside_each_line() {
    let store = Store::new().unwrap();
    let Ok(Some(loaded)) = store.load("lua", None) else {
        eprintln!("skipped: the lua grammar is not installed");
        return;
    };
    let theme = Theme::with_overrides(toml::Table::new()).unwrap();
    let text = Rope::from_str("local x = 1\nfunction f() end\n");
    let mut syntax = Syntax::new(loaded, &text, 0, &theme).unwrap();
    let spans = syntax.highlights(&text, 0..text.len_lines()).unwrap();
    let lines = split_lines(&text, &spans);
    assert_eq!(lines.len(), text.len_lines());
    for (line, runs) in lines.iter().enumerate() {
        let len = text.line(line).len_chars();
        for (range, _) in runs {
            assert!(range.start < range.end && range.end <= len);
        }
    }
    // `function` on the second line is a keyword, so the second line has a run.
    assert!(!lines[1].is_empty());
}

/// A file of `count` lines, `line 1` to `line N`.
fn numbered_file(count: usize) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("numbers.txt");
    let text: String = (1..=count).map(|n| format!("line {n}\n")).collect();
    std::fs::write(&path, text).unwrap();
    (dir, path)
}

#[test]
fn a_target_line_is_read_with_context_on_both_sides() {
    let (_dir, path) = numbered_file(1000);
    let text = App::read_preview(&path, Some(500)).unwrap();
    assert_eq!(text.first_line, 500 - PREVIEW_CONTEXT);
    assert_eq!(text.lines, 2 * PREVIEW_CONTEXT + 1);
    assert!(text.contains(500));
    assert!(text.text.starts_with("line 244\n"));
    assert!(text.text.contains("line 500\n"));
    assert!(text.text.ends_with("line 756\n"));
    assert!(text.covers(Some(500)));
    assert!(text.covers(Some(756)));
    assert!(!text.covers(Some(757)));
    assert!(!text.covers(None));
}

#[test]
fn a_target_near_the_end_stops_at_the_last_line() {
    let (_dir, path) = numbered_file(1000);
    let text = App::read_preview(&path, Some(998)).unwrap();
    assert_eq!(text.first_line, 998 - PREVIEW_CONTEXT);
    assert_eq!(text.text.lines().last(), Some("line 1000"));
    assert_eq!(text.lines, 1000 - (998 - PREVIEW_CONTEXT) + 1);
}

#[test]
fn a_target_near_the_start_starts_at_the_first_line() {
    let (_dir, path) = numbered_file(1000);
    let text = App::read_preview(&path, Some(3)).unwrap();
    assert_eq!(text.first_line, 1);
    assert!(text.text.starts_with("line 1\n"));
}

#[test]
fn a_target_past_the_end_falls_back_to_the_top() {
    let (_dir, path) = numbered_file(10);
    let text = App::read_preview(&path, Some(50)).unwrap();
    assert_eq!(text.first_line, 1);
    assert_eq!(text.lines, 10);
    assert!(!text.contains(50));
    // The text still covers the request, so the read is not repeated.
    assert!(text.covers(Some(50)));
}

#[test]
fn a_preview_without_a_line_is_the_top_of_the_file() {
    let (_dir, path) = numbered_file(1000);
    let text = App::read_preview(&path, None).unwrap();
    assert_eq!(text.first_line, 1);
    assert!(text.text.starts_with("line 1\n"));
    assert!(text.covers(None));
    // The whole file fits in the head, so a line in it is covered, and one past it is not.
    assert!(text.covers(Some(900)));
    assert!(!text.covers(Some(5000)));
}

#[test]
fn binary_files_have_no_preview() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("binary.bin");
    std::fs::write(&path, b"line 1\n\0\n").unwrap();
    assert!(App::read_preview(&path, Some(1)).is_none());
    assert!(App::read_preview(&path, None).is_none());
}

#[test]
fn buffer_previews_center_on_the_line_like_files() {
    let rope = Rope::from_str(
        &(1..=1000)
            .map(|n| format!("line {n}\n"))
            .collect::<String>(),
    );
    let text = buffer_preview(&rope, Some(500));
    assert_eq!(text.first_line, 500 - PREVIEW_CONTEXT);
    assert!(text.contains(500));
    assert!(text.text.starts_with("line 244\n"));
    assert!(text.covers(Some(500)));

    let top = buffer_preview(&rope, None);
    assert_eq!(top.first_line, 1);
    assert!(top.text.starts_with("line 1\n"));
}
