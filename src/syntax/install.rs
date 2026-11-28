use super::{
    config::{GrammarSource, Languages, validate_name},
    helix::HelixQueries,
    query::{InstalledQuery, PreparedQuery, QUERY, load_query, prepare_query},
    source::{checked, checkout_revision, inside, pinned_revision, visible_source},
};
use libloading::Library;
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
};
use tempfile::TempDir;
use tree_sitter::{LANGUAGE_VERSION, Language, MIN_COMPATIBLE_LANGUAGE_VERSION, Parser, Query};
use tree_sitter_language::LanguageFn;

mod parallel;
use parallel::{jobs_from_env, run_parallel};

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

pub struct Store {
    root: PathBuf,
    /// Grammars already loaded by this store, keyed by name and query override. Loading
    /// dlopens the parser and compiles the query, which is too slow to repeat on every
    /// buffer load.
    loaded: RefCell<HashMap<(String, Option<PathBuf>), LoadedGrammar>>,
}

pub struct Grammar {
    pub language: Language,
    // The native parser must stay loaded until the language and its users are dropped.
    _library: Library,
}

/// Shared handle to a loaded grammar. Cloning only bumps reference counts.
#[derive(Clone)]
pub struct LoadedGrammar {
    pub query: Option<Rc<Query>>,
    pub grammar: Rc<Grammar>,
}

