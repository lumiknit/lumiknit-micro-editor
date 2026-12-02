use super::*;

impl App {
    pub(super) fn run<I>(&mut self, commands: I)
    where
        I: IntoIterator<Item = Cmd>,
        I::IntoIter: DoubleEndedIterator,
    {
        for command in commands.into_iter().rev() {
            self.commands.push_front(command);
        }
        while !self.quit && self.popup.is_none() && self.search.is_none() {
            let Some(command) = self.commands.pop_front() else {
                break;
            };
            // Consecutive backspaces share one undo group.
            if command != const { builtin("edit:backspace") } {
                self.buffer_mut().break_group();
            }
            if command.clears_warnings() {
                self.clear_warnings();
            }
            if let Err(error) = command.run(self) {
                self.error(error);
                self.commands.clear();
            }
        }
    }

    pub(super) fn require_path(&self) -> Result<PathBuf, String> {
        self.buffer()
            .path
            .clone()
            .ok_or_else(|| "Buffer has no file path. Use Save File As.".into())
    }
}
