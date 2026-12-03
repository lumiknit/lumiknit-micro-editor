//! Language server commands. Requests that a server cannot serve are warnings, and the
//! editor keeps running.

use super::{Def, PLAIN};
use crate::{
    app::{App, Doc, Popup, Prompt, PromptKind},
    lsp::{Jump, Lsp},
    popup::{Anchor, Dismiss},
    textutil::word_range,
};

/// Shows `message` once a request is sent, or the reason it was not sent as a warning.
fn report_sent(app: &mut App, sent: Result<(), String>, message: &str) {
    match sent {
        Ok(()) => app.info(message),
        Err(error) => app.warning(error),
    }
}

/// Sends a request for the primary cursor. `message` shows once the request is sent.
fn at_cursor(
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
fn jump_at_cursor(app: &mut App, kind: Jump, message: &str) -> Result<(), String> {
    at_cursor(app, message, |lsp, path, head, text| {
        lsp.jump(kind, path, head, text)
    })
}

/// Moves the primary cursor to the next or previous diagnostic, wrapping around, and
/// shows its message in the notices.
fn jump_diagnostic(app: &mut App, forward: bool) -> Result<(), String> {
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

pub const COMMANDS: &[Def] = &[
    Def {
        id: "lsp:goto_definition",
        run: |app| jump_at_cursor(app, Jump::Definition, "Finding definition…"),
        ..PLAIN
    },
    Def {
        id: "lsp:goto_declaration",
        run: |app| jump_at_cursor(app, Jump::Declaration, "Finding declaration…"),
        ..PLAIN
    },
    Def {
        id: "lsp:goto_type_definition",
        run: |app| jump_at_cursor(app, Jump::TypeDefinition, "Finding type definition…"),
        ..PLAIN
    },
    Def {
        id: "lsp:goto_implementation",
        run: |app| jump_at_cursor(app, Jump::Implementation, "Finding implementation…"),
        ..PLAIN
    },
    Def {
        id: "lsp:hover",
        run: |app| at_cursor(app, "Requesting hover…", Lsp::hover),
        ..PLAIN
    },
    Def {
        id: "lsp:signature_help",
        run: |app| at_cursor(app, "Requesting signature help…", Lsp::signature_help),
        ..PLAIN
    },
    Def {
        id: "lsp:next_diagnostic",
        run: |app| jump_diagnostic(app, true),
        ..PLAIN
    },
    Def {
        id: "lsp:prev_diagnostic",
        run: |app| jump_diagnostic(app, false),
        ..PLAIN
    },
    Def {
        id: "lsp:references",
        run: |app| at_cursor(app, "Finding references…", Lsp::references),
        ..PLAIN
    },
    Def {
        // Opens a prompt with the word under the cursor. Enter sends the rename.
        id: "lsp:rename",
        run: |app| {
            app.require_writable()?;
            app.require_path()?;
            let buffer = app.buffer();
            let range = word_range(buffer.text(), buffer.selections()[0].head);
            let input =
                crate::popup::LineInput::from(buffer.text().slice(range).to_string().as_str());
            app.popup = Some(Popup::Prompt(Prompt {
                kind: PromptKind::Rename,
                input,
            }));
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "lsp:code_action",
        run: |app| {
            app.require_writable()?;
            let path = app.require_path()?;
            let range = app.buffer().selections()[0].range();
            // Diagnostics that overlap the selection go to the server with the request.
            let diagnostics: Vec<_> = app
                .diagnostics()
                .map(|items| items.overlapping(range.clone()).cloned().collect())
                .unwrap_or_default();
            let buffer = &app.documents[app.active_document()].buffer;
            let sent = app
                .lsp
                .code_actions(&path, range, buffer.text(), &diagnostics);
            report_sent(app, sent, "Requesting code actions…");
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "lsp:document_symbols",
        label: Some("Document Symbols"),
        run: |app| {
            // The symbol list is the `@` palette, which the server fills in.
            app.goto_palette("@")?;
            let path = app.require_path()?;
            let sent = app.lsp.document_symbols(&path);
            report_sent(app, sent, "Loading document symbols…");
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "lsp:diagnostics",
        run: |app| {
            if let Some(items) = app.diagnostics() {
                app.diagnostics_menu(items);
            } else {
                app.info("No diagnostics for this buffer");
            }
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "lsp:restart_servers",
        run: |app| {
            app.info("Language servers restarted");
            app.restart_lsp();
            Ok(())
        },
        ..PLAIN
    },
    Def {
        // Session only: the next start reads the config again.
        id: "lsp:toggle",
        run: |app| app.toggle_lsp(),
        ..PLAIN
    },
    Def {
        id: "lsp:status",
        label: Some("LSP Status"),
        run: |app| {
            let document = &app.documents[app.active_document()];
            let path = document.buffer.path.as_deref();
            let language = document.language(&app.config.languages);
            let name = language.map(|(name, _)| name);
            let config = language.and_then(|(_, rule)| rule.lsp.as_ref());
            let enabled = name
                .zip(config)
                .is_some_and(|(name, config)| app.lsp_enabled(name, config));
            let text = app.lsp.status_report(path, name, config, enabled);
            app.popup = Some(Popup::Doc(Doc {
                title: "LSP Status",
                text,
                anchor: Anchor::Corner,
                markdown: false,
                dismiss: Dismiss::Enter,
            }));
            Ok(())
        },
        ..PLAIN
    },
];
