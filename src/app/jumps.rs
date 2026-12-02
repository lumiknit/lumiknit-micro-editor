use super::*;

impl App {
    pub(super) fn location(&self) -> Location {
        let document = &self.documents[self.active_document()];
        Location {
            document: document.id,
            path: document.buffer.path.clone(),
            offset: document.buffer.selections()[0].head,
        }
    }

    pub(super) fn record_jump(&mut self, previous: Location) {
        let location = self.location();
        if location.document != previous.document || location.offset != previous.offset {
            self.navigation.record(previous);
        }
    }

    pub(super) fn open_file(&mut self, path: &Path, line: Option<usize>) -> Result<(), String> {
        let previous = self.location();
        self.open(path)?;
        self.finish_jump(previous, line);
        Ok(())
    }

    pub(super) fn switch_buffer(&mut self, index: usize, line: Option<usize>) {
        let previous = self.location();
        self.select_document(index);
        self.finish_jump(previous, line);
    }

    pub(super) fn finish_jump(&mut self, previous: Location, line: Option<usize>) {
        if let Some(line) = line {
            self.buffer_mut().move_to_line(line);
            self.focus_cursor();
        }
        self.record_jump(previous);
    }

    pub(super) fn traverse_history(&mut self, forward: bool) -> Result<(), String> {
        let previous = self.location();
        let mut skipped_error = None;
        while let Some(location) = self.navigation.pop(forward) {
            if let Some(index) = self
                .documents
                .iter()
                .position(|doc| doc.id == location.document)
            {
                self.select_document(index);
            } else if let Some(path) = &location.path {
                if !path.is_file() {
                    continue;
                }
                if let Err(error) = self.open(path) {
                    skipped_error = Some(error);
                    continue;
                }
            } else {
                continue;
            }
            let offset = location.offset.min(self.buffer().text().len_chars());
            if self.documents[self.active_document()].id == previous.document
                && offset == previous.offset
            {
                continue;
            }
            self.set_cursor(offset);
            self.navigation.push(previous, !forward);
            return Ok(());
        }
        Err(skipped_error.unwrap_or_else(|| {
            if forward {
                "No next jump".into()
            } else {
                "No previous jump".into()
            }
        }))
    }
}
