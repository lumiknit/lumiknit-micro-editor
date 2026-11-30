//! Commands that wait for one typed character: the text objects of `select:inside` and
//! `select:around`, and the surround commands. A command sets `App::pending_char` and
//! shows its choices. The next key either completes it or cancels it.

use super::{App, Keys, Popup};
use crate::textobject;

/// What the next typed character completes.
#[derive(Clone, Copy)]
pub(super) enum CharInput {
    /// The character names the text object.
    Object { around: bool },
    /// The character is the delimiter to add around each selection.
    SurroundAdd,
    /// The character names the pair to replace. The next character is the new delimiter.
    SurroundFrom,
    /// The character is the new delimiter for the pair named by `from`.
    SurroundTo { from: char },
    /// The character names the pair to remove.
    SurroundDelete,
}

const OBJECT_HINTS: &[&str] = &[
    "w  word",
    "W  WORD (non-space run)",
    "p  paragraph",
    "( ) b  parentheses",
    "[ ]  brackets",
    "{ } B  braces",
    "< >  angle brackets",
    "\" ' `  quotes",
];

impl App {
    /// Waits for the object character of `select:inside` or `select:around`.
    pub(super) fn start_object(&mut self, around: bool) {
        let title = if around {
            "Select around · type an object"
        } else {
            "Select inside · type an object"
        };
        self.wait_for_char(CharInput::Object { around }, title, OBJECT_HINTS);
    }

    /// Waits for the character of a surround command.
    pub(super) fn start_surround(&mut self, input: CharInput) {
        let title = match input {
            CharInput::SurroundAdd => "Surround · type the delimiter to add",
            CharInput::SurroundFrom => "Replace surround · type the delimiter to replace",
            CharInput::SurroundDelete => "Delete surround · type the delimiter",
            CharInput::SurroundTo { .. } => "Replace surround · type the new delimiter",
            CharInput::Object { .. } => "Select object",
        };
        self.wait_for_char(input, title, &[]);
    }

    fn wait_for_char(&mut self, input: CharInput, title: &str, hints: &[&str]) {
        self.pending_char = Some(input);
        self.popup = Some(Popup::Keys(Keys {
            title: title.into(),
            hints: hints
                .iter()
                .map(|hint| hint.to_string())
                .collect::<Vec<_>>()
                .into(),
        }));
    }

    /// Runs the step for `input` with the typed character `ch`.
    pub(super) fn finish_char_input(&mut self, input: CharInput, ch: char) -> Result<(), String> {
        match input {
            CharInput::Object { around } => self.select_object(ch, around),
            CharInput::SurroundAdd => {
                let (open, close) = textobject::delimiter_pair(ch);
                let limit = self.config.settings.editor.undo_limit;
                self.edit_buffer(|buffer, _| buffer.surround(open, close, limit));
                Ok(())
            }
            CharInput::SurroundFrom => {
                if self.buffer().enclosing_pairs(ch).is_empty() {
                    return Err(format!("No {ch} pair around the cursor"));
                }
                self.start_surround(CharInput::SurroundTo { from: ch });
                Ok(())
            }
            CharInput::SurroundTo { from } => self.replace_surround(from, Some(ch)),
            CharInput::SurroundDelete => self.replace_surround(ch, None),
        }
    }

    /// Selects the object at each cursor. Cursors without the object keep their place.
    fn select_object(&mut self, object: char, around: bool) -> Result<(), String> {
        let selections = textobject::select_objects(
            self.buffer().text(),
            self.buffer().selections(),
            object,
            around,
        )
        .ok_or_else(|| format!("No {object} object around the cursor"))?;
        self.buffer_mut().set_selections(selections);
        self.focus_cursor();
        Ok(())
    }

    /// Replaces the nearest `from` pair around each cursor with the `to` delimiters, or
    /// removes it when `to` is `None`.
    fn replace_surround(&mut self, from: char, to: Option<char>) -> Result<(), String> {
        let pairs = self.buffer().enclosing_pairs(from);
        if pairs.is_empty() {
            return Err(format!("No {from} pair around the cursor"));
        }
        let delimiters = to.map(textobject::delimiter_pair);
        let limit = self.config.settings.editor.undo_limit;
        self.edit_buffer(|buffer, _| buffer.rewrite_pairs(&pairs, delimiters, limit));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Selection;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
        app.key(KeyEvent::new(code, modifiers));
    }

