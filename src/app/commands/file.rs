//! Buffers, files, saving, diffs, and quitting.

use super::{Def, PLAIN};
use crate::{
    app::{App, Body, Confirm, Item, List, Popup, Preview},
    buffer::{Buffer, TextEncoding},
};

/// One row per encoding of the pickers. Picking a row runs `action` with that encoding.
pub(in crate::app) fn encoding_items(
    action: impl Fn(&mut App, TextEncoding) -> Result<(), String> + Clone + 'static,
) -> Vec<Item> {
    crate::buffer::encoding::choices()
        .into_iter()
        .map(|(label, encoding)| {
            let action = action.clone();
            Item {
                label: label.to_owned(),
                detail: None,
                kind: None,
                preview: None,
                action: Box::new(move |app: &mut App| action(app, encoding)),
            }
        })
        .collect()
}

/// Closes every buffer, leaving one scratch buffer. Changes must already be confirmed.
pub fn close_all_buffers(app: &mut App) -> Result<(), String> {
    while app.documents.len() > 1 {
        let last = app.documents.len() - 1;
        app.select_document(last);
        app.close_buffer()?;
    }
    app.close_buffer()
}

/// One row of a buffer list: the buffer's name and a preview of its text. Picking it runs
/// `action` with the document index.
fn buffer_item(app: &App, index: usize, action: fn(&mut App, usize) -> Result<(), String>) -> Item {
    Item {
        label: crate::app::buffer_label(&app.documents[index]),
        detail: None,
        kind: None,
        preview: Some(Preview::Buffer(index)),
        action: Box::new(move |app: &mut App| action(app, index)),
    }
}

/// Whether any open buffer has unsaved changes.
fn any_dirty(app: &App) -> bool {
    app.documents.iter().any(|document| document.buffer.dirty())
}

/// Asks `confirm` first when `dirty`. Otherwise runs `otherwise` now.
fn unless_dirty(
    app: &mut App,
    dirty: bool,
    confirm: Confirm,
    otherwise: impl FnOnce(&mut App) -> Result<(), String>,
) -> Result<(), String> {
    if dirty {
        app.popup = Some(Popup::Confirm(confirm));
        Ok(())
    } else {
        otherwise(app)
    }
}

/// Shows the document with `id`. `missing` is the error when there is none.
fn show_document(app: &mut App, id: Option<usize>, missing: &str) -> Result<(), String> {
    let index = id
        .and_then(|id| app.documents.iter().position(|document| document.id == id))
        .ok_or_else(|| missing.to_owned())?;
    app.switch_buffer(index, None);
    Ok(())
}

