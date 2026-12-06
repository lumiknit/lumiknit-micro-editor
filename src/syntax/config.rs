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

pub struct HelixSource {
    pub rev: String,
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
    pub wasm_sha256: Option<String>,
    pub scm: Option<String>,
    pub scm_sha256: Option<String>,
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
    wasm_sha256: Option<String>,
    scm: Option<String>,
    scm_sha256: Option<String>,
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
    trim_final_newline: Option<bool>,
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
            trim_final_newline: self.trim_final_newline,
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
        let mut result = Self {
            helix: HelixSource {
                rev: crate::lang_static::HELIX_REV.to_owned(),
            },
            grammars: BTreeMap::new(),
            helix_query_names: BTreeMap::new(),
            rules: BTreeMap::new(),
            base_editing: EditingOptions::default(),
        };
        for grammar in crate::lang_static::GRAMMARS {
            validate_name(grammar.name)?;
            result
                .helix_query_names
                .insert(grammar.name.to_owned(), vec![grammar.name.to_owned()]);
            result
                .grammars
                .insert(grammar.name.to_owned(), static_grammar_source(grammar));
        }
        for (name, settings) in grammars {
            validate_name(&name)?;
            let source = override_grammar(result.grammars.remove(&name), settings);
            validate_source(&name, &source)?;
            result.grammars.insert(name, source);
        }
        for language in crate::lang_static::LANGUAGES {
            let grammar = language.grammar.unwrap_or(language.name);
            if language.name != grammar
                && let Some(names) = result.helix_query_names.get_mut(grammar)
            {
                names.push(language.name.to_owned());
            }
            let mut rule = LanguageRule {
                grammar: result
                    .grammars
                    .contains_key(grammar)
                    .then(|| grammar.to_owned()),
                ..LanguageRule::default()
            };
            for extension in language.extensions {
                rule.suffixes.push(format!(".{extension}"));
            }
            for glob in language.globs {
                rule.globs.push(compile_glob(glob)?);
            }
            result.rules.insert(language.name.to_owned(), rule);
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

        let (mut lsp_catalog, lsp_servers) = crate::lsp::catalog()?;
        let has_default_user = default_user.is_some();
        let shared = if let Some(user_default) = default_user {
            if let Some(key) = IDENTITY_KEYS
                .iter()
                .find(|key| user_default.contains_key(**key))
            {
                return Err(format!(
                    "[languages.default] cannot set {key}; set it in [languages.NAME]"
                ));
            }
            let mut shared = toml::Value::Table(static_editing_table(
                &crate::lang_static::DEFAULT_EDITING,
            ));
            merge(&mut shared, toml::Value::Table(user_default));
            let shared_options: LanguageOptions = shared
                .clone()
                .try_into()
                .map_err(|error| format!("[languages.default]: {error}"))?;
            result.base_editing = shared_options.editing();
            Some(shared)
        } else {
            result.base_editing = static_editing_options(&crate::lang_static::DEFAULT_EDITING)?;
            None
        };

        let names: Vec<String> = result.rules.keys().cloned().collect();
        for name in names {
            let user_table = user.remove(&name);
            let static_lang = crate::lang_static::language(&name);
            let catalog_lsp = lsp_catalog.remove(&name);
            if !has_default_user && user_table.is_none() {
                let rule = result
                    .rules
                    .get_mut(&name)
                    .ok_or_else(|| format!("Language {name}: no rule"))?;
                rule.lsp = catalog_lsp;
                if let Some(lang) = static_lang {
                    rule.editing = apply_static_editing(&result.base_editing, &lang.editing)?;
                    rule.formatter = lang
                        .formatter
                        .map(|f| crate::app::FormatterConfig::from_preset(f.command, f.args));
                } else {
                    rule.editing = result.base_editing.clone();
                }
                continue;
            }

            let mut layered = shared.clone().unwrap_or_else(|| {
                toml::Value::Table(static_editing_table(&crate::lang_static::DEFAULT_EDITING))
            });
            if let Some(lang) = static_lang {
                let mut layer = static_editing_table(&lang.editing);
                if let Some(formatter) = lang.formatter {
                    let mut fmt_table = toml::Table::new();
                    fmt_table.insert(
                        "command".into(),
                        toml::Value::String(formatter.command.to_owned()),
                    );
                    if !formatter.args.is_empty() {
                        fmt_table.insert(
                            "args".into(),
                            toml::Value::Array(
                                formatter
                                    .args
                                    .iter()
                                    .map(|arg| toml::Value::String((*arg).to_owned()))
                                    .collect(),
                            ),
                        );
                    }
                    layer.insert("formatter".into(), toml::Value::Table(fmt_table));
                }
                merge(&mut layered, toml::Value::Table(layer));
            }
            if let Some(table) = user_table {
                merge(&mut layered, toml::Value::Table(table));
            }
            let mut options: LanguageOptions = layered
                .try_into()
                .map_err(|error| format!("Language {name}: {error}"))?;
            let editing = options.editing();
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
                Some(overrides) if catalog_lsp.is_some() || overrides.has_servers() => {
                    Some(crate::lsp::ServerConfig::with_override(
                        catalog_lsp,
                        overrides,
                        &name,
                        base,
                        &lsp_servers,
                    )?)
                }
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
        wasm_sha256: settings.wasm_sha256,
        scm: settings.scm,
        scm_sha256: settings.scm_sha256,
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

fn static_grammar_source(grammar: &crate::lang_static::StaticGrammar) -> GrammarSource {
    GrammarSource {
        wasm: None,
        wasm_sha256: None,
        scm: None,
        scm_sha256: None,
        git: grammar.git.to_owned(),
        rev: grammar.rev.to_owned(),
        subpath: grammar.subpath.map(PathBuf::from),
        symbol: grammar.symbol.map(str::to_owned),
        highlights: grammar.highlights.map(PathBuf::from),
        query: grammar.query.map(|q| QuerySource {
            git: q.git.to_owned(),
            rev: q.rev.to_owned(),
            path: PathBuf::from(q.path),
        }),
    }
}

fn static_editing_options(
    defaults: &crate::lang_static::StaticEditingDefaults,
) -> Result<EditingOptions, String> {
    apply_static_editing(&EditingOptions::default(), defaults)
}

fn apply_static_editing(
    base: &EditingOptions,
    overlay: &crate::lang_static::StaticEditingDefaults,
) -> Result<EditingOptions, String> {
    let tab_size = match overlay.tab_size {
        Some(n) => Some(NonZeroUsize::new(n).ok_or("tab_size must be positive")?),
        None => base.tab_size,
    };
    let auto_pairs = match overlay.auto_pairs {
        Some(entries) => Some(AutoPairs::from_strs(entries)?),
        None => base.auto_pairs.clone(),
    };
    Ok(EditingOptions {
        indent_style: overlay
            .indent_tabs
            .map(|tabs| {
                if tabs {
                    IndentStyle::Tabs
                } else {
                    IndentStyle::Spaces
                }
            })
            .or(base.indent_style),
        tab_size,
        auto_pairs,
        auto_indent: overlay.auto_indent.or(base.auto_indent),
        comment: overlay
            .comment
            .map(str::to_owned)
            .or_else(|| base.comment.clone()),
        block_comment: overlay
            .block_comment
            .map(|[open, close]| (open.to_owned(), close.to_owned()))
            .or_else(|| base.block_comment.clone()),
        trim_trailing_whitespace: overlay
            .trim_trailing_whitespace
            .or(base.trim_trailing_whitespace),
        trim_final_newline: overlay.trim_final_newline.or(base.trim_final_newline),
        ensure_final_newline: overlay.ensure_final_newline.or(base.ensure_final_newline),
        format_on_save: overlay.format_on_save.or(base.format_on_save),
    })
}

fn static_editing_table(defaults: &crate::lang_static::StaticEditingDefaults) -> toml::Table {
    let mut table = toml::Table::new();
    if let Some(tabs) = defaults.indent_tabs {
        table.insert(
            "indent_style".into(),
            toml::Value::String(if tabs { "tabs" } else { "spaces" }.into()),
        );
    }
    if let Some(tab_size) = defaults.tab_size {
        table.insert("tab_size".into(), toml::Value::Integer(tab_size as i64));
    }
    if let Some(auto_pairs) = defaults.auto_pairs {
        table.insert(
            "auto_pairs".into(),
            toml::Value::Array(
                auto_pairs
                    .iter()
                    .map(|pair| toml::Value::String((*pair).to_owned()))
                    .collect(),
            ),
        );
    }
    for (key, value) in [
        ("auto_indent", defaults.auto_indent),
        (
            "trim_trailing_whitespace",
            defaults.trim_trailing_whitespace,
        ),
        ("trim_final_newline", defaults.trim_final_newline),
        ("ensure_final_newline", defaults.ensure_final_newline),
        ("format_on_save", defaults.format_on_save),
    ] {
        if let Some(value) = value {
            table.insert(key.into(), toml::Value::Boolean(value));
        }
    }
    if let Some(comment) = defaults.comment {
        table.insert("comment".into(), toml::Value::String(comment.to_owned()));
    }
    if let Some([open, close]) = defaults.block_comment {
        table.insert(
            "block_comment".into(),
            toml::Value::Array(vec![
                toml::Value::String(open.to_owned()),
                toml::Value::String(close.to_owned()),
            ]),
        );
    }
    table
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BuiltinQuerySource {
    Auto,
    Lu,
    Helix,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BuiltinScm<'a> {
    pub source: BuiltinQuerySource,
    pub name: Option<&'a str>,
}

pub(super) fn parse_builtin_scm(value: &str) -> Option<BuiltinScm<'_>> {
    for (prefix, source) in [
        ("builtin", BuiltinQuerySource::Auto),
        ("lu", BuiltinQuerySource::Lu),
        ("helix", BuiltinQuerySource::Helix),
    ] {
        if value == prefix {
            return Some(BuiltinScm { source, name: None });
        }
        if let Some(name) = value.strip_prefix(prefix).and_then(|s| s.strip_prefix(':')) {
            return Some(BuiltinScm {
                source,
                name: Some(name),
            });
        }
    }
    None
}

fn valid_builtin_scm_name(name: &str) -> bool {
    !name.is_empty()
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-.+".contains(&byte))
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
    if source.wasm_sha256.is_some() && source.wasm.is_none() {
        return Err(format!("Grammar {name}: wasm_sha256 requires wasm"));
    }
    if source.scm_sha256.is_some()
        && source
            .scm
            .as_deref()
            .is_none_or(|scm| parse_builtin_scm(scm).is_some())
    {
        return Err(format!(
            "Grammar {name}: scm_sha256 requires an HTTPS scm URL"
        ));
    }
    if let Some(value) = &source.wasm
        && !url::Url::parse(value).is_ok_and(|url| url.scheme() == "https")
    {
        return Err(format!("Grammar {name}: wasm must be an HTTPS URL"));
    }
    if let Some(value) = &source.scm {
        match parse_builtin_scm(value) {
            Some(BuiltinScm { name: None, .. }) => {}
            Some(BuiltinScm {
                name: Some(target), ..
            }) => {
                if !valid_builtin_scm_name(target) {
                    return Err(format!("Grammar {name}: invalid built-in scm name"));
                }
            }
            None => {
                if !url::Url::parse(value).is_ok_and(|url| url.scheme() == "https") {
                    return Err(format!(
                        "Grammar {name}: scm must be an HTTPS URL, \"builtin\", \"lu\", or \"helix\""
                    ));
                }
            }
        }
    }
    for (key, value) in [
        ("wasm_sha256", &source.wasm_sha256),
        ("scm_sha256", &source.scm_sha256),
    ] {
        if let Some(digest) = value
            && (digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            return Err(format!(
                "Grammar {name}: {key} must be a 64-character hex SHA-256 digest"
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
mod tests;
