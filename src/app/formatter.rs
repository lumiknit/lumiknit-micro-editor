use super::{
    App,
    save::Formatting,
    shell::{Program, ShellOptions, StdinSource},
};
use crate::{buffer::Buffer, edit::validate_sorted, lsp};
use serde::Deserialize;
use std::{
    ops::Range,
    path::{Path, PathBuf},
};

/// A formatter preset from `runtime/formatters.toml`. It runs through the shell
/// command path: the buffer is stdin, stdout replaces the buffer, and a non-zero exit
/// leaves the buffer alone.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FormatterConfig {
    command: Option<String>,
    enabled: Option<bool>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(skip)]
    config_base: Option<PathBuf>,
}

impl FormatterConfig {
    pub(crate) fn from_preset(command: &str, args: &[&str]) -> Self {
        Self {
            command: Some(command.to_owned()),
            enabled: None,
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            config_base: None,
        }
    }

    pub(crate) fn command(&self) -> Option<(&str, &[String])> {
        let name = self.command.as_deref()?;
        (self.enabled != Some(false)).then_some((name, self.args.as_slice()))
    }

    pub(crate) fn resolve(&self, directory: &Path) -> Option<Result<PathBuf, String>> {
        let (command, _) = self.command()?;
        Some(lsp::resolve_executable(
            command,
            self.config_base.as_deref().unwrap_or(directory),
        ))
    }
    pub(crate) fn set_config_base(&mut self, base: &Path) -> Result<(), String> {
        if self.enabled != Some(false)
            && self
                .command
                .as_ref()
                .is_none_or(|command| command.trim().is_empty())
        {
            return Err("specify a formatter command or set enabled = false".into());
        }
        self.config_base = Some(base.into());
        Ok(())
    }
}

impl App {
    /// `edit:format`: starts formatting the active document.
    pub(super) fn format_document(&mut self) -> Result<(), String> {
        if matches!(self.start_format()?, Formatting::Lsp(_)) {
            self.info("Formatting with the language server…");
        }
        Ok(())
    }

    /// Starts formatting the active document. The result says what reports back when it
    /// is done: a shell job, or the language server.
    pub(super) fn start_format(&mut self) -> Result<Formatting, String> {
        let path = self.require_path()?;
        let directory = path.parent().ok_or("File has no parent directory")?;
        let config = self.documents[self.active_document()]
            .language(&self.config.languages)
            .and_then(|(_, rule)| rule.formatter.as_ref());
        let mut unavailable = None;
        if let Some(config) = config
            && let Some((name, args)) = config.command()
        {
            match config.resolve(directory) {
                Some(Ok(executable)) => {
                    let file = path.to_string_lossy();
                    // No shell: the executable and each argument reach the program unchanged.
                    let program = Program::Direct {
                        program: executable,
                        args: args
                            .iter()
                            .map(|arg| arg.replace("{file}", &file))
                            .collect(),
                    };
                    let options = ShellOptions {
                        stdin: StdinSource::Buffer,
                        ..ShellOptions::pipe()
                    };
                    self.start_program(name.to_owned(), program, options)?;
                    let job = self
                        .shell
                        .running_job_id()
                        .ok_or_else(|| internal_error!("the formatter job did not start"))?;
                    return Ok(Formatting::Shell(job));
                }
                Some(Err(error)) if config.config_base.is_some() => return Err(error),
                Some(Err(error)) => unavailable = Some(error),
                // `command()` returned `Some`, so `resolve` cannot return `None` here.
                None => {}
            }
        }
        let indent = self.buffer().indentation();
        let id = self
            .lsp
            .formatting(&path, indent.width, !indent.tabs)
            .map_err(|error| {
                unavailable.map_or_else(|| error.clone(), |missing| format!("{missing}. {error}"))
            })?;
        Ok(Formatting::Lsp(id))
    }

    pub(super) fn receive_formatting(
        &mut self,
        id: lsp::RequestId,
        origin: lsp::Origin,
        positions: lsp::Positions,
        result: Result<Vec<lsp_types::TextEdit>, String>,
    ) {
        let formatting = Formatting::Lsp(id);
        let saving = self.saving_after_format(formatting);
        if let Some(index) = self.document_index(&origin.path)
            && (saving
                || (index == self.active_document() && !self.pane_read_only(self.active_pane())))
            && (index != self.active_document() || !self.candidate_previewed())
            && self.lsp.document_version(&origin.path) == Some(origin.version)
        {
            match result.and_then(|edits| {
                prepare_lsp_edits(&self.documents[index].buffer, positions, edits)
                    .map_err(str::to_owned)
            }) {
                Ok(edits) => {
                    let edits_were_empty = edits.is_empty();
                    if !edits_were_empty {
                        self.focus_external_edit(index);
                        self.commit_external_edits(index, edits);
                    }
                    if !saving {
                        self.info(if edits_were_empty {
                            "Already formatted"
                        } else {
                            "Formatted document"
                        });
                    }
                }
                Err(error) => self.error(error),
            }
        }
        self.settle_save(formatting, false);
    }

    pub(super) fn focus_external_edit(&mut self, index: usize) {
        if index == self.active_document() && !self.pane_read_only(self.active_pane()) {
            self.focus_cursor();
        }
    }

    pub(super) fn commit_external_edits(
        &mut self,
        index: usize,
        edits: Vec<(Range<usize>, String)>,
    ) {
        if index == self.active_document() {
            self.dismiss_completion();
        }
        let limit = self.config.settings.editor.undo_limit;
        self.edit_document(index, |buffer, _| buffer.apply_format_edits(edits, limit));
    }
}

pub(super) fn prepare_lsp_edits(
    buffer: &Buffer,
    positions: lsp::Positions,
    edits: Vec<lsp_types::TextEdit>,
) -> Result<Vec<(Range<usize>, String)>, &'static str> {
    let edits = edits
        .into_iter()
        .map(|edit| {
            let range = positions
                .edit_range(buffer.text(), edit.range)
                .ok_or("An edit has an invalid text range")?;
            Ok((range, buffer.normalize_newlines(&edit.new_text)))
        })
        .collect::<Result<_, &'static str>>()?;
    prepare_external_edits(buffer, edits)
}

pub(super) fn prepare_external_edits(
    buffer: &Buffer,
    mut edits: Vec<(Range<usize>, String)>,
) -> Result<Vec<(Range<usize>, String)>, &'static str> {
    validate_sorted(&mut edits)?;
    let text = buffer.text();
    if edits.iter().any(|(range, _)| range.end > text.len_chars()) {
        return Err("An edit is outside the buffer");
    }
    edits.retain(|(range, replacement)| text.slice(range.clone()) != replacement.as_str());
    Ok(edits)
}

/// Line-level diff from `buffer` to `output`, as char-range edits.
pub(super) fn external_edit(
    buffer: &Buffer,
    output: &str,
) -> Vec<(std::ops::Range<usize>, String)> {
    let before = buffer.text();
    let formatted = ropey::Rope::from_str(&buffer.normalize_newlines(output));
    let ops = crate::diff::line_hunks(&before.to_string(), &formatted.to_string());
    ops.into_iter()
        .filter(|op| op.tag != crate::diff::DiffTag::Equal)
        .map(|op| {
            let old = op.old;
            let new = op.new;
            (
                before.line_to_char(old.start)..before.line_to_char(old.end),
                formatted
                    .slice(formatted.line_to_char(new.start)..formatted.line_to_char(new.end))
                    .to_string(),
            )
        })
        .collect()
}
