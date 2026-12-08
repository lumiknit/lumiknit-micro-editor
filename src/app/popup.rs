//! The app's side of popups. The popup modules own their state and keys. This file opens
//! popups, fills in the parts that need app state (the finder's rows, previews, and the
//! messages), and acts on the outcomes.

use super::grep::Status;
use super::worker::{LazyWorker, Unavailable, recv_batch};
use super::{App, buffer_label, lsp, resolve_path};
use super::{commands, commands::Cmd, files};
use crate::popup::{
    Answer, Body, Confirm, Finder, GotoInput, GotoTarget, Item, List, Outcome, Popup, Preview,
    Prompt, PromptKind, Row,
    list::{LineStyles, PreviewKey, PreviewText, RowsKey, rank},
    render::{ListView, PreviewView},
};
use crate::syntax::{Highlight, Syntax};
use crossterm::event::KeyEvent;
use ropey::Rope;
use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc,
};

mod accept;
mod finder;
mod grep_poll;
mod keys;
mod menus;
mod preview;
mod view;

/// Largest preview read of a whole file from the top, in bytes.
const PREVIEW_LIMIT: usize = 32 * 1024;
/// Lines kept on each side of a preview's target line. A pane is centered on the target, so
/// this must cover half the pane's height.
const PREVIEW_CONTEXT: usize = 256;
/// Largest text kept around a target line, in bytes.
const PREVIEW_WINDOW_LIMIT: usize = 1024 * 1024;
/// Largest read to find a target line in a file, in bytes.
const PREVIEW_SCAN_LIMIT: u64 = 16 * 1024 * 1024;
/// Largest preview text that is highlighted, in bytes. A larger one is drawn plain.
const PREVIEW_HIGHLIGHT_LIMIT: usize = 256 * 1024;

/// One file read for a preview: the file and the line to read around, if any.
#[derive(Clone, PartialEq, Eq)]
struct PreviewJob {
    key: PreviewKey,
    line: Option<usize>,
}

/// File previews of the popups. Reads run on a worker thread, so a preview is not ready on
/// the frame that asks for it. `last` is the last read that finished, with the file it was
/// read from, and `pending` is the read that is queued. The app keeps this in a `RefCell`,
/// since rendering only has `&self`.
#[derive(Default)]
pub(super) struct FilePreviews {
    /// Starts the read thread on the first read. A result is the job it was read for and the
    /// text, or `None` for a binary or unreadable file.
    worker: Option<LazyWorker<PreviewJob, (PreviewJob, Option<PreviewText>)>>,
    last: Option<(PreviewKey, Option<Rc<PreviewText>>)>,
    pending: Option<PreviewJob>,
}

impl FilePreviews {
    /// The text of a file preview, without blocking. Returns the last read when it is of the
    /// same file and covers the job's line, and `None` while the read of `job` is queued.
    fn text(&mut self, job: PreviewJob) -> Option<Rc<PreviewText>> {
        if let Some((key, text)) = &self.last
            && *key == job.key
            && text.as_ref().is_none_or(|text| text.covers(job.line))
        {
            return text.clone();
        }
        if self.pending.as_ref() == Some(&job) {
            return None;
        }
        let worker = self
            .worker
            .get_or_insert_with(|| LazyWorker::new("preview", run_preview_reads));
        match worker.submit(job.clone()) {
            Ok(()) => {
                self.pending = Some(job);
                None
            }
            // No worker thread can run, so the read happens here.
            Err(Unavailable) => {
                let text = read_job(&job).map(Rc::new);
                self.last = Some((job.key, text.clone()));
                text
            }
        }
    }

    /// Takes the preview reads that finished. Returns whether one did.
    fn poll(&mut self) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        let finished: Vec<(PreviewJob, Option<PreviewText>)> = worker.results.try_iter().collect();
        if finished.is_empty() {
            return false;
        }
        for (job, text) in finished {
            if self.pending.as_ref() == Some(&job) {
                self.pending = None;
            }
            self.last = Some((job.key, text.map(Rc::new)));
        }
        true
    }

    /// Whether a file preview read is queued.
    fn pending(&self) -> bool {
        self.pending.is_some()
    }
}

/// Runs queued preview reads. Of a batch only the newest is read.
fn run_preview_reads(
    jobs: mpsc::Receiver<PreviewJob>,
    results: mpsc::Sender<(PreviewJob, Option<PreviewText>)>,
) {
    while let Some(mut batch) = recv_batch(&jobs) {
        let Some(job) = batch.pop() else {
            continue;
        };
        let text = read_job(&job);
        if crate::wake::send(&results, (job, text)).is_err() {
            break;
        }
    }
}

/// The text of a file preview job. Buffers are never read from disk.
fn read_job(job: &PreviewJob) -> Option<PreviewText> {
    match &job.key {
        PreviewKey::File { path, .. } => App::read_preview(path, job.line),
        PreviewKey::Buffer { .. } | PreviewKey::Directory { .. } => None,
    }
}

