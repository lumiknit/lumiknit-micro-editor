use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    time::{Duration, Instant},
};

pub(crate) fn resolve_path(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("Enter a file path".into());
    }
    let expanded = path
        .strip_prefix("~")
        .ok()
        .and_then(|rest| env::var_os("HOME").map(|home| PathBuf::from(home).join(rest)));
    let path = expanded.as_deref().unwrap_or(path);
    match fs::canonicalize(path) {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if fs::symlink_metadata(path).is_ok() {
                return Err(format!("{}: target does not exist", path.display()));
            }
            let name = path
                .file_name()
                .ok_or_else(|| "Enter a file path".to_owned())?;
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            fs::canonicalize(parent)
                .map(|parent| parent.join(name))
                .map_err(|error| format!("{}: {error}", path.display()))
        }
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Kind of a listed file, used to pick its theme style (`file_list.*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileKind {
    Directory,
    Symlink,
    Executable,
    Regular,
    Fifo,
    Socket,
    Device,
}

impl FileKind {
    /// Theme scope used to color entries of this kind.
    pub fn scope(self) -> &'static str {
        match self {
            Self::Directory => "file_list.directory",
            Self::Symlink => "file_list.symlink",
            Self::Executable => "file_list.executable",
            Self::Regular => "file_list.regular",
            Self::Fifo => "file_list.fifo",
            Self::Socket => "file_list.socket",
            Self::Device => "file_list.device",
        }
    }

    /// Classifies from the file type alone. `executable` is only called for regular files,
    /// so directories and symlinks never need a metadata lookup.
    fn from_type(file_type: fs::FileType, executable: impl FnOnce() -> bool) -> Self {
        if file_type.is_symlink() {
            return Self::Symlink;
        }
        if file_type.is_dir() {
            return Self::Directory;
        }
        if file_type.is_file() {
            return if executable() {
                Self::Executable
            } else {
                Self::Regular
            };
        }
        special_kind(file_type).unwrap_or(Self::Regular)
    }
}

#[cfg(unix)]
fn special_kind(file_type: fs::FileType) -> Option<FileKind> {
    use std::os::unix::fs::FileTypeExt;
    if file_type.is_fifo() {
        Some(FileKind::Fifo)
    } else if file_type.is_socket() {
        Some(FileKind::Socket)
    } else if file_type.is_block_device() || file_type.is_char_device() {
        Some(FileKind::Device)
    } else {
        None
    }
}

#[cfg(not(unix))]
fn special_kind(_: fs::FileType) -> Option<FileKind> {
    None
}

#[cfg(unix)]
fn is_executable(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &fs::Metadata) -> bool {
    false
}

/// Classifies a path without following symlinks. `None` if it cannot be stat'ed.
pub(crate) fn path_kind(path: &Path) -> Option<FileKind> {
    let metadata = fs::symlink_metadata(path).ok()?;
    Some(FileKind::from_type(metadata.file_type(), || {
        is_executable(&metadata)
    }))
}

/// Classifies a directory entry, reusing the type from `readdir` where possible.
pub(crate) fn entry_kind(entry: &fs::DirEntry) -> Option<FileKind> {
    let file_type = entry.file_type().ok()?;
    Some(FileKind::from_type(file_type, || {
        entry.metadata().is_ok_and(|metadata| is_executable(&metadata))
    }))
}

/// A workspace root, the files under it with their kinds, and whether the scan stopped before
/// it covered everything.
type Listing = (PathBuf, Vec<(PathBuf, FileKind)>, bool);

/// Most files a scan outside a git repository lists. Past it, the listing is truncated.
const WORKSPACE_FILE_LIMIT: usize = 20_000;

/// Time a scan outside a git repository may take. The scan runs on the UI thread, so it stops
/// early and the listing is truncated.
const WORKSPACE_SCAN_BUDGET: Duration = Duration::from_millis(300);

/// Whether a scan must stop: the file limit is reached or the time budget is spent.
fn scan_exhausted(files: usize, started: Instant) -> bool {
    files >= WORKSPACE_FILE_LIMIT || started.elapsed() > WORKSPACE_SCAN_BUDGET
}

/// Virtual file systems (unix) that a scan never enters: they are endless or hold no files a
/// user edits. Symlinked folders are never entered, since `DirEntry::file_type` does not follow
/// links, so a loop cannot happen.
fn is_virtual_tree(path: &Path) -> bool {
    cfg!(unix) && ["/proc", "/sys", "/dev"].iter().any(|root| path.starts_with(root))
}

/// How long a scanned listing is reused. Reopening the goto palette within this time does
/// not walk the tree again. The first open after it always scans.
const LISTING_TTL: Duration = Duration::from_secs(2);

struct CachedListing {
    cwd: PathBuf,
    hidden: bool,
    scanned: Instant,
    listing: Listing,
}

static LISTING: Mutex<Option<CachedListing>> = Mutex::new(None);

pub(super) fn workspace_files(hidden: bool) -> Result<Listing, String> {
    let current = env::current_dir().map_err(|error| error.to_string())?;
    if let Ok(cache) = LISTING.lock()
        && let Some(cached) = cache.as_ref()
        && cached.cwd == current
        && cached.hidden == hidden
        && cached.scanned.elapsed() < LISTING_TTL
    {
        return Ok(cached.listing.clone());
    }
    let listing = scan_workspace(current.clone(), hidden);
    if let Ok(mut cache) = LISTING.lock() {
        *cache = Some(CachedListing {
            cwd: current,
            hidden,
            scanned: Instant::now(),
            listing: listing.clone(),
        });
    }
    Ok(listing)
}

/// Lists the files under the git root of `current`, or under `current` outside a repository.
fn scan_workspace(current: PathBuf, hidden: bool) -> Listing {
    let root = git_at(&current)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| path_from_bytes(output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout)))
        .unwrap_or(current);
    if let Ok(output) = git_at(&root)
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .output()
        && output.status.success()
    {
        let files = output
            .stdout
            .split(|&byte| byte == 0)
            .filter(|path| !path.is_empty())
            .filter_map(|path| {
                let path = root.join(path_from_bytes(path));
                // Keep only entries that resolve to a file, as `Path::is_file` would.
                let kind = path_kind(&path)?;
                match kind {
                    FileKind::Directory => None,
                    FileKind::Symlink => path.is_file().then_some((path, kind)),
                    _ => Some((path, kind)),
                }
            })
            .collect();
        return (root, files, false);
    }
    let started = Instant::now();
    let mut folders = if is_virtual_tree(&root) {
        Vec::new()
    } else {
        vec![root.clone()]
    };
    let mut files = Vec::new();
    let mut truncated = false;
    'walk: while let Some(folder) = folders.pop() {
        if scan_exhausted(files.len(), started) {
            truncated = true;
            break;
        }
        let Ok(entries) = fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            if scan_exhausted(files.len(), started) {
                truncated = true;
                break 'walk;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_file() {
                let file_kind = entry_kind(&entry).unwrap_or(FileKind::Regular);
                files.push((entry.path(), file_kind));
            } else if kind.is_dir() {
                let name = entry.file_name();
                if (hidden || !name.to_string_lossy().starts_with('.'))
                    && name != ".git"
                    && name != "target"
                    && name != "node_modules"
                    && !is_virtual_tree(&entry.path())
                {
                    folders.push(entry.path());
                }
            }
        }
    }
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    (root, files, truncated)
}

/// A `git -C <directory>` command. Every git call in the app is built here.
pub(crate) fn git_at(directory: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(directory);
    cmd
}

pub(super) fn is_hidden(path: &Path) -> bool {
    path.components()
        .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
}

#[cfg(unix)]
fn path_from_bytes(path: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(path))
}

#[cfg(not(unix))]
fn path_from_bytes(path: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(path).as_ref())
}

#[cfg(all(test, unix))]
mod tests {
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
}
