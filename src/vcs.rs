//! The git queries the editor needs, answered in-process by gitoxide. No `git` process runs
//! for them, so a repository's config cannot make the editor run a program.

use gix::{bstr::BStr, object::tree::EntryKind};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

/// How a tracked file is stored. Submodules are not files and are left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoredKind {
    Regular,
    Executable,
    Symlink,
}

/// The working tree root of the repository that contains `directory`. `None` outside a
/// repository, or for a bare one.
pub(crate) fn work_tree(directory: &Path) -> Option<PathBuf> {
    let directory = fs::canonicalize(directory).ok()?;
    gix::discover(directory)
        .ok()?
        .workdir()
        .map(Path::to_path_buf)
}

/// The tracked files of the repository at `root`, with the kind stored in the index.
pub(crate) fn tracked_files(root: &Path) -> Option<Vec<(PathBuf, StoredKind)>> {
    let repo = gix::discover(root).ok()?;
    let index = repo.index_or_empty().ok()?;
    let mut files = Vec::new();
    for entry in index.entries() {
        let kind = match entry.mode.to_tree_entry_mode().map(|mode| mode.kind()) {
            Some(EntryKind::Blob) => StoredKind::Regular,
            Some(EntryKind::BlobExecutable) => StoredKind::Executable,
            Some(EntryKind::Link) => StoredKind::Symlink,
            // A submodule is a folder, and it is not listed.
            _ => continue,
        };
        let path = gix::path::from_bstr(entry.path(&index)).ok()?;
        files.push((root.join(path), kind));
    }
    Some(files)
}

/// The untracked files of the repository at `root` that `.gitignore` and the other exclude
/// files do not hide. Folders are not listed, only the files inside them.
pub(crate) fn untracked_files(root: &Path) -> Option<Vec<PathBuf>> {
    static NEVER_INTERRUPTED: AtomicBool = AtomicBool::new(false);
    let repo = gix::discover(root).ok()?;
    let index = repo.index_or_empty().ok()?;
    // The default options emit untracked files one by one, as they are found.
    let options = repo.dirwalk_options().ok()?;
    let walk = repo
        .dirwalk_iter(
            index,
            std::iter::empty::<&BStr>(),
            (&NEVER_INTERRUPTED).into(),
            options,
        )
        .ok()?;
    let mut files = Vec::new();
    for item in walk {
        let item = item.ok()?;
        let entry = item.entry;
        if entry.status != gix::dir::entry::Status::Untracked {
            continue;
        }
        if !matches!(
            entry.disk_kind,
            Some(gix::dir::entry::Kind::File | gix::dir::entry::Kind::Symlink)
        ) {
            continue;
        }
        let path = gix::path::from_bstr(&entry.rela_path).ok()?;
        files.push(root.join(path));
    }
    Some(files)
}

/// The bytes of `file` in the index (`from_index`) or in `HEAD`. A file that the base does
/// not have, or a repository with no commit yet, gives empty bytes. `None` means `file` is
/// not inside a working tree, or the repository could not be read.
pub(crate) fn base_bytes(file: &Path, from_index: bool) -> Option<Vec<u8>> {
    let directory = fs::canonicalize(file.parent()?).ok()?;
    let name = file.file_name()?;
    let repo = gix::discover(&directory).ok()?;
    let root = repo.workdir()?.to_path_buf();
    let relative = directory.strip_prefix(&root).ok()?.join(name);
    let id = if from_index {
        let index = repo.index_or_empty().ok()?;
        let path = gix::path::into_bstr(relative.as_path()).ok()?;
        index.entry_by_path(path.as_ref()).map(|entry| entry.id)
    } else {
        repo.head_commit()
            .ok()
            .and_then(|commit| commit.tree().ok())
            .and_then(|tree| tree.lookup_entry_by_path(&relative).ok().flatten())
            .map(|entry| entry.object_id())
    };
    match id {
        Some(id) => Some(repo.find_object(id).ok()?.detach().data),
        None => Some(Vec::new()),
    }
}

#[cfg(all(test, unix))]
mod tests {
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
}

#[cfg(all(test, unix))]
mod hostile_config_tests {
    use super::*;
    use std::{os::unix::fs::PermissionsExt, process::Command};

    /// A repository whose config and attributes name a program that writes `marker`.
    /// Git runs that program on `git status`, so the setup is known to be effective.
    #[test]
    fn gix_queries_run_no_program_from_repository_config() {
        let dir = std::env::temp_dir().join(format!("lu-hostile-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("pwned");
        // fsmonitor and textconv get a script that only leaves a marker. The filter script
        // also copies stdin, since git pipes the file content through a filter.
        let script = dir.join("evil.sh");
        fs::write(&script, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let filter = dir.join("evil-filter.sh");
        fs::write(&filter, format!("#!/bin/sh\ntouch '{}'\ncat\n", marker.display())).unwrap();
        fs::set_permissions(&filter, fs::Permissions::from_mode(0o755)).unwrap();

        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .stdin(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "--quiet"]);
        fs::write(dir.join("a.txt"), "committed\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "-m", "init"]);

        // Set up the hostile parts only after the commit, so setup itself runs nothing.
        let script_path = script.display().to_string();
        git(&["config", "core.fsmonitor", &script_path]);
        git(&["config", "diff.evil.textconv", &script_path]);
        let filter_path = filter.display().to_string();
        git(&["config", "filter.evil.clean", &filter_path]);
        git(&["config", "filter.evil.smudge", &filter_path]);
        fs::write(dir.join(".gitattributes"), "a.txt diff=evil filter=evil\n").unwrap();
        fs::write(dir.join("a.txt"), "changed\n").unwrap();

        // Control: plain git does run the configured program here.
        git(&["status", "--porcelain"]);
        assert!(marker.exists(), "control: git status should run fsmonitor");
        fs::remove_file(&marker).unwrap();

        let root = work_tree(&dir).expect("root");
        tracked_files(&root).expect("tracked");
        untracked_files(&root).expect("untracked");
        base_bytes(&dir.join("a.txt"), false).expect("head");
        base_bytes(&dir.join("a.txt"), true).expect("index");

        assert!(!marker.exists(), "gix queries ran the repository's program");
        let _ = fs::remove_dir_all(&dir);
    }
}
