use super::{
    config::{GrammarSource, Languages, validate_name},
    helix::HelixQueries,
};
use libloading::Library;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    env, fs,
    io::{self, IsTerminal, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::TempDir;
use tree_sitter::{LANGUAGE_VERSION, Language, MIN_COMPATIBLE_LANGUAGE_VERSION, Parser, Query};
use tree_sitter_language::LanguageFn;

const QUERY: &str = "highlights.scm";
const MANIFEST: &str = "current.toml";

#[derive(Serialize, Deserialize)]
struct Installed {
    generation: String,
    source: GrammarSource,
    commit: String,
    source_object: Option<String>,
    abi: usize,
    query: Option<InstalledQuery>,
    helix_revision: Option<String>,
}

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

pub struct Store {
    root: PathBuf,
}

pub struct Grammar {
    pub language: Language,
    // The native parser must stay loaded until the language and its users are dropped.
    _library: Library,
}

pub struct LoadedGrammar {
    pub query: Option<Query>,
    pub grammar: Grammar,
}

impl Store {
    pub fn new() -> Self {
        let data = env::var_os("LUMIKNIT_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let base = env::var_os("XDG_DATA_HOME")
                    .map(PathBuf::from)
                    .or_else(|| {
                        env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
                    })
                    .unwrap_or_else(|| PathBuf::from("."));
                base.join("lumiknit-editor")
            });
        Self {
            root: data.join("tree-sitter"),
        }
    }

    pub fn list(&self, languages: &Languages, mut out: impl Write) -> Result<(), String> {
        let mut names: BTreeSet<_> = languages.grammars.keys().cloned().collect();
        match fs::read_dir(&self.root) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry.map_err(|error| error.to_string())?;
                    if entry
                        .file_type()
                        .map_err(|error| error.to_string())?
                        .is_dir()
                        && let Ok(name) = entry.file_name().into_string()
                        && validate_name(&name).is_ok()
                    {
                        names.insert(name);
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        writeln!(out, "Tree-sitter store: {}", self.root.display())
            .map_err(|error| error.to_string())?;
        for name in names {
            let configured = languages.grammars.get(&name);
            let row = match self.manifest(&name) {
                Ok(Some(installed)) => match self.bundle(&name, &installed) {
                    Ok(_) => {
                        let status = match configured {
                            Some(source) if source == &installed.source => "installed",
                            Some(_) => "update available",
                            None => "installed (unconfigured)",
                        };
                        let query = installed.query.as_ref().map_or_else(
                            || "none".to_owned(),
                            |query| {
                                format!(
                                    "{}@{} {}",
                                    query.git,
                                    query.commit,
                                    query
                                        .files
                                        .iter()
                                        .map(|path| path.display().to_string())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                )
                            },
                        );
                        format!(
                            "{name}\t{status}\t{}@{}\tABI {}\tquery {query}",
                            installed.source.git, installed.commit, installed.abi
                        )
                    }
                    Err(error) => format!("{name}\tbroken\t{error}"),
                },
                Ok(None) => match configured {
                    Some(source) => format!("{name}\tnot installed\t{}@{}", source.git, source.rev),
                    None => continue,
                },
                Err(error) => format!("{name}\tbroken\t{error}"),
            };
            writeln!(out, "{row}").map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub fn update(&self, languages: &Languages, target: &str) -> Result<(), String> {
        let grammars: Vec<_> = if target == "all" {
            languages
                .grammars
                .iter()
                .map(|(name, source)| (name.as_str(), source))
                .collect()
        } else {
            let source = languages
                .grammars
                .get(target)
                .ok_or_else(|| format!("Unknown Tree-sitter grammar: {target}"))?;
            vec![(target, source)]
        };
        let total = grammars.len();
        let helix = HelixQueries::new(languages);
        let mut failures = Vec::new();
        let mut installed_count = 0;
        for (index, (name, source)) in grammars.into_iter().enumerate() {
            let progress = format!("[{}/{total}] {name}", index + 1);
            eprintln!("{progress}: Checking installation");
            match self.install(name, source, &helix, &progress) {
                Ok((updated, installed)) => {
                    installed_count += usize::from(updated);
                    println!(
                        "{name}: {} {} (ABI {}, {})",
                        if updated { "installed" } else { "up to date" },
                        installed.commit,
                        installed.abi,
                        if installed.query.is_some() {
                            "highlights"
                        } else {
                            "no highlights query"
                        }
                    );
                }
                Err(error) => {
                    eprintln!("{progress}: Failed: {error}");
                    failures.push(name);
                }
            }
        }
        if target == "all" {
            let failed = failures.len();
            let up_to_date = total - installed_count - failed;
            eprintln!(
                "Tree-sitter: {installed_count} installed, {up_to_date} up to date, {failed} failed ({total} total)"
            );
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "Tree-sitter update failed for {}",
                failures.join(", ")
            ))
        }
    }

    pub fn load(
        &self,
        name: &str,
        query_override: Option<&Path>,
    ) -> Result<Option<LoadedGrammar>, String> {
        let Some(installed) = self.manifest(name)? else {
            return Ok(None);
        };
        let dir = self.bundle(name, &installed)?;
        let grammar = load_library(&library_path(&dir), &installed.source.symbol(name))?;
        let query_path = query_override
            .map(Path::to_path_buf)
            .or_else(|| installed.query.as_ref().map(|_| dir.join(QUERY)));
        let query = query_path
            .as_deref()
            .map(|path| load_query(&grammar.language, path))
            .transpose()?;
        Ok(Some(LoadedGrammar { query, grammar }))
    }

    fn install(
        &self,
        name: &str,
        source: &GrammarSource,
        helix: &HelixQueries<'_>,
        progress: &str,
    ) -> Result<(bool, Installed), String> {
        validate_name(name)?;
        let explicit_query = source.query.is_some() || source.highlights.is_some();
        if let Ok(Some(installed)) = self.manifest(name)
            && source == &installed.source
            && pinned_revision(
                &source.rev,
                &installed.commit,
                installed.source_object.as_deref(),
            )
            && source.query.as_ref().is_none_or(|query| {
                installed.query.as_ref().is_some_and(|old| {
                    pinned_revision(&query.rev, &old.commit, old.source_object.as_deref())
                })
            })
            && let Ok(Some(loaded)) = self.load(name, None)
        {
            if explicit_query
                || installed.helix_revision.as_deref() == Some(helix.revision())
                || (installed.query.is_some() && installed.helix_revision.is_none())
            {
                return Ok((false, installed));
            }
            return self.refresh_query(name, installed, &loaded.grammar.language, helix, progress);
        }

        let work = tempfile::tempdir().map_err(|error| error.to_string())?;
        let checkout = work.path().join("grammar");
        eprintln!(
            "{progress}: Fetching parser from {} @ {}",
            visible_source(&source.git),
            source.rev
        );
        let (commit, source_object) = checkout_revision(&checkout, &source.git, &source.rev)?;
        eprintln!("{progress}: Fetched parser commit {commit}");
        let parser_root = match &source.subpath {
            Some(path) => inside(&checkout, path)?,
            None => checkout.clone(),
        };
        let stage = self.stage(name)?;
        let library = library_path(stage.path());
        eprintln!("{progress}: Building parser{}", env::consts::DLL_SUFFIX);
        compile_parser(&parser_root, work.path(), &library)?;
        eprintln!("{progress}: Validating parser");
        let grammar = load_library(&library, &source.symbol(name))?;
        let abi = grammar.language.abi_version();
        if let Some(query) = &source.query {
            eprintln!(
                "{progress}: Fetching highlights from {} @ {}",
                visible_source(&query.git),
                query.rev
            );
        } else {
            eprintln!("{progress}: Looking for highlights in the parser source");
        }

        let original = prepare_query(work.path(), &checkout, &parser_root, name, source, &commit)
            .and_then(|query| {
                if let Some(query) = &query {
                    Query::new(&grammar.language, &query.body)
                        .map_err(|error| format!("{}: {error}", query.metadata.file_list()))?;
                }
                Ok(query)
            });
        let (query, helix_revision) = match original {
            Ok(Some(query)) => (Some(query), None),
            Ok(None) => helix_fallback(helix, name, &grammar.language, progress),
            Err(error) if explicit_query => return Err(error),
            Err(error) => {
                eprintln!("{progress}: Parser source highlights are incompatible: {error}");
                helix_fallback(helix, name, &grammar.language, progress)
            }
        };
        drop(grammar);

        let query = write_query(stage.path(), query, progress)?;
        let installed = Installed {
            generation: String::new(),
            source: source.clone(),
            commit,
            source_object,
            abi,
            query,
            helix_revision,
        };
        Ok((true, self.publish(name, installed, Some(stage))?))
    }

    fn refresh_query(
        &self,
        name: &str,
        mut installed: Installed,
        language: &Language,
        helix: &HelixQueries<'_>,
        progress: &str,
    ) -> Result<(bool, Installed), String> {
        eprintln!("{progress}: Reusing installed parser {}", installed.commit);
        let (query, checked_revision) = helix_fallback(helix, name, language, progress);
        let Some(query) = query else {
            if installed.query.is_none() && checked_revision.is_some() {
                installed.helix_revision = checked_revision;
                installed = self.publish(name, installed, None)?;
            }
            return Ok((false, installed));
        };

        let original = library_path(&self.bundle(name, &installed)?);
        let stage = self.stage(name)?;
        let staged = library_path(stage.path());
        fs::hard_link(&original, &staged)
            .or_else(|_| fs::copy(&original, &staged).map(|_| ()))
            .map_err(|error| error.to_string())?;
        installed.query = write_query(stage.path(), Some(query), progress)?;
        installed.helix_revision = checked_revision;
        Ok((true, self.publish(name, installed, Some(stage))?))
    }

    fn stage(&self, name: &str) -> Result<TempDir, String> {
        let root = self.root.join(name);
        fs::create_dir_all(&root).map_err(|error| error.to_string())?;
        tempfile::Builder::new()
            .prefix("gen-")
            .tempdir_in(root)
            .map_err(|error| error.to_string())
    }

    fn publish(
        &self,
        name: &str,
        mut installed: Installed,
        stage: Option<TempDir>,
    ) -> Result<Installed, String> {
        let root = self.root.join(name);
        if let Some(stage) = &stage {
            installed.generation = stage
                .path()
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| "Invalid installation directory".to_owned())?
                .to_owned();
        }
        let mut pointer =
            tempfile::NamedTempFile::new_in(&root).map_err(|error| error.to_string())?;
        pointer
            .write_all(
                toml::to_string(&installed)
                    .map_err(|error| error.to_string())?
                    .as_bytes(),
            )
            .map_err(|error| error.to_string())?;
        pointer
            .as_file()
            .sync_all()
            .map_err(|error| error.to_string())?;
        let promoted = stage.map(TempDir::keep);
        if let Err(error) = pointer.persist(root.join(MANIFEST)) {
            if let Some(promoted) = promoted {
                let _ = fs::remove_dir_all(promoted);
            }
            return Err(error.to_string());
        }
        Ok(installed)
    }

    fn manifest(&self, name: &str) -> Result<Option<Installed>, String> {
        validate_name(name)?;
        let path = self.root.join(name).join(MANIFEST);
        let contents = match fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        toml::from_str(&contents)
            .map(Some)
            .map_err(|error| format!("{}: {error}", path.display()))
    }

    fn bundle(&self, name: &str, installed: &Installed) -> Result<PathBuf, String> {
        validate_name(&installed.generation)?;
        if !installed.generation.starts_with("gen-") {
            return Err("Invalid installation directory".into());
        }
        if !(MIN_COMPATIBLE_LANGUAGE_VERSION..=LANGUAGE_VERSION).contains(&installed.abi) {
            return Err(format!("Incompatible parser ABI {}", installed.abi));
        }
        let path = self.root.join(name).join(&installed.generation);
        if !library_path(&path).is_file()
            || (installed.query.is_some() && !path.join(QUERY).is_file())
        {
            return Err(format!(
                "Incomplete Tree-sitter installation at {}",
                path.display()
            ));
        }
        Ok(path)
    }
}

