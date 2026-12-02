use super::*;

impl App {
    /// The commands the keymap binds to `event` in a text input, such as a popup's query or
    /// the search bar. `None` when the key is unbound. `selected` is whether the input has a
    /// selection, which picks the binding for that case.
    pub(in crate::app) fn input_commands(&self, event: KeyEvent, selected: bool) -> Option<&[Cmd]> {
        self.config.keymap.input_commands(event.into(), selected)
    }

    /// A key for the open popup. The keymap turns the key into commands, which the popup
    /// applies to its input or uses as it likes. The popup decides what the key means, and
    /// the app acts on the outcome.
    pub(in crate::app) fn popup_key(&mut self, event: KeyEvent) {
        let Some(mut popup) = self.popup.take() else {
            return;
        };
        let (rows, bound) = match &popup {
            Popup::List(list) => (
                self.list_rows(list),
                self.input_commands(event, list.input.has_selection()),
            ),
            Popup::Prompt(prompt) => (
                Rc::from(Vec::new()),
                self.input_commands(event, prompt.input.has_selection()),
            ),
            _ => (Rc::from(Vec::new()), None),
        };
        let outcome = popup.key(event, bound, &rows);
        self.popup_outcome(popup, outcome);
    }

    /// A click on row `index` of the open list.
    pub(in crate::app) fn popup_click(&mut self, index: usize) {
        let Some(mut popup) = self.popup.take() else {
            return;
        };
        let outcome = match &mut popup {
            Popup::List(list) => {
                let rows = self.list_rows(list);
                list.click(index, &rows)
            }
            _ => Outcome::None,
        };
        self.popup_outcome(popup, outcome);
        // A click that only moves the selection previews that candidate.
        self.preview_completion();
    }

    /// Acts on what the popup asked for. `popup` is the popup that answered. It is put back
    /// when the action keeps it open.
    pub(in crate::app) fn popup_outcome(&mut self, mut popup: Popup, outcome: Outcome) {
        match outcome {
            Outcome::None => self.popup = Some(popup),
            Outcome::Close => {
                self.grep.cancel();
                self.commands.clear();
            }
            Outcome::Done => self.run([]),
            Outcome::Passthrough(event) => self.key(event),
            Outcome::Copy(text) => {
                self.clipboard.set(text);
                self.popup = Some(popup);
            }
            Outcome::Edited { previous, copied } => {
                if let Some(text) = copied {
                    self.clipboard.set(text);
                }
                if let Popup::List(list) = &mut popup {
                    let input = list.input.text().to_owned();
                    let finder = matches!(list.body, Body::Finder(_));
                    if finder {
                        self.palette_query_changed(list, &previous, &input);
                    }
                    let same = finder
                        && GotoInput::parse(&previous).same_results(GotoInput::parse(&input));
                    if !same {
                        list.selected = 0;
                    }
                }
                self.popup = Some(popup);
            }
            Outcome::ToggleHidden => {
                self.finder_hidden = !self.finder_hidden;
                if let Popup::List(list) = &mut popup {
                    if let Body::Finder(finder) = &mut list.body {
                        self.load_workspace(finder);
                        self.search_for_finder(finder, list.input.text());
                    }
                    list.selected = 0;
                }
                self.popup = Some(popup);
            }
            Outcome::Paste => {
                self.popup = Some(popup);
                if let Some(text) = self.clipboard.get() {
                    self.paste(&text);
                }
            }
            Outcome::Accept(index) => self.accept(popup, index),
            Outcome::Submit => self.submit(popup),
            Outcome::Answer(answer) => self.answer(popup, answer),
            Outcome::Error(error) => {
                self.error(error);
                self.popup = Some(popup);
            }
        }
    }
}
