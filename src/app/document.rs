use crate::{
    buffer::Buffer,
    config::Config,
    syntax::{
        Syntax,
        config::{LanguageRule, Languages},
        install::Store,
    },
    theme::Theme,
};

pub(super) struct Document {
    pub id: usize,
    pub buffer: Buffer,
    pub syntax: Option<Syntax>,
    pub(super) git: super::git::DocumentGit,
    /// Offset where the last edit left the cursor. It follows later edits. `nav:last_change`
    /// goes there.
    pub last_change: Option<usize>,
    /// The language picked with `buffer:set_language`, by its `[languages]` name. `None`
    /// detects the language from the file name.
    pub chosen_language: Option<String>,
}

impl Document {
    pub fn new(id: usize, buffer: Buffer) -> Self {
        Self {
            id,
            buffer,
            syntax: None,
            git: super::git::DocumentGit::default(),
            last_change: None,
            chosen_language: None,
        }
    }

    /// The language of this document, with its name: the chosen one, else the one for its
    /// file name.
    pub fn language<'a>(&self, languages: &'a Languages) -> Option<(&'a str, &'a LanguageRule)> {
        match &self.chosen_language {
            Some(name) => languages.rule(name),
            None => self
                .buffer
                .language_path()
                .and_then(|path| languages.identify(path)),
        }
    }

    pub fn apply_editing(&mut self, languages: &Languages, auto_detect_indent: bool) {
        let editing = match self.language(languages) {
            Some((_, rule)) => rule.editing.clone(),
            None => languages.base_editing().clone(),
        };
        self.buffer.configure_editing(editing, auto_detect_indent);
    }

    pub fn configure(&mut self, store: &Store, config: &Config) -> Result<(), String> {
        let language = self.language(&config.languages).map(|(_, rule)| rule);
        self.apply_editing(&config.languages, config.settings.editor.auto_detect_indent);
        load_syntax(
            &self.buffer,
            &mut self.syntax,
            language,
            store,
            &config.languages,
            &config.theme,
        )
    }
}

pub(super) fn load_syntax(
    buffer: &Buffer,
    syntax: &mut Option<Syntax>,
    rule: Option<&LanguageRule>,
    store: &Store,
    languages: &crate::syntax::config::Languages,
    theme: &Theme,
) -> Result<(), String> {
    *syntax = None;
    if let Some(rule) = rule
        && let Some(name) = rule.grammar.as_deref()
        && let Some(loaded) = store.load(name, rule.highlights.as_deref())?
    {
        *syntax = Some(Syntax::new(loaded, buffer.text(), buffer.version(), theme)?);
        if let Some(syntax) = syntax {
            syntax.enable_injections(store.clone(), languages.injection_grammars(), theme);
        }
        if name == "markdown"
            && let Some(inline) = store.load("markdown_inline", None)?
            && let Some(syntax) = syntax
        {
            syntax.set_markdown_inline(inline, theme)?;
        }
    }
    Ok(())
}
