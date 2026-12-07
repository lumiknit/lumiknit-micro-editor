//! Every built-in command: its [`Cmd`] variant and its [`Def`]. The variant order is the
//! palette order, and each variant's discriminant is its index in `DEFS`.

use super::{Def, PLAIN, edit, file, lsp};
use crate::{
    app::{
        App, Body, Confirm, Doc, Item, List, Popup, Prompt, PromptKind, ShellOptions,
        objects::CharInput, shell::LastPart,
    },
    buffer::{Buffer, Direction, Selection},
    layout::LineNumbers,
    lsp::{Jump, Lsp},
    pane::Split,
    popup::{
        Anchor, Dismiss,
        input::{HALF_PAGE_ROWS, InputAction, Motion, PAGE_ROWS, TextAction},
    },
    textutil::word_range,
};

/// Declares the command enum, `Cmd::ALL`, and `DEFS` from one list, so they cannot drift.
/// Each variant is spelled out by hand, and `DEFS[variant as usize]` is its `Def`.
macro_rules! commands {
    ($( $variant:ident => $def:expr, )*) => {
        /// A built-in command. The discriminant is the index into `DEFS`.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        #[repr(u16)]
        pub enum Cmd {
            $( $variant, )*
        }

        impl Cmd {
            /// Every command, in table order.
            pub const ALL: &'static [Cmd] = &[$( Cmd::$variant, )*];
        }

        /// Definitions, indexed by `Cmd as usize`. Same order as the enum.
        pub(super) static DEFS: &[Def] = &[$( $def, )*];
    };
}

