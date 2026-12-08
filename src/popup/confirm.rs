//! Yes or no dialogs for destructive actions.

use super::Outcome;
use crate::app::SaveRequest;
use crossterm::event::{KeyCode, KeyEvent};
use std::borrow::Cow;

pub enum Confirm {
    Quit,
    CloseBuffer,
    /// Close every buffer and discard unsaved changes.
    CloseAll,
    Reload,
    ReloadAll,
    /// Reopen the buffer in the encoding the app is holding.
    ReopenEncoding,
    Overwrite(SaveRequest),
}

/// The key the user pressed in a confirm dialog.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// `y`: do the action.
    Yes,
    /// `s`: save first, where the dialog offers it.
    Save,
    /// `n`: drop the dialog (same as Esc).
    No,
}

impl Confirm {
    pub fn label(&self) -> Cow<'static, str> {
        Cow::Borrowed(match self {
            Self::Quit => "Quit and discard unsaved changes?",
            Self::CloseBuffer => "Close buffer with unsaved changes?",
            Self::CloseAll => "Close all buffers and discard unsaved changes?",
            Self::Reload => "Reload buffer and discard unsaved changes?",
            Self::ReloadAll => "Reload file buffers and discard their unsaved changes?",
            Self::ReopenEncoding => "Reopen and discard unsaved changes?",
            Self::Overwrite(request) => {
                let path = request.path();
                let name = path.file_name().unwrap_or(path.as_os_str());
                return Cow::Owned(format!("Overwrite {}?", name.to_string_lossy()));
            }
        })
    }

    /// Whether the dialog lists the buffers with unsaved changes under its title.
    pub fn lists_unsaved(&self) -> bool {
        matches!(self, Self::Quit | Self::CloseAll)
    }

    /// The action row drawn under the title.
    pub fn actions(&self) -> &'static str {
        match self {
            Self::Quit => " (⌃)S  Save all and quit    (⌃)Y/(⌃)Q  Discard    (⌃)N  Cancel",
            Self::CloseBuffer => " (⌃)S  Save and close    (⌃)Y  Discard    (⌃)N  Cancel",
            Self::CloseAll => " (⌃)Y  Discard all changes and close    (⌃)N  Cancel",
            _ => " (⌃)Y  Confirm    (⌃)N  Cancel",
        }
    }

    /// Answers by letter; Ctrl is optional (`s` and `ctrl+s` are the same). Esc cancels
    /// every popup before this is reached.
    pub fn key(&self, event: KeyEvent) -> Outcome {
        let save_offered = matches!(self, Self::Quit | Self::CloseBuffer);
        let KeyCode::Char(letter) = event.code else {
            return Outcome::None;
        };
        match letter.to_ascii_lowercase() {
            's' if save_offered => Outcome::Answer(Answer::Save),
            'y' => Outcome::Answer(Answer::Yes),
            // Pressing the quit key again confirms quitting without saving.
            'q' if matches!(self, Self::Quit) => Outcome::Answer(Answer::Yes),
            'n' => Outcome::Answer(Answer::No),
            _ => Outcome::None,
        }
    }
}
