use super::*;

impl Buffer {
    /// The encoding the file is read and saved in.
    pub fn encoding(&self) -> TextEncoding {
        self.encoding
    }

    /// Whether the text can be saved in `encoding`. Otherwise a save fails.
    #[cfg(test)]
    pub fn can_encode(&self, encoding: TextEncoding) -> bool {
        encode(&self.text.to_string(), encoding).is_some()
    }

    /// Whether the file on disk still matches the last read or save, by size and modification
    /// time. Unnamed buffers are always unchanged.
    pub fn disk_state(&self) -> DiskState {
        let Some(path) = &self.path else {
            return DiskState::Unchanged;
        };
        match fs::metadata(path) {
            Ok(metadata) if Some(DiskStamp::of(&metadata)) == self.stamp => DiskState::Unchanged,
            Ok(_) => DiskState::Changed,
            Err(error) if error.kind() == io::ErrorKind::NotFound && self.stamp.is_some() => {
                DiskState::Deleted
            }
            Err(_) => DiskState::Unchanged,
        }
    }

    /// Reads `path` again in `codec`, such as to reopen it with another encoding.
    pub fn reload(path: &Path, codec: &'static Encoding) -> io::Result<Self> {
        let (text, encoding) = read_file(path, codec)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "File no longer exists"))?;
        let mut buffer = Self::from_text(Some(path.to_owned()), text.clone(), Some(text));
        buffer.encoding = encoding;
        Ok(buffer)
    }

    /// Takes `fresh`, a buffer just read from the same file in the same encoding, as the new
    /// state of this buffer. The part of the text that differs becomes one undoable edit, so
    /// undo goes back to the old text, which is dirty. Selections move with the text. The
    /// stamp and saved text become those of `fresh`, so the buffer is clean. Returns the
    /// change, or `None` when the texts were already equal.
    pub fn adopt_disk_text(&mut self, fresh: Buffer, undo_limit: usize) -> Option<ChangeSet> {
        let Buffer {
            text,
            saved,
            stamp,
            crlf,
            detected_indent,
            ..
        } = fresh;
        let change = if self.text == text {
            None
        } else {
            let (start, old_end, new_end) = changed_span(&self.text, &text);
            let inserted = text.slice(start..new_end).to_string();
            self.apply_format_edits(vec![(start..old_end, inserted)], undo_limit)
        };
        self.saved = saved;
        self.stamp = stamp;
        self.saved_revision = self.revision;
        self.crlf = crlf;
        self.detected_indent = detected_indent;
        self.editing = self
            .options
            .clone()
            .resolve(detected_indent, self.auto_detect_indent);
        self.goal_columns.clear();
        self.group = None;
        change
    }

    #[cfg(test)]
    pub(super) fn disk_changed(&self) -> io::Result<bool> {
        match &self.path {
            Some(path) => Ok(self.read_saved_form(path)? != self.saved),
            None => Ok(false),
        }
    }

    /// The file's text decoded with the buffer's encoding. `None` when it is missing.
    pub(super) fn read_saved_form(&self, path: &Path) -> io::Result<Option<Rope>> {
        Ok(read_file(path, self.encoding.codec)?.map(|(text, _)| text))
    }

    /// Whether the file at `path` still holds what the buffer was read or saved from. For
    /// another path, the file must be missing. The file is read only when its stamp differs.
    pub(super) fn disk_matches(&self, path: &Path) -> io::Result<bool> {
        let (expected_stamp, expected) = if self.path.as_deref() == Some(path) {
            (self.stamp, self.saved.as_ref())
        } else {
            (None, None)
        };
        if disk_stamp(path) == expected_stamp {
            return Ok(true);
        }
        Ok(self.read_saved_form(path)?.as_ref() == expected)
    }

    /// Saves in the buffer's encoding. See `save_as` for `atomic`.
    #[cfg(test)]
    pub fn save(&mut self, path: PathBuf, force: bool, atomic: bool) -> io::Result<()> {
        self.save_as(path, force, self.encoding, atomic)
    }

    /// Saves to `path` in `encoding`. The buffer keeps `encoding` only when the save succeeds.
    /// Characters that `encoding` cannot represent fail the save, and nothing is written.
    /// With `atomic`, an existing file is replaced by a rename when that is safe. Otherwise,
    /// and always when `atomic` is false, the resolved target is rewritten in place.
    pub fn save_as(
        &mut self,
        path: PathBuf,
        force: bool,
        encoding: TextEncoding,
        atomic: bool,
    ) -> io::Result<()> {
        if !force && !self.disk_matches(&path)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "File exists or changed on disk. Use Reload Buffer or Overwrite File.",
            ));
        }
        let target = resolve_link(&path)?;
        let parent = target
            .parent()
            .ok_or_else(|| io::Error::other("Missing parent directory"))?;
        if !parent.is_dir() {
            // Folders are not created on save, so a typo in a new path stays visible.
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Folder does not exist: {}", parent.display()),
            ));
        }
        let bytes = encode(&self.text.to_string(), encoding).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Some characters cannot be saved as {}", encoding.name()),
            )
        })?;
        write_file(&target, &bytes, force, atomic)?;
        self.stamp = disk_stamp(&path);
        self.path = Some(path);
        self.saved = Some(self.text.clone());
        self.saved_revision = self.revision;
        self.group = None;
        self.encoding = encoding;
        Ok(())
    }
}

