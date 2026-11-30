use crate::{
    config::merge,
    editing::{AutoPairs, EditingOptions, IndentStyle},
};
use globset::{GlobBuilder, GlobMatcher};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

/// The `[languages.NAME]` table that applies to every language.
const DEFAULT_LANGUAGE: &str = "default";

/// Keys that say which files and grammar a language is. They name one language, so they
/// cannot appear under `[languages.default]`.
const IDENTITY_KEYS: [&str; 6] = [
    "grammar",
    "suffixes",
    "prefixes",
    "filenames",
    "globs",
    "highlights",
];

#[derive(Deserialize)]
struct Catalog {
    helix: HelixSource,
    grammar: Vec<CatalogGrammar>,
    language: Vec<CatalogLanguage>,
}

#[derive(Deserialize)]
pub struct HelixSource {
    pub git: String,
    pub rev: String,
}

#[derive(Deserialize)]
struct CatalogGrammar {
    name: String,
    source: GrammarSource,
}

#[derive(Deserialize)]
struct CatalogLanguage {
    name: String,
    grammar: Option<String>,
    #[serde(rename = "file-types", default)]
    file_types: Vec<FileType>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum FileType {
    Extension(String),
    Glob { glob: String },
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct QuerySource {
    pub git: String,
    pub rev: String,
    pub path: PathBuf,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GrammarSource {
    pub wasm: Option<String>,
    pub scm: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub git: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rev: String,
    pub subpath: Option<PathBuf>,
    pub symbol: Option<String>,
    pub highlights: Option<PathBuf>,
    pub query: Option<QuerySource>,
}

impl GrammarSource {
    pub fn wasm_name(&self, name: &str) -> String {
        self.symbol.as_deref().map_or_else(
            || name.replace('-', "_"),
            |symbol| {
                symbol
                    .strip_prefix("tree_sitter_")
                    .unwrap_or(symbol)
                    .to_owned()
            },
        )
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GrammarOverride {
    wasm: Option<String>,
    scm: Option<String>,
    git: Option<String>,
    rev: Option<String>,
    subpath: Option<PathBuf>,
    symbol: Option<String>,
    highlights: Option<PathBuf>,
    query: Option<QuerySource>,
}

/// The settings one layer of `[languages.*]` can set. Every field is optional, so a layer
/// names only what it changes. The layers merge as tables before this is read, so an
/// array in a later layer replaces the earlier one.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LanguageOptions {
    grammar: Option<String>,
    suffixes: Option<Vec<String>>,
    prefixes: Option<Vec<String>>,
    filenames: Option<Vec<String>>,
    globs: Option<Vec<String>>,
    highlights: Option<PathBuf>,
    indent_style: Option<IndentStyle>,
    tab_size: Option<NonZeroUsize>,
    auto_pairs: Option<AutoPairs>,
    auto_indent: Option<bool>,
    comment: Option<String>,
    block_comment: Option<(String, String)>,
    trim_trailing_whitespace: Option<bool>,
    ensure_final_newline: Option<bool>,
    format_on_save: Option<bool>,
    lsp: Option<crate::lsp::ServerOverride>,
    formatter: Option<crate::app::FormatterConfig>,
}

impl LanguageOptions {
    fn editing(&self) -> EditingOptions {
        EditingOptions {
            indent_style: self.indent_style,
            tab_size: self.tab_size,
            auto_pairs: self.auto_pairs.clone(),
            auto_indent: self.auto_indent,
            comment: self.comment.clone(),
            block_comment: self.block_comment.clone(),
            trim_trailing_whitespace: self.trim_trailing_whitespace,
            ensure_final_newline: self.ensure_final_newline,
            format_on_save: self.format_on_save,
        }
    }
}

#[derive(Default)]
pub struct LanguageRule {
    pub grammar: Option<String>,
    pub highlights: Option<PathBuf>,
    pub lsp: Option<crate::lsp::ServerConfig>,
    pub formatter: Option<crate::app::FormatterConfig>,
    /// The merged editing settings for this language, ready to apply to a buffer.
    pub editing: EditingOptions,
    configured: bool,
    suffixes: Vec<String>,
    prefixes: Vec<String>,
    filenames: Vec<String>,
    globs: Vec<GlobMatcher>,
}

pub struct Languages {
    pub helix: HelixSource,
    pub grammars: BTreeMap<String, GrammarSource>,
    helix_query_names: BTreeMap<String, Vec<String>>,
    rules: BTreeMap<String, LanguageRule>,
    /// Editing settings for a buffer with no language: the built-in and user defaults.
    base_editing: EditingOptions,
}

impl Languages {
    /// Compiles the grammar catalog, the built-in language tables and the user tables.
    ///
    /// Settings for a language merge in this order, each layer deep-merged over the last:
    /// the built-in `[default]`, the user `[languages.default]`, the built-in table for the
    /// language (with its formatter preset), then the user `[languages.NAME]`.
    pub fn compile(
        grammars: BTreeMap<String, GrammarOverride>,
        mut user: BTreeMap<String, toml::Table>,
        base: &Path,
    ) -> Result<Self, String> {
        let catalog: Catalog = serde_json::from_str(include_str!("../../runtime/tree-sitter.json"))
            .map_err(|error| format!("Default grammar catalog: {error}"))?;
        let mut result = Self {
            helix: catalog.helix,
            grammars: BTreeMap::new(),
            helix_query_names: BTreeMap::new(),
            rules: BTreeMap::new(),
            base_editing: EditingOptions::default(),
        };
        for grammar in catalog.grammar {
            validate_name(&grammar.name)?;
            result
                .helix_query_names
                .insert(grammar.name.clone(), vec![grammar.name.clone()]);
            result.grammars.insert(grammar.name, grammar.source);
        }
        for (name, settings) in grammars {
            validate_name(&name)?;
            let source = override_grammar(result.grammars.remove(&name), settings);
            validate_source(&name, &source)?;
            result.grammars.insert(name, source);
        }
        for language in catalog.language {
            let grammar = language.grammar.unwrap_or_else(|| language.name.clone());
            if language.name != grammar
                && let Some(names) = result.helix_query_names.get_mut(&grammar)
            {
                names.push(language.name.clone());
            }
            let mut rule = LanguageRule {
                grammar: result.grammars.contains_key(&grammar).then_some(grammar),
                ..LanguageRule::default()
            };
            for pattern in language.file_types {
                match pattern {
                    FileType::Extension(extension) => rule.suffixes.push(format!(".{extension}")),
                    FileType::Glob { glob } => rule.globs.push(compile_glob(&glob)?),
                }
            }
            result.rules.insert(language.name, rule);
        }
        // A language that only the user names gets a rule of its own.
        let default_user = user.remove(DEFAULT_LANGUAGE);
        for name in user.keys() {
            result
                .rules
                .entry(name.clone())
                .or_insert_with(|| LanguageRule {
                    grammar: result.grammars.contains_key(name).then(|| name.clone()),
                    ..LanguageRule::default()
                });
        }

        let mut builtin: BTreeMap<String, toml::Table> =
            toml::from_str(include_str!("../../runtime/language-defaults.toml"))
                .map_err(|error| format!("Default language settings: {error}"))?;
        let mut formatters: BTreeMap<String, toml::Table> =
            toml::from_str(include_str!("../../runtime/formatters.toml"))
                .map_err(|error| format!("Default formatters: {error}"))?;
        let mut lsp_catalog = crate::lsp::defaults()?;

        let mut shared = toml::Value::Table(builtin.remove(DEFAULT_LANGUAGE).unwrap_or_default());
        if let Some(user_default) = default_user {
            if let Some(key) = IDENTITY_KEYS
                .iter()
                .find(|key| user_default.contains_key(**key))
            {
                return Err(format!(
                    "[languages.default] cannot set {key}; set it in [languages.NAME]"
                ));
            }
            merge(&mut shared, toml::Value::Table(user_default));
        }
        let shared_options: LanguageOptions = shared
            .clone()
            .try_into()
            .map_err(|error| format!("[languages.default]: {error}"))?;
        result.base_editing = shared_options.editing();

        let names: Vec<String> = result.rules.keys().cloned().collect();
        for name in names {
            let mut layered = shared.clone();
            let mut layer = builtin.remove(&name).unwrap_or_default();
            if let Some(formatter) = formatters.remove(&name) {
                layer.insert("formatter".into(), toml::Value::Table(formatter));
            }
            merge(&mut layered, toml::Value::Table(layer));
            if let Some(table) = user.remove(&name) {
                merge(&mut layered, toml::Value::Table(table));
            }
            let mut options: LanguageOptions = layered
                .try_into()
                .map_err(|error| format!("Language {name}: {error}"))?;
            let editing = options.editing();
            let catalog_lsp = lsp_catalog.remove(&name);
            let rule = result
                .rules
                .get_mut(&name)
                .ok_or_else(|| format!("Language {name}: no rule"))?;
            if let Some(grammar) = options.grammar {
                if !result.grammars.contains_key(&grammar) {
                    return Err(format!("Language {name}: unknown grammar {grammar}"));
                }
                rule.grammar = Some(grammar);
            }
            if options.prefixes.is_some()
                || options.suffixes.is_some()
                || options.filenames.is_some()
                || options.globs.is_some()
            {
                rule.configured = true;
                rule.prefixes = options.prefixes.unwrap_or_default();
                rule.suffixes = options.suffixes.unwrap_or_default();
                rule.filenames = options.filenames.unwrap_or_default();
                rule.globs = options
                    .globs
                    .unwrap_or_default()
                    .iter()
                    .map(|pattern| compile_glob(pattern))
                    .collect::<Result<_, _>>()?;
            }
            if let Some(path) = options.highlights {
                rule.highlights = Some(base.join(path));
            }
            rule.lsp = match options.lsp {
                Some(overrides) if catalog_lsp.is_some() || overrides.has_command() => Some(
                    crate::lsp::ServerConfig::with_override(catalog_lsp, overrides, &name, base)?,
                ),
                _ => catalog_lsp,
            };
            if let Some(formatter) = &mut options.formatter {
                formatter
                    .set_config_base(base)
                    .map_err(|error| format!("Language {name}: {error}"))?;
            }
            rule.formatter = options.formatter;
            rule.editing = editing;
        }
        if let Some(name) = builtin.keys().next() {
            return Err(format!("Default settings for unknown language {name}"));
        }
        if let Some(name) = formatters.keys().next() {
            return Err(format!("Default formatter for unknown language {name}"));
        }
        Ok(result)
    }

    pub fn for_path(&self, path: &Path) -> Option<&LanguageRule> {
        self.identify(path).map(|(_, rule)| rule)
    }

    /// Editing settings for a buffer whose language is unknown or unset.
    pub fn base_editing(&self) -> &EditingOptions {
        &self.base_editing
    }

    pub fn rule(&self, name: &str) -> Option<(&str, &LanguageRule)> {
        self.rules
            .get_key_value(name)
            .map(|(name, rule)| (name.as_str(), rule))
    }

    pub fn rules(&self) -> impl Iterator<Item = (&str, &LanguageRule)> {
        self.rules.iter().map(|(name, rule)| (name.as_str(), rule))
    }

    pub fn identify(&self, path: &Path) -> Option<(&str, &LanguageRule)> {
        let name = path.file_name()?.to_str()?;
        let mut best = None;
        for (language, rule) in &self.rules {
            if let Some(score) = rule.score(path, name)
                && best.as_ref().is_none_or(|(previous, _)| score > *previous)
            {
                best = Some((score, (language.as_str(), rule)));
            }
        }
        best.map(|(_, rule)| rule)
    }

    pub fn helix_query_names(&self, grammar: &str) -> &[String] {
        self.helix_query_names
            .get(grammar)
            .map_or(&[], Vec::as_slice)
    }

    /// Maps Tree-sitter injection language names to installed grammar names. Language
    /// identifiers and grammar names are both accepted, along with common code-fence aliases.
    pub fn injection_grammars(&self) -> BTreeMap<String, String> {
        let mut result = BTreeMap::new();
        for (name, rule) in &self.rules {
            let Some(grammar) = rule.grammar.as_deref() else {
                continue;
            };
            result.insert(injection_key(name), grammar.to_owned());
            result.insert(injection_key(grammar), grammar.to_owned());
        }

        for (alias, language) in [
            ("js", "javascript"),
            ("mjs", "javascript"),
            ("cjs", "javascript"),
            ("ts", "typescript"),
            ("mts", "typescript"),
            ("cts", "typescript"),
            ("py", "python"),
            ("py3", "python"),
            ("sh", "bash"),
            ("shell", "bash"),
            ("yml", "yaml"),
            ("rb", "ruby"),
            ("rs", "rust"),
            ("md", "markdown"),
        ] {
            if let Some(grammar) = result.get(&injection_key(language)).cloned() {
                result.insert(injection_key(alias), grammar);
            }
        }
        result
    }
}

/// Normalizes a language or grammar name for matching injections: ASCII alphanumerics only,
/// lowercased.
pub(super) fn injection_key(name: &str) -> String {
    name.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

impl LanguageRule {
    pub fn file_patterns(&self) -> [(&'static str, Vec<&str>); 4] {
        [
            (
                "suffixes",
                self.suffixes.iter().map(String::as_str).collect(),
            ),
            (
                "prefixes",
                self.prefixes.iter().map(String::as_str).collect(),
            ),
            (
                "filenames",
                self.filenames.iter().map(String::as_str).collect(),
            ),
            (
                "globs",
                self.globs
                    .iter()
                    .map(|matcher| matcher.glob().glob())
                    .collect(),
            ),
        ]
    }

    fn score(&self, path: &Path, name: &str) -> Option<(bool, u8, usize)> {
        if self.filenames.iter().any(|filename| filename == name) {
            return Some((self.configured, 2, name.len()));
        }
        if self
            .globs
            .iter()
            .any(|glob| glob.is_match(path) || glob.is_match(name))
        {
            return Some((self.configured, 1, 0));
        }
        let prefix = self
            .prefixes
            .iter()
            .filter(|part| !part.is_empty() && name.starts_with(part.as_str()))
            .map(String::len)
            .max();
        let suffix = self
            .suffixes
            .iter()
            .filter(|part| !part.is_empty() && name.ends_with(part.as_str()))
            .map(String::len)
            .max();
        prefix
            .max(suffix)
            .map(|length| (self.configured, 0, length))
    }
}

/// Applies a `[grammars.NAME]` table over the catalog entry `old`. Fields the table leaves
/// out keep their catalog values, except that a changed `git` drops the catalog revision and
/// the catalog's other repository-specific fields.
fn override_grammar(old: Option<GrammarSource>, settings: GrammarOverride) -> GrammarSource {
    let git = settings
        .git
        .or_else(|| old.as_ref().map(|source| source.git.clone()))
        .unwrap_or_default();
    let old = old.filter(|source| source.git == git);
    let rev = settings
        .rev
        .or_else(|| old.as_ref().map(|source| source.rev.clone()))
        .unwrap_or_default();
    GrammarSource {
        wasm: settings.wasm,
        scm: settings.scm,
        git,
        rev,
        subpath: settings
            .subpath
            .or_else(|| old.as_ref().and_then(|source| source.subpath.clone())),
        symbol: settings
            .symbol
            .or_else(|| old.as_ref().and_then(|source| source.symbol.clone())),
        highlights: settings
            .highlights
            .or_else(|| old.as_ref().and_then(|source| source.highlights.clone())),
        query: settings
            .query
            .or_else(|| old.and_then(|source| source.query)),
    }
}

fn compile_glob(pattern: &str) -> Result<GlobMatcher, String> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|error| error.to_string())
}

pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-+".contains(&byte))
    {
        return Err(format!("Invalid grammar name: {name}"));
    }
    Ok(())
}

fn validate_source(name: &str, source: &GrammarSource) -> Result<(), String> {
    if source.git.is_empty() != source.rev.is_empty() {
        return Err(format!("Grammar {name}: specify both git and rev"));
    }
    if source.git.is_empty() && source.wasm.is_none() {
        return Err(format!("Grammar {name}: specify wasm or git and rev"));
    }
    if source.scm.is_some() && source.wasm.is_none() {
        return Err(format!("Grammar {name}: scm requires wasm"));
    }
    for (key, value) in [("wasm", &source.wasm), ("scm", &source.scm)] {
        if let Some(value) = value
            && !url::Url::parse(value).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
        {
            return Err(format!(
                "Grammar {name}: {key} must be an HTTP or HTTPS URL"
            ));
        }
    }
    if let Some(symbol) = &source.symbol
        && (symbol.is_empty()
            || symbol == "tree_sitter_"
            || !symbol
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
    {
        return Err(format!("Grammar {name}: invalid parser symbol"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editing::Indentation;

    fn languages(user: &str) -> Result<Languages, String> {
        let user: BTreeMap<String, toml::Table> = toml::from_str(user).unwrap();
        Languages::compile(BTreeMap::new(), user, Path::new("."))
    }

    #[test]
    fn grammar_sources_accept_prebuilt_with_or_without_a_repository() {
        let grammars: BTreeMap<String, GrammarOverride> = toml::from_str(
            r#"
            [example]
            wasm = "https://example.com/parser.wasm"
            scm = "https://example.com/highlights.scm"

            [rust]
            wasm = "https://example.com/rust.wasm"
            "#,
        )
        .unwrap();
        let languages = Languages::compile(grammars, BTreeMap::new(), Path::new(".")).unwrap();
        let example = &languages.grammars["example"];
        assert!(example.git.is_empty());
        assert_eq!(
            example.scm.as_deref(),
            Some("https://example.com/highlights.scm")
        );
        assert!(!languages.grammars["rust"].git.is_empty());

        for source in [
            "[example]\nscm = 'https://example.com/highlights.scm'",
            "[example]\nwasm = 'file:///tmp/parser.wasm'",
            "[example]\nwasm = 'https://example.com/parser.wasm'\ngit = 'repo'",
        ] {
            let grammars = toml::from_str(source).unwrap();
            assert!(Languages::compile(grammars, BTreeMap::new(), Path::new(".")).is_err());
        }
    }

    fn editing_of(languages: &Languages, path: &str) -> crate::editing::Editing {
        let rule = languages.for_path(Path::new(path)).unwrap();
        rule.editing.clone().resolve(Indentation {
            tabs: false,
            width: 2,
        })
    }

    #[test]
    fn layers_merge_default_builtin_then_user_language() {
        let languages = languages(
            "[default]\ntab_size = 2\nauto_pairs = []\n\n[go]\ntab_size = 8\n\n[python]\nauto_pairs = [\"()\"]\n",
        )
        .unwrap();

        // The built-in Go table sets tabs and backtick pairs. Both beat the user default,
        // and the user Go table beats the user default's tab width.
        let go = editing_of(&languages, "main.go");
        assert!(go.indent.tabs);
        assert_eq!(go.indent.width, 8);
        assert!(go.pairs.pairs().contains(&('`', '`')));

        // Python has no built-in pairs, so the user default applies to it only where the
        // user Python table does not override.
        let python = editing_of(&languages, "main.py");
        assert_eq!(python.indent.width, 2);
        assert_eq!(python.pairs.pairs(), &[('(', ')')]);

        // Make has no built-in pairs either, so the user default empties them.
        assert!(editing_of(&languages, "Makefile").pairs.pairs().is_empty());

        // A buffer without a language gets the defaults alone.
        let base = languages.base_editing().clone().resolve(Indentation {
            tabs: false,
            width: 2,
        });
        assert_eq!(base.indent.width, 2);
        assert!(base.pairs.pairs().is_empty());
    }

    #[test]
    fn built_in_defaults_apply_without_user_settings() {
        let languages = languages("").unwrap();
        let rust = editing_of(&languages, "main.rs");
        assert!(!rust.indent.tabs);
        assert_eq!(rust.indent.width, 4);
        assert_eq!(rust.comment.as_deref(), Some("//"));
        assert_eq!(
            rust.pairs.pairs().len(),
            4,
            "Rust keeps lifetimes out of pairs"
        );
        let base = languages.base_editing();
        assert!(base.auto_pairs.is_some());
    }

    #[test]
    fn default_table_cannot_name_files_or_grammar() {
        assert!(languages("[default]\nsuffixes = [\".x\"]\n").is_err());
        assert!(languages("[default]\ngrammar = \"rust\"\n").is_err());
    }

    #[test]
    fn retired_per_language_keys_are_errors() {
        assert!(languages("[language.go]\ntab_size = 8\n").is_err());
        assert!(languages("[go]\nauto_pairs = true\n").is_err());
    }

    #[test]
    fn explicit_file_rules_win_over_default_suffixes() {
        let config = languages(
            r#"
            [rust]
            suffixes = [".rscript"]
            prefixes = ["rust-"]
            filenames = ["Rustfile"]
            highlights = "rust.scm"
        "#,
        )
        .unwrap();
        for path in ["file.rscript", "rust-file.c", "Rustfile"] {
            let rule = config.for_path(Path::new(path)).unwrap();
            assert_eq!(rule.grammar.as_deref(), Some("rust"));
            assert_eq!(rule.highlights.as_deref(), Some(Path::new("./rust.scm")));
        }
        assert!(config.for_path(Path::new("file.rs")).is_none());
    }
}
