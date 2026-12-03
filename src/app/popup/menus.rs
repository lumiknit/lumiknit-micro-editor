use super::*;

impl App {
    /// Enter in a prompt. A failed submit keeps the prompt open, except for rename, which
    /// closes it with a warning.
    pub(in crate::app) fn submit(&mut self, popup: Popup) {
        let Popup::Prompt(prompt) = popup else {
            self.popup = Some(popup);
            return;
        };
        let result = match &prompt.kind {
            PromptKind::Replace => self.replace(prompt.input.text()),
            PromptKind::Rename => match self.rename_symbol(prompt.input.text()) {
                Ok(()) => Ok(()),
                // Unsupported servers and bad names are warnings, and the prompt closes.
                Err(error) => {
                    self.warning(error);
                    self.commands.clear();
                    return;
                }
            },
            PromptKind::Shell(options) => {
                let cmd = prompt.input.text().trim().to_owned();
                if cmd.is_empty() {
                    Err("Enter a shell command".into())
                } else {
                    self.start_shell(cmd.clone(), cmd, options.clone())
                }
            }
            PromptKind::GotoLine => self.goto_line_input(prompt.input.text()),
            PromptKind::GotoColumn => self.goto_column_input(prompt.input.text()),
        };
        self.finish_popup(Popup::Prompt(prompt), result);
    }

    /// An answer to a confirm dialog.
    pub(in crate::app) fn answer(&mut self, popup: Popup, answer: Answer) {
        let Popup::Confirm(kind) = popup else {
            self.popup = Some(popup);
            return;
        };
        match answer {
            Answer::Save => {
                let result = match kind {
                    Confirm::Quit => self.save_all_and_quit(),
                    Confirm::CloseBuffer => self.save_and_close(),
                    _ => {
                        self.popup = Some(Popup::Confirm(kind));
                        return;
                    }
                };
                self.finish_popup(Popup::Confirm(kind), result);
            }
            Answer::Yes => {
                if let Err(error) = self.confirm(kind) {
                    self.error(error);
                    self.commands.clear();
                } else {
                    self.run([]);
                }
            }
            Answer::No => self.commands.clear(),
        }
    }

    /// Loads the workspace's files into the finder: the folder they are shown relative to,
    /// and the files. An error is shown and the finder keeps what it had.
    pub(in crate::app) fn load_workspace(&mut self, finder: &mut Finder) {
        match self.goto_workspace() {
            Ok((folder, files)) => {
                finder.root = Some(folder);
                finder.targets = files;
            }
            Err(error) => self.error(error),
        }
    }

    /// Runs when the query of the open finder changed. Starts the symbol request, loads the
    /// workspace the first time a file query needs it, and starts a grep.
    pub(in crate::app) fn palette_query_changed(
        &mut self,
        list: &mut List,
        previous: &str,
        input: &str,
    ) {
        let Body::Finder(finder) = &mut list.body else {
            return;
        };
        match GotoInput::parse(input) {
            GotoInput::Symbol(_) if !previous.starts_with('@') && finder.symbols.is_none() => {
                let result = self
                    .require_path()
                    .and_then(|path| self.lsp.document_symbols(&path));
                match result {
                    Ok(()) => self.info("Loading document symbols…"),
                    Err(error) => self.error(error),
                }
            }
            GotoInput::File(_)
            | GotoInput::Regex(_)
            | GotoInput::Grep(_)
            | GotoInput::Line { .. }
                if finder.root.is_none() && !input.starts_with(':') =>
            {
                self.load_workspace(finder);
            }
            _ => {}
        }
        self.search_for_finder(finder, input);
    }

    /// Lists the places a "go to" request found. Picking one jumps there.
    pub(in crate::app) fn definitions_menu(&mut self, kind: lsp::Jump, targets: Vec<lsp::Target>) {
        let title = match kind {
            lsp::Jump::Definition => "Definitions",
            lsp::Jump::Declaration => "Declarations",
            lsp::Jump::TypeDefinition => "Type Definitions",
            lsp::Jump::Implementation => "Implementations",
        };
        let items = targets
            .into_iter()
            .map(|target| Item {
                label: format!("{}:{}", target.path.display(), target.position.line + 1),
                detail: None,
                kind: None,
                preview: Some(Preview::Path(target.path.clone())),
                action: Box::new(move |app: &mut App| app.jump_to_definition(&target)),
            })
            .collect();
        self.choice(title, items);
    }

    /// Lists the diagnostics of the buffer. Picking one moves the cursor to it.
    pub(in crate::app) fn diagnostics_menu(&mut self, diagnostics: Rc<lsp::Diagnostics>) {
        let text = self.buffer().text().clone();
        let items = diagnostics
            .as_slice()
            .iter()
            .map(|diagnostic| {
                let line = text.char_to_line(diagnostic.range.start);
                let column = diagnostic.range.start - text.line_to_char(line);
                let message = diagnostic
                    .message
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                let start = diagnostic.range.start;
                Item {
                    label: format!(
                        "{}:{} {} {}",
                        line + 1,
                        column + 1,
                        diagnostic.severity.label(),
                        message
                    ),
                    detail: None,
                    kind: None,
                    preview: None,
                    action: Box::new(move |app: &mut App| {
                        let previous = app.location();
                        app.set_cursor(start);
                        app.record_jump(previous);
                        app.info(message.clone());
                        Ok(())
                    }),
                }
            })
            .collect();
        self.choice("Diagnostics", items);
    }
}
