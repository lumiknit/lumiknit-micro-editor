use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

/// The app home directory. `LU_HOME` wins, then `$HOME/.lu`, then `%USERPROFILE%\.lu` on
/// Windows. Without any of them there is no home, and the user must set `LU_HOME`.
pub fn home() -> Result<PathBuf, String> {
    resolve_home(
        env::var_os("LU_HOME"),
        env::var_os("HOME"),
        env::var_os("USERPROFILE").filter(|_| cfg!(windows)),
    )
}

fn resolve_home(
    lu_home: Option<OsString>,
    home: Option<OsString>,
    user_profile: Option<OsString>,
) -> Result<PathBuf, String> {
    if let Some(dir) = non_empty(lu_home) {
        return Ok(PathBuf::from(dir));
    }
    non_empty(home)
        .or_else(|| non_empty(user_profile))
        .map(|home| PathBuf::from(home).join(".lu"))
        .ok_or_else(|| {
            "Cannot find a home directory. Set LU_HOME to the directory for lu's files.".into()
        })
}

/// The user config file, `config.toml` in the app home.
pub fn config() -> Result<PathBuf, String> {
    Ok(home()?.join("config.toml"))
}

/// The directory of installed Tree-sitter grammars.
pub fn tree_sitter() -> Result<PathBuf, String> {
    Ok(home()?.join("tree-sitter"))
}

fn non_empty(value: Option<OsString>) -> Option<OsString> {
    value.filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests;

/// Whether any execute bit is set. Off unix there are no such bits, so this is `false`
/// there, and callers decide executability some other way (such as `PATHEXT`).
pub fn has_execute_bits(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        false
    }
}

/// Canonicalizes `path` and, on Windows, drops the `\\?\` verbatim prefix when a normal
/// drive or UNC path represents the same location.
pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path).map(strip_verbatim_prefix)
}

#[cfg(windows)]
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    use std::path::{Component, Prefix};
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return path;
    };
    let mut clean = match prefix.kind() {
        Prefix::VerbatimDisk(drive) => PathBuf::from(format!("{}:\\", drive as char)),
        Prefix::VerbatimUNC(server, share) => {
            let mut raw = OsString::from(r"\\");
            raw.push(server);
            raw.push(r"\");
            raw.push(share);
            raw.push(r"\");
            PathBuf::from(raw)
        }
        _ => return path,
    };
    for component in components {
        if component != Component::RootDir {
            clean.push(component.as_os_str());
        }
    }
    clean
}

#[cfg(not(windows))]
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}
