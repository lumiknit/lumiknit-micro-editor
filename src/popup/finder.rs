//! The finder: the go-to palette behind `nav:goto_palette`, the command palette, live grep,
//! and the document symbols. The query decides which of these it is. The app fills in the
//! rows, since they depend on the open buffers and on the search.

use crate::{app::files::FileKind, lsp, textutil::parse_location};
use std::{cell::Cell, path::PathBuf};

/// What the finder lists besides the query. The app loads the files and the symbols.
pub struct Finder {
    /// Folder the file rows are shown relative to, once the workspace is loaded.
    pub root: Option<PathBuf>,
    pub targets: Vec<GotoTarget>,
    /// Symbols of the current buffer, once the server answered.
    pub symbols: Option<Vec<lsp::Symbol>>,
    /// Files the live grep searches, counted when its search started. Set by the app.
    pub searched: Cell<usize>,
}

pub enum GotoTarget {
    Buffer(usize),
    /// A file and its kind, classified once when the finder was opened.
    File(PathBuf, FileKind),
}

#[derive(Clone, Copy)]
pub enum GotoInput<'a> {
    File(&'a str),
    Regex(&'a str),
    /// `/pattern`: live grep over the finder's files.
    Grep(&'a str),
    Command(&'a str),
    Symbol(&'a str),
    /// `file:LINE` or `file:LINE:COL`. An empty `file` means the current buffer.
    Line {
        file: &'a str,
        line: usize,
        column: Option<usize>,
    },
}

/// The kind of rows a query lists. Queries of one mode keep the selection when they change.
#[derive(PartialEq, Eq)]
enum Mode {
    Path,
    Regex,
    Grep,
    Command,
    Symbol,
}

impl Finder {
    /// Whether the query is a file query, so the finder has a file list and the hidden
    /// files toggle applies.
    pub fn is_finder(&self, input: &str) -> bool {
        GotoInput::parse(input).is_file_query()
    }
}

impl<'a> GotoInput<'a> {
    pub fn parse(input: &'a str) -> Self {
        // A leading space escapes prefix and line detection, so `" /abs/path"` is a file.
        if let Some(path) = input.strip_prefix(' ') {
            Self::File(path)
        } else if let Some(command) = input.strip_prefix('>') {
            Self::Command(command.trim_start())
        } else if let Some(symbol) = input.strip_prefix('@') {
            Self::Symbol(symbol.trim_start())
        } else if let Some(regex) = input.strip_prefix("re:") {
            Self::Regex(regex)
        } else if let Some(pattern) = input.strip_prefix('/') {
            Self::Grep(pattern)
        } else {
            // A trailing `:` is dropped, so `main.rs:` finds `main.rs`.
            match parse_location(input) {
                (file, Some(line), column) => Self::Line { file, line, column },
                (file, None, _) => Self::File(file),
            }
        }
    }

    pub fn query(self) -> &'a str {
        match self {
            Self::File(query)
            | Self::Regex(query)
            | Self::Grep(query)
            | Self::Command(query)
            | Self::Symbol(query) => query,
            Self::Line { file, .. } => file,
        }
    }

    /// Whether the query lists files: a path, a line in a file, a regex, or a grep.
    /// A line with no file is the current buffer, so it is not.
    pub fn is_file_query(self) -> bool {
        match self {
            Self::File(_) | Self::Regex(_) | Self::Grep(_) => true,
            Self::Line { file, .. } => !file.is_empty(),
            Self::Command(_) | Self::Symbol(_) => false,
        }
    }

    fn mode(self) -> Mode {
        match self {
            Self::File(_) | Self::Line { .. } => Mode::Path,
            Self::Regex(_) => Mode::Regex,
            Self::Grep(_) => Mode::Grep,
            Self::Command(_) => Mode::Command,
            Self::Symbol(_) => Mode::Symbol,
        }
    }

    /// Whether two queries list the same rows, so the selection can stay where it is.
    pub fn same_results(self, other: Self) -> bool {
        self.mode() == other.mode() && self.query() == other.query()
    }
}

#[cfg(test)]
mod tests {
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
                column: None
            }
        ));
        assert!(matches!(
            GotoInput::parse("main.go:34:3"),
            GotoInput::Line {
                file: "main.go",
                line: 34,
                column: Some(3)
            }
        ));
        assert!(matches!(
            GotoInput::parse(":12"),
            GotoInput::Line {
                file: "",
                line: 12,
                column: None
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
}
