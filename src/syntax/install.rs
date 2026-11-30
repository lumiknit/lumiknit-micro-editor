use super::{
    config::{GrammarSource, Languages, validate_name},
    helix::HelixQueries,
    query::{InstalledQuery, PreparedQuery, QUERY, load_query, prepare_query},
    source::{checked, checkout_revision, inside, pinned_revision, visible_source},
};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    sync::OnceLock,
};
use tempfile::TempDir;
use tree_sitter::{
    LANGUAGE_VERSION, Language, MIN_COMPATIBLE_LANGUAGE_VERSION, Parser, Query, WasmStore, wasmtime,
};

mod parallel;
use parallel::{jobs_from_env, run_parallel};

const MANIFEST: &str = "current.toml";
const WASM: &str = "parser.wasm";
const MAX_WASM_BYTES: u64 = 64 * 1024 * 1024;
const MAX_QUERY_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Installed {
    #[serde(default)]
    prebuilt: bool,
    wasm_name: Option<String>,
    generation: String,
    source: GrammarSource,
    commit: String,
    source_object: Option<String>,
    abi: usize,
    query: Option<InstalledQuery>,
    helix_revision: Option<String>,
}

/// Key of a grammar load: the grammar name and the query override.
type LoadKey = (String, Option<PathBuf>);
/// Outcome of a load. `Ok(None)` means the grammar is not installed.
type LoadResult = Result<Option<LoadedGrammar>, String>;

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    /// Outcomes of loads, shared across clones and cleared by `update`.
    loads: Rc<RefCell<HashMap<LoadKey, LoadResult>>>,
}

/// Shared handle to a loaded grammar. Cloning only bumps reference counts.
#[derive(Clone)]
pub struct LoadedGrammar {
    pub query: Option<Rc<Query>>,
    pub injection_query: Option<Rc<Query>>,
    pub injection_languages: &'static [Option<&'static str>],
    language: Rc<Language>,
}

impl LoadedGrammar {
    pub(super) fn parser(&self) -> Result<Parser, String> {
        parser_with_store(&self.language, wasm_store()?)
    }
}