/// Size and modification time of a file. A change in either means the file may differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DiskStamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl DiskStamp {
    fn of(metadata: &fs::Metadata) -> Self {
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
        }
    }
}

pub(super) fn disk_stamp(path: &Path) -> Option<DiskStamp> {
    fs::metadata(path).ok().as_ref().map(DiskStamp::of)
}

/// What the file on disk is compared to: unchanged, changed, or gone since the buffer was
/// read or saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskState {
    Unchanged,
    Changed,
    Deleted,
}

/// Bytes read first, to spot binary content before the whole file is read.
const SNIFF_BYTES: u64 = 8 * 1024;

/// The message for a file that cannot be edited as text.
pub const NOT_TEXT: &str = "Binary or non-UTF-8 file";

/// The message for a file that is not valid UTF-8. The app then asks for an encoding.
pub const NOT_UTF8: &str = "Not valid UTF-8";

/// The message for `path` when it cannot be edited as text.
pub fn not_text_error(path: &Path) -> String {
    format!("{NOT_TEXT}: {}", path.display())
}

/// Whether `error` says the file is valid text in some other encoding, not that it is binary.
pub fn is_not_utf8(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::InvalidData && error.to_string() == NOT_UTF8
}

/// Reads the first 8 KB of `file`. The caller reads the rest.
pub(super) fn read_head(file: &mut fs::File) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    file.take(SNIFF_BYTES).read_to_end(&mut head)?;
    Ok(head)
}

/// Whether the first 8 KB hold a NUL byte, which marks a binary file. UTF-16 text is not
/// binary, though: it has NUL bytes, and it is marked by a byte order mark.
pub(super) fn is_binary_head(head: &[u8]) -> bool {
    head.contains(&0) && !has_utf16_bom(head)
}

/// Checks only the first 8 KB of `path` for NUL bytes, which mark a binary file. Cheap enough
/// to run before startup. The whole file is still validated when it is opened.
pub fn check_text_head(path: &Path) -> Result<(), String> {
    let mut file = fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let head = read_head(&mut file).map_err(|error| format!("{}: {error}", path.display()))?;
    if is_binary_head(&head) {
        return Err(not_text_error(path));
    }
    Ok(())
}

/// Reads `path` as text in `codec`. A binary file (NUL in the first 8 KB) fails with
/// [`NOT_TEXT`], unless `codec` is UTF-16, where NUL bytes are normal. Bytes that `codec`
/// cannot decode fail with [`NOT_UTF8`] for UTF-8, or "Not valid <encoding>" otherwise. All
/// fail with kind `InvalidData`.
pub(super) fn read_text(path: &Path, codec: &'static Encoding) -> io::Result<(Rope, TextEncoding)> {
    let mut file = fs::File::open(path)?;
    let mut bytes = read_head(&mut file)?;
    if is_binary_head(&bytes) && !is_utf16(codec) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, NOT_TEXT));
    }
    file.read_to_end(&mut bytes)?;
    let (text, encoding) = decode(&bytes, codec).ok_or_else(|| {
        let message = if is_utf8(codec) {
            NOT_UTF8.to_owned()
        } else {
            format!("Not valid {}", codec.name())
        };
        io::Error::new(io::ErrorKind::InvalidData, message)
    })?;
    Ok((Rope::from_str(&text), encoding))
}

pub(super) fn read_file(
    path: &Path,
    codec: &'static Encoding,
) -> io::Result<Option<(Rope, TextEncoding)>> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => read_text(path, codec).map(Some),
        Ok(_) => Err(io::Error::other("Expected a regular file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Follows a chain of symlinks to the path that a write must go to. Writing over a symlink
/// with a rename would replace the link with a regular file. A dangling link resolves to its
/// missing target.
pub(super) fn resolve_link(path: &Path) -> io::Result<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..40 {
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let link = fs::read_link(&current)?;
                current = if link.is_absolute() {
                    link
                } else {
                    current.parent().unwrap_or(Path::new(".")).join(link)
                };
            }
            _ => return Ok(current),
        }
    }
    Err(io::Error::other("Too many levels of symbolic links"))
}

