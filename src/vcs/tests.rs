use super::*;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .status()
        .expect("run git");
    assert!(status.success(), "git {args:?}");
}

/// Tracked, deleted, modified, ignored, and untracked files in one repository.
#[test]
fn answers_match_git_for_a_mixed_repository() {
    let dir = std::env::temp_dir().join(format!("lu-vcs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("sub")).unwrap();
    git(&dir, &["init", "--quiet"]);
    fs::write(dir.join("a.txt"), "committed\n").unwrap();
    fs::write(dir.join("gone.txt"), "x\n").unwrap();
    fs::write(dir.join(".gitignore"), "ignored.txt\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "--quiet", "-m", "init"]);
    fs::write(dir.join("a.txt"), "changed\n").unwrap();
    fs::remove_file(dir.join("gone.txt")).unwrap();
    fs::write(dir.join("sub/new.txt"), "new\n").unwrap();
    fs::write(dir.join("ignored.txt"), "ignored\n").unwrap();
    fs::write(dir.join("staged.txt"), "staged\n").unwrap();
    git(&dir, &["add", "staged.txt"]);

    let root = work_tree(&dir).expect("repository root");
    assert_eq!(root, fs::canonicalize(&dir).unwrap());

    let mut untracked: Vec<_> = untracked_files(&root)
        .unwrap()
        .into_iter()
        .map(|p| p.strip_prefix(&root).unwrap().to_path_buf())
        .collect();
    untracked.sort();
    assert_eq!(untracked, vec![PathBuf::from("sub/new.txt")]);

    let tracked: Vec<_> = tracked_files(&root)
        .unwrap()
        .into_iter()
        .map(|(p, _)| p.strip_prefix(&root).unwrap().to_path_buf())
        .collect();
    assert!(tracked.contains(&PathBuf::from("a.txt")));
    assert!(tracked.contains(&PathBuf::from("staged.txt")));
    assert!(tracked.contains(&PathBuf::from("gone.txt")));

    assert_eq!(
        base_bytes(&dir.join("a.txt"), false).unwrap(),
        b"committed\n"
    );
    assert_eq!(
        base_bytes(&dir.join("staged.txt"), true).unwrap(),
        b"staged\n"
    );
    assert_eq!(base_bytes(&dir.join("staged.txt"), false).unwrap(), b"");
    assert_eq!(base_bytes(&dir.join("sub/new.txt"), false).unwrap(), b"");
    assert!(base_bytes(&std::env::temp_dir().join("lu-no-repo-here/x"), false).is_none());

    let _ = fs::remove_dir_all(&dir);
}
