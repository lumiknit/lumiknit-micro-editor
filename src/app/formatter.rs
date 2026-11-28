use super::{
    App,
    save::Formatting,
    shell::{ShellOptions, StdinSource, shell_quote},
};
use crate::{buffer::Buffer, edit::validate_sorted, lsp};
use serde::Deserialize;
use std::path::{Path, PathBuf};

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
        self.start_format().map(|_| ())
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
            match config
                .resolve(directory)
                .expect("enabled external formatter")
            {
                Ok(executable) => {
                    let mut cmd = shell_quote(&executable.to_string_lossy());
                    let file = path.to_string_lossy();
                    for arg in args {
                        cmd.push(' ');
                        cmd.push_str(&shell_quote(&arg.replace("{file}", &file)));
                    }
                    let options = ShellOptions {
                        stdin: StdinSource::Buffer,
                        ..ShellOptions::pipe()
                    };
                    self.start_shell(name.to_owned(), cmd, options)?;
                    let job = self.shell.running_job_id().expect("formatter job started");
                    return Ok(Formatting::Shell(job));
                }
                Err(error) if config.config_base.is_some() => return Err(error),
                Err(error) => unavailable = Some(error),
            }
        }
        let indent = self.buffer().indentation();
        self.lsp
            .formatting(&path, indent.width, !indent.tabs)
            .map_err(|error| {
                unavailable.map_or_else(|| error.clone(), |missing| format!("{missing}. {error}"))
            })?;
        self.info("Formatting with the language server…");
        Ok(Formatting::Lsp)
    }

    pub(super) fn receive_formatting(
        &mut self,
        origin: lsp::Origin,
        positions: lsp::Positions,
        result: Result<Vec<lsp_types::TextEdit>, String>,
    ) {
        // A reply for a buffer that moved on, or that is shown saved, is not applied.
        if self.buffer().path.as_ref() == Some(&origin.path)
            && !self.showing_saved(self.active_pane())
        {
            match result {
                Ok(edits) => self.apply_format(|buffer| {
                    let text = buffer.text();
                    let offset = |position| {
                        positions
                            .offset(text, position)
                            .filter(|&offset| positions.position(text, offset) == position)
                            .ok_or("Formatter returned an invalid position")
                    };
                    edits
                        .into_iter()
                        .map(|edit| {
                            Ok((
                                offset(edit.range.start)?..offset(edit.range.end)?,
                                buffer.normalize_newlines(&edit.new_text),
                            ))
                        })
                        .collect()
                }),
                Err(error) => self.error(error),
            }
        }
        self.settle_save(Formatting::Lsp, false);
    }

    pub(super) fn apply_format(
        &mut self,
        edits: impl FnOnce(&Buffer) -> Result<Vec<(std::ops::Range<usize>, String)>, &'static str>,
    ) {
        let mut edits = match edits(self.buffer()) {
            Ok(edits) => edits,
            Err(error) => {
                self.error(error);
                return;
            }
        };
        if validate_sorted(&mut edits).is_err() {
            self.error("Formatter returned overlapping or reversed edits");
            return;
        }
        edits.retain(|(range, text)| self.buffer().text().slice(range.clone()) != text.as_str());
        if edits.is_empty() {
            self.info("Already formatted");
            return;
        }
        let limit = self.config.settings.editor.undo_limit;
        self.dismiss_completion();
        self.edit_buffer(|buffer, _| buffer.apply_format_edits(edits, limit));
        self.info("Formatted document");
    }
}

/// Line-level diff from `buffer` to `output`, as char-range edits.
pub(super) fn external_edit(
    buffer: &Buffer,
    output: &str,
) -> Vec<(std::ops::Range<usize>, String)> {
    let before = buffer.text();
    let formatted = ropey::Rope::from_str(&buffer.normalize_newlines(output));
    let before_lines: Vec<_> = before.lines().collect();
    let after_lines: Vec<_> = formatted.lines().collect();
    let ops = similar::capture_diff_slices_deadline(
        similar::Algorithm::Myers,
        &before_lines,
        &after_lines,
        Some(std::time::Instant::now() + std::time::Duration::from_millis(25)),
    );
    ops.into_iter()
        .filter(|op| op.tag() != similar::DiffTag::Equal)
        .map(|op| {
            let old = op.old_range();
            let new = op.new_range();
            (
                before.line_to_char(old.start)..before.line_to_char(old.end),
                formatted
                    .slice(formatted.line_to_char(new.start)..formatted.line_to_char(new.end))
                    .to_string(),
            )
        })
        .collect()
}
