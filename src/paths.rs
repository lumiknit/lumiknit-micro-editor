use std::{env, ffi::OsString, fs, path::PathBuf};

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
mod tests {
    use super::*;

    #[test]
    fn home_prefers_lu_home_then_home_then_user_profile() {
        let os = |text: &str| Some(OsString::from(text));
        assert_eq!(
            resolve_home(os("/custom"), os("/h"), os("/p")),
            Ok(PathBuf::from("/custom"))
        );
        assert_eq!(
            resolve_home(None, os("/h"), os("/p")),
            Ok(PathBuf::from("/h/.lu"))
        );
        assert_eq!(
            resolve_home(Some(OsString::new()), None, os("/p")),
            Ok(PathBuf::from("/p/.lu"))
        );
        let error = resolve_home(None, None, None).unwrap_err();
        assert!(error.contains("LU_HOME"), "{error}");
    }
}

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
