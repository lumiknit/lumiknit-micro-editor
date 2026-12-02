use super::*;

fn texts(rows: Vec<Row>) -> Vec<String> {
    rows.into_iter().map(|row| row.text).collect()
}

#[test]
fn explorer_reads_a_folder_once_until_it_is_invalidated() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("first.txt"), "").unwrap();
    let explorer = Explorer::new(dir.path().to_path_buf(), false);
    let before = texts(explorer.rows("", false));
    assert!(before.iter().any(|name| name == "first.txt"));
    std::fs::write(dir.path().join("late.txt"), "").unwrap();
    let cached = texts(explorer.rows("", false));
    assert!(!cached.iter().any(|name| name == "late.txt"));
    explorer.refresh();
    let fresh = texts(explorer.rows("", false));
    assert!(fresh.iter().any(|name| name == "late.txt"));
}

#[test]
fn explorer_hidden_toggle_filters_the_cached_listing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".secret"), "").unwrap();
    std::fs::write(dir.path().join("open.txt"), "").unwrap();
    let explorer = Explorer::new(dir.path().to_path_buf(), false);
    assert!(
        !texts(explorer.rows("", false))
            .iter()
            .any(|name| name == ".secret")
    );
    assert!(
        texts(explorer.rows("", true))
            .iter()
            .any(|name| name == ".secret")
    );
}
