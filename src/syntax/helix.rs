use super::{
    config::Languages,
    query::{InstalledQuery, PreparedQuery, QUERY},
    source::checked,
};
use crate::app::files::git_at;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use tempfile::TempDir;
use tree_sitter::{Language, Query};

/// Shared, read-only view of the Helix query checkout. It owns plain data, so it is `Sync` and
/// parallel installs can share it. The checkout is fetched at most once.
pub struct HelixQueries {
    git: String,
    rev: String,
    /// Query names per grammar, copied out of `Languages`.
    names: BTreeMap<String, Vec<String>>,
    checkout: OnceLock<Result<TempDir, String>>,
}

impl HelixQueries {
    pub fn new(languages: &Languages) -> Self {
        Self {
            git: languages.helix.git.clone(),
            rev: languages.helix.rev.clone(),
            names: languages
                .grammars
                .keys()
                .map(|name| (name.clone(), languages.helix_query_names(name).to_vec()))
                .collect(),
            checkout: OnceLock::new(),
        }
    }

    pub fn revision(&self) -> &str {
        &self.rev
    }

    /// Whether Helix has any highlight query for this grammar.
    pub fn has_queries(&self, name: &str) -> bool {
        self.names.get(name).is_some_and(|names| !names.is_empty())
    }

    /// Fetches the Helix checkout now, so that concurrent `prepare` calls only read from it.
    pub fn prefetch(&self, progress: &str) -> Result<(), String> {
        self.checkout
            .get_or_init(|| self.fetch(progress))
            .as_ref()
            .map(|_| ())
            .map_err(Clone::clone)
    }

    pub fn prepare(
        &self,
        name: &str,
        language: &Language,
        progress: &str,
    ) -> Result<Option<PreparedQuery>, String> {
        let names = self.names.get(name).map_or(&[][..], Vec::as_slice);
        if names.is_empty() {
            return Ok(None);
        }
        let checkout = self
            .checkout
            .get_or_init(|| self.fetch(progress))
            .as_ref()
            .map_err(Clone::clone)?;
        let root = checkout.path().join("runtime/queries");
        for name in names {
            if !root.join(name).join(QUERY).is_file() {
                continue;
            }
            let mut collected = QuerySources::default();
            match collected.read(&root, name).and_then(|()| {
                Query::new(language, &collected.body).map_err(|error| error.to_string())
            }) {
                Ok(_) => {
                    let metadata = InstalledQuery {
                        git: self.git.clone(),
                        commit: self.revision().to_owned(),
                        source_object: None,
                        files: collected.files,
                    };
                    eprintln!("{progress}: Using Helix highlights for {name}");
                    return Ok(Some(PreparedQuery {
                        metadata,
                        body: collected.body,
                    }));
                }
                Err(error) => {
                    eprintln!("{progress}: Helix highlights for {name} are incompatible: {error}")
                }
            }
        }
        Ok(None)
    }

    fn fetch(&self, progress: &str) -> Result<TempDir, String> {
        eprintln!(
            "{progress}: Fetching Helix highlight queries from {} @ {}",
            self.git, self.rev
        );
        let temp = tempfile::tempdir().map_err(|error| error.to_string())?;
        let path = temp.path();
        let git = || git_at(path);
        checked(git().args(["init", "--quiet"]))?;
        checked(git().args(["remote", "add", "origin", &self.git]))?;
        checked(git().args(["config", "remote.origin.promisor", "true"]))?;
        checked(git().args(["config", "remote.origin.partialclonefilter", "blob:none"]))?;
        checked(git().args(["sparse-checkout", "set", "--cone", "runtime/queries"]))?;
        checked(git().args([
            "fetch",
            "--quiet",
            "--depth=1",
            "--filter=blob:none",
            "origin",
            &self.rev,
        ]))?;
        checked(git().args(["checkout", "--quiet", "--detach", "FETCH_HEAD"]))?;
        Ok(temp)
    }
}

#[derive(Default)]
struct QuerySources {
    body: String,
    files: Vec<PathBuf>,
    included: BTreeSet<String>,
    visiting: BTreeSet<String>,
}

impl QuerySources {
    fn read(&mut self, root: &Path, name: &str) -> Result<(), String> {
        if name.is_empty()
            || matches!(name, "." | "..")
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-.+".contains(&byte))
        {
            return Err(format!("Invalid Helix query name: {name}"));
        }
        if self.included.contains(name) {
            return Ok(());
        }
        if !self.visiting.insert(name.to_owned()) {
            return Err(format!("Cyclic Helix query inheritance at {name}"));
        }
        let file = PathBuf::from(name).join(QUERY);
        let path = root.join(&file);
        let text = fs::read_to_string(&path).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => format!("Missing Helix query {}", file.display()),
            _ => format!("{}: {error}", file.display()),
        })?;
        let parents = text
            .lines()
            .filter_map(|line| {
                line.trim_start()
                    .strip_prefix(';')?
                    .trim_start()
                    .strip_prefix("inherits:")
            })
            .flat_map(|line| line.split(','))
            .map(str::trim)
            .filter(|name| !name.is_empty());
        for parent in parents {
            self.read(root, parent)?;
        }
        self.body.push_str(&text);
        self.body.push('\n');
        self.files.push(Path::new("runtime/queries").join(file));
        self.visiting.remove(name);
        self.included.insert(name.to_owned());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherits_queries_in_order_without_duplicates_and_accepts_dotted_names() {
        let root = tempfile::tempdir().unwrap();
        for (name, body) in [
            ("base", "(base) @base\n"),
            ("middle", "; inherits: base\n(middle) @middle\n"),
            ("robots.txt", "; inherits: base, middle\n(child) @child\n"),
        ] {
            let folder = root.path().join(name);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join(QUERY), body).unwrap();
        }
        let mut loaded = QuerySources::default();
        loaded.read(root.path(), "robots.txt").unwrap();
        assert_eq!(loaded.body.matches("(base)").count(), 1);
        assert!(loaded.body.find("(base)").unwrap() < loaded.body.find("(middle)").unwrap());
        assert!(loaded.body.find("(middle)").unwrap() < loaded.body.find("(child)").unwrap());
        assert_eq!(loaded.files.len(), 3);
        assert!(loaded.read(root.path(), "..").is_err());
    }
}
