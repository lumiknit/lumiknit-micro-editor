use super::{FileKind, path_kind};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

#[test]
fn classifies_entries_like_ls() {
    let dir = std::env::temp_dir().join(format!("lu-filekind-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("folder")).unwrap();
    fs::write(dir.join("plain.txt"), "text").unwrap();
    let script = dir.join("run.sh");
    fs::write(&script, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let link: PathBuf = dir.join("link");
    std::os::unix::fs::symlink(dir.join("plain.txt"), &link).unwrap();

    assert_eq!(path_kind(&dir.join("folder")), Some(FileKind::Directory));
    assert_eq!(path_kind(&dir.join("plain.txt")), Some(FileKind::Regular));
    assert_eq!(path_kind(&script), Some(FileKind::Executable));
    assert_eq!(path_kind(&link), Some(FileKind::Symlink));
    assert_eq!(path_kind(&dir.join("missing")), None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn every_kind_has_a_default_theme_style() {
    let theme = crate::theme::Theme::with_overrides(Default::default()).unwrap();
    for kind in [
        FileKind::Directory,
        FileKind::Symlink,
        FileKind::Executable,
        FileKind::Fifo,
        FileKind::Socket,
        FileKind::Device,
    ] {
        assert!(theme.style(kind.scope()).is_some(), "{kind:?}");
    }
    assert!(theme.style(FileKind::Regular.scope()).is_none());
}
