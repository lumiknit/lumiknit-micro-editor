use super::*;

impl App {
    /// Enter on a row. The row's action runs. The popup stays open when the action fails or
    /// when there is nothing to act on.
    pub(in crate::app) fn accept(&mut self, mut popup: Popup, index: Option<usize>) {
        let Popup::List(list) = &mut popup else {
            self.popup = Some(popup);
            return;
        };
        let input = list.input.text().to_owned();
        // `None` keeps the popup open without a message. `Some` runs the action's result.
        let result: Option<Result<(), String>> = match &mut list.body {
            Body::Completion(completion) => index.map(|index| {
                self.accept_candidate(completion, index, true);
                Ok(())
            }),
            Body::Explorer(explorer) => {
                let row_path = explorer
                    .rows(&input, self.finder_hidden)
                    .into_iter()
                    .find(|row| Some(row.index) == index)
                    .and_then(|row| row.path);
                row_path.map(|path| {
                    if explorer.save {
                        self.save_as(&path)
                    } else {
                        self.open_file(&path, None)
                    }
                })
            }
            Body::Finder(finder) => match self.accept_finder(finder, &input, index) {
                Ok(true) => Some(Ok(())),
                Ok(false) => None,
                Err(error) => Some(Err(error)),
            },
            Body::Fixed(items) => index
                .and_then(|index| items.get(index))
                .map(|item| (item.action)(self)),
        };
        match result {
            Some(result) => self.finish_popup(popup, result),
            None => self.popup = Some(popup),
        }
    }

    /// Runs the queued commands once an action succeeds. A failed action shows its error and
    /// puts `popup` back, so the user can change the input and try again.
    pub(in crate::app) fn finish_popup(&mut self, popup: Popup, result: Result<(), String>) {
        match result {
            Ok(()) => self.run([]),
            Err(error) => {
                self.error(error);
                self.popup = Some(popup);
            }
        }
    }

    /// Enter in the finder. The query says what the row is: a file, a line, a grep hit, a
    /// command, or a symbol. `Ok(true)` closes the finder and carries on.
    pub(in crate::app) fn accept_finder(
        &mut self,
        finder: &Finder,
        input: &str,
        index: Option<usize>,
    ) -> Result<bool, String> {
        let root = finder.root.as_deref().unwrap_or(Path::new("."));
        let targets = &finder.targets;
        match GotoInput::parse(input) {
            GotoInput::Command(_) => {
                if let Some(index) = index {
                    self.run([commands::all()[index]]);
                    return Ok(true);
                }
                Ok(false)
            }
            GotoInput::File(file) => self.goto_target(root, targets, index, file, None),
            GotoInput::Regex(_) => self.goto_target(root, targets, index, "", None),
            GotoInput::Grep(_) => {
                let hit = index
                    .and_then(|index| self.grep.matches.get(index))
                    .map(|found| (found.path.clone(), found.line, found.column));
                match hit {
                    Some((path, line, column)) => self.open_file(&path, Some(line)).map(|()| {
                        self.jump_to_line_col(line, column);
                        true
                    }),
                    None => Ok(false),
                }
            }
            GotoInput::Symbol(_) => {
                if let Some(symbol) = index.and_then(|index| finder.symbols.as_ref()?.get(index)) {
                    self.jump_to_definition(&symbol.target).map(|()| true)
                } else {
                    Ok(false)
                }
            }
            GotoInput::Line {
                file,
                line,
                column,
                end,
            } => self
                .goto_target(root, targets, index, file, Some(line))
                .inspect(|found| {
                    if !*found {
                        return;
                    }
                    match (end, column) {
                        (Some(end), _) => self.select_lines(line, end),
                        (None, Some(column)) => self.jump_to_line_col(line, column),
                        (None, None) => {}
                    }
                }),
        }
    }

    /// Puts the cursor at `line` and `column` (1-based) and scrolls it into view.
    pub(in crate::app) fn jump_to_line_col(&mut self, line: usize, column: usize) {
        self.buffer_mut().move_to_position(line, column);
        self.focus_cursor();
    }

    /// Selects lines `start` through `end` (1-based, inclusive) and scrolls them into view.
    pub(in crate::app) fn select_lines(&mut self, start: usize, end: usize) {
        self.buffer_mut().select_line_range(start, end);
        self.focus_cursor();
    }

    /// Opens the picked target, or the typed file. `Ok(false)` when there is nothing to open.
    pub(in crate::app) fn goto_target(
        &mut self,
        root: &Path,
        targets: &[GotoTarget],
        selected: Option<usize>,
        file: &str,
        line: Option<usize>,
    ) -> Result<bool, String> {
        if let Some(index) = selected {
            match &targets[index] {
                GotoTarget::Buffer(index) => self.switch_buffer(*index, line),
                GotoTarget::File(path, _) => self.open_file(path, line)?,
            }
        } else if !file.is_empty() {
            let path = Path::new(file);
            let path = if path.is_absolute() || path.starts_with("~") {
                resolve_path(path)?
            } else {
                resolve_path(&root.join(path))?
            };
            // A missing file opens as an empty buffer with that path. It is written on save.
            if path.is_dir() {
                return Err(format!("{} is a folder", path.display()));
            }
            self.open_file(&path, line)?;
        } else if line.is_some() {
            self.finish_jump(self.location(), line);
        } else {
            return Ok(false);
        }
        Ok(true)
    }
}
