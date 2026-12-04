//! Buffers, files, saving, diffs, and quitting.

use crate::{
    app::{App, Confirm, Item, Popup, Preview},
    buffer::TextEncoding,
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
pub(super) fn buffer_item(
    app: &App,
    index: usize,
    action: fn(&mut App, usize) -> Result<(), String>,
) -> Item {
    Item {
        label: crate::app::buffer_label(&app.documents[index]),
        detail: None,
        kind: None,
        preview: Some(Preview::Buffer(index)),
        action: Box::new(move |app: &mut App| action(app, index)),
    }
}

/// Whether any open buffer has unsaved changes.
pub(super) fn any_dirty(app: &App) -> bool {
    app.documents.iter().any(|document| document.buffer.dirty())
}

/// Asks `confirm` first when `dirty`. Otherwise runs `otherwise` now.
pub(super) fn unless_dirty(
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
pub(super) fn show_document(app: &mut App, id: Option<usize>, missing: &str) -> Result<(), String> {
    let index = id
        .and_then(|id| app.documents.iter().position(|document| document.id == id))
        .ok_or_else(|| missing.to_owned())?;
    app.switch_buffer(index, None);
    Ok(())
}
