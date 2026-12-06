use super::{
    config::{BuiltinQuerySource, BuiltinScm, Languages},
    helix_builtin,
    query::{InstalledQuery, PreparedQuery, QUERY},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use tree_sitter::{Language, Query};

const BUILTIN_LU_SOURCE: &str = "builtin:lu";
const BUILTIN_HELIX_SOURCE: &str = "builtin:helix";

/// Shared, read-only view of the built-in (`lu` and `helix`) highlight queries.
pub struct HelixQueries {
    rev: String,
    /// Query names per grammar, copied out of `Languages`.
    names: BTreeMap<String, Vec<String>>,
}

impl HelixQueries {
    pub(super) fn new(languages: &Languages) -> Self {
        Self {
            rev: languages.helix.rev.clone(),
            names: languages
                .grammars
                .keys()
                .map(|name| (name.clone(), languages.helix_query_names(name).to_vec()))
                .collect(),
        }
    }

    pub fn revision(&self) -> &str {
        &self.rev
    }

    pub fn prepare(
        &self,
        name: &str,
        language: &Language,
        progress: &str,
    ) -> Result<Option<PreparedQuery>, String> {
        self.prepare_builtin(
            name,
            BuiltinScm {
                source: BuiltinQuerySource::Auto,
                name: None,
            },
            language,
            progress,
        )
    }

    pub(super) fn prepare_builtin(
        &self,
        grammar_name: &str,
        spec: BuiltinScm<'_>,
        language: &Language,
        progress: &str,
    ) -> Result<Option<PreparedQuery>, String> {
        let candidates: Vec<&str> = match spec.name {
            Some(target) => vec![target],
            None => self
                .names
                .get(grammar_name)
                .map_or_else(Vec::new, |names| names.iter().map(String::as_str).collect()),
        };
        for name in candidates {
            for &origin in candidate_origins(spec.source) {
                if lookup_origin(origin, name).is_none() {
                    continue;
                }
                let mut collected = QuerySources::default();
                match collected
                    .read_with(name, &|entry| {
                        resolve_for_source(spec.source, entry).ok_or_else(|| {
                            format!(
                                "Missing built-in query {}",
                                PathBuf::from(entry).join(QUERY).display()
                            )
                        })
                    })
                    .and_then(|()| Query::new(language, &collected.body).map_err(|e| e.to_string()))
                {
                    Ok(_) => {
                        let metadata = InstalledQuery {
                            git: origin.source_label().to_owned(),
                            commit: self.revision().to_owned(),
                            source_object: None,
                            files: collected.files,
                        };
                        eprintln!(
                            "{progress}: Using built-in {} highlights for {name}",
                            origin.display_name()
                        );
                        return Ok(Some(PreparedQuery {
                            metadata,
                            body: collected.body,
                        }));
                    }
                    Err(error) => {
                        eprintln!(
                            "{progress}: Built-in {} highlights for {name} are incompatible: {error}",
                            origin.display_name()
                        );
                    }
                }
            }
        }
        Ok(None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueryOrigin {
    Lu,
    Helix,
}

impl QueryOrigin {
    fn dir_name(self) -> &'static str {
        match self {
            Self::Lu => "lu",
            Self::Helix => "helix",
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            Self::Lu => "lu",
            Self::Helix => "Helix",
        }
    }

    fn source_label(self) -> &'static str {
        match self {
            Self::Lu => BUILTIN_LU_SOURCE,
            Self::Helix => BUILTIN_HELIX_SOURCE,
        }
    }
}

fn candidate_origins(source: BuiltinQuerySource) -> &'static [QueryOrigin] {
    match source {
        BuiltinQuerySource::Auto => &[QueryOrigin::Lu, QueryOrigin::Helix],
        BuiltinQuerySource::Lu => &[QueryOrigin::Lu],
        BuiltinQuerySource::Helix => &[QueryOrigin::Helix],
    }
}

fn lookup_origin(origin: QueryOrigin, name: &str) -> Option<&'static str> {
    match origin {
        QueryOrigin::Lu => helix_builtin::get_lu(name),
        QueryOrigin::Helix => helix_builtin::get(name),
    }
}

fn resolve_for_source(
    source: BuiltinQuerySource,
    name: &str,
) -> Option<(QueryOrigin, &'static str)> {
    for &origin in candidate_origins(source) {
        if let Some(body) = lookup_origin(origin, name) {
            return Some((origin, body));
        }
    }
    None
}

#[derive(Default)]
struct QuerySources {
    body: String,
    files: Vec<PathBuf>,
    included: BTreeSet<String>,
    visiting: BTreeSet<String>,
}

impl QuerySources {
    fn read_with(
        &mut self,
        name: &str,
        lookup: &impl Fn(&str) -> Result<(QueryOrigin, &'static str), String>,
    ) -> Result<(), String> {
        if name.is_empty()
            || matches!(name, "." | "..")
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-.+".contains(&byte))
        {
            return Err(format!("Invalid built-in query name: {name}"));
        }
        if self.included.contains(name) {
            return Ok(());
        }
        if !self.visiting.insert(name.to_owned()) {
            return Err(format!("Cyclic built-in query inheritance at {name}"));
        }
        let (origin, text) = lookup(name)?;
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
            self.read_with(parent, lookup)?;
        }
        self.body.push_str(text);
        self.body.push('\n');
        self.files.push(
            Path::new("runtime/queries")
                .join(origin.dir_name())
                .join(name)
                .join(QUERY),
        );
        self.visiting.remove(name);
        self.included.insert(name.to_owned());
        Ok(())
    }
}

#[cfg(test)]
mod tests;
