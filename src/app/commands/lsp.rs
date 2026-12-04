//! Language server commands. Requests that a server cannot serve are warnings, and the
//! editor keeps running.

use crate::{
    app::App,
    lsp::{Jump, Lsp},
};

/// Shows `message` once a request is sent, or the reason it was not sent as a warning.
pub(super) fn report_sent(app: &mut App, sent: Result<(), String>, message: &str) {
    match sent {
        Ok(()) => app.info(message),
        Err(error) => app.warning(error),
    }
}

/// Sends a request for the primary cursor. `message` shows once the request is sent.
pub(super) fn at_cursor(
    app: &mut App,
    message: &str,
    request: impl FnOnce(&mut Lsp, &std::path::Path, usize, &ropey::Rope) -> Result<(), String>,
) -> Result<(), String> {
    let path = app.require_path()?;
    let buffer = &app.documents[app.active_document()].buffer;
    let head = buffer.selections()[0].head;
    let sent = request(&mut app.lsp, &path, head, buffer.text());
    report_sent(app, sent, message);
    Ok(())
}

/// Sends a "go to" request for the primary cursor.
pub(super) fn jump_at_cursor(app: &mut App, kind: Jump, message: &str) -> Result<(), String> {
    at_cursor(app, message, |lsp, path, head, text| {
        lsp.jump(kind, path, head, text)
    })
}

/// Moves the primary cursor to the next or previous diagnostic, wrapping around, and
/// shows its message in the notices.
pub(super) fn jump_diagnostic(app: &mut App, forward: bool) -> Result<(), String> {
    let Some(items) = app.diagnostics() else {
        app.info("No diagnostics for this buffer");
        return Ok(());
    };
    let head = app.buffer().selections()[0].head;
    let Some(index) = items.step(head, forward) else {
        return Ok(());
    };
    let all = items.as_slice();
    let diagnostic = &all[index];
    let summary = diagnostic.message.lines().next().unwrap_or_default();
    let notice = format!(
        "{}/{} {}: {summary}",
        index + 1,
        all.len(),
        diagnostic.severity.label()
    );
    let start = diagnostic.range.start;
    app.set_cursor(start);
    app.info(notice);
    Ok(())
}
