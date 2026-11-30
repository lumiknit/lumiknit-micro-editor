use super::worker::{LazyWorker, Unavailable, recv_batch};
use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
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
        entry
            .metadata()
            .is_ok_and(|metadata| is_executable(&metadata))
    }))
}

/// A workspace root, the files under it with their kinds, and whether the scan stopped before
/// it covered everything.
type Listing = (PathBuf, Vec<(PathBuf, FileKind)>, bool);

/// Most files a scan outside a git repository lists. Past it, the listing is truncated.
const WORKSPACE_FILE_LIMIT: usize = 20_000;

/// Time a scan outside a git repository may take. It stops early and the listing is truncated.
const WORKSPACE_SCAN_BUDGET: Duration = Duration::from_millis(300);

/// Whether a scan must stop: the file limit is reached or the time budget is spent.
fn scan_exhausted(files: usize, started: Instant) -> bool {
    files >= WORKSPACE_FILE_LIMIT || started.elapsed() > WORKSPACE_SCAN_BUDGET
}

/// Virtual file systems (unix) that a scan never enters: they are endless or hold no files a
/// user edits. Symlinked folders are never entered, since `DirEntry::file_type` does not follow
/// links, so a loop cannot happen.
fn is_virtual_tree(path: &Path) -> bool {
    cfg!(unix)
        && ["/proc", "/sys", "/dev"]
            .iter()
            .any(|root| path.starts_with(root))
}

/// How long a scanned listing is reused. Reopening the goto palette within this time does
/// not walk the tree again. Past it, the palette shows the old listing while a new scan runs.
const LISTING_TTL: Duration = Duration::from_secs(2);

/// The workspace a scan lists: the folder, and whether hidden entries are walked.
#[derive(Clone, PartialEq, Eq)]
struct ScanKey {
    cwd: PathBuf,
    hidden: bool,
}

struct CachedListing {
    key: ScanKey,
    scanned: Instant,
    listing: Listing,
}

/// The workspace listing of the goto palette, owned by the app. Scans run on a worker thread,
/// so reading the listing never blocks.
#[derive(Default)]
pub(super) struct Workspace {
    worker: Option<LazyWorker<ScanKey, (ScanKey, Listing)>>,
    cache: Option<CachedListing>,
    /// The scan that was requested and has not finished yet.
    pending: Option<ScanKey>,
}

impl Workspace {
    /// The files of the workspace as the last scan found them. The listing comes from the
    /// cache, and a scan is queued when the cache is missing or older than `LISTING_TTL`. Until
    /// `poll` reports the scan, the listing may be empty, or an older listing of the same folder.
    pub(super) fn listing(&mut self, hidden: bool) -> Result<Listing, String> {
        let cwd = env::current_dir().map_err(|error| error.to_string())?;
        let key = ScanKey { cwd, hidden };
        let fresh = self
            .cache
            .as_ref()
            .is_some_and(|cached| cached.key == key && cached.scanned.elapsed() < LISTING_TTL);
        if !fresh && self.pending.as_ref() != Some(&key) {
            self.request_scan(key.clone());
        }
        Ok(match &self.cache {
            Some(cached) if cached.key.cwd == key.cwd => cached.listing.clone(),
            _ => (key.cwd, Vec::new(), false),
        })
    }

    /// Queues a scan of `key` on the worker. If no worker thread can run, the scan runs here.
    fn request_scan(&mut self, key: ScanKey) {
        let worker = self
            .worker
            .get_or_insert_with(|| LazyWorker::new("workspace", run_scans));
        match worker.submit(key.clone()) {
            Ok(()) => self.pending = Some(key),
            Err(Unavailable) => {
                let listing = scan_workspace(key.cwd.clone(), key.hidden);
                self.store(key, listing);
            }
        }
    }

    fn store(&mut self, key: ScanKey, listing: Listing) {
        self.cache = Some(CachedListing {
            key,
            scanned: Instant::now(),
            listing,
        });
    }

    /// Takes the scans that finished since the last call. Returns whether the listing changed.
    pub(super) fn poll(&mut self) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        let finished: Vec<(ScanKey, Listing)> = worker.results.try_iter().collect();
        let changed = !finished.is_empty();
        for (key, listing) in finished {
            if self.pending.as_ref() == Some(&key) {
                self.pending = None;
            }
            self.store(key, listing);
        }
        changed
    }

    /// Whether a workspace scan is running.
    pub(super) fn scanning(&self) -> bool {
        self.pending.is_some()
    }
}

/// Runs queued scans. Of a batch only the newest is scanned, since the others are stale.
fn run_scans(jobs: mpsc::Receiver<ScanKey>, results: mpsc::Sender<(ScanKey, Listing)>) {
    while let Some(mut batch) = recv_batch(&jobs) {
        let Some(key) = batch.pop() else {
            continue;
        };
        let listing = scan_workspace(key.cwd.clone(), key.hidden);
        if results.send((key, listing)).is_err() {
            break;
        }
    }
}

/// The NUL-terminated records of `git ls-files -z` output.
fn records<'a>(output: &'a [u8]) -> impl Iterator<Item = &'a [u8]> + 'a {
    output
        .split(|&byte| byte == 0)
        .filter(|record| !record.is_empty())
}

/// The output of `git ls-files -z <args>` in `root`, or `None` if git fails.
fn git_ls_files(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = git_at(root)
        .arg("ls-files")
        .arg("-z")
        .args(args)
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

/// Whether a listed path is a file: a folder never is, and a symlink only when it resolves to
/// a file, as `Path::is_file` would.
fn is_listed_file(path: &Path, kind: FileKind) -> bool {
    match kind {
        FileKind::Directory => false,
        FileKind::Symlink => path.is_file(),
        _ => true,
    }
}

/// The files of a git repository at `root`: tracked files, then untracked ones. The kind of a
/// tracked file comes from its index mode, so it needs no lstat. Only untracked files are
/// stat'ed. `None` if git fails.
fn git_files(root: &Path) -> Option<Vec<(PathBuf, FileKind)>> {
    let staged = git_ls_files(root, &["--stage"])?;
    let deleted = git_ls_files(root, &["--deleted"])?;
    let untracked = git_ls_files(root, &["--others", "--exclude-standard"])?;
    let deleted: HashSet<&[u8]> = records(&deleted).collect();
    let mut files = Vec::new();
    for record in records(&staged) {
        // Each record is `<mode> <object> <stage>TAB<path>`.
        let Some(tab) = record.iter().position(|&byte| byte == b'\t') else {
            continue;
        };
        let (meta, name) = (&record[..tab], &record[tab + 1..]);
        if deleted.contains(name) {
            continue;
        }
        let kind = match meta.split(|&byte| byte == b' ').next() {
            Some(b"100755") => FileKind::Executable,
            Some(b"120000") => FileKind::Symlink,
            // A submodule is a folder.
            Some(b"160000") => continue,
            _ => FileKind::Regular,
        };
        let path = root.join(path_from_bytes(name));
        if is_listed_file(&path, kind) {
            files.push((path, kind));
        }
    }
    for name in records(&untracked) {
        let path = root.join(path_from_bytes(name));
        let Some(kind) = path_kind(&path) else {
            continue;
        };
        if is_listed_file(&path, kind) {
            files.push((path, kind));
        }
    }
    Some(files)
}

/// Lists the files under the git root of `current`, or under `current` outside a repository.
/// Runs on the worker thread.
fn scan_workspace(current: PathBuf, hidden: bool) -> Listing {
    let root = git_at(&current)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| path_from_bytes(output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout)))
        .unwrap_or(current);
    if let Some(files) = git_files(&root) {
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