fn library_path(path: &Path) -> PathBuf {
    path.join(format!("parser{}", env::consts::DLL_SUFFIX))
}

fn load_library(path: &Path, symbol: &str) -> Result<Grammar, String> {
    // Only managed artifacts are loaded. The grammar ABI and query are checked before publishing.
    let library =
        unsafe { Library::new(path) }.map_err(|error| format!("{}: {error}", path.display()))?;
    // Tree-sitter's generated entry point returns a pointer to a TSLanguage.
    let constructor =
        unsafe { library.get::<unsafe extern "C" fn() -> *const ()>(symbol.as_bytes()) }
            .map_err(|error| format!("{}: {symbol}: {error}", path.display()))?;
    let grammar = Grammar {
        language: Language::new(unsafe { LanguageFn::from_raw(*constructor) }),
        _library: library,
    };
    Parser::new()
        .set_language(&grammar.language)
        .map_err(|error| error.to_string())?;
    Ok(grammar)
}

fn load_query(language: &Language, path: &Path) -> Result<Query, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    Query::new(language, &text).map_err(|error| format!("{}: {error}", path.display()))
}

fn pinned_revision(requested: &str, commit: &str, object: Option<&str>) -> bool {
    requested.eq_ignore_ascii_case(commit)
        || object.is_some_and(|object| requested.eq_ignore_ascii_case(object))
}

