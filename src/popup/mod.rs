//! Popups over the editor.
//!
//! A popup owns its state and handles its own keys, clicks, filtering, and scrolling. It
//! answers with an [`Outcome`] that says what the app should do next. The app opens a
//! popup with a value, acts on the outcomes, and never edits popup state directly.
//! [`render`] draws every popup in one frame. Each popup supplies its rows.

pub mod confirm;
pub mod doc;
pub mod explorer;
pub mod finder;
pub mod input;
pub mod list;
pub mod prompt;
pub mod render;

pub use confirm::{Answer, Confirm};
pub use doc::{Anchor, Dismiss, Doc};
pub use explorer::Explorer;
pub use finder::{Finder, GotoInput, GotoTarget};
pub use input::LineInput;
pub use list::{Body, Item, List, Preview, Row};
pub use prompt::{Prompt, PromptKind};

use crate::app::commands::Cmd;
use crossterm::event::{KeyCode, KeyEvent};
use std::rc::Rc;

/// Tab width for measuring popup text. Popup text has no tabs in practice, so the value only
/// fixes the measure.
pub const TAB_WIDTH: usize = 4;

/// The popup open over the editor. At most one is open at a time.
// The list variant is large, but a popup is one value at a time, so boxing it is not worth
// the indirection on every key and frame.
#[allow(clippy::large_enum_variant)]
pub enum Popup {
    List(List),
    Prompt(Prompt),
    Confirm(Confirm),
    /// Key hints for a pending prefix. Any key closes it.
    Keys(Keys),
    Doc(Doc),
}

/// Hints for a pending key sequence, shown with a title.
pub struct Keys {
    pub title: String,
    pub hints: Rc<[String]>,
}

/// What a popup asks the app to do after a key or a click. The popup has already changed
/// its own state when it answers.
pub enum Outcome {
    /// Nothing for the app to do.
    None,
    /// Dismiss the popup and drop the queued commands (Esc).
    Close,
    /// Dismiss the popup and carry on with the queued commands.
    Done,
    /// Dismiss the popup and let the key reach the editor.
    Passthrough(KeyEvent),
    /// A row was chosen (Enter, or a click on the selected row). `None` means Enter with no
    /// row, which a finder still acts on: it opens the typed path.
    Accept(Option<usize>),
    /// The query text changed. Holds the query before the change, and text the same key
    /// cut for the clipboard.
    Edited {
        previous: String,
        copied: Option<String>,
    },
    /// Text for the clipboard, such as a copy in an input.
    Copy(String),
    /// Ctrl+. in the finder: show or hide hidden files.
    ToggleHidden,
    /// The app pastes the clipboard into the input.
    Paste,
    /// Enter in a prompt. The app reads the kind and the input from the popup.
    Submit,
    /// A confirm dialog was answered.
    Answer(Answer),
    /// The popup could not do what was asked. The app shows the message.
    Error(String),
}

impl Popup {
    /// Handles a key. `bound` are the commands the keymap binds to the key, or `None` when
    /// it has none. `rows` are the list rows as the app last drew them; lists use them for
    /// selection and Enter. Other popups ignore them.
    pub fn key(&mut self, event: KeyEvent, bound: Option<&[Cmd]>, rows: &[Row]) -> Outcome {
        if event.code == KeyCode::Esc {
            return Outcome::Close;
        }
        match self {
            Self::List(list) => list.key(event, bound, rows),
            Self::Prompt(prompt) => prompt.key(event, bound),
            Self::Confirm(confirm) => confirm.key(event),
            Self::Keys(_) => Outcome::Close,
            Self::Doc(doc) => doc.key(event),
        }
    }
}
