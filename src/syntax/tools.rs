use std::{
    env,
    ffi::OsStr,
    fs,
    io::{self, BufRead, IsTerminal, Write},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Debug, Default)]
pub(super) struct ExternalTools {
    pub git: Option<PathBuf>,
    pub tree_sitter: Option<PathBuf>,
    pub curl: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ToolNeed {
    #[default]
    Unused,
    Fallback,
    Required,
}

impl ToolNeed {
    pub fn merge(&mut self, other: Self) {
        if other > *self {
            *self = other;
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PredictedTools {
    pub git: ToolNeed,
    pub tree_sitter: ToolNeed,
    pub curl: ToolNeed,
}

impl PredictedTools {
    pub fn any(&self) -> bool {
        self.git != ToolNeed::Unused
            || self.tree_sitter != ToolNeed::Unused
            || self.curl != ToolNeed::Unused
    }
}

pub(super) fn git_with(program: Option<&Path>, directory: &Path) -> Command {
    let mut cmd = Command::new(program.unwrap_or_else(|| Path::new("git")));
    cmd.arg("-C").arg(directory).args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.symlinks=false",
        "-c",
        "protocol.ext.allow=never",
    ]);
    cmd
}

pub(super) fn resolve_executable(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH");
    #[cfg(windows)]
    let pathext = env::var_os("PATHEXT");
    #[cfg(not(windows))]
    let pathext: Option<&OsStr> = None;
    resolve_executable_in(name, path_var.as_deref(), pathext.as_deref())
}

pub(super) fn resolve_executable_in(
    name: &str,
    path_var: Option<&OsStr>,
    pathext: Option<&OsStr>,
) -> Option<PathBuf> {
    let path_var = path_var?;
    for dir in env::split_paths(path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if let Some(found) = find_in_dir(&dir, name, pathext) {
            return Some(found);
        }
    }
    None
}

#[cfg(windows)]
fn find_in_dir(dir: &Path, name: &str, pathext: Option<&OsStr>) -> Option<PathBuf> {
    if Path::new(name).extension().is_some() {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let pathext = pathext
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or(".COM;.EXE;.BAT;.CMD");
    for ext in pathext.split(';').filter(|ext| !ext.is_empty()) {
        let candidate = dir.join(format!("{name}{ext}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(not(windows))]
fn find_in_dir(dir: &Path, name: &str, _pathext: Option<&OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let candidate = dir.join(name);
    let metadata = fs::metadata(&candidate).ok()?;
    (metadata.is_file() && metadata.permissions().mode() & 0o111 != 0).then_some(candidate)
}

fn format_tool_path(path: &Path) -> String {
    match fs::canonicalize(path) {
        Ok(canonical) if canonical != path => {
            format!("{} (-> {})", path.display(), canonical.display())
        }
        _ => path.display().to_string(),
    }
}

pub(super) fn confirm_tools(
    need: &PredictedTools,
    assume_yes: bool,
) -> Result<ExternalTools, String> {
    if !need.any() {
        return Ok(ExternalTools::default());
    }

    let entries = [
        ("git", need.git),
        ("tree-sitter", need.tree_sitter),
        ("curl", need.curl),
    ];

    let mut tools = ExternalTools::default();
    let mut missing_required = Vec::new();
    eprintln!("External commands to be used:");
    for (name, level) in entries {
        if level == ToolNeed::Unused {
            continue;
        }
        let resolved = resolve_executable(name);
        let suffix = if level == ToolNeed::Fallback {
            " (fallback)"
        } else {
            ""
        };
        match &resolved {
            Some(path) => eprintln!("  {name}{suffix}: {}", format_tool_path(path)),
            None => {
                eprintln!("  {name}{suffix}: not found in PATH");
                if level == ToolNeed::Required {
                    missing_required.push(name);
                }
            }
        }
        match name {
            "git" => tools.git = resolved,
            "tree-sitter" => tools.tree_sitter = resolved,
            "curl" => tools.curl = resolved,
            _ => {}
        }
    }

    if !missing_required.is_empty() {
        return Err(format!(
            "Required external command(s) not found in PATH: {}",
            missing_required.join(", ")
        ));
    }

    if assume_yes {
        return Ok(tools);
    }

    if !io::stdin().is_terminal() {
        return Err(
            "Confirmation required in non-interactive mode; re-run with --yes (-y) to proceed"
                .into(),
        );
    }

    eprint!("Proceed? [y/N] ");
    io::stderr().flush().map_err(|error| error.to_string())?;
    let mut response = String::new();
    io::stdin()
        .lock()
        .read_line(&mut response)
        .map_err(|error| error.to_string())?;
    if matches!(response.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Ok(tools)
    } else {
        Err("Tree-sitter update cancelled".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use tempfile::tempdir;

    #[test]
    fn resolve_skips_empty_path_entries_and_finds_executable() {
        let dir = tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).unwrap();

        #[cfg(windows)]
        let file_name = "my-tool.exe";
        #[cfg(not(windows))]
        let file_name = "my-tool";

        let target = bin.join(file_name);
        fs::write(&target, b"dummy").unwrap();
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&target).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&target, perms).unwrap();
        }

        let mut path_var = OsString::new();
        path_var.push(env::join_paths([Path::new(""), bin.as_path()]).unwrap());
        let found = resolve_executable_in("my-tool", Some(&path_var), None);
        assert_eq!(found.as_deref(), Some(target.as_path()));
    }

    #[cfg(not(windows))]
    #[test]
    fn resolve_ignores_non_executable_files() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("not-exec");
        fs::write(&target, b"dummy").unwrap();
        let path_var = env::join_paths([dir.path()]).unwrap();
        assert_eq!(
            resolve_executable_in("not-exec", Some(&path_var), None),
            None
        );
    }

    #[test]
    fn tool_need_merges_by_severity() {
        let mut need = ToolNeed::Unused;
        need.merge(ToolNeed::Fallback);
        assert_eq!(need, ToolNeed::Fallback);
        need.merge(ToolNeed::Required);
        assert_eq!(need, ToolNeed::Required);
        need.merge(ToolNeed::Fallback);
        assert_eq!(need, ToolNeed::Required);
    }
}
