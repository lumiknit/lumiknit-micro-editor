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
