//! Language server commands. Requests that a server cannot serve are warnings, and the
//! editor keeps running.

use super::{Def, PLAIN};
use crate::{
    app::{App, Popup, Prompt, PromptKind},
    lsp::{Jump, Lsp},
    textutil::word_range,
};

/// Sends a request for the primary cursor. `message` shows once the request is sent.
fn at_cursor(
    app: &mut App,
    message: &str,
    request: impl FnOnce(&mut Lsp, &std::path::Path, usize, &ropey::Rope) -> Result<(), String>,
) -> Result<(), String> {
    let path = app.require_path()?;
    let buffer = &app.documents[app.active_document()].buffer;
    let head = buffer.selections()[0].head;
    match request(&mut app.lsp, &path, head, buffer.text()) {
        Ok(()) => app.info(message),
        Err(error) => app.warning(error),
    }
    Ok(())
}

/// Sends a "go to" request for the primary cursor.
fn jump_at_cursor(app: &mut App, kind: Jump, message: &str) -> Result<(), String> {
    at_cursor(app, message, |lsp, path, head, text| {
        lsp.jump(kind, path, head, text)
    })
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
            let input = crate::popup::LineInput::from(buffer.text().slice(range).to_string().as_str());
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
            match app
                .lsp
                .code_actions(&path, range, buffer.text(), &diagnostics)
            {
                Ok(()) => app.info("Requesting code actions…"),
                Err(error) => app.warning(error),
            }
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
            match app.lsp.document_symbols(&path) {
                Ok(()) => app.info("Loading document symbols…"),
                Err(error) => app.warning(error),
            }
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
];