    #[test]
    fn ctrl_k_then_a_character_selects_the_object_and_esc_cancels() {
        let mut app = App::for_tests(vec![]);
        app.paste("f(a, (b))");
        app.set_cursor(6);
        press(&mut app, KeyCode::Char('k'), KeyModifiers::CONTROL);
        press(&mut app, KeyCode::Char('i'), KeyModifiers::NONE);
        assert!(matches!(app.popup, Some(Popup::Keys(_))));
        press(&mut app, KeyCode::Char('('), KeyModifiers::NONE);
        assert_eq!(
            app.buffer().selections(),
            [Selection { anchor: 6, head: 7 }]
        );
        assert!(app.popup.is_none());

        press(&mut app, KeyCode::Char('k'), KeyModifiers::CONTROL);
        press(&mut app, KeyCode::Char('a'), KeyModifiers::NONE);
        press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(
            app.latest_notice().map(|n| n.text.as_str()),
            Some("Cancelled")
        );
        assert_eq!(
            app.buffer().selections(),
            [Selection { anchor: 6, head: 7 }]
        );
    }

    #[test]
    fn ctrl_held_object_character_selects_the_same_object() {
        // ctrl+i arrives as Tab in a terminal, which is what `ctrl+k tab` binds to inside.
        let mut plain = App::for_tests(vec![]);
        plain.paste("f(a, (b))");
        plain.set_cursor(6);
        press(&mut plain, KeyCode::Char('k'), KeyModifiers::CONTROL);
        press(&mut plain, KeyCode::Tab, KeyModifiers::NONE);
        press(&mut plain, KeyCode::Char('('), KeyModifiers::NONE);

        let mut held = App::for_tests(vec![]);
        held.paste("f(a, (b))");
        held.set_cursor(6);
        press(&mut held, KeyCode::Char('k'), KeyModifiers::CONTROL);
        press(&mut held, KeyCode::Tab, KeyModifiers::NONE);
        press(&mut held, KeyCode::Char('b'), KeyModifiers::CONTROL);

        assert_eq!(held.buffer().selections(), plain.buffer().selections());
        assert!(held.popup.is_none());
        assert_ne!(
            held.latest_notice().map(|n| n.text.as_str()),
            Some("Cancelled")
        );
    }

    #[test]
    fn surround_add_and_replace_use_the_typed_delimiters() {
        let mut app = App::for_tests(vec![]);
        app.paste("ab cd");
        app.set_cursor(1);
        press(&mut app, KeyCode::Char('k'), KeyModifiers::CONTROL);
        press(&mut app, KeyCode::Char('s'), KeyModifiers::NONE);
        press(&mut app, KeyCode::Char('['), KeyModifiers::NONE);
        assert_eq!(app.buffer().text().to_string(), "[ab] cd");

        press(&mut app, KeyCode::Char('k'), KeyModifiers::CONTROL);
        press(&mut app, KeyCode::Char('r'), KeyModifiers::NONE);
        press(&mut app, KeyCode::Char('['), KeyModifiers::NONE);
        press(&mut app, KeyCode::Char('"'), KeyModifiers::NONE);
        assert_eq!(app.buffer().text().to_string(), "\"ab\" cd");

        press(&mut app, KeyCode::Char('k'), KeyModifiers::CONTROL);
        press(&mut app, KeyCode::Char('d'), KeyModifiers::NONE);
        press(&mut app, KeyCode::Char('"'), KeyModifiers::NONE);
        assert_eq!(app.buffer().text().to_string(), "ab cd");
    }
}

#[cfg(test)]
mod scratch_probe {
    use crate::app::App;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    fn run(codes: &[(KeyCode, KeyModifiers)]) -> String {
        let mut app = App::for_tests(vec![]);
        app.paste("::abc::");
        app.set_cursor(3);
        for (c, m) in codes {
            app.key(KeyEvent::new(*c, *m));
        }
        format!(
            "{:?} | {:?}",
            app.latest_notice().map(|n| n.text.clone()),
            app.buffer().selections()
        )
    }
    #[test]
    fn probe() {
        let k = (KeyCode::Char('k'), KeyModifiers::CONTROL);
        eprintln!(
            "PROBE tab: {}",
            run(&[
                k,
                (KeyCode::Tab, KeyModifiers::NONE),
                (KeyCode::Char(':'), KeyModifiers::NONE)
            ])
        );
        eprintln!(
            "PROBE ctrl-i char: {}",
            run(&[
                k,
                (KeyCode::Char('i'), KeyModifiers::CONTROL),
                (KeyCode::Char(':'), KeyModifiers::NONE)
            ])
        );
        eprintln!(
            "PROBE ctrl-i char then ctrl-colon-ish: {}",
            run(&[
                k,
                (KeyCode::Char('i'), KeyModifiers::CONTROL),
                (KeyCode::Char(':'), KeyModifiers::CONTROL)
            ])
        );
        eprintln!(
            "PROBE tab then -: {}",
            run(&[
                k,
                (KeyCode::Tab, KeyModifiers::NONE),
                (KeyCode::Char('-'), KeyModifiers::NONE)
            ])
        );
    }
}
