//! What language server results do to the editor: rename and server edits, code actions,
//! and the reference picker. The requests are sent from `commands::lsp`, and the results
//! arrive in `App::poll_lsp`.

use super::{App, Item, Preview};
use crate::edit::validate_sorted;
use crate::lsp::{self, Encoding, Positions, WorkspaceChanges};
use lsp_types::{CodeAction, CodeActionOrCommand, Command};
use ropey::Rope;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

impl App {
    /// Sends the rename of the symbol at the cursor. The answer arrives as an event.
    pub(super) fn rename_symbol(&mut self, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Enter a name for the symbol".into());
        }
        let path = self.require_path()?;
        let buffer = &self.documents[self.active_document()].buffer;
        let head = buffer.selections()[0].head;
        self.lsp.rename(&path, head, buffer.text(), name)?;
        self.info("Renaming…");
        Ok(())
    }

    fn document_index(&self, path: &Path) -> Option<usize> {
        self.documents
            .iter()
            .position(|document| document.buffer.path.as_deref() == Some(path))
    }

    /// The text of `path`: the open buffer's text, or the file on disk.
    fn document_text(&self, path: &Path) -> Option<Rope> {
        match self.document_index(path) {
            Some(index) => Some(self.documents[index].buffer.text().clone()),
            None => std::fs::read_to_string(path).ok().map(Rope::from),
        }
    }

    /// Applies the text edits of a `WorkspaceEdit`. Every file is checked before any buffer
    /// changes, so a stale or overlapping edit changes nothing. Files that are not open are
    /// opened and left unsaved. Each file is one undo step. The active buffer stays active.
    pub(super) fn apply_changes(
        &mut self,
        changes: WorkspaceChanges,
        encoding: Encoding,
    ) -> Result<(), String> {
        let mut plans = Vec::new();
        for file in &changes.files {
            let name = file.path.display();
            if let (Some(version), Some(current)) =
                (file.version, self.lsp.document_version(&file.path))
                && version != current
            {
                return Err(format!("{name} changed after the server computed the edit"));
            }
            let text = self
                .document_text(&file.path)
                .ok_or_else(|| format!("Cannot read {name}"))?;
            let positions = Positions::of(encoding, &text);
            let mut edits = Vec::with_capacity(file.edits.len());
            for edit in &file.edits {
                let outside = || format!("{name}: an edit is outside the file");
                let start = positions
                    .offset(&text, edit.range.start)
                    .ok_or_else(outside)?;
                let end = positions
                    .offset(&text, edit.range.end)
                    .ok_or_else(outside)?
                    .max(start);
                edits.push((start..end, edit.new_text.clone()));
            }
            validate_sorted(&mut edits).map_err(|_| format!("{name}: edits overlap"))?;
            if !edits.is_empty() {
                plans.push((file.path.clone(), edits));
            }
        }

        let previous = self
            .documents
            .get(self.active_document())
            .and_then(|document| document.buffer.path.clone());
        let limit = self.config.settings.editor.undo_limit;
        let (mut files, mut total) = (0, 0);
        for (path, edits) in plans {
            let index = match self.document_index(&path) {
                Some(index) => index,
                None => {
                    self.open(&path)?;
                    self.document_index(&path)
                        .ok_or_else(|| format!("Cannot open {}", path.display()))?
                }
            };
            files += 1;
            total += edits.len();
            self.edit_document(index, |buffer, _| {
                let edits = edits
                    .into_iter()
                    .map(|(range, text)| (range, buffer.normalize_newlines(&text)))
                    .collect();
                buffer.apply_format_edits(edits, limit)
            });
        }
        if let Some(index) = previous.and_then(|path| self.document_index(&path)) {
            self.select_document(index);
        }
        self.info(if files == 0 {
            "No text changes".into()
        } else {
            format!("Applied {total} edits in {files} files")
        });
        if !changes.skipped.is_empty() {
            self.warning(format!(
                "Skipped file operations: {}",
                changes.skipped.join(", ")
            ));
        }
        Ok(())
    }

    /// Lists the reference locations. Each row shows its line, and picking one jumps there.
    pub(super) fn reference_menu(&mut self, targets: Vec<lsp::Target>) {
        let root = std::env::current_dir().ok();
        let mut texts: HashMap<PathBuf, Option<(Rope, Positions)>> = HashMap::new();
        let mut items = Vec::with_capacity(targets.len());
        for target in targets {
            let cached = texts.entry(target.path.clone()).or_insert_with(|| {
                self.document_text(&target.path).map(|text| {
                    let positions = Positions::of(target.encoding, &text);
                    (text, positions)
                })
            });
            let line_text = match cached.as_ref() {
                Some((text, positions)) => {
                    let offset = positions
                        .offset(text, target.position)
                        .unwrap_or(0)
                        .min(text.len_chars());
                    text.line(text.char_to_line(offset)).to_string()
                }
                None => String::new(),
            };
            let shown = root
                .as_deref()
                .and_then(|root| target.path.strip_prefix(root).ok())
                .unwrap_or(target.path.as_path())
                .display();
            items.push(Item {
                kind: None,
                preview: Some(Preview::Path(target.path.clone())),
                label: format!(
                    "{shown}:{}: {}",
                    target.position.line + 1,
                    line_text.trim()
                ),
                detail: None,
                action: Box::new(move |app: &mut App| app.jump_to_definition(&target)),
            });
        }
        self.choice("References", items);
    }

    /// Lists code actions. Picking one applies its edit and runs its command.
    pub(super) fn code_action_menu(&mut self, actions: Vec<CodeActionOrCommand>, encoding: Encoding) {
        let items = actions
            .into_iter()
            .map(|action| {
                let (label, detail) = match &action {
                    CodeActionOrCommand::Command(command) => {
                        (command.title.clone(), Some("command".to_owned()))
                    }
                    CodeActionOrCommand::CodeAction(item) => {
                        let label = match &item.disabled {
                            Some(_) => format!("{} (unavailable)", item.title),
                            None => item.title.clone(),
                        };
                        let detail = item.kind.as_ref().map(|kind| kind.as_str().to_owned());
                        (label, detail)
                    }
                };
                Item {
                    label,
                    detail,
                    kind: None,
                    preview: None,
                    action: Box::new(move |app: &mut App| {
                        app.run_code_action(action.clone(), encoding)
                    }),
                }
            })
            .collect();
        self.choice("Code actions", items);
    }

    /// Runs a picked code action. An action without an edit is resolved first when the
    /// server supports it. The resolved action comes back as an event.
    pub(super) fn run_code_action(
        &mut self,
        action: CodeActionOrCommand,
        encoding: Encoding,
    ) -> Result<(), String> {
        match action {
            CodeActionOrCommand::Command(command) => self.run_command(&command),
            CodeActionOrCommand::CodeAction(action) => {
                if let Some(disabled) = &action.disabled {
                    return Err(format!("Code action unavailable: {}", disabled.reason));
                }
                let path = self.require_path()?;
                if action.edit.is_none()
                    && action.data.is_some()
                    && self.lsp.supports_resolve(&path)
                {
                    self.lsp.resolve_code_action(&path, &action)?;
                    self.info("Resolving code action…");
                    return Ok(());
                }
                self.apply_code_action(action, encoding)
            }
        }
    }

    /// Applies a code action's edit, then runs its command.
    pub(super) fn apply_code_action(
        &mut self,
        action: CodeAction,
        encoding: Encoding,
    ) -> Result<(), String> {
        if action.edit.is_none() && action.command.is_none() {
            self.info(format!("{} has nothing to apply", action.title));
            return Ok(());
        }
        if let Some(edit) = action.edit {
            self.apply_changes(lsp::workspace_changes(edit), encoding)?;
        }
        if let Some(command) = &action.command {
            self.run_command(command)?;
        }
        Ok(())
    }

    fn run_command(&mut self, command: &Command) -> Result<(), String> {
        let path = self.require_path()?;
        self.lsp.execute_command(&path, command)?;
        self.info(format!("Running {}…", command.title));
        Ok(())
    }
}
