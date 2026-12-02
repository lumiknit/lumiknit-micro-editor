use super::*;

#[test]
fn language_report_keeps_repository_queries_inside_the_grammar_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, language_defaults("git-commit").unwrap()).unwrap();
    let config = Config::load(&path).unwrap();
    let query = config.languages.grammars["gitcommit"]
        .query
        .as_ref()
        .unwrap();
    assert_eq!(
        query.path,
        Path::new("crates/grammars/src/gitcommit/highlights.scm")
    );
}

#[test]
fn bare_option_names_are_files() {
    let cli = Cli::try_parse_from(["lu", "config", "commands", "diff"]).unwrap();
    assert_eq!(cli.files, ["config", "commands", "diff"].map(PathBuf::from));
    assert!(
        Cli::try_parse_from(["lu", "--config", "--print"])
            .unwrap()
            .config
    );
    assert!(Cli::try_parse_from(["lu", "--config", "config"]).is_err());
    assert!(Cli::try_parse_from(["lu", "--config", "--commands"]).is_err());
}

#[test]
fn short_flags_match_long_modes() {
    assert!(Cli::try_parse_from(["lu", "-g"]).unwrap().guide);
    assert!(Cli::try_parse_from(["lu", "-k"]).unwrap().keys);
    assert!(Cli::try_parse_from(["lu", "-t"]).unwrap().theme);
    assert!(Cli::try_parse_from(["lu", "-p", "-g"]).unwrap().print);
    let diff = Cli::try_parse_from(["lu", "-d", "old", "new"]).unwrap();
    assert_eq!(diff.diff, ["old", "new"].map(PathBuf::from));
    assert!(Cli::try_parse_from(["lu", "-d", "old"]).is_err());
}

#[test]
fn positions_split_from_existing_and_missing_names() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("a:12");
    std::fs::write(&real, "x").unwrap();
    let real_text = real.to_str().unwrap();
    let args = vec![
        PathBuf::from(real_text),
        PathBuf::from("src/main.rs:42:7"),
        PathBuf::from("notes.md:3"),
        PathBuf::from("+9"),
        PathBuf::from("other.txt"),
        PathBuf::from("weird:name"),
        PathBuf::from("trailing:"),
        PathBuf::from("c.rs:4:"),
    ];
    let targets = parse_targets(args);
    let target = |path: &str, line, column| Target {
        path: path.into(),
        line,
        column,
    };
    assert_eq!(targets[0], target(real_text, None, None));
    assert_eq!(targets[1], target("src/main.rs", Some(42), Some(7)));
    assert_eq!(targets[2], target("notes.md", Some(3), None));
    assert_eq!(targets[3], target("other.txt", Some(9), None));
    assert_eq!(targets[4], target("weird:name", None, None));
    assert_eq!(targets[5], target("trailing", None, None));
    assert_eq!(targets[6], target("c.rs", Some(4), None));
    assert_eq!(targets.len(), 7);
}
