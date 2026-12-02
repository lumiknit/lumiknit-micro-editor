use super::*;

#[test]
fn declared_queries_override_the_conventional_file_and_fall_back_if_missing() {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    let parser = root.join("parser");
    fs::create_dir_all(parser.join("queries")).unwrap();
    fs::write(parser.join("queries/highlights.scm"), "default").unwrap();
    fs::write(root.join("custom.scm"), "declared").unwrap();
    fs::write(
        root.join("tree-sitter.json"),
        r#"{"grammars":[{"name":"rust","highlights":["custom.scm"]}]}"#,
    )
    .unwrap();

    assert_eq!(
        discover_query(root, &parser, "rust"),
        Some((root.to_path_buf(), vec!["custom.scm".into()]))
    );
    fs::remove_file(root.join("custom.scm")).unwrap();
    assert_eq!(
        discover_query(root, &parser, "rust"),
        Some((parser, vec!["queries/highlights.scm".into()]))
    );
}
