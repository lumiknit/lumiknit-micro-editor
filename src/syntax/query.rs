use super::{
    config::GrammarSource,
    source::{checkout_revision, inside},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use tree_sitter::{Language, Query};

pub(super) const QUERY: &str = "highlights.scm";

#[derive(Serialize, Deserialize)]
pub(super) struct InstalledQuery {
    pub git: String,
    pub commit: String,
    pub source_object: Option<String>,
    pub files: Vec<PathBuf>,
}

pub(super) struct PreparedQuery {
    pub metadata: InstalledQuery,
    pub body: String,
}

pub(super) fn load_query(language: &Language, path: &Path) -> Result<Query, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    Query::new(language, &text).map_err(|error| format!("{}: {error}", path.display()))
}

pub(super) fn prepare_query(
    work: &Path,
    checkout: &Path,
    parser_root: &Path,
    name: &str,
    source: &GrammarSource,
    commit: &str,
) -> Result<Option<PreparedQuery>, String> {
    let (root, git, commit, source_object, files) = if let Some(query) = &source.query {
        let checkout = work.join("query");
        let (revision, object) = checkout_revision(&checkout, &query.git, &query.rev)?;
        (
            checkout,
            query.git.clone(),
            revision,
            object,
            vec![query.path.clone()],
        )
    } else if let Some(highlights) = &source.highlights {
        (
            parser_root.to_path_buf(),
            source.git.clone(),
            commit.to_owned(),
            None,
            vec![highlights.clone()],
        )
    } else {
        let Some((root, files)) = discover_query(checkout, parser_root, name) else {
            return Ok(None);
        };
        (root, source.git.clone(), commit.to_owned(), None, files)
    };
    let mut combined = String::new();
    for path in &files {
        let path = inside(&root, path)?;
        combined.push_str(
            &fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?,
        );
        combined.push('\n');
    }
    let root = fs::canonicalize(root).map_err(|error| error.to_string())?;
    let checkout = fs::canonicalize(checkout).map_err(|error| error.to_string())?;
    let files = if let Ok(relative) = root.strip_prefix(checkout) {
        files.into_iter().map(|path| relative.join(path)).collect()
    } else {
        files
    };
    Ok(Some(PreparedQuery {
        metadata: InstalledQuery {
            git,
            commit,
            source_object,
            files,
        },
        body: combined,
    }))
}

impl InstalledQuery {
    pub(super) fn file_list(&self) -> String {
        self.files
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn discover_query(
    checkout: &Path,
    parser_root: &Path,
    name: &str,
) -> Option<(PathBuf, Vec<PathBuf>)> {
    for root in [parser_root, checkout] {
        if let Ok(contents) = fs::read_to_string(root.join("tree-sitter.json"))
            && let Ok(metadata) = serde_json::from_str::<serde_json::Value>(&contents)
            && let Some(grammars) = metadata["grammars"].as_array()
            && let Some(grammar) = grammars
                .iter()
                .find(|grammar| grammar["name"].as_str() == Some(name))
                .or_else(|| (grammars.len() == 1).then(|| &grammars[0]))
        {
            let value = &grammar["highlights"];
            let files: Vec<PathBuf> = match value {
                serde_json::Value::String(path) => vec![path.into()],
                serde_json::Value::Array(paths) => paths
                    .iter()
                    .filter_map(|path| path.as_str().map(PathBuf::from))
                    .collect(),
                _ => Vec::new(),
            };
            if !files.is_empty() && files.iter().all(|path| root.join(path).is_file()) {
                return Some((root.to_path_buf(), files));
            }
        }
    }
    for root in [parser_root, checkout] {
        let conventional = PathBuf::from("queries").join(QUERY);
        if root.join(&conventional).is_file() {
            return Some((root.to_path_buf(), vec![conventional]));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_queries_override_the_conventional_file_and_fall_back_if_missing() {
        let source = tempfile::tempdir().unwrap();
        let root = source.path();
        let parser = root.join("parser");
        fs::create_dir_all(parser.join("queries")).unwrap();
        fs::write(parser.join("queries/highlights.scm"), "default").unwrap();
        fs::write(root.join("custom.scm"), "declared").unwrap();
        fs::write(
            root.join("tree-sitter.json"),
            r#"{"grammars":[{"name":"rust","highlights":["custom.scm"]}]}"#,
        )
        .unwrap();

        assert_eq!(
            discover_query(root, &parser, "rust"),
            Some((root.to_path_buf(), vec!["custom.scm".into()]))
        );
        fs::remove_file(root.join("custom.scm")).unwrap();
        assert_eq!(
            discover_query(root, &parser, "rust"),
            Some((parser, vec!["queries/highlights.scm".into()]))
        );
    }
}
