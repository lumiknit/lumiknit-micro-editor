//! The file explorer and save-as: a folder listing that is read once and filtered by the
//! query.

use super::list::Row;
use crate::app::files::{FileKind, entry_kind};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
};

pub struct Explorer {
    pub root: PathBuf,
    /// Save-as mode: a name that does not exist yet is offered as a row.
    pub save: bool,
    /// Cached listing. Cleared on navigation into a folder and by F5.
    listing: RefCell<Option<Listing>>,
}

/// The folder last browsed, read once when it was entered. `entries` is `None` when the
/// folder could not be read. Hidden entries are kept, so the hidden toggle filters without
/// reading again.
struct Listing {
    folder: PathBuf,
    entries: Option<Vec<ListedEntry>>,
}

#[derive(Clone)]
struct ListedEntry {
    file: bool,
    name: String,
    path: PathBuf,
    kind: FileKind,
}

impl Explorer {
    pub fn new(root: PathBuf, save: bool) -> Self {
        Self {
            root,
            save,
            listing: RefCell::new(None),
        }
    }

    /// Moves into `root` and forgets the cached listing.
    pub fn enter(&mut self, root: PathBuf) {
        self.root = root;
        self.refresh();
    }

    /// Forgets the cached listing, so the next rows read the folder again (F5).
    pub fn refresh(&self) {
        self.listing.take();
    }

    /// The rows for `input`: the folder's entries that start with its last part.
    pub fn rows(&self, input: &str, hidden: bool) -> Vec<Row> {
        self.rows_with_total(input, hidden).0
    }

    /// The rows for `input`, and how many rows the folder of `input` has before the filter,
    /// for the `matched / total` count. Both come from one read of the folder.
    pub fn rows_with_total(&self, input: &str, hidden: bool) -> (Vec<Row>, usize) {
        explorer_rows(&self.root, input, self.save, hidden, &self.listing)
    }
}

/// Whether an entry name is hidden, such as `.git`. Hidden names are listed only on request.
pub fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.')
}

/// The rows for `input`, and the total of the folder's rows before the filter. A folder that
/// cannot be read has no rows.
fn explorer_rows(
    root: &Path,
    input: &str,
    save: bool,
    hidden: bool,
    listing: &RefCell<Option<Listing>>,
) -> (Vec<Row>, usize) {
    let path = Path::new(input);
    let path = match (path.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => root.join(path),
    };
    let browsing = input.is_empty()
        || input.ends_with(std::path::is_separator)
        || matches!(input, "." | ".." | "~");
    let (folder, filter) = if browsing {
        (path.as_path(), String::new())
    } else {
        (
            path.parent().unwrap_or(root),
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase(),
        )
    };
    let mut cache = listing.borrow_mut();
    if cache
        .as_ref()
        .is_none_or(|cached| cached.folder.as_path() != folder)
    {
        *cache = Some(Listing {
            folder: folder.to_path_buf(),
            entries: read_folder(folder),
        });
    }
    let Some(listed) = cache.as_ref().and_then(|cached| cached.entries.as_deref()) else {
        return (Vec::new(), 0);
    };
    // The folder's rows with no filter: its visible entries, and the two rows of browsing.
    let total = listed
        .iter()
        .filter(|entry| hidden || !is_hidden_name(&entry.name))
        .count()
        + 2;
    let mut rows = Vec::new();
    let mut push = |path: PathBuf, text: String, kind: Option<FileKind>| {
        rows.push(Row {
            index: 0,
            text,
            shortcut: None,
            path: Some(path),
            kind,
            location: 0,
        });
    };
    let mut entries: Vec<_> = listed
        .iter()
        .filter(|entry| {
            !((!hidden && is_hidden_name(&entry.name) && !filter.starts_with('.'))
                || !entry.name.to_lowercase().starts_with(&filter))
        })
        .map(|entry| {
            (
                entry.file,
                entry.name.clone(),
                entry.path.clone(),
                entry.kind,
            )
        })
        .collect();
    if browsing {
        push(folder.join(".."), "../".into(), Some(FileKind::Directory));
        push(
            folder.to_owned(),
            format!("./  {}", folder.display()),
            Some(FileKind::Directory),
        );
    } else if !path.is_dir() && (save || entries.is_empty() || !path.exists()) {
        let status = if path.exists() { "exists" } else { "new file" };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        push(path.clone(), format!("{name} ({status})"), None);
        entries.retain(|(_, _, entry, _)| entry != &path);
    }
    entries.sort_unstable_by(|a, b| (a.2 != path, a).cmp(&(b.2 != path, b)));
    for (file, name, path, kind) in entries {
        let text = if file { name } else { format!("{name}/") };
        push(path, text, Some(kind));
    }
    for (index, row) in rows.iter_mut().enumerate() {
        row.index = index;
    }
    (rows, total)
}

/// Reads one folder. `None` when it cannot be read.
fn read_folder(folder: &Path) -> Option<Vec<ListedEntry>> {
    let entries = std::fs::read_dir(folder).ok()?;
    Some(
        entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let path = entry.path();
                let kind = entry_kind(&entry)?;
                let file = match kind {
                    FileKind::Directory => false,
                    FileKind::Symlink => !path.is_dir(),
                    _ => true,
                };
                Some(ListedEntry {
                    file,
                    name,
                    path,
                    kind,
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests;
