use crate::editing::{AutoPairs, EditingOptions, IndentStyle};
use globset::{GlobBuilder, GlobMatcher};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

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
    pub git: String,
    pub rev: String,
    pub subpath: Option<PathBuf>,
    pub symbol: Option<String>,
    pub highlights: Option<PathBuf>,
    pub query: Option<QuerySource>,
}

impl GrammarSource {
    pub fn symbol(&self, name: &str) -> String {
        self.symbol
            .clone()
            .unwrap_or_else(|| format!("tree_sitter_{}", name.replace('-', "_")))
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GrammarOverride {
    git: Option<String>,
    rev: Option<String>,
    subpath: Option<PathBuf>,
    symbol: Option<String>,
    highlights: Option<PathBuf>,
    query: Option<QuerySource>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LanguageOverride {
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
    lsp: Option<crate::lsp::ServerOverride>,
}

#[derive(Default)]
pub struct LanguageRule {
    pub grammar: Option<String>,
    pub highlights: Option<PathBuf>,
    pub lsp: Option<crate::lsp::ServerConfig>,
    editing: EditingOptions,
    defaults: EditingOptions,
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
}

impl Languages {
    pub fn compile(
        grammars: BTreeMap<String, GrammarOverride>,
        languages: impl IntoIterator<Item = (String, LanguageOverride)>,
        base: &Path,
    ) -> Result<Self, String> {
        let catalog: Catalog =
            serde_json::from_str(include_str!("../../runtime/helix-tree-sitter.json"))
                .map_err(|error| format!("Default grammar catalog: {error}"))?;
        let mut result = Self {
            helix: catalog.helix,
            grammars: BTreeMap::new(),
            helix_query_names: BTreeMap::new(),
            rules: BTreeMap::new(),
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
            let old = result.grammars.remove(&name);
            let git = settings
                .git
                .or_else(|| old.as_ref().map(|source| source.git.clone()))
                .ok_or_else(|| format!("Grammar {name}: specify git"))?;
            let old = old.filter(|source| source.git == git);
            let rev = settings
                .rev
                .or_else(|| old.as_ref().map(|source| source.rev.clone()))
                .ok_or_else(|| format!("Grammar {name}: specify rev"))?;
            let source = GrammarSource {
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
            };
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
        let defaults: BTreeMap<String, EditingOptions> =
            toml::from_str(include_str!("../../runtime/language-defaults.toml"))
                .map_err(|error| format!("Default language settings: {error}"))?;
        for (name, defaults) in defaults {
            let rule = result
                .rules
                .get_mut(&name)
                .ok_or_else(|| format!("Default settings for unknown language {name}"))?;
            rule.defaults = defaults;
        }
        for (name, config) in crate::lsp::defaults()? {
            let rule = result
                .rules
                .get_mut(&name)
                .ok_or_else(|| format!("Default LSP configuration for unknown language {name}"))?;
            rule.lsp = Some(config);
        }
        for (name, overrides) in languages {
            let rule = result
                .rules
                .entry(name.clone())
                .or_insert_with(|| LanguageRule {
                    grammar: result.grammars.contains_key(&name).then(|| name.clone()),
                    ..LanguageRule::default()
                });
            if let Some(grammar) = overrides.grammar {
                if !result.grammars.contains_key(&grammar) {
                    return Err(format!("Language {name}: unknown grammar {grammar}"));
                }
                rule.grammar = Some(grammar);
            }
            if overrides.prefixes.is_some()
                || overrides.suffixes.is_some()
                || overrides.filenames.is_some()
                || overrides.globs.is_some()
            {
                rule.configured = true;
                rule.prefixes = overrides.prefixes.unwrap_or_default();
                rule.suffixes = overrides.suffixes.unwrap_or_default();
                rule.filenames = overrides.filenames.unwrap_or_default();
                rule.globs = overrides
                    .globs
                    .unwrap_or_default()
                    .iter()
                    .map(|pattern| compile_glob(pattern))
                    .collect::<Result<_, _>>()?;
            }
            if let Some(path) = overrides.highlights {
                rule.highlights = Some(base.join(path));
            }
            if let Some(lsp) = overrides.lsp {
                rule.lsp = Some(crate::lsp::ServerConfig::with_override(
                    rule.lsp.take(),
                    lsp,
                    &name,
                    base,
                )?);
            }
            rule.editing = EditingOptions {
                indent_style: overrides.indent_style,
                tab_size: overrides.tab_size,
                auto_pairs: overrides.auto_pairs,
                auto_indent: overrides.auto_indent,
            }
            .overlay(&rule.editing);
        }
        Ok(result)
    }

    pub fn for_path(&self, path: &Path) -> Option<&LanguageRule> {
        self.identify(path).map(|(_, rule)| rule)
    }

    pub fn rule(&self, name: &str) -> Option<(&str, &LanguageRule)> {
        self.rules
            .get_key_value(name)
            .map(|(name, rule)| (name.as_str(), rule))
    }

    pub fn lsp_rules(&self) -> impl Iterator<Item = (&str, &crate::lsp::ServerConfig)> {
        self.rules
            .iter()
            .filter_map(|(name, rule)| Some((name.as_str(), rule.lsp.as_ref()?)))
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
}

impl LanguageRule {
    pub fn editing(&self, editor: EditingOptions) -> EditingOptions {
        self.editing
            .clone()
            .overlay(&editor.overlay(&self.defaults))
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
    if source.git.is_empty() || source.rev.is_empty() {
        return Err(format!("Grammar {name}: git and rev must be nonempty"));
    }
    if let Some(symbol) = &source.symbol
        && (symbol.is_empty()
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

    #[test]
    fn language_presets_yield_to_editor_and_language_overrides() {
        let overrides: BTreeMap<String, LanguageOverride> =
            toml::from_str("[go]\ntab_size = 8\n").unwrap();
        let languages = Languages::compile(BTreeMap::new(), overrides, Path::new(".")).unwrap();
        let detected = Indentation {
            tabs: true,
            width: 2,
        };
        let go = languages.for_path(Path::new("main.go")).unwrap();
        let rust = languages.for_path(Path::new("main.rs")).unwrap();
        let make = languages.for_path(Path::new("Makefile")).unwrap();

        let go_default = go.editing(EditingOptions::default()).resolve(detected);
        assert!(go_default.indent.tabs);
        assert_eq!(go_default.indent.width, 8);
        assert!(go_default.pairs.pairs().contains(&('`', '`')));

        let editor =
            toml::from_str("indent_style = 'spaces'\ntab_size = 2\nauto_pairs = false\n").unwrap();
        let go_user = go.editing(editor).resolve(detected);
        assert!(!go_user.indent.tabs);
        assert_eq!(go_user.indent.width, 8);
        assert!(go_user.pairs.pairs().is_empty());

        let rust_default = rust.editing(EditingOptions::default()).resolve(detected);
        assert!(!rust_default.indent.tabs);
        assert_eq!(rust_default.indent.width, 4);
        let automatic = toml::from_str("indent_style = 'auto'\n").unwrap();
        let rust_auto = rust.editing(automatic).resolve(detected);
        assert!(rust_auto.indent.tabs);
        assert_eq!(rust_auto.indent.width, 2);

        let make_default = make.editing(EditingOptions::default()).resolve(detected);
        assert!(make_default.indent.tabs);
        assert_eq!(make_default.indent.width, 4);
    }

    #[test]
    fn explicit_file_rules_win_over_default_suffixes() {
        let overrides: BTreeMap<String, LanguageOverride> = toml::from_str(
            r#"
            [rust]
            suffixes = [".rscript"]
            prefixes = ["rust-"]
            filenames = ["Rustfile"]
            highlights = "rust.scm"
        "#,
        )
        .unwrap();
        let config = Languages::compile(BTreeMap::new(), overrides, Path::new("config")).unwrap();
        for path in ["file.rscript", "rust-file.c", "Rustfile"] {
            let rule = config.for_path(Path::new(path)).unwrap();
            assert_eq!(rule.grammar.as_deref(), Some("rust"));
            assert_eq!(
                rule.highlights.as_deref(),
                Some(Path::new("config/rust.scm"))
            );
        }
        assert!(config.for_path(Path::new("file.rs")).is_none());
    }
}