impl Store {
    pub fn status(&self, name: &str, source: Option<&GrammarSource>) -> &'static str {
        match self.manifest(name) {
            Ok(Some(installed)) if self.bundle(name, &installed).is_ok() => match source {
                Some(source) if source != &installed.source => "update available",
                _ => "installed",
            },
            Ok(None) => "not installed",
            _ => "broken",
        }
    }
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            root: crate::paths::tree_sitter()?,
            loaded: RefCell::default(),
        })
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
        // Installing replaces bundles on disk, so earlier cached loads may be stale.
        self.loaded.borrow_mut().clear();
        let grammars: Vec<_> = if matches!(target, "all" | "installed") {
            languages
                .grammars
                .iter()
                .filter(|(name, _)| {
                    target == "all" || self.root.join(name).join(MANIFEST).is_file()
                })
                .map(|(name, source)| (name.as_str(), source))
                .collect()
        } else {
            let source = languages
                .grammars
                .get(target)
                .ok_or_else(|| format!("Unknown Tree-sitter grammar: {target}"))?;
            vec![(target, source)]
        };
        let jobs = jobs_from_env()?;
        let total = grammars.len();
        let helix = HelixQueries::new(languages);
        // Fetch the shared Helix checkout once, before the workers start. After this, the
        // workers only read from it.
        if grammars.iter().any(|(name, _)| helix.has_queries(name)) {
            // A failed fetch is cached and reported by each grammar that needs the queries.
            let _ = helix.prefetch("Tree-sitter");
        }
        let root = self.root.as_path();
        let helix = &helix;
        let outcomes = run_parallel(grammars, jobs, |index, (name, source)| {
            let progress = format!("[{}/{total}] {name}", index + 1);
            eprintln!("{progress}: Checking installation");
            // Each job gets its own `Store`: the grammar cache is not thread-safe, and install
            // only touches this grammar's directory.
            let store = Store {
                root: root.to_path_buf(),
                loaded: RefCell::default(),
            };
            let result = store.install(name, source, helix, &progress);
            match &result {
                Ok((updated, installed)) => println!(
                    "{name}: {} {} (ABI {}, {})",
                    if *updated { "installed" } else { "up to date" },
                    installed.commit,
                    installed.abi,
                    if installed.query.is_some() {
                        "highlights"
                    } else {
                        "no highlights query"
                    }
                ),
                Err(error) => eprintln!("{progress}: Failed: {error}"),
            }
            (name, result)
        });
        let mut failures = Vec::new();
        let mut installed_count = 0;
        for (name, result) in outcomes {
            match result {
                Ok((updated, _)) => installed_count += usize::from(updated),
                Err(_) => failures.push(name),
            }
        }
        if matches!(target, "all" | "installed") {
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

    /// Loads an installed grammar and its highlight query. The result is cached, so later
    /// loads of the same grammar and override share the parser and compiled query.
    pub fn load(
        &self,
        name: &str,
        query_override: Option<&Path>,
    ) -> Result<Option<LoadedGrammar>, String> {
        let key = (name.to_owned(), query_override.map(Path::to_path_buf));
        let cached = self.loaded.borrow().get(&key).cloned();
        if let Some(loaded) = cached {
            return Ok(Some(loaded));
        }
        let Some(loaded) = self.load_fresh(name, query_override)? else {
            return Ok(None);
        };
        self.loaded.borrow_mut().insert(key, loaded.clone());
        Ok(Some(loaded))
    }

    /// Like `load`, but reads the manifest, library and query from disk again and does not
    /// cache the result. Used while installing, when the bundle may change.
    fn load_fresh(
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
        let bundled = match name {
            "go" => Some(include_str!("../../runtime/queries/go.scm")),
            "rust" => Some(include_str!("../../runtime/queries/rust.scm")),
            "toml" => Some(include_str!("../../runtime/queries/toml.scm")),
            _ => None,
        };
        let use_bundled = query_override.is_none()
            && installed.source.query.is_none()
            && installed.source.highlights.is_none()
            && installed.helix_revision.is_none();
        let query = if use_bundled
            && let Some(body) = bundled
            && let Ok(query) = Query::new(&grammar.language, body)
        {
            Some(query)
        } else {
            query_path
                .as_deref()
                .map(|path| load_query(&grammar.language, path))
                .transpose()?
        };
        Ok(Some(LoadedGrammar {
            query: query.map(Rc::new),
            grammar: Rc::new(grammar),
        }))
    }

    fn install(
        &self,
        name: &str,
        source: &GrammarSource,
        helix: &HelixQueries,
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
            && let Ok(Some(loaded)) = self.load_fresh(name, None)
        {
            if explicit_query || installed.helix_revision.as_deref() == Some(helix.revision()) {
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

        let (preferred, helix_revision) = if explicit_query {
            (None, None)
        } else {
            helix_fallback(helix, name, &grammar.language, progress)
        };
        let original = || {
            prepare_query(work.path(), &checkout, &parser_root, name, source, &commit).and_then(
                |query| {
                    if let Some(query) = &query {
                        Query::new(&grammar.language, &query.body)
                            .map_err(|error| format!("{}: {error}", query.metadata.file_list()))?;
                    }
                    Ok(query)
                },
            )
        };
        let query = match preferred {
            Some(query) => Some(query),
            None => match original() {
                Ok(query) => query,
                Err(error) if explicit_query => return Err(error),
                Err(error) => {
                    eprintln!("{progress}: Parser source highlights are incompatible: {error}");
                    None
                }
            },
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
        helix: &HelixQueries,
        progress: &str,
    ) -> Result<(bool, Installed), String> {
        eprintln!("{progress}: Reusing installed parser {}", installed.commit);
        let (query, checked_revision) = helix_fallback(helix, name, language, progress);
        let Some(query) = query else {
            if checked_revision.is_some() {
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
    let cc = toolchain("CC", "cc")?;
    let cxx = toolchain("CXX", "c++")?;
    let mut objects = Vec::new();
    let mut cpp = false;
    for (index, file) in files.iter().enumerate() {
        let object = work.join(format!("parser-{index}.o"));
        let c = file.extension().is_some_and(|extension| extension == "c");
        cpp |= !c;
        let compiler = if c { &cc } else { &cxx };
        checked(
            tool(compiler)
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
        tool(linker)
            .arg(shared)
            .args(objects)
            .arg("-o")
            .arg(library),
    )?;
    Ok(())
}

/// Reads a compiler override such as `CC="zig cc"`. The value is split on whitespace, and
/// shell quoting is not supported.
fn toolchain(var: &str, default: &str) -> Result<Vec<String>, String> {
    match env::var(var) {
        Ok(value) => Ok(split_toolchain(&value, default)),
        Err(env::VarError::NotPresent) => Ok(split_toolchain("", default)),
        Err(error) => Err(format!("{var}: {error}")),
    }
}

/// Splits a toolchain command into program and leading arguments. Blank input uses `default`.
fn split_toolchain(value: &str, default: &str) -> Vec<String> {
    let words: Vec<String> = value.split_whitespace().map(str::to_owned).collect();
    if words.is_empty() {
        vec![default.to_owned()]
    } else {
        words
    }
}

/// Builds a command from a toolchain vector produced by `toolchain`.
fn tool(words: &[String]) -> Command {
    let mut command = Command::new(&words[0]);
    command.args(&words[1..]);
    command
}

fn helix_fallback(
    helix: &HelixQueries,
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

#[cfg(test)]
mod tests {
    use super::split_toolchain;

    #[test]
    fn splits_compiler_overrides_on_whitespace() {
        assert_eq!(split_toolchain("zig cc", "cc"), ["zig", "cc"]);
        assert_eq!(split_toolchain("  ccache   clang ", "cc"), ["ccache", "clang"]);
        assert_eq!(split_toolchain("gcc", "cc"), ["gcc"]);
        assert_eq!(split_toolchain("", "c++"), ["c++"]);
        assert_eq!(split_toolchain("   ", "c++"), ["c++"]);
    }
}
