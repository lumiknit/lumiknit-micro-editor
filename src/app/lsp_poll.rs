use super::*;
use std::time::Instant;

impl App {
    /// When the language server work needs the loop again, such as an initialization timeout.
    pub fn lsp_deadline(&self) -> Option<Instant> {
        self.lsp.next_deadline()
    }

    pub fn lsp_busy(&self) -> bool {
        self.lsp.busy()
    }

    /// The status line's language server text while a server starts or reports progress.
    pub fn lsp_progress_title(&self) -> Option<String> {
        self.lsp.progress_title()
    }

    pub fn diagnostics(&self) -> Option<Rc<lsp::Diagnostics>> {
        self.pane_diagnostics(self.panes.active)
    }

    pub fn poll_lsp(&mut self) -> bool {
        let events = self.lsp.poll();
        let changed = !events.is_empty();
        for event in events {
            match event {
                lsp::Event::Error(error) => {
                    self.error(error);
                    // Responses to pending requests are lost with the server.
                    self.abandon_pending_completion();
                }
                lsp::Event::Completion(origin, positions, items) => {
                    self.receive_completion(origin, positions, items);
                }
                lsp::Event::Formatting(id, origin, positions, result) => {
                    self.receive_formatting(id, origin, positions, result);
                }
                lsp::Event::Definition(kind, origin, result) if self.at_origin(&origin) => {
                    match result {
                        Err(error) => self.lsp_failed(error),
                        Ok(targets) if targets.is_empty() => {
                            self.info(format!("No {} found", kind.noun()))
                        }
                        Ok(mut targets) if targets.len() == 1 => {
                            if let Err(error) = self.jump_to_definition(&targets.remove(0)) {
                                self.error(error);
                            }
                        }
                        Ok(targets) => {
                            self.definitions_menu(kind, targets);
                        }
                    }
                }
                lsp::Event::Symbols(path, result) if self.buffer().path.as_ref() == Some(&path) => {
                    if let Some(Popup::List(List {
                        body: Body::Finder(crate::popup::Finder { symbols, .. }),
                        input,
                        selected,
                        ..
                    })) = &mut self.popup
                        && input.text().starts_with('@')
                    {
                        match result {
                            Ok(items) => {
                                *symbols = Some(items);
                                *selected = 0;
                            }
                            Err(error) => self.lsp_failed(error),
                        }
                    }
                }
                lsp::Event::Hover(origin, result) if self.at_origin(&origin) => {
                    self.show_lsp_card("Hover", result, "No hover information");
                }
                lsp::Event::SignatureHelp(origin, result) if self.at_origin(&origin) => {
                    self.show_lsp_card("Signature", result, "No signature help");
                }
                lsp::Event::Rename(encoding, result) => {
                    if let Err(error) =
                        result.and_then(|changes| self.apply_changes(changes, encoding))
                    {
                        self.error(format!("Rename: {error}"));
                    }
                }
                lsp::Event::References(result) => match result {
                    Err(error) => self.lsp_failed(error),
                    Ok(targets) if targets.is_empty() => self.info("No references found"),
                    Ok(targets) => {
                        self.reference_menu(targets);
                    }
                },
                lsp::Event::CodeActions(result) => match result {
                    Err(error) => self.lsp_failed(error),
                    Ok(actions) if actions.is_empty() => self.info("No code actions here"),
                    Ok(actions) => {
                        self.code_action_menu(actions);
                    }
                },
                lsp::Event::ResolvedAction(server, encoding, result) => {
                    if let Err(error) =
                        result.and_then(|action| self.apply_code_action(server, *action, encoding))
                    {
                        self.error(error);
                    }
                }
                lsp::Event::CommandDone(result) => {
                    if let Err(error) = result {
                        self.lsp_failed(format!("command: {error}"));
                    }
                }
                lsp::Event::ServerEdit(request, encoding, result) => {
                    let result = result.and_then(|changes| self.apply_changes(changes, encoding));
                    self.lsp.answer_edit(request, &result);
                    if let Err(error) = result {
                        self.error(error);
                    }
                }
                lsp::Event::Definition(..)
                | lsp::Event::Symbols(..)
                | lsp::Event::Hover(..)
                | lsp::Event::SignatureHelp(..)
                | lsp::Event::DiagnosticsChanged
                | lsp::Event::Progress => {}
            }
        }
        self.check_lsp_save() || changed
    }

    /// Shows a failed language server request. Every LSP failure uses the `LSP:` prefix.
    pub(super) fn lsp_failed(&mut self, error: impl std::fmt::Display) {
        self.error(format!("LSP: {error}"));
    }

    /// Shows an LSP answer, such as hover or signature help, in a card at the cursor.
    pub(super) fn show_lsp_card(
        &mut self,
        title: &'static str,
        result: Result<Option<String>, String>,
        empty: &str,
    ) {
        match result {
            Err(error) => self.lsp_failed(error),
            Ok(Some(text)) if !text.trim().is_empty() => {
                self.popup = Some(Popup::Doc(Doc {
                    title,
                    text,
                    anchor: crate::popup::Anchor::Cursor,
                    markdown: true,
                    dismiss: crate::popup::Dismiss::Passthrough,
                }));
            }
            Ok(_) => self.info(empty),
        }
    }

    pub(super) fn at_origin(&self, origin: &lsp::Origin) -> bool {
        self.search.is_none()
            && self.popup.is_none()
            && !self.showing_saved(self.active_pane())
            && self.buffer().path.as_ref() == Some(&origin.path)
            && self.buffer().selections()[0].head == origin.offset
    }

    pub(super) fn set_cursor(&mut self, offset: usize) {
        self.buffer_mut()
            .set_selections(vec![Selection::cursor(offset)]);
        self.focus_cursor();
    }

    pub(super) fn jump_to_definition(&mut self, target: &lsp::Target) -> Result<(), String> {
        let previous = self.location();
        let previous_index = self.active_document();
        self.open(&target.path)?;
        let text = self.buffer().text();
        let Some(offset) = lsp::Positions::of(target.encoding, text).offset(text, target.position)
        else {
            self.select_document(previous_index);
            return Err("Definition position is outside the file".into());
        };
        if self.documents[self.active_document()].id != previous.document
            || offset != previous.offset
        {
            self.set_cursor(offset);
            self.record_jump(previous);
        }
        Ok(())
    }
}