/// Writes `bytes` to `target`, which is not a symlink. With `atomic`, an existing file is
/// replaced by renaming a temporary file over it, so a crash never leaves a half-written
/// file, and a new file is created with a rename. Only when `replace` is set may an existing
/// file be replaced. The file is written in place instead when `atomic` is false, or when a
/// rename would lose something: a hard link (the other names would be split off), the owner
/// (which cannot be kept without root), or a folder that does not allow a temporary file.
pub(super) fn write_file(
    target: &Path,
    bytes: &[u8],
    replace: bool,
    atomic: bool,
) -> io::Result<()> {
    let metadata = match fs::metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return if atomic {
                write_new(target, bytes, replace)
            } else {
                create_in_place(target, bytes, replace)
            };
        }
        Err(error) => return Err(error),
    };
    if !metadata.is_file() {
        return Err(io::Error::other("Expected a regular file"));
    }
    if atomic && !is_hard_linked(&metadata) {
        let staged = match stage(target, bytes, &metadata) {
            Ok(staged) => staged,
            // The folder does not allow a temporary file, so the file is written in place.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                return write_in_place(target, bytes);
            }
            // Any other failure, such as a full disk, is reported. The file is left untouched.
            Err(error) => return Err(error),
        };
        match keep_owner(staged.path(), &metadata) {
            Ok(()) => {
                return staged
                    .persist(target)
                    .map(|_| ())
                    .map_err(|error| error.error);
            }
            // Without root the owner cannot be kept, so the file is written in place instead.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
            Err(error) => return Err(error),
        }
    }
    write_in_place(target, bytes)
}

/// Creates `target` in place, which fails if the file appeared meanwhile unless `replace` is
/// set. Used for a new file when `atomic_save` is off.
pub(super) fn create_in_place(target: &Path, bytes: &[u8], replace: bool) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).truncate(true);
    if replace {
        options.create(true);
    } else {
        options.create_new(true);
    }
    let mut file = options.open(target)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Creates `target` with a rename, which fails if the file appeared meanwhile unless
/// `replace` is set.
pub(super) fn write_new(target: &Path, bytes: &[u8], replace: bool) -> io::Result<()> {
    let parent = target.parent().unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.as_file_mut().write_all(bytes)?;
    file.as_file().sync_all()?;
    let persisted = if replace {
        file.persist(target)
    } else {
        file.persist_noclobber(target)
    };
    persisted.map(|_| ()).map_err(|error| error.error)
}

/// Writes `bytes` to a temporary file beside `target`, with the permissions of the existing
/// file `metadata`. The owner is set by the caller. An error means nothing was replaced.
pub(super) fn stage(
    target: &Path,
    bytes: &[u8],
    metadata: &fs::Metadata,
) -> io::Result<tempfile::NamedTempFile> {
    let parent = target.parent().unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.as_file_mut().write_all(bytes)?;
    file.as_file().set_permissions(metadata.permissions())?;
    file.as_file().sync_all()?;
    Ok(file)
}

/// Rewrites the file in place. The file keeps its inode, owner, and hard links.
///
/// The old bytes are overwritten rather than truncated first, and the length is set last. If
/// the write fails (for example, the disk is full), the file is never left empty. It may
/// hold a mix of old and new bytes, and the error is returned to the user.
pub(super) fn write_in_place(target: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new().write(true).open(target)?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()
}

#[cfg(unix)]
pub(super) fn is_hard_linked(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.nlink() > 1
}

#[cfg(not(unix))]
pub(super) fn is_hard_linked(_: &fs::Metadata) -> bool {
    false
}

/// Gives the temporary file the owner and group of the original. Changing them needs
/// privileges, so a failure makes the caller write in place instead.
#[cfg(unix)]
pub(super) fn keep_owner(temp: &Path, original: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, chown};
    let current = fs::metadata(temp)?;
    if current.uid() == original.uid() && current.gid() == original.gid() {
        return Ok(());
    }
    chown(temp, Some(original.uid()), Some(original.gid()))
}

#[cfg(not(unix))]
pub(super) fn keep_owner(_: &Path, _: &fs::Metadata) -> io::Result<()> {
    Ok(())
}