impl Store {
    pub fn status(&self, name: &str, source: Option<&GrammarSource>) -> &'static str {
        match self.manifest(name) {
            Ok(Some(installed)) if installed.wasm_name.is_none() => "reinstall required",
            Ok(Some(installed)) if self.bundle(name, &installed).is_ok() => match source {
                Some(source) if source != &installed.source => "update available",
                _ => "installed",
            },
            Ok(None) => "not installed",
            _ => "broken",
        }
    }
    pub fn new() -> Result<Self, String> {
        Ok(Self::with_root(crate::paths::tree_sitter()?))
    }

    fn with_root(root: PathBuf) -> Self {
        Self {
            root,
            loads: Rc::new(RefCell::default()),
        }
    }

    /// Forgets cached loads and failures, because installing replaces bundles on disk.
    fn forget_loads(&self) {
        self.loads.borrow_mut().clear();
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
                        let origin = if installed.prebuilt {
                            installed
                                .source
                                .wasm
                                .as_deref()
                                .map_or_else(String::new, visible_source)
                        } else {
                            format!(
                                "{}@{}",
                                visible_source(&installed.source.git),
                                installed.commit
                            )
                        };
                        format!(
                            "{name}\t{status}\t{origin}\tABI {}\tquery {query}",
                            installed.abi
                        )
                    }
                    Err(error) => format!("{name}\tbroken\t{error}"),
                },
                Ok(None) => match configured {
                    Some(source) => {
                        let origin = source.wasm.as_deref().map_or_else(
                            || format!("{}@{}", visible_source(&source.git), source.rev),
                            visible_source,
                        );
                        format!("{name}\tnot installed\t{origin}")
                    }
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
        self.forget_loads();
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
        let root = self.root.as_path();
        let helix = &helix;
        let outcomes = run_parallel(grammars, jobs, |index, (name, source)| {
            let progress = format!("[{}/{total}] {name}", index + 1);
            eprintln!("{progress}: Checking installation");
            // Each job gets its own `Store`: the grammar cache is not thread-safe, and install
            // only touches this grammar's directory.
            let store = Store::with_root(root.to_path_buf());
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

    /// Loads an installed grammar and its highlight query. Both successes and failures are
    /// cached, so later loads of the same grammar and override do not touch the disk. Failures
    /// are retried only after `update`.
    pub fn load(&self, name: &str, query_override: Option<&Path>) -> LoadResult {
        let key = (name.to_owned(), query_override.map(Path::to_path_buf));
        if let Some(result) = self.loads.borrow().get(&key) {
            return result.clone();
        }
        let result = self.load_fresh(name, query_override);
        self.loads.borrow_mut().insert(key, result.clone());
        result
    }

    /// Like `load`, but reads the manifest, Wasm module and query from disk again and does not
    /// cache the result. Used while installing, when the bundle may change.
    fn load_fresh(&self, name: &str, query_override: Option<&Path>) -> LoadResult {
        let Some(installed) = self.manifest(name)? else {
            return Ok(None);
        };
        let Some(wasm_name) = installed.wasm_name.as_deref() else {
            return Ok(None);
        };
        let dir = self.bundle(name, &installed)?;
        let language = load_wasm(&dir.join(WASM), wasm_name)?;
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
            && (!installed.prebuilt || installed.query.is_none())
            && installed.source.query.is_none()
            && installed.source.highlights.is_none()
            && installed.helix_revision.is_none();
        let query = if use_bundled
            && let Some(body) = bundled
            && let Ok(query) = Query::new(&language, body)
        {
            Some(query)
        } else {
            query_path
                .as_deref()
                .map(|path| load_query(&language, path))
                .transpose()?
        };
        let (injection_query, injection_languages) =
            if let Some((body, languages)) = builtin_injections(name) {
                (Query::new(&language, body).ok().map(Rc::new), languages)
            } else {
                (None, &[][..])
            };
        Ok(Some(LoadedGrammar {
            query: query.map(Rc::new),
            injection_query,
            injection_languages,
            language: Rc::new(language),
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
        if let Some(wasm) = &source.wasm {
            match self.install_prebuilt(name, source, wasm, progress) {
                Ok(installed) => return Ok((true, installed)),
                Err(error) if source.git.is_empty() => return Err(error),
                Err(error) => eprintln!("{progress}: {error}. Trying the Git repository"),
            }
        }
        let explicit_query = source.query.is_some() || source.highlights.is_some();
        if let Ok(Some(installed)) = self.manifest(name)
            && !installed.prebuilt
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
            return self.refresh_query(name, installed, &loaded.language, helix, progress);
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
        let wasm_path = stage.path().join(WASM);
        eprintln!("{progress}: Building {WASM}");
        let wasm_name = compile_parser(&parser_root, work.path(), &wasm_path)?;
        let language = load_wasm(&wasm_path, &wasm_name)?;
        let abi = language.abi_version();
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
            helix_fallback(helix, name, &language, progress)
        };
        let original = || {
            prepare_query(work.path(), &checkout, &parser_root, name, source, &commit).and_then(
                |query| {
                    if let Some(query) = &query {
                        Query::new(&language, &query.body)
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
        let query = write_query(stage.path(), query, progress)?;
        let installed = Installed {
            prebuilt: false,
            wasm_name: Some(wasm_name),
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

    fn install_prebuilt(
        &self,
        name: &str,
        source: &GrammarSource,
        wasm: &str,
        progress: &str,
    ) -> Result<Installed, String> {
        let stage = self.stage(name)?;
        let wasm_path = stage.path().join(WASM);
        eprintln!("{progress}: Downloading {}", visible_source(wasm));
        download(wasm, &wasm_path, MAX_WASM_BYTES)?;
        let wasm_name = source.wasm_name(name);
        let language = load_wasm(&wasm_path, &wasm_name)?;
        let query = if let Some(scm) = &source.scm {
            eprintln!("{progress}: Downloading {}", visible_source(scm));
            let query_path = stage.path().join(QUERY);
            download(scm, &query_path, MAX_QUERY_BYTES)?;
            load_query(&language, &query_path)?;
            Some(InstalledQuery {
                git: visible_source(scm),
                commit: "prebuilt".into(),
                source_object: None,
                files: vec![PathBuf::from(QUERY)],
            })
        } else {
            None
        };
        let installed = Installed {
            prebuilt: true,
            wasm_name: Some(wasm_name),
            generation: String::new(),
            source: source.clone(),
            commit: "prebuilt".into(),
            source_object: None,
            abi: language.abi_version(),
            query,
            helix_revision: None,
        };
        self.publish(name, installed, Some(stage))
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

        let original = self.bundle(name, &installed)?.join(WASM);
        let stage = self.stage(name)?;
        let staged = stage.path().join(WASM);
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
        if installed.wasm_name.is_none() {
            return Err(format!(
                "Reinstall {name} as Wasm with lu --update-grammars {name}"
            ));
        }
        if !path.join(WASM).is_file() || (installed.query.is_some() && !path.join(QUERY).is_file())
        {
            return Err(format!(
                "Incomplete Tree-sitter installation at {}",
                path.display()
            ));
        }
        Ok(path)
    }
}

fn builtin_injections(name: &str) -> Option<(&'static str, &'static [Option<&'static str>])> {
    match name {
        "markdown" => Some((
            include_str!("../../runtime/queries/markdown-injections.scm"),
            &[None],
        )),
        "html" => Some((
            include_str!("../../runtime/queries/html-injections.scm"),
            &[Some("javascript"), Some("css")],
        )),
        _ => None,
    }
}

fn wasm_store() -> Result<WasmStore, String> {
    static ENGINE: OnceLock<Result<wasmtime::Engine, String>> = OnceLock::new();
    let engine = ENGINE
        .get_or_init(|| {
            wasmtime::Engine::new(&wasmtime::Config::new()).map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)?;
    WasmStore::new(engine).map_err(|error| error.to_string())
}

fn parser_with_store(language: &Language, store: WasmStore) -> Result<Parser, String> {
    let mut parser = Parser::new();
    parser
        .set_wasm_store(store)
        .map_err(|error| error.to_string())?;
    parser
        .set_language(language)
        .map_err(|error| error.to_string())?;
    Ok(parser)
}

fn load_wasm(path: &Path, name: &str) -> Result<Language, String> {
    let load = || {
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err(format!("Invalid Wasm parser name: {name}"));
        }
        let mut bytes = Vec::new();
        fs::File::open(path)
            .and_then(|file| file.take(MAX_WASM_BYTES + 1).read_to_end(&mut bytes))
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 > MAX_WASM_BYTES {
            return Err("Wasm parser exceeds the size limit".into());
        }
        let mut store = wasm_store()?;
        let language = store
            .load_language(name, &bytes)
            .map_err(|error| error.to_string())?;
        parser_with_store(&language, store)?;
        Ok(language)
    };
    load().map_err(|error| format!("{}: {error}", path.display()))
}

fn download(url: &str, path: &Path, max_bytes: u64) -> Result<(), String> {
    let redirect_protocols = if url
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        "=https"
    } else {
        "=http,https"
    };
    checked(
        Command::new("curl")
            .args([
                "--disable",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--globoff",
            ])
            .args([
                "--proto",
                "=http,https",
                "--proto-redir",
                redirect_protocols,
            ])
            .args([
                "--max-redirs",
                "5",
                "--connect-timeout",
                "10",
                "--max-time",
                "90",
            ])
            .args(["--max-filesize", &max_bytes.to_string()])
            .arg("--output")
            .arg(path)
            .arg("--")
            .arg(url),
    )
    .map_err(|error| {
        format!(
            "{}: {}",
            visible_source(url),
            error.replace(url, &visible_source(url))
        )
    })?;
    let size = fs::metadata(path).map_err(|error| error.to_string())?.len();
    if size > max_bytes {
        return Err(format!(
            "{} exceeds the download size limit",
            visible_source(url)
        ));
    }
    Ok(())
}

fn compile_parser(root: &Path, work: &Path, output: &Path) -> Result<String, String> {
    let grammar_path = inside(root, Path::new("src/grammar.json"))?;
    let grammar = fs::read_to_string(&grammar_path).map_err(|error| error.to_string())?;
    let grammar: serde_json::Value =
        serde_json::from_str(&grammar).map_err(|error| error.to_string())?;
    let name = grammar["name"]
        .as_str()
        .ok_or("Generated src/grammar.json is missing a name")?;
    // The CLI can fall back to executing grammar.js if it cannot read the generated JSON.
    // Hide that entry in this temporary checkout so only generated source is built.
    match fs::rename(root.join("grammar.js"), work.join("unused-grammar.js")) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("grammar.js: {error}")),
    }
    let parent = output.parent().ok_or("Missing Wasm build directory")?;
    let output = fs::canonicalize(parent)
        .map_err(|error| error.to_string())?
        .join(WASM);
    checked(
        Command::new("tree-sitter")
            .args(["build", "--wasm", "--output"])
            .arg(output)
            .arg(fs::canonicalize(root).map_err(|error| error.to_string())?),
    )?;
    Ok(name.to_owned())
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
    use super::*;

    #[test]
    fn legacy_installations_are_skipped_even_when_the_bundle_exists() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::with_root(root.path().to_owned());
        let grammar = root.path().join("test");
        fs::create_dir_all(grammar.join("gen-old")).unwrap();
        fs::write(grammar.join("gen-old").join(WASM), "invalid parser").unwrap();
        fs::write(grammar.join(MANIFEST), LEGACY_MANIFEST).unwrap();

        assert!(store.load("test", None).unwrap().is_none());
        assert_eq!(store.status("test", None), "reinstall required");
    }

    const LEGACY_MANIFEST: &str = "generation = 'gen-old'\ncommit = 'commit'\nabi = 15\n\
         [source]\ngit = 'repo'\nrev = 'commit'\n";

    #[test]
    fn failed_loads_are_cached_until_the_store_is_updated() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::with_root(root.path().to_owned());
        let grammar = root.path().join("test");
        fs::create_dir_all(&grammar).unwrap();
        fs::write(grammar.join(MANIFEST), "not = [").unwrap();
        assert!(store.load("test", None).is_err());

        // The manifest is now readable, but the failure is still cached.
        fs::write(grammar.join(MANIFEST), LEGACY_MANIFEST).unwrap();
        assert!(store.load("test", None).is_err());
        assert!(store.clone().load("test", None).is_err());

        // What `update` does after installing.
        store.forget_loads();
        assert!(store.load("test", None).unwrap().is_none());
    }

    #[test]
    fn missing_grammars_are_cached_as_absent() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::with_root(root.path().to_owned());
        assert!(store.load("test", None).unwrap().is_none());
        // A grammar installed later is not seen until the store is updated.
        let grammar = root.path().join("test");
        fs::create_dir_all(&grammar).unwrap();
        fs::write(grammar.join(MANIFEST), "not = [").unwrap();
        assert!(store.load("test", None).unwrap().is_none());
        store.forget_loads();
        assert!(store.load("test", None).is_err());
    }
}
