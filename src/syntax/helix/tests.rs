use super::*;

#[test]
fn inherits_queries_in_order_without_duplicates_and_accepts_dotted_names() {
    let root = tempfile::tempdir().unwrap();
    for (name, body) in [
        ("base", "(base) @base\n"),
        ("middle", "; inherits: base\n(middle) @middle\n"),
        ("robots.txt", "; inherits: base, middle\n(child) @child\n"),
    ] {
        let folder = root.path().join(name);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join(QUERY), body).unwrap();
    }
    let mut loaded = QuerySources::default();
    loaded.read(root.path(), "robots.txt").unwrap();
    assert_eq!(loaded.body.matches("(base)").count(), 1);
    assert!(loaded.body.find("(base)").unwrap() < loaded.body.find("(middle)").unwrap());
    assert!(loaded.body.find("(middle)").unwrap() < loaded.body.find("(child)").unwrap());
    assert_eq!(loaded.files.len(), 3);
    assert!(loaded.read(root.path(), "..").is_err());
}