/// Splits highlights over the whole text into the runs of each line, with char ranges within
/// the line. A highlight across lines is cut at each line's end.
fn split_lines(text: &Rope, spans: &[Highlight]) -> LineStyles {
    let mut lines: LineStyles = vec![Vec::new(); text.len_lines()];
    for span in spans {
        if span.range.is_empty() || span.range.end > text.len_chars() {
            continue;
        }
        let first = text.char_to_line(span.range.start);
        let last = text.char_to_line(span.range.end - 1);
        for (line, runs) in lines.iter_mut().enumerate().take(last + 1).skip(first) {
            let line_start = text.line_to_char(line);
            let line_end = line_start + text.line(line).len_chars();
            let start = span.range.start.max(line_start);
            let end = span.range.end.min(line_end);
            if start < end {
                runs.push((start - line_start..end - line_start, span.style));
            }
        }
    }
    lines
}

/// The top of a file, up to `PREVIEW_LIMIT` bytes. Binary and non-UTF-8 files have no text.
fn read_head(path: &Path, requested: Option<usize>) -> Option<PreviewText> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(PREVIEW_LIMIT as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.contains(&0) {
        return None;
    }
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text.to_owned(),
        Err(error) if error.error_len().is_none() => {
            String::from_utf8_lossy(&bytes[..error.valid_up_to()]).into_owned()
        }
        Err(_) => return None,
    };
    Some(PreviewText::new(text, 1, requested))
}

/// The lines around source line `target` of a file: `PREVIEW_CONTEXT` lines on each side. The
/// scan reads at most `PREVIEW_SCAN_LIMIT` bytes, and the text holds at most
/// `PREVIEW_WINDOW_LIMIT` bytes. The text may stop short of `target`, which the caller checks.
/// `None` for a binary or non-UTF-8 file, or an unreadable one.
fn read_window(path: &Path, target: usize) -> Option<PreviewText> {
    use std::io::{BufRead, BufReader, Read};
    let file = std::fs::File::open(path).ok()?;
    let mut reader = BufReader::new(file.take(PREVIEW_SCAN_LIMIT));
    let first = target.saturating_sub(PREVIEW_CONTEXT).max(1);
    let last = target.saturating_add(PREVIEW_CONTEXT);
    let mut text = String::new();
    let mut number = 0;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf).ok()? == 0 {
            break;
        }
        // The scan limit cut this line short, so it is not read.
        if !buf.ends_with(b"\n") && reader.get_ref().limit() == 0 {
            break;
        }
        number += 1;
        if buf.contains(&0) {
            return None;
        }
        if number < first {
            continue;
        }
        if number > last || text.len() + buf.len() > PREVIEW_WINDOW_LIMIT {
            break;
        }
        let line = std::str::from_utf8(&buf).ok()?;
        text.push_str(line.trim_end_matches(['\n', '\r']));
        text.push('\n');
    }
    Some(PreviewText::new(text, first, Some(target)))
}

/// The text of an open buffer around `line`, or from its top when there is no line or the
/// line is past the end. The window is the same as a file's: `PREVIEW_CONTEXT` lines on each
/// side of the line.
fn buffer_preview(text: &Rope, line: Option<usize>) -> PreviewText {
    let total = text.len_lines();
    if let Some(target) = line
        .map(|line| line.max(1))
        .filter(|target| *target <= total)
    {
        let first = target.saturating_sub(PREVIEW_CONTEXT).max(1);
        let end = (target + PREVIEW_CONTEXT).min(total);
        let start = text.line_to_char(first - 1);
        let end = text.line_to_char(end).min(start + PREVIEW_WINDOW_LIMIT);
        let window = text.slice(start..end).to_string();
        return PreviewText::new(window, first, Some(target));
    }
    let end = text.len_chars().min(PREVIEW_LIMIT);
    PreviewText::new(text.slice(..end).to_string(), 1, line)
}

impl App {
    pub(super) fn menu(&mut self, list: List) {
        self.popup = Some(Popup::List(list));
    }

    /// A list of fixed choices, such as code actions.
    pub(super) fn choice(&mut self, title: &str, items: Vec<Item>) {
        self.menu(List::new(title, Body::Fixed(items)));
    }

    pub(super) fn prompt(&mut self, kind: PromptKind) {
        self.popup = Some(Popup::Prompt(Prompt::new(kind)));
    }

    pub(super) fn scroll_popup(&mut self, up: bool, steps: usize) {
        if steps == 0 || self.select_completion(up, steps) {
            return;
        }
        let len = match &self.popup {
            Some(Popup::List(list)) => self.list_rows(list).len(),
            _ => return,
        };
        if let Some(Popup::List(list)) = &mut self.popup {
            list.scroll(up, steps, len);
        }
    }
}

#[cfg(test)]
mod tests;
