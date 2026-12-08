use super::*;

#[test]
fn leading_space_opens_a_path_without_prefix_meaning() {
    assert!(matches!(
        GotoInput::parse(" /abs/path"),
        GotoInput::File("/abs/path")
    ));
    assert!(matches!(GotoInput::parse(" >x"), GotoInput::File(">x")));
    assert!(matches!(
        GotoInput::parse(" a.rs:3"),
        GotoInput::File("a.rs:3")
    ));
    assert!(matches!(GotoInput::parse(" "), GotoInput::File("")));
}

#[test]
fn slash_prefix_is_grep_and_other_prefixes_are_unchanged() {
    assert!(matches!(GotoInput::parse("/foo"), GotoInput::Grep("foo")));
    assert!(matches!(GotoInput::parse("/"), GotoInput::Grep("")));
    assert!(matches!(GotoInput::parse("/a:12"), GotoInput::Grep("a:12")));
    assert!(matches!(GotoInput::parse("re:x"), GotoInput::Regex("x")));
    assert!(matches!(GotoInput::parse("@sym"), GotoInput::Symbol("sym")));
    assert!(matches!(
        GotoInput::parse("main.rs:7"),
        GotoInput::Line {
            file: "main.rs",
            line: 7,
            column: None,
            end: None
        }
    ));
    assert!(matches!(
        GotoInput::parse("main.go:34:3"),
        GotoInput::Line {
            file: "main.go",
            line: 34,
            column: Some(3),
            end: None
        }
    ));
    assert!(matches!(
        GotoInput::parse(":12"),
        GotoInput::Line {
            file: "",
            line: 12,
            column: None,
            end: None
        }
    ));
    assert!(matches!(
        GotoInput::parse("main.rs:12-34"),
        GotoInput::Line {
            file: "main.rs",
            line: 12,
            column: None,
            end: Some(34)
        }
    ));
    assert!(matches!(
        GotoInput::parse("main.rs:12..34"),
        GotoInput::Line {
            file: "main.rs",
            line: 12,
            column: None,
            end: Some(34)
        }
    ));
    assert!(matches!(
        GotoInput::parse("main.rs:"),
        GotoInput::File("main.rs")
    ));
    assert!(matches!(
        GotoInput::parse("main.rs"),
        GotoInput::File("main.rs")
    ));
    let finder = Finder {
        root: None,
        targets: Vec::new(),
        symbols: None,
        searched: Cell::new(0),
    };
    assert!(finder.is_finder("/x"));
}

#[test]
fn queries_of_one_mode_keep_the_selection() {
    assert!(GotoInput::parse("a.rs").same_results(GotoInput::parse("a.rs:3")));
    assert!(!GotoInput::parse("/a").same_results(GotoInput::parse("re:a")));
    assert!(!GotoInput::parse(">a").same_results(GotoInput::parse("@a")));
}

#[test]
fn file_and_line_of_same_file_are_same_results_but_grep_is_not() {
    assert!(GotoInput::parse("a.rs").same_results(GotoInput::parse("a.rs:3")));
    assert!(!GotoInput::parse("a.rs").same_results(GotoInput::parse("/a.rs")));
}
