use super::*;
use std::time::Instant;

fn finish(grep: &mut Grep) {
    let start = Instant::now();
    while grep.is_searching() {
        grep.poll();
        thread::sleep(Duration::from_millis(5));
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "search did not finish"
        );
    }
    grep.poll();
}

fn search(pattern: &str, files: Vec<PathBuf>) -> Grep {
    let mut grep = Grep::default();
    grep.search(pattern, files, GrepOptions::default());
    finish(&mut grep);
    grep
}

#[test]
fn finds_lines_and_skips_binary_and_invalid_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let text = dir.path().join("text.txt");
    let binary = dir.path().join("bin.dat");
    let bad = dir.path().join("bad.txt");
    fs::write(&text, "first\n  Hello there\nnothing\nhello again\n").unwrap();
    fs::write(&binary, b"hello\0hello").unwrap();
    fs::write(&bad, [b'h', b'i', 0xff, b'\n']).unwrap();
    let grep = search("hello", vec![text.clone(), binary, bad]);
    assert_eq!(grep.status, Status::Done);
    let found: Vec<_> = grep
        .matches
        .iter()
        .map(|m| (m.path.clone(), m.line, m.column, m.text.clone()))
        .collect();
    assert_eq!(
        found,
        [
            (text.clone(), 2, 3, "Hello there".into()),
            (text, 4, 1, "hello again".into()),
        ]
    );
}

#[test]
fn smart_case_ignores_case_only_without_uppercase() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("case.txt");
    fs::write(&file, "Hello\nhello\n").unwrap();
    assert_eq!(search("hello", vec![file.clone()]).matches.len(), 2);
    assert_eq!(search("Hello", vec![file]).matches.len(), 1);
}

#[test]
fn invalid_regex_is_reported_not_searched() {
    let mut grep = Grep::default();
    grep.search("(", Vec::new(), GrepOptions::default());
    assert!(grep.error.is_some());
    assert!(!grep.is_searching());
    assert!(grep.matches.is_empty());
}

#[test]
fn latest_query_wins_and_old_results_never_show() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("words.txt");
    fs::write(&file, "alpha\nbeta\nalpha beta\n").unwrap();
    let mut grep = Grep::default();
    grep.search("alpha", vec![file.clone()], GrepOptions::default());
    grep.search("beta", vec![file], GrepOptions::default());
    finish(&mut grep);
    assert_eq!(grep.matches.len(), 2);
    assert!(grep.matches.iter().all(|m| m.text.contains("beta")));
}

#[test]
fn cancel_drops_the_search() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("cancel.txt");
    fs::write(&file, "match\n").unwrap();
    let mut grep = Grep::default();
    grep.search("match", vec![file], GrepOptions::default());
    grep.cancel();
    thread::sleep(Duration::from_millis(150));
    grep.poll();
    assert_eq!(grep.status, Status::Idle);
    assert!(grep.matches.is_empty());
}

#[test]
fn results_stop_at_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("many.txt");
    fs::write(&file, "x\n".repeat(60)).unwrap();
    let options = GrepOptions {
        max_matches: 10,
        ..GrepOptions::default()
    };
    let mut grep = Grep::default();
    grep.search("x", vec![file], options);
    finish(&mut grep);
    assert_eq!(grep.status, Status::Capped);
    assert_eq!(grep.matches.len(), 10);
}
