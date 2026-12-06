use super::*;
use crate::editing::DetectedIndent;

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
        scm = "builtin"

        [c]
        wasm = "https://example.com/c.wasm"
        scm = "builtin:c"

        [go]
        wasm = "https://example.com/go.wasm"
        scm = "lu"

        [python]
        wasm = "https://example.com/python.wasm"
        scm = "helix:python"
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
    assert_eq!(languages.grammars["rust"].scm.as_deref(), Some("builtin"));
    assert_eq!(languages.grammars["c"].scm.as_deref(), Some("builtin:c"));
    assert_eq!(languages.grammars["go"].scm.as_deref(), Some("lu"));
    assert_eq!(
        languages.grammars["python"].scm.as_deref(),
        Some("helix:python")
    );
    assert!(!languages.grammars["zig"].git.is_empty());

    for source in [
        "[example]\nscm = 'https://example.com/highlights.scm'",
        "[example]\nwasm = 'http://example.com/parser.wasm'",
        "[example]\nwasm = 'https://example.com/parser.wasm'\nscm = 'http://example.com/highlights.scm'",
        "[example]\nwasm = 'https://example.com/parser.wasm'\nscm = 'builtin:../bad'",
        "[example]\nwasm = 'https://example.com/parser.wasm'\nscm = 'builtin'\nscm_sha256 = '0000000000000000000000000000000000000000000000000000000000000000'",
        "[example]\nwasm = 'file:///tmp/parser.wasm'",
        "[example]\nwasm = 'https://example.com/parser.wasm'\ngit = 'repo'",
        "[example]\ngit = 'https://example.com/repo.git'\nrev = 'deadbeef'\nwasm_sha256 = '0000000000000000000000000000000000000000000000000000000000000000'",
        "[example]\nwasm = 'https://example.com/parser.wasm'\nscm_sha256 = '0000000000000000000000000000000000000000000000000000000000000000'",
        "[example]\nwasm = 'https://example.com/parser.wasm'\nwasm_sha256 = 'not-hex'",
    ] {
        let grammars = toml::from_str(source).unwrap();
        assert!(Languages::compile(grammars, BTreeMap::new(), Path::new(".")).is_err());
    }
}

fn editing_of(languages: &Languages, path: &str) -> crate::editing::Editing {
    let rule = languages.for_path(Path::new(path)).unwrap();
    rule.editing.clone().resolve(None, true)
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
    let base = languages.base_editing().clone().resolve(None, true);
    assert_eq!(base.indent.width, 2);
    assert!(base.pairs.pairs().is_empty());

    // Auto-detection uses the detected space width over the language's tab_size,
    // while detected tabs keep the language's tab_size.
    let detected_spaces = languages
        .for_path(Path::new("main.go"))
        .unwrap()
        .editing
        .clone()
        .resolve(Some(DetectedIndent::Spaces(2)), true);
    assert!(!detected_spaces.indent.tabs);
    assert_eq!(detected_spaces.indent.width, 2);

    let detected_tabs = languages
        .for_path(Path::new("main.py"))
        .unwrap()
        .editing
        .clone()
        .resolve(Some(DetectedIndent::Tabs), true);
    assert!(detected_tabs.indent.tabs);
    assert_eq!(detected_tabs.indent.width, 2);

    // When auto_detect_indent is false, detected indentation is ignored.
    let disabled = languages
        .for_path(Path::new("main.go"))
        .unwrap()
        .editing
        .clone()
        .resolve(Some(DetectedIndent::Spaces(2)), false);
    assert!(disabled.indent.tabs);
    assert_eq!(disabled.indent.width, 8);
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
    assert!(languages("[default]\nauto_detect_indent = false\n").is_err());
    assert!(languages("[go]\nindent_style = \"auto\"\n").is_err());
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

#[test]
fn language_lsp_supports_multiple_servers_by_name_or_table() {
    let config = languages(
        r#"
        [python]
        lsp = ["ty", "ruff"]

        [custom_lang]
        suffixes = [".cl"]
        lsp = [{ command = ["srv-a", "--stdio"] }, { command = ["srv-b"] }]
    "#,
    )
    .unwrap();

    let py = config.rule("python").unwrap().1.lsp.as_ref().unwrap();
    let py_names: Vec<&str> = py.slots().iter().map(|s| s[0].name.as_str()).collect();
    assert_eq!(py_names, ["ty", "ruff"]);

    let custom = config.rule("custom_lang").unwrap().1.lsp.as_ref().unwrap();
    assert_eq!(custom.slots().len(), 2);
    assert_eq!(custom.slots()[0][0].command, ["srv-a", "--stdio"]);
    assert_eq!(custom.slots()[1][0].command, ["srv-b"]);
}