commands! {
    // file.rs: buffers, files, saving, diffs, quitting.
    BufferNew => Def {
        // Opens the file prompt. A name that does not exist yet opens an empty buffer.
        id: "buffer:new",
        label: Some("New File…"),
        run: |app| app.explorer(false),
        ..PLAIN
    },
    BufferScratch => Def {
        id: "buffer:scratch",
        label: Some("New Scratch Buffer"),
        run: |app| {
            let scratch = Buffer::new(None).map_err(|error| error.to_string())?;
            app.add_document(scratch);
            Ok(())
        },
        ..PLAIN
    },
    BufferCloseAll => Def {
        id: "buffer:close_all",
        run: |app| {
            let dirty = file::any_dirty(app);
            file::unless_dirty(app, dirty, Confirm::CloseAll, file::close_all_buffers)
        },
        ..PLAIN
    },
    FileOpen => Def {
        id: "file:open",
        run: |app| app.explorer(false),
        ..PLAIN
    },
    BufferSwitch => Def {
        id: "buffer:switch",
        run: |app| {
            let items = (0..app.documents.len())
                .map(|index| {
                    file::buffer_item(app, index, |app, index| {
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
    BufferNext => Def {
        id: "buffer:next",
        run: |app| {
            let next = (app.active_document() + 1) % app.documents.len();
            app.switch_buffer(next, None);
            Ok(())
        },
        ..PLAIN
    },
    BufferPrevious => Def {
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
    BufferAlternate => Def {
        id: "buffer:alternate",
        label: Some("Alternate Buffer"),
        run: |app| {
            let current = app.documents[app.active_document()].id;
            let target = app.recent.iter().copied().find(|&id| id != current);
            file::show_document(app, target, "No other buffer was shown yet")
        },
        ..PLAIN
    },
    BufferLastModified => Def {
        id: "buffer:last_modified",
        label: Some("Last Modified Buffer"),
        run: |app| {
            let current = app.documents[app.active_document()].id;
            let target = app.modified.iter().copied().find(|&id| id != current);
            file::show_document(app, target, "No other buffer was modified")
        },
        ..PLAIN
    },
    BufferClose => Def {
        id: "buffer:close",
        run: |app| {
            if app.showing_saved(app.active_pane()) {
                return Err("Saved version is read-only".into());
            }
            let dirty = app.buffer().dirty();
            file::unless_dirty(app, dirty, Confirm::CloseBuffer, App::close_buffer)
        },
        ..PLAIN
    },
    BufferReload => Def {
        id: "buffer:reload",
        run: |app| {
            app.require_writable()?;
            app.require_path()?;
            let dirty = app.buffer().dirty();
            file::unless_dirty(app, dirty, Confirm::Reload, |app| {
                app.reload_buffers(Some(app.active_document()), None)
            })
        },
        ..PLAIN
    },
    BufferReloadAll => Def {
        id: "buffer:reload_all",
        run: |app| {
            let dirty = app
                .documents
                .iter()
                .any(|doc| doc.buffer.path.is_some() && doc.buffer.dirty());
            file::unless_dirty(app, dirty, Confirm::ReloadAll, |app| {
                app.reload_buffers(None, None)
            })
        },
        ..PLAIN
    },
    BufferReopenWithEncoding => Def {
        // Re-reads the file from disk, decoding it in the chosen encoding.
        id: "buffer:reopen_with_encoding",
        label: Some("Reopen With Encoding…"),
        run: |app| {
            app.require_writable()?;
            app.require_path()?;
            let items = file::encoding_items(App::reopen_with_encoding);
            app.menu(List::new("Reopen with encoding", Body::Fixed(items)));
            Ok(())
        },
        ..PLAIN
    },
    BufferSaveWithEncoding => Def {
        // Writes the buffer in the chosen encoding. The buffer keeps it after the save.
        id: "buffer:save_with_encoding",
        label: Some("Save With Encoding…"),
        run: |app| {
            app.require_writable()?;
            app.require_path()?;
            let items = file::encoding_items(App::save_with_encoding);
            app.menu(List::new("Save with encoding", Body::Fixed(items)));
            Ok(())
        },
        ..PLAIN
    },
    BufferSetLanguage => Def {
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
    FileSave => Def {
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
    FileSaveAs => Def {
        id: "file:save_as",
        run: |app| {
            app.require_writable()?;
            app.explorer(true)
        },
        ..PLAIN
    },
    FileSaveAll => Def {
        id: "file:save_all",
        run: |app| app.save_all(),
        ..PLAIN
    },
    FileSaveRaw => Def {
        id: "file:save_raw",
        label: Some("Raw Save"),
        run: |app| {
            app.require_writable()?;
            app.save_raw()
        },
        ..PLAIN
    },
    FileSaveAllQuit => Def {
        id: "file:save_all_quit",
        run: |app| app.save_all_and_quit(),
        ..PLAIN
    },
    FileOverwrite => Def {
        id: "file:overwrite",
        run: |app| {
            app.require_writable()?;
            app.ask_overwrite()
        },
        ..PLAIN
    },
    DiffSaved => Def {
        id: "diff:saved",
        run: |app| {
            app.compare_saved();
            Ok(())
        },
        ..PLAIN
    },
    DiffBuffer => Def {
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
                .map(|index| {
                    file::buffer_item(app, index, |app, index| app.compare_buffer(index))
                })
                .collect();
            app.menu(List::new("Compare with buffer", Body::Fixed(items)).in_corner());
            Ok(())
        },
        ..PLAIN
    },
    AppQuit => Def {
        id: "app:quit",
        run: |app| {
            let dirty = file::any_dirty(app);
            file::unless_dirty(app, dirty, Confirm::Quit, |app| {
                app.quit = true;
                Ok(())
            })
        },
        ..PLAIN
    },

    // edit.rs: text editing, indentation, selections, surround, completion.
    EditUndo => Def {
        id: "edit:undo",
        input: Some(InputAction::Text(TextAction::Undo)),
        run: |app| {
            app.edit_buffer(|buffer, _| buffer.history(false));
            Ok(())
        },
        ..PLAIN
    },
    EditRedo => Def {
        id: "edit:redo",
        input: Some(InputAction::Text(TextAction::Redo)),
        run: |app| {
            app.edit_buffer(|buffer, _| buffer.history(true));
            Ok(())
        },
        ..PLAIN
    },
    EditCopy => Def {
        id: "edit:copy",
        input: Some(InputAction::Text(TextAction::Copy)),
        run: |app| edit::copy_or_cut(app, false),
        behavior: [Some("Copy cursor lines"), Some("Copy selected ranges")],
        ..PLAIN
    },
    EditCopyPos => Def {
        id: "edit:copy_pos",
        run: edit::copy_pos,
        behavior: [Some("Copy cursor position"), Some("Copy selection range")],
        ..PLAIN
    },
    EditCopyLinum => Def {
        id: "edit:copy_linum",
        run: edit::copy_linum,
        behavior: [Some("Copy cursor line"), Some("Copy selected lines")],
        ..PLAIN
    },
    EditCut => Def {
        id: "edit:cut",
        input: Some(InputAction::Text(TextAction::Cut)),
        run: |app| edit::copy_or_cut(app, true),
        behavior: [Some("Cut cursor lines"), Some("Cut selected ranges")],
        ..PLAIN
    },
    EditPaste => Def {
        id: "edit:paste",
        input: Some(InputAction::Text(TextAction::Paste)),
        run: |app| {
            if let Some(text) = app.clipboard.get() {
                app.insert_text(&text);
            }
            Ok(())
        },
        ..PLAIN
    },
    EditBackspace => Def {
        id: "edit:backspace",
        input: Some(InputAction::Text(TextAction::Backspace)),
        run: |app| edit::edit_limited(app, |buffer, limit| buffer.delete(true, limit)),
        behavior: [None, Some("Delete selected ranges")],
        ..PLAIN
    },
    EditDelete => Def {
        id: "edit:delete",
        input: Some(InputAction::Text(TextAction::Delete)),
        run: |app| edit::edit_limited(app, |buffer, limit| buffer.delete(false, limit)),
        behavior: [None, Some("Delete selected ranges")],
        ..PLAIN
    },
    EditNewline => Def {
        id: "edit:newline",
        run: |app| {
            let limit = app.config.settings.editor.undo_limit;
            app.edit_buffer(|buffer, syntax| {
                buffer.enter(limit, |text, position| {
                    syntax.is_none_or(|syntax| syntax.is_code_at(text, position))
                })
            });
            Ok(())
        },
        ..PLAIN
    },
    EditTab => Def {
        id: "edit:tab",
        run: |app| edit::edit_limited(app, |buffer, limit| buffer.tab(limit)),
        ..PLAIN
    },
    EditIndentLines => Def {
        id: "edit:indent_lines",
        run: |app| edit::edit_limited(app, |buffer, limit| buffer.indent_lines(false, limit)),
        ..PLAIN
    },
    EditUnindentLines => Def {
        id: "edit:unindent_lines",
        run: |app| edit::edit_limited(app, |buffer, limit| buffer.indent_lines(true, limit)),
        ..PLAIN
    },
    SelectInside => Def {
        id: "select:inside",
        run: |app| {
            app.start_object(false);
            Ok(())
        },
        ..PLAIN
    },
    SelectAround => Def {
        id: "select:around",
        run: |app| {
            app.start_object(true);
            Ok(())
        },
        ..PLAIN
    },
    SurroundAdd => Def {
        id: "surround:add",
        run: |app| {
            app.require_writable()?;
            app.start_surround(CharInput::SurroundAdd);
            Ok(())
        },
        ..PLAIN
    },
    SurroundReplace => Def {
        id: "surround:replace",
        run: |app| {
            app.require_writable()?;
            app.start_surround(CharInput::SurroundFrom);
            Ok(())
        },
        ..PLAIN
    },
    SurroundDelete => Def {
        id: "surround:delete",
        run: |app| {
            app.require_writable()?;
            app.start_surround(CharInput::SurroundDelete);
            Ok(())
        },
        ..PLAIN
    },
    BufferIndentStyle => Def {
        id: "buffer:indent_style",
        run: |app| {
            let items = edit::indent_items(app, edit::set_indent_style);
            app.choice("Indent style", items);
            Ok(())
        },
        ..PLAIN
    },
    EditReindent => Def {
        id: "edit:reindent",
        run: |app| {
            app.require_writable()?;
            let items = edit::indent_items(app, edit::reindent);
            app.choice("Reindent to", items);
            Ok(())
        },
        ..PLAIN
    },
    EditShowIndentation => Def {
        id: "edit:show_indentation",
        run: |app| {
            app.popup = Some(Popup::Doc(Doc {
                title: "Indentation",
                text: app.buffer().indentation().label(),
                anchor: Anchor::Corner,
                markdown: false,
                dismiss: Dismiss::Enter,
            }));
            Ok(())
        },
        ..PLAIN
    },
    EditAddCursorUp => Def {
        id: "edit:add_cursor_up",
        run: |app| {
            app.buffer_mut().add_cursor(Direction::Up);
            app.focus_cursor();
            Ok(())
        },
        ..PLAIN
    },
    EditAddCursorDown => Def {
        id: "edit:add_cursor_down",
        run: |app| {
            app.buffer_mut().add_cursor(Direction::Down);
            app.focus_cursor();
            Ok(())
        },
        ..PLAIN
    },
    EditSingleCursor => Def {
        id: "edit:single_cursor",
        run: |app| {
            let head = app.buffer().selections()[0].head;
            app.buffer_mut()
                .set_selections(vec![Selection::cursor(head)]);
            app.focus_cursor();
            // Esc in normal editing dismisses every notice, not just the newest.
            app.clear_notices();
            Ok(())
        },
        ..PLAIN
    },
    EditSelectAll => Def {
        id: "edit:select_all",
        input: Some(InputAction::Text(TextAction::SelectAll)),
        run: |app| {
            let end = app.buffer().text().len_chars();
            app.buffer_mut().set_selections(vec![Selection {
                anchor: 0,
                head: end,
            }]);
            app.focus_cursor();
            Ok(())
        },
        ..PLAIN
    },
    EditComplete => Def {
        id: "edit:complete",
        run: |app| {
            app.show_completion(None);
            Ok(())
        },
        ..PLAIN
    },
    EditCompleteOrAccept => Def {
        // Accepts the open completion, or opens one when none is showing.
        id: "edit:complete_or_accept",
        run: |app| {
            if app.completing() {
                app.finish_completion(false);
            } else {
                app.show_completion(None);
            }
            Ok(())
        },
        ..PLAIN
    },
    EditFormat => Def {
        id: "edit:format",
        run: |app| {
            app.require_writable()?;
            app.format_document()
        },
        ..PLAIN
    },
    EditToggleComment => Def {
        id: "edit:toggle_comment",
        run: |app| {
            app.require_writable()?;
            let (line, block) = app.buffer().comment_tokens();
            if line.is_none() && block.is_none() {
                return Err("No comment token for this language".into());
            }
            edit::edit_limited(app, |buffer, limit| buffer.toggle_comment(limit))
        },
        behavior: [
            Some("Toggle line comments"),
            Some("Toggle comments on selected lines"),
        ],
        ..PLAIN
    },
    EditDeleteWordForward => Def {
        id: "edit:delete_word_forward",
        input: Some(InputAction::Text(TextAction::DeleteWordForward)),
        run: |app| {
            edit::edit_limited(app, |buffer, limit| {
                buffer.delete_to(Direction::WordRight, limit)
            })
        },
        ..PLAIN
    },
    EditDeleteWordBackward => Def {
        id: "edit:delete_word_backward",
        input: Some(InputAction::Text(TextAction::DeleteWordBackward)),
        run: |app| {
            edit::edit_limited(app, |buffer, limit| {
                buffer.delete_to(Direction::WordLeft, limit)
            })
        },
        ..PLAIN
    },
    EditCutToLineEnd => Def {
        id: "edit:cut_to_line_end",
        input: Some(InputAction::Text(TextAction::CutToEnd)),
        run: |app| {
            app.require_writable()?;
            let text = app.buffer().text_to_line_end();
            app.clipboard.set(text);
            edit::edit_limited(app, |buffer, limit| {
                buffer.delete_to(Direction::LineEnd, limit)
            })
        },
        ..PLAIN
    },
    EditMoveLinesUp => Def {
        id: "edit:move_lines_up",
        run: |app| edit::edit_limited(app, |buffer, limit| buffer.move_lines(false, limit)),
        ..PLAIN
    },
    EditMoveLinesDown => Def {
        id: "edit:move_lines_down",
        run: |app| edit::edit_limited(app, |buffer, limit| buffer.move_lines(true, limit)),
        ..PLAIN
    },
    EditCopyLinesUp => Def {
        id: "edit:copy_lines_up",
        label: Some("Copy Lines Up"),
        run: |app| edit::edit_limited(app, |buffer, limit| buffer.copy_lines(true, limit)),
        ..PLAIN
    },
    EditCopyLinesDown => Def {
        id: "edit:copy_lines_down",
        label: Some("Copy Lines Down"),
        run: |app| edit::edit_limited(app, |buffer, limit| buffer.copy_lines(false, limit)),
        ..PLAIN
    },
    EditJoinBelow => Def {
        id: "edit:join_below",
        run: |app| edit::edit_limited(app, |buffer, limit| buffer.join_lines(false, limit)),
        ..PLAIN
    },
    EditJoinAbove => Def {
        id: "edit:join_above",
        run: |app| edit::edit_limited(app, |buffer, limit| buffer.join_lines(true, limit)),
        ..PLAIN
    },
    EditSelectAllOccurrences => Def {
        id: "edit:select_all_occurrences",
        label: Some("Select All Occurrences"),
        run: |app| {
            if !app.buffer_mut().select_all_occurrences() {
                return Err("No word or selection to select".into());
            }
            app.focus_cursor();
            Ok(())
        },
        ..PLAIN
    },
    EditSelectNextOccurrence => Def {
        // First press selects the word under the cursor. Later presses add the next match.
        id: "edit:select_next_occurrence",
        run: |app| {
            if !app.buffer_mut().select_next_occurrence() {
                return Err("No word or further occurrence to select".into());
            }
            app.focus_cursor();
            Ok(())
        },
        ..PLAIN
    },

    // nav.rs: jumps, goto prompts, palettes, syntax selection.
    NavJumpBack => Def {
        id: "nav:jump_back",
        run: |app| app.traverse_history(false),
        ..PLAIN
    },
    NavJumpForward => Def {
        id: "nav:jump_forward",
        run: |app| app.traverse_history(true),
        ..PLAIN
    },
    NavGotoLine => Def {
        id: "nav:goto_line",
        label: Some("Go to Line…"),
        run: |app| {
            app.prompt(PromptKind::GotoLine);
            Ok(())
        },
        ..PLAIN
    },
    NavGotoColumn => Def {
        id: "nav:goto_column",
        label: Some("Go to Column…"),
        run: |app| {
            app.prompt(PromptKind::GotoColumn);
            Ok(())
        },
        ..PLAIN
    },
    NavNextChange => Def {
        id: "nav:next_change",
        label: Some("Go to Next Change"),
        run: |app| app.goto_change(true),
        ..PLAIN
    },
    NavPrevChange => Def {
        id: "nav:prev_change",
        label: Some("Go to Previous Change"),
        run: |app| app.goto_change(false),
        ..PLAIN
    },
    NavOpenUnderCursor => Def {
        id: "nav:open_under_cursor",
        label: Some("Open Path or URL Under Cursor"),
        run: |app| app.open_under_cursor(),
        ..PLAIN
    },
    NavLastChange => Def {
        id: "nav:last_change",
        label: Some("Go to Last Change"),
        run: |app| app.goto_last_change(),
        ..PLAIN
    },
    NavGotoPalette => Def {
        id: "nav:goto_palette",
        label: Some("Go to File or Buffer…"),
        run: |app| app.goto_palette(""),
        ..PLAIN
    },
    AppPalette => Def {
        id: "app:palette",
        label: Some("Command Palette"),
        run: |app| app.goto_palette(">"),
        ..PLAIN
    },
    NavLiveGrep => Def {
        id: "nav:live_grep",
        label: Some("Live Grep"),
        run: |app| app.goto_palette("/"),
        ..PLAIN
    },
    TsSmartExpand => Def {
        id: "ts:smart_expand",
        label: Some("Expand Syntax Selection"),
        run: |app| app.smart_expand(),
        ..PLAIN
    },
    TsSmartShrink => Def {
        id: "ts:smart_shrink",
        label: Some("Shrink Syntax Selection"),
        run: |app| app.smart_shrink(),
        ..PLAIN
    },
    NavMatchingBracket => Def {
        id: "nav:matching_bracket",
        run: |app| app.goto_matching_bracket(),
        ..PLAIN
    },
    EditSelectLine => Def {
        id: "edit:select_line",
        run: |app| app.select_line(),
        input: Some(InputAction::Text(TextAction::SelectAll)),
        ..PLAIN
    },

    // Cursor motions. Each has a `nav:` twin that moves the cursor and an `edit:select_`
    // twin that extends the selection. Paging motions have the same pair.
    NavLeft => Def {
        id: "nav:left",
        run: |app| app.move_by(Direction::Left, false),
        input: Some(InputAction::move_cursor(Motion::Left)),
        ..PLAIN
    },
    NavRight => Def {
        id: "nav:right",
        run: |app| app.move_by(Direction::Right, false),
        input: Some(InputAction::move_cursor(Motion::Right)),
        ..PLAIN
    },
    NavUp => Def {
        id: "nav:up",
        run: |app| app.move_by(Direction::Up, false),
        input: Some(InputAction::Rows(-1)),
        ..PLAIN
    },
    NavDown => Def {
        id: "nav:down",
        run: |app| app.move_by(Direction::Down, false),
        input: Some(InputAction::Rows(1)),
        ..PLAIN
    },
    NavLineStart => Def {
        id: "nav:line_start",
        run: |app| app.move_by(Direction::LineStart, false),
        input: Some(InputAction::move_cursor(Motion::LineStart)),
        ..PLAIN
    },
    NavSmartLineStart => Def {
        id: "nav:smart_line_start",
        run: |app| app.move_by(Direction::SmartLineStart, false),
        input: Some(InputAction::move_cursor(Motion::SmartStart)),
        ..PLAIN
    },
    NavLineEnd => Def {
        id: "nav:line_end",
        run: |app| app.move_by(Direction::LineEnd, false),
        input: Some(InputAction::move_cursor(Motion::LineEnd)),
        ..PLAIN
    },
    NavBufferStart => Def {
        id: "nav:buffer_start",
        run: |app| app.move_by(Direction::Start, false),
        input: Some(InputAction::move_cursor(Motion::LineStart)),
        ..PLAIN
    },
    NavBufferEnd => Def {
        id: "nav:buffer_end",
        run: |app| app.move_by(Direction::End, false),
        input: Some(InputAction::move_cursor(Motion::LineEnd)),
        ..PLAIN
    },
    NavWordLeft => Def {
        id: "nav:word_left",
        run: |app| app.move_by(Direction::WordLeft, false),
        input: Some(InputAction::move_cursor(Motion::WordLeft)),
        ..PLAIN
    },
    NavWordRight => Def {
        id: "nav:word_right",
        run: |app| app.move_by(Direction::WordRight, false),
        input: Some(InputAction::move_cursor(Motion::WordRight)),
        ..PLAIN
    },
    NavSubwordLeft => Def {
        id: "nav:subword_left",
        run: |app| app.move_by(Direction::SubwordLeft, false),
        input: Some(InputAction::move_cursor(Motion::SubwordLeft)),
        ..PLAIN
    },
    NavSubwordRight => Def {
        id: "nav:subword_right",
        run: |app| app.move_by(Direction::SubwordRight, false),
        input: Some(InputAction::move_cursor(Motion::SubwordRight)),
        ..PLAIN
    },
    NavPageUp => Def {
        id: "nav:page_up",
        run: |app| app.move_page(false, false, false),
        input: Some(InputAction::Rows(-PAGE_ROWS)),
        ..PLAIN
    },
    NavPageDown => Def {
        id: "nav:page_down",
        run: |app| app.move_page(true, false, false),
        input: Some(InputAction::Rows(PAGE_ROWS)),
        ..PLAIN
    },
    NavHalfPageUp => Def {
        id: "nav:half_page_up",
        run: |app| app.move_page(false, true, false),
        input: Some(InputAction::Rows(-HALF_PAGE_ROWS)),
        ..PLAIN
    },
    NavHalfPageDown => Def {
        id: "nav:half_page_down",
        run: |app| app.move_page(true, true, false),
        input: Some(InputAction::Rows(HALF_PAGE_ROWS)),
        ..PLAIN
    },
    EditSelectLeft => Def {
        id: "edit:select_left",
        run: |app| app.move_by(Direction::Left, true),
        input: Some(InputAction::move_cursor(Motion::Left).selecting()),
        ..PLAIN
    },
    EditSelectRight => Def {
        id: "edit:select_right",
        run: |app| app.move_by(Direction::Right, true),
        input: Some(InputAction::move_cursor(Motion::Right).selecting()),
        ..PLAIN
    },
    EditSelectUp => Def {
        id: "edit:select_up",
        run: |app| app.move_by(Direction::Up, true),
        input: Some(InputAction::Rows(-1).selecting()),
        ..PLAIN
    },
    EditSelectDown => Def {
        id: "edit:select_down",
        run: |app| app.move_by(Direction::Down, true),
        input: Some(InputAction::Rows(1).selecting()),
        ..PLAIN
    },
    EditSelectLineStart => Def {
        id: "edit:select_line_start",
        run: |app| app.move_by(Direction::LineStart, true),
        input: Some(InputAction::move_cursor(Motion::LineStart).selecting()),
        ..PLAIN
    },
    EditSelectSmartLineStart => Def {
        id: "edit:select_smart_line_start",
        run: |app| app.move_by(Direction::SmartLineStart, true),
        input: Some(InputAction::move_cursor(Motion::SmartStart).selecting()),
        ..PLAIN
    },
    EditSelectLineEnd => Def {
        id: "edit:select_line_end",
        run: |app| app.move_by(Direction::LineEnd, true),
        input: Some(InputAction::move_cursor(Motion::LineEnd).selecting()),
        ..PLAIN
    },
    EditSelectBufferStart => Def {
        id: "edit:select_buffer_start",
        run: |app| app.move_by(Direction::Start, true),
        input: Some(InputAction::move_cursor(Motion::LineStart).selecting()),
        ..PLAIN
    },
    EditSelectBufferEnd => Def {
        id: "edit:select_buffer_end",
        run: |app| app.move_by(Direction::End, true),
        input: Some(InputAction::move_cursor(Motion::LineEnd).selecting()),
        ..PLAIN
    },
    EditSelectWordLeft => Def {
        id: "edit:select_word_left",
        run: |app| app.move_by(Direction::WordLeft, true),
        input: Some(InputAction::move_cursor(Motion::WordLeft).selecting()),
        ..PLAIN
    },
    EditSelectWordRight => Def {
        id: "edit:select_word_right",
        run: |app| app.move_by(Direction::WordRight, true),
        input: Some(InputAction::move_cursor(Motion::WordRight).selecting()),
        ..PLAIN
    },
    EditSelectSubwordLeft => Def {
        id: "edit:select_subword_left",
        run: |app| app.move_by(Direction::SubwordLeft, true),
        input: Some(InputAction::move_cursor(Motion::SubwordLeft).selecting()),
        ..PLAIN
    },
    EditSelectSubwordRight => Def {
        id: "edit:select_subword_right",
        run: |app| app.move_by(Direction::SubwordRight, true),
        input: Some(InputAction::move_cursor(Motion::SubwordRight).selecting()),
        ..PLAIN
    },
    EditSelectPageUp => Def {
        id: "edit:select_page_up",
        run: |app| app.move_page(false, false, true),
        input: Some(InputAction::Rows(-PAGE_ROWS)),
        ..PLAIN
    },
    EditSelectPageDown => Def {
        id: "edit:select_page_down",
        run: |app| app.move_page(true, false, true),
        input: Some(InputAction::Rows(PAGE_ROWS)),
        ..PLAIN
    },
    EditSelectHalfPageUp => Def {
        id: "edit:select_half_page_up",
        run: |app| app.move_page(false, true, true),
        input: Some(InputAction::Rows(-HALF_PAGE_ROWS)),
        ..PLAIN
    },
    EditSelectHalfPageDown => Def {
        id: "edit:select_half_page_down",
        run: |app| app.move_page(true, true, true),
        input: Some(InputAction::Rows(HALF_PAGE_ROWS)),
        ..PLAIN
    },

    // search.rs: buffer search and replace.
    SearchRegex => Def {
        id: "search:regex",
        run: |app| {
            let mut search = crate::search::Search::new(app.buffer());
            // The search bar's hint names the key that marks matches, as the keymap has it.
            if let Some(key) = app.shortcut(Cmd::EditSelectNextOccurrence, false) {
                search.mark_key = key.to_owned();
            }
            app.search = Some(search);
            Ok(())
        },
        behavior: [
            Some("Search the buffer with a regex"),
            Some("Search the selected ranges with a regex"),
        ],
        ..PLAIN
    },
    SearchReplace => Def {
        id: "search:replace",
        run: |app| {
            app.require_writable()?;
            app.prompt(PromptKind::Replace);
            Ok(())
        },
        ..PLAIN
    },

    // Shell commands: run, pipe the selection through a command, show the last output.
    ShellRun => Def {
        id: "shell:run",
        run: |app| {
            app.shell_prompt(ShellOptions::run());
            Ok(())
        },
        ..PLAIN
    },
    ShellRunSelection => Def {
        id: "shell:run_selection",
        label: Some("Run Selection as Shell Script"),
        run: |app| {
            app.start_shell(
                "Run selection".into(),
                "sh".into(),
                ShellOptions::run_selection(),
            )
        },
        ..PLAIN
    },
    ShellPipe => Def {
        id: "shell:pipe",
        run: |app| {
            app.shell_prompt(ShellOptions::pipe());
            Ok(())
        },
        ..PLAIN
    },
    ShellPipeAppend => Def {
        id: "shell:pipe_append",
        run: |app| {
            app.shell_prompt(ShellOptions::pipe_append());
            Ok(())
        },
        ..PLAIN
    },
    ShellLastStdout => Def {
        id: "shell:last_stdout",
        run: |app| app.show_shell_output(LastPart::Stdout),
        ..PLAIN
    },
    ShellLastStderr => Def {
        id: "shell:last_stderr",
        run: |app| app.show_shell_output(LastPart::Stderr),
        ..PLAIN
    },
    ShellLastExit => Def {
        id: "shell:last_exit",
        run: |app| app.show_shell_output(LastPart::Exit),
        ..PLAIN
    },

    // Panes, view settings, git, and notifications.
    PaneSplitSideBySide => Def {
        id: "pane:split_side_by_side",
        run: |app| {
            app.set_split(Split::SideBySide);
            Ok(())
        },
        ..PLAIN
    },
    PaneSplitStacked => Def {
        id: "pane:split_stacked",
        run: |app| {
            app.set_split(Split::Stacked);
            Ok(())
        },
        ..PLAIN
    },
    PaneFocusOther => Def {
        id: "pane:focus_other",
        run: |app| {
            app.focus_pane(1 - app.active_pane());
            Ok(())
        },
        ..PLAIN
    },
    PaneClose => Def {
        id: "pane:close",
        run: |app| app.close_pane(),
        ..PLAIN
    },
    ViewRedraw => Def {
        id: "view:redraw",
        run: |app| {
            app.redraw = true;
            Ok(())
        },
        ..PLAIN
    },
    GitRefresh => Def {
        id: "git:refresh",
        run: |app| {
            if !app.config.settings.git.enabled {
                return Err("Git gutter is disabled".into());
            }
            for index in 0..app.documents.len() {
                app.refresh_git(index);
            }
            Ok(())
        },
        ..PLAIN
    },
    ViewFocusCursor => Def {
        id: "view:focus_cursor",
        run: |app| {
            app.focus_cursor();
            Ok(())
        },
        ..PLAIN
    },
    ViewToggleWrap => Def {
        id: "view:toggle_wrap",
        run: |app| {
            app.config.settings.view.wrap = !app.config.settings.view.wrap;
            if app.panes.comparison.is_some() {
                app.info("Wrap setting updated for regular panes. Diff uses one row per line.");
            }
            Ok(())
        },
        ..PLAIN
    },
    ViewCycleLineNumbers => Def {
        id: "view:cycle_line_numbers",
        run: |app| {
            let numbers = &mut app.config.settings.view.line_numbers;
            *numbers = match *numbers {
                LineNumbers::Absolute => LineNumbers::Relative,
                LineNumbers::Relative => LineNumbers::Off,
                LineNumbers::Off => LineNumbers::Absolute,
            };
            Ok(())
        },
        ..PLAIN
    },
    ViewToggleNotifications => Def {
        id: "view:toggle_notifications",
        run: |app| {
            app.toggle_notices();
            Ok(())
        },
        ..PLAIN
    },
    ViewClearNotifications => Def {
        id: "view:clear_notifications",
        run: |app| {
            app.clear_notices();
            Ok(())
        },
        ..PLAIN
    },

    // lsp.rs: language server requests. Requests a server cannot serve are warnings.
    LspGotoDefinition => Def {
        id: "lsp:goto_definition",
        run: |app| lsp::jump_at_cursor(app, Jump::Definition, "Finding definition…"),
        ..PLAIN
    },
    LspGotoDeclaration => Def {
        id: "lsp:goto_declaration",
        run: |app| lsp::jump_at_cursor(app, Jump::Declaration, "Finding declaration…"),
        ..PLAIN
    },
    LspGotoTypeDefinition => Def {
        id: "lsp:goto_type_definition",
        run: |app| lsp::jump_at_cursor(app, Jump::TypeDefinition, "Finding type definition…"),
        ..PLAIN
    },
    LspGotoImplementation => Def {
        id: "lsp:goto_implementation",
        run: |app| lsp::jump_at_cursor(app, Jump::Implementation, "Finding implementation…"),
        ..PLAIN
    },
    LspHover => Def {
        id: "lsp:hover",
        run: |app| lsp::at_cursor(app, "Requesting hover…", Lsp::hover),
        ..PLAIN
    },
    LspSignatureHelp => Def {
        id: "lsp:signature_help",
        run: |app| lsp::at_cursor(app, "Requesting signature help…", Lsp::signature_help),
        ..PLAIN
    },
    LspNextDiagnostic => Def {
        id: "lsp:next_diagnostic",
        run: |app| lsp::jump_diagnostic(app, true),
        ..PLAIN
    },
    LspPrevDiagnostic => Def {
        id: "lsp:prev_diagnostic",
        run: |app| lsp::jump_diagnostic(app, false),
        ..PLAIN
    },
    LspReferences => Def {
        id: "lsp:references",
        run: |app| lsp::at_cursor(app, "Finding references…", Lsp::references),
        ..PLAIN
    },
    LspRename => Def {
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
    LspCodeAction => Def {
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
            lsp::report_sent(app, sent, "Requesting code actions…");
            Ok(())
        },
        ..PLAIN
    },
    LspDocumentSymbols => Def {
        id: "lsp:document_symbols",
        label: Some("Document Symbols"),
        run: |app| {
            // The symbol list is the `@` palette, which the server fills in.
            app.goto_palette("@")?;
            let path = app.require_path()?;
            let sent = app.lsp.document_symbols(&path);
            lsp::report_sent(app, sent, "Loading document symbols…");
            Ok(())
        },
        ..PLAIN
    },
    LspDiagnostics => Def {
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
    LspRestartServers => Def {
        id: "lsp:restart_servers",
        run: |app| {
            app.info("Language servers restarted");
            app.restart_lsp();
            Ok(())
        },
        ..PLAIN
    },
    LspToggle => Def {
        // Session only: the next start reads the config again.
        id: "lsp:toggle",
        run: |app| app.toggle_lsp(),
        ..PLAIN
    },
    LspStatus => Def {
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
}
