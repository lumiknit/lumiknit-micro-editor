use super::*;

#[test]
fn inherits_queries_in_order_without_duplicates_and_accepts_dotted_names() {
    let lookup = |name: &str| match name {
        "base" => Ok((QueryOrigin::Helix, "(base) @base\n".to_owned())),
        "middle" => Ok((
            QueryOrigin::Lu,
            "; inherits: base\n(middle) @middle\n".to_owned(),
        )),
        "robots.txt" => Ok((
            QueryOrigin::Helix,
            "; inherits: base, middle\n(child) @child\n".to_owned(),
        )),
        _ => Err(format!("missing {name}")),
    };
    let mut loaded = QuerySources::default();
    loaded.read_with("robots.txt", &lookup).unwrap();
    assert_eq!(loaded.body.matches("(base)").count(), 1);
    assert!(loaded.body.find("(base)").unwrap() < loaded.body.find("(middle)").unwrap());
    assert!(loaded.body.find("(middle)").unwrap() < loaded.body.find("(child)").unwrap());
    assert_eq!(
        loaded.files,
        vec![
            PathBuf::from("runtime/queries/helix/base/highlights.scm"),
            PathBuf::from("runtime/queries/lu/middle/highlights.scm"),
            PathBuf::from("runtime/queries/helix/robots.txt/highlights.scm"),
        ]
    );
    assert!(loaded.read_with("..", &lookup).is_err());
}

#[test]
fn builtin_helix_queries_include_common_languages() {
    assert!(helix_builtin::get("rust").is_some());
    assert!(helix_builtin::get("python").is_some());
    assert!(helix_builtin::get("typescript").is_some());
}
