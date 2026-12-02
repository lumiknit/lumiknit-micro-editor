//! What language server results do to the editor: rename and server edits, code actions,
//! and the reference picker. The requests are sent from `commands::lsp`, and the results
//! arrive in `App::poll_lsp`.

use super::{App, Item, Preview, formatter::prepare_lsp_edits};
use crate::buffer::Buffer;
use crate::lsp::{self, Encoding, Positions, WorkspaceChanges};
use lsp_types::{CodeAction, CodeActionOrCommand, Command};
use ropey::Rope;
use std::{
    collections::{HashMap, HashSet},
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

    pub(super) fn document_index(&self, path: &Path) -> Option<usize> {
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

    /// Prepares every edit against the buffer that will receive it, then applies the batch.
    pub(super) fn apply_changes(
        &mut self,
        changes: WorkspaceChanges,
        encoding: Encoding,
    ) -> Result<(), String> {
        if !changes.skipped.is_empty() {
            return Err(format!(
                "Unsupported workspace operations: {}",
                changes.skipped.join(", ")
            ));
        }
        let mut seen = HashSet::new();
        let mut plans = Vec::new();
        for file in changes.files {
            let path = super::resolve_path(&file.path)?;
            let name = path.display();
            if !seen.insert(path.clone()) {
                return Err(format!("{name}: more than one edit group for the file"));
            }
            if file.version.is_some() && file.version != self.lsp.document_version(&path) {
                return Err(format!("{name} changed after the server computed the edit"));
            }
            let index = self.document_index(&path);
            if index == Some(self.active_document()) && self.candidate_previewed() {
                return Err(format!(
                    "{name}: finish the completion preview before applying edits"
                ));
            }
            let new_buffer = match index {
                Some(_) => None,
                None => Some(
                    Buffer::reload(&path, encoding_rs::UTF_8)
                        .map_err(|error| super::read_error(&path, &error))?,
                ),
            };
            let buffer = match (index, new_buffer.as_ref()) {
                (Some(index), _) => &self.documents[index].buffer,
                (None, Some(buffer)) => buffer,
                (None, None) => {
                    return Err(internal_error!("{name}: the unopened file was not loaded"));
                }
            };
            let positions = Positions::of(encoding, buffer.text());
            let edits = prepare_lsp_edits(buffer, positions, file.edits)
                .map_err(|error| format!("{name}: {error}"))?;
            if !edits.is_empty() {
                plans.push((index, new_buffer, edits));
            }
        }

        let files = plans.len();
        let mut total = 0;
        for (index, new_buffer, edits) in plans {
            let added = index.is_none();
            let index = match (index, new_buffer) {
                (Some(index), _) => index,
                (None, Some(buffer)) => self.push_document(buffer),
                (None, None) => {
                    return Err(internal_error!("a planned file has no buffer"));
                }
            };
            total += edits.len();
            self.commit_external_edits(index, edits);
            if added {
                self.refresh_document_settings(index);
                self.refresh_git(index);
                self.attach_lsp(index);
            }
        }
        self.info(if files == 0 {
            "No text changes".into()
        } else {
            format!("Applied {total} edits in {files} files")
        });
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
                label: format!("{shown}:{}: {}", target.position.line + 1, line_text.trim()),
                detail: None,
                action: Box::new(move |app: &mut App| app.jump_to_definition(&target)),
            });
        }
        self.choice("References", items);
    }

    /// Lists code actions. Picking one applies its edit and runs its command.
    pub(super) fn code_action_menu(
        &mut self,
        actions: Vec<CodeActionOrCommand>,
        encoding: Encoding,
    ) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::{Position, Range, TextEdit};

    fn replace_first(path: PathBuf, end: u32) -> lsp::FileEdits {
        lsp::FileEdits {
            path,
            version: None,
            edits: vec![TextEdit {
                range: Range::new(Position::new(0, 0), Position::new(0, end)),
                new_text: "X\n".into(),
            }],
        }
    }

    #[test]
    fn workspace_edits_validate_every_buffer_before_applying_and_keep_the_active_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.txt");
        let second = dir.path().join("second.txt");
        std::fs::write(&first, "a\n").unwrap();
        std::fs::write(&second, "😀\r\n").unwrap();
        let mut app = App::for_tests(vec![first.clone()]);
        let changes = |end| WorkspaceChanges {
            files: vec![
                replace_first(first.clone(), 1),
                replace_first(second.clone(), end),
            ],
            ..WorkspaceChanges::default()
        };

        assert!(app.apply_changes(changes(1), Encoding::Utf16).is_err());
        assert_eq!(app.documents.len(), 1);
        assert_eq!(app.buffer().text().to_string(), "a\n");
        assert!(!app.buffer().dirty());

        app.apply_changes(changes(2), Encoding::Utf16).unwrap();
        assert_eq!(app.documents.len(), 2);
        assert_eq!(app.active_document(), 0);
        assert_eq!(app.buffer().text().to_string(), "X\n\n");
        assert_eq!(app.documents[1].buffer.text().to_string(), "X\r\n\r\n");
        assert_eq!(std::fs::read_to_string(second).unwrap(), "😀\r\n");
    }
}