fn checkout_revision(
    path: &Path,
    git: &str,
    rev: &str,
) -> Result<(String, Option<String>), String> {
    fs::create_dir(path).map_err(|error| error.to_string())?;
    checked(
        Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["init", "--quiet"]),
    )?;
    let mut fetch = Command::new("git");
    fetch.arg("-C").arg(path).arg("fetch");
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
    checked(Command::new("git").arg("-C").arg(path).args([
        "checkout",
        "--quiet",
        "--detach",
        "FETCH_HEAD",
    ]))?;
    let revisions =
        checked(
            Command::new("git")
                .arg("-C")
                .arg(path)
                .args(["rev-parse", "HEAD", "FETCH_HEAD"]),
        )?;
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

fn visible_source(source: &str) -> String {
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

fn compile_parser(root: &Path, work: &Path, library: &Path) -> Result<(), String> {
    let src = root.join("src");
    let mut files = vec![src.join("parser.c")];
    if !files[0].is_file() {
        return Err(format!(
            "{} is missing; the source must include a generated parser",
            files[0].display()
        ));
    }
    files.extend(
        ["scanner.c", "scanner.cc", "scanner.cpp", "scanner.cxx"]
            .into_iter()
            .map(|name| src.join(name))
            .find(|path| path.is_file()),
    );
    let cc = env::var_os("CC").unwrap_or_else(|| "cc".into());
    let cxx = env::var_os("CXX").unwrap_or_else(|| "c++".into());
    let mut objects = Vec::new();
    let mut cpp = false;
    for (index, file) in files.iter().enumerate() {
        let object = work.join(format!("parser-{index}.o"));
        let c = file.extension().is_some_and(|extension| extension == "c");
        cpp |= !c;
        let compiler = if c { &cc } else { &cxx };
        checked(
            Command::new(compiler)
                .args(["-O2", "-fPIC", "-c", "-I"])
                .arg(&src)
                .arg(file)
                .arg("-o")
                .arg(&object),
        )?;
        objects.push(object);
    }
    let linker = if cpp { &cxx } else { &cc };
    let shared = if cfg!(target_os = "macos") {
        "-dynamiclib"
    } else {
        "-shared"
    };
    checked(
        Command::new(linker)
            .arg(shared)
            .args(objects)
            .arg("-o")
            .arg(library),
    )?;
    Ok(())
}

fn prepare_query(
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
    fn file_list(&self) -> String {
        self.files
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn helix_fallback(
    helix: &HelixQueries<'_>,
    name: &str,
    language: &Language,
    progress: &str,
) -> (Option<PreparedQuery>, Option<String>) {
    match helix.prepare(name, language, progress) {
        Ok(query) => (query, Some(helix.revision().to_owned())),
        Err(error) => {
            eprintln!("{progress}: Helix highlights unavailable: {error}");
            (None, None)
        }
    }
}

fn write_query(
    dir: &Path,
    query: Option<PreparedQuery>,
    progress: &str,
) -> Result<Option<InstalledQuery>, String> {
    let Some(query) = query else {
        eprintln!("{progress}: No compatible highlights query found");
        return Ok(None);
    };
    fs::write(dir.join(QUERY), query.body).map_err(|error| error.to_string())?;
    eprintln!(
        "{progress}: Prepared highlights ({}) @ {}",
        query.metadata.file_list(),
        query.metadata.commit
    );
    Ok(Some(query.metadata))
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

fn inside(root: &Path, relative: &Path) -> Result<PathBuf, String> {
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