pub const COMMANDS: &[Def] = &[
    Def {
        // Opens the file prompt. A name that does not exist yet opens an empty buffer.
        id: "buffer:new",
        label: Some("New File…"),
        run: |app| app.explorer(false),
        ..PLAIN
    },
    Def {
        id: "buffer:scratch",
        label: Some("New Scratch Buffer"),
        run: |app| {
            let scratch = Buffer::new(None).map_err(|error| error.to_string())?;
            app.add_document(scratch);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "buffer:close_all",
        run: |app| {
            let dirty = any_dirty(app);
            unless_dirty(app, dirty, Confirm::CloseAll, close_all_buffers)
        },
        ..PLAIN
    },
    Def {
        id: "file:open",
        run: |app| app.explorer(false),
        ..PLAIN
    },
    Def {
        id: "buffer:switch",
        run: |app| {
            let items = (0..app.documents.len())
                .map(|index| {
                    buffer_item(app, index, |app, index| {
                        app.switch_buffer(index, None);
                        Ok(())
                    })
                })
                .collect();
            app.menu(List::new("Switch buffer", Body::Fixed(items)).in_corner());
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "buffer:next",
        run: |app| {
            let next = (app.active_document() + 1) % app.documents.len();
            app.switch_buffer(next, None);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "buffer:previous",
        run: |app| {
            let index = app
                .active_document()
                .checked_sub(1)
                .unwrap_or(app.documents.len() - 1);
            app.switch_buffer(index, None);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "buffer:alternate",
        label: Some("Alternate Buffer"),
        run: |app| {
            let current = app.documents[app.active_document()].id;
            let target = app.recent.iter().copied().find(|&id| id != current);
            show_document(app, target, "No other buffer was shown yet")
        },
        ..PLAIN
    },
    Def {
        id: "buffer:last_modified",
        label: Some("Last Modified Buffer"),
        run: |app| {
            let current = app.documents[app.active_document()].id;
            let target = app.modified.iter().copied().find(|&id| id != current);
            show_document(app, target, "No other buffer was modified")
        },
        ..PLAIN
    },
    Def {
        id: "buffer:close",
        run: |app| {
            if app.showing_saved(app.active_pane()) {
                return Err("Saved version is read-only".into());
            }
            let dirty = app.buffer().dirty();
            unless_dirty(app, dirty, Confirm::CloseBuffer, App::close_buffer)
        },
        ..PLAIN
    },
    Def {
        id: "buffer:reload",
        run: |app| {
            app.require_writable()?;
            app.require_path()?;
            let dirty = app.buffer().dirty();
            unless_dirty(app, dirty, Confirm::Reload, |app| {
                app.reload_buffers(Some(app.active_document()), None)
            })
        },
        ..PLAIN
    },
    Def {
        id: "buffer:reload_all",
        run: |app| {
            let dirty = app
                .documents
                .iter()
                .any(|doc| doc.buffer.path.is_some() && doc.buffer.dirty());
            unless_dirty(app, dirty, Confirm::ReloadAll, |app| {
                app.reload_buffers(None, None)
            })
        },
        ..PLAIN
    },
    Def {
        // Re-reads the file from disk, decoding it in the chosen encoding.
        id: "buffer:reopen_with_encoding",
        label: Some("Reopen With Encoding…"),
        run: |app| {
            app.require_writable()?;
            app.require_path()?;
            let items = encoding_items(App::reopen_with_encoding);
            app.menu(List::new("Reopen with encoding", Body::Fixed(items)));
            Ok(())
        },
        ..PLAIN
    },
    Def {
        // Writes the buffer in the chosen encoding. The buffer keeps it after the save.
        id: "buffer:save_with_encoding",
        label: Some("Save With Encoding…"),
        run: |app| {
            app.require_writable()?;
            app.require_path()?;
            let items = encoding_items(App::save_with_encoding);
            app.menu(List::new("Save with encoding", Body::Fixed(items)));
            Ok(())
        },
        ..PLAIN
    },
    Def {
        // Lists every language, marks the current one, and re-applies its settings, grammar
        // and language server to the buffer.
        id: "buffer:set_language",
        run: |app| {
            let current = app.documents[app.active_document()]
                .language(&app.config.languages)
                .map(|(name, _)| name.to_owned());
            let chosen = app.documents[app.active_document()].chosen_language.clone();
            let mut items = vec![Item {
                label: "Detect from file name".into(),
                detail: chosen.is_none().then(|| "current".to_owned()),
                kind: None,
                preview: None,
                action: Box::new(|app: &mut App| app.set_language(None)),
            }];
            for (name, _) in app.config.languages.rules() {
                items.push(Item {
                    label: name.to_owned(),
                    detail: (chosen.as_deref() == Some(name)
                        || (chosen.is_none() && current.as_deref() == Some(name)))
                    .then(|| "current".to_owned()),
                    kind: None,
                    preview: None,
                    action: {
                        let name = name.to_owned();
                        Box::new(move |app: &mut App| app.set_language(Some(name.clone())))
                    },
                });
            }
            app.menu(List::new("Set language", Body::Fixed(items)));
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "file:save",
        run: |app| {
            app.require_writable()?;
            if let Some(path) = app.buffer().path.clone() {
                app.save_current(path)
            } else {
                app.explorer(true)
            }
        },
        ..PLAIN
    },
    Def {
        id: "file:save_as",
        run: |app| {
            app.require_writable()?;
            app.explorer(true)
        },
        ..PLAIN
    },
    Def {
        id: "file:save_all",
        run: |app| app.save_all(),
        ..PLAIN
    },
    Def {
        id: "file:save_all_quit",
        run: |app| app.save_all_and_quit(),
        ..PLAIN
    },
    Def {
        id: "file:overwrite",
        run: |app| {
            app.require_writable()?;
            app.ask_overwrite()
        },
        ..PLAIN
    },
    Def {
        id: "diff:saved",
        run: |app| {
            app.compare_saved();
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "diff:buffer",
        run: |app| {
            let indices: Vec<_> = (0..app.documents.len())
                .filter(|&index| index != app.active_document())
                .collect();
            if indices.is_empty() {
                return Err("Open another buffer to compare".into());
            }
            let items = indices
                .into_iter()
                .map(|index| buffer_item(app, index, |app, index| app.compare_buffer(index)))
                .collect();
            app.menu(List::new("Compare with buffer", Body::Fixed(items)).in_corner());
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "app:quit",
        run: |app| {
            let dirty = any_dirty(app);
            unless_dirty(app, dirty, Confirm::Quit, |app| {
                app.quit = true;
                Ok(())
            })
        },
        ..PLAIN
    },
];
