//! The finder: the go-to palette behind `nav:goto_palette`, the command palette, live grep,
//! and the document symbols. The query decides which of these it is. The app fills in the
//! rows, since they depend on the open buffers and on the search.

use crate::{
    app::files::FileKind,
    lsp,
    textutil::{parse_line_range, parse_location},
};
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
    /// `file:LINE`, `file:LINE:COL`, or `file:A-B` / `file:A..B`. An empty `file` means
    /// the current buffer. `end` is the last line of a range; a range has no column.
    Line {
        file: &'a str,
        line: usize,
        column: Option<usize>,
        end: Option<usize>,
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
            if let Some((file, line, end)) = parse_line_range(input) {
                return Self::Line {
                    file,
                    line,
                    column: None,
                    end: Some(end),
                };
            }
            match parse_location(input) {
                (file, Some(line), column) => Self::Line {
                    file,
                    line,
                    column,
                    end: None,
                },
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
mod tests;
