//! Single-line prompts: replace, shell command, rename, and the go-to line and column.

use super::{LineInput, Outcome, input::run_keys};
use crate::{
    app::commands::Cmd,
    app::shell::{OutputMode, ShellOptions, StdinSource},
};
use crossterm::event::{KeyCode, KeyEvent};

pub struct Prompt {
    pub kind: PromptKind,
    pub input: LineInput,
}

#[derive(Clone)]
pub enum PromptKind {
    Replace,
    /// Asks for the command line of a shell command; the mode comes from the caller.
    Shell(ShellOptions),
    /// Asks for the new name of the symbol under the cursor.
    Rename,
    /// A 1-based line. Empty goes to the start of the buffer.
    GotoLine,
    /// A 1-based column on the cursor's line. Empty goes to the first column.
    GotoColumn,
}

impl PromptKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Replace => "Replace · s/pattern/replacement/g",
            Self::Rename => "Rename symbol · new name",
            Self::GotoLine => "Go to line · empty for start",
            Self::GotoColumn => "Go to column",
            Self::Shell(options) => match (options.stdin, options.output) {
                (StdinSource::None, _) => "Run shell command · sh -c",
                (_, OutputMode::Append) => "Pipe selection and append · sh -c",
                _ => "Pipe selection · sh -c",
            },
        }
    }
}

impl Prompt {
    pub fn new(kind: PromptKind) -> Self {
        Self {
            kind,
            input: LineInput::default(),
        }
    }

    /// Enter submits. Other keys edit the text through the keymap's commands.
    pub fn key(&mut self, event: KeyEvent, bound: Option<&[Cmd]>) -> Outcome {
        if event.code == KeyCode::Enter {
            return Outcome::Submit;
        }
        let keyed = run_keys(&mut self.input, bound, &event);
        match keyed.copied {
            Some(text) => Outcome::Copy(text),
            None if keyed.paste => Outcome::Paste,
            None => Outcome::None,
        }
    }
}
