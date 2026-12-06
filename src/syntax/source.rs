use super::tools::git_with;
use std::{
    fs,
    io::{self, IsTerminal},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

pub(super) fn pinned_revision(requested: &str, commit: &str, object: Option<&str>) -> bool {
    requested.eq_ignore_ascii_case(commit)
        || object.is_some_and(|object| requested.eq_ignore_ascii_case(object))
}

pub(super) fn checkout_revision(
    path: &Path,
    git: &str,
    rev: &str,
    git_program: Option<&Path>,
) -> Result<(String, Option<String>), String> {
    fs::create_dir(path).map_err(|error| error.to_string())?;
    checked(git_with(git_program, path).args(["init", "--quiet"]))?;
    let mut fetch = git_with(git_program, path);
    fetch.arg("fetch");
    let visible = visible_source(git);
    if io::stderr().is_terminal() && visible == git {
        let status = fetch
            .args(["--progress", "--depth=1", "--", git, rev])
            .stdout(Stdio::null())
            .status()
            .map_err(|error| format!("git fetch: {error}"))?;
        if !status.success() {
            return Err(format!("git fetch: {status}"));
        }
    } else {
        checked(fetch.args(["--quiet", "--depth=1", "--", git, rev]))
            .map_err(|error| error.replace(git, &visible))?;
    }
    checked(git_with(git_program, path).args(["checkout", "--quiet", "--detach", "FETCH_HEAD"]))?;
    let revisions = checked(git_with(git_program, path).args(["rev-parse", "HEAD", "FETCH_HEAD"]))?;
    let mut revisions = revisions.lines();
    let commit = revisions
        .next()
        .ok_or_else(|| "git did not report a checkout commit".to_owned())?;
    // FETCH_HEAD preserves an annotated tag object; HEAD is its peeled commit.
    let object = revisions
        .next()
        .filter(|&object| object != commit)
        .map(str::to_owned);
    Ok((commit.to_owned(), object))
}

pub(super) fn visible_source(source: &str) -> String {
    if let Some((scheme, rest)) = source.split_once("://") {
        let rest = rest.split(['?', '#']).next().unwrap_or_default();
        let authority_end = rest.find('/').unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        format!("{scheme}://{host}{}", &rest[authority_end..])
    } else {
        source.to_owned()
    }
}

pub(super) fn inside(root: &Path, relative: &Path) -> Result<PathBuf, String> {
    if relative
        .components()
        .all(|component| matches!(component, Component::CurDir | Component::Normal(_)))
    {
        let path = root.join(relative);
        let real =
            fs::canonicalize(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let root = fs::canonicalize(root).map_err(|error| error.to_string())?;
        if real.starts_with(root) {
            return Ok(real);
        }
    }
    Err(format!(
        "Invalid path inside Tree-sitter source: {}",
        relative.display()
    ))
}

pub(super) fn checked(command: &mut Command) -> Result<String, String> {
    let tool = command.get_program().to_string_lossy().into_owned();
    let output = command
        .output()
        .map_err(|error| format!("{tool}: {error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("{tool}: {} {}", output.status, stderr.trim()))
    }
}
