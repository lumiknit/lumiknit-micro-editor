use super::*;

impl App {
    pub(super) fn attach_lsp(&mut self, index: usize) {
        let document = &self.documents[index];
        let Some(path) = document.buffer.path.as_deref() else {
            return;
        };
        let Some((name, rule)) = document.language(&self.config.languages) else {
            return;
        };
        let Some(config) = &rule.lsp else {
            return;
        };
        if !self.lsp_enabled(name, config) {
            return;
        }
        if let Err(error) = self.lsp.attach(path, config, document.buffer.text()) {
            self.error(error);
        }
    }

    /// Whether the language server of `name` runs: the session's `lsp:toggle` choice when
    /// there is one, else the `enabled` setting of its config.
    pub(super) fn lsp_enabled(&self, name: &str, config: &crate::lsp::ServerConfig) -> bool {
        self.lsp_overrides
            .get(name)
            .copied()
            .unwrap_or(config.enabled)
    }

    /// Flips the language server of the active buffer's language for this session. Turning
    /// it off closes the documents and stops the servers no other document uses.
    pub(super) fn toggle_lsp(&mut self) -> Result<(), String> {
        let index = self.active_document();
        let Some((name, rule)) = self.documents[index].language(&self.config.languages) else {
            return Err("This buffer has no language".into());
        };
        let name = name.to_owned();
        let Some(config) = &rule.lsp else {
            return Err(format!("No language server is configured for {name}"));
        };
        let enabled = !self.lsp_enabled(&name, config);
        self.lsp_overrides.insert(name.clone(), enabled);
        let members: Vec<usize> = (0..self.documents.len())
            .filter(|&index| {
                self.documents[index]
                    .language(&self.config.languages)
                    .is_some_and(|(language, _)| language == name)
            })
            .collect();
        if enabled {
            for index in members {
                self.attach_lsp(index);
            }
            self.info(format!("Language server on for {name}"));
        } else {
            for index in members {
                if let Some(path) = self.documents[index].buffer.path.clone() {
                    self.lsp.close(&path);
                }
            }
            self.lsp.stop_unused_servers();
            self.info(format!("Language server off for {name}"));
        }
        Ok(())
    }

    /// Sets the language of the active buffer, or detects it from the file name when `None`.
    /// The buffer's settings, grammar and language server follow the new language.
    pub(super) fn set_language(&mut self, language: Option<String>) -> Result<(), String> {
        if let Some(name) = &language
            && self.config.languages.rule(name).is_none()
        {
            return Err(format!("Unknown language: {name}"));
        }
        let index = self.active_document();
        if let Some(path) = self.documents[index].buffer.path.clone() {
            self.lsp.close(&path);
        }
        let message = match &language {
            Some(name) => format!("Language: {name}"),
            None => "Language: detected from file name".into(),
        };
        self.info(message);
        self.documents[index].chosen_language = language;
        self.refresh_document_settings(index);
        self.attach_lsp(index);
        Ok(())
    }

    pub(super) fn restart_lsp(&mut self) {
        self.lsp = Lsp::default();
        self.check_lsp_save();
        for index in 0..self.documents.len() {
            self.attach_lsp(index);
        }
    }
}
