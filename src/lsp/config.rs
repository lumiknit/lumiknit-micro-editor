use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
};

#[derive(Clone, Deserialize, PartialEq)]
pub struct ServerProfile {
    #[serde(skip)]
    pub name: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default)]
    pub options: Value,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum ServerOverride {
    Single(ServerTableOverride),
    Multiple(Vec<ServerItemOverride>),
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerTableOverride {
    enabled: Option<bool>,
    command: Option<Vec<String>>,
    name: Option<String>,
    servers: Option<Vec<ServerItemOverride>>,
    root_markers: Option<Vec<String>>,
    environment: Option<BTreeMap<String, String>>,
    options: Option<Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum ServerItemOverride {
    Name(String),
    Table(ServerEntryOverride),
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerEntryOverride {
    enabled: Option<bool>,
    name: Option<String>,
    command: Option<Vec<String>>,
    root_markers: Option<Vec<String>>,
    environment: Option<BTreeMap<String, String>>,
    options: Option<Value>,
}

impl ServerOverride {
    /// Whether the override names at least one server (or an explicit server list),
    /// so it can configure a language without a catalog entry.
    pub fn has_servers(&self) -> bool {
        match self {
            Self::Single(table) => {
                table.command.is_some() || table.name.is_some() || table.servers.is_some()
            }
            Self::Multiple(_) => true,
        }
    }
}

pub struct ServerConfig {
    pub enabled: bool,
    pub configured: bool,
    pub language_id: String,
    pub servers: Vec<Rc<ServerProfile>>,
    slots: Vec<Vec<Rc<ServerProfile>>>,
    root_markers: Vec<String>,
}

#[derive(Deserialize)]
struct Catalog {
    languages: BTreeMap<String, Language>,
    servers: BTreeMap<String, ServerProfile>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CatalogServers {
    /// A single server slot with a fallback list of candidate server names.
    SingleSlot(Vec<String>),
    /// Multiple simultaneous server slots, each either one server or a fallback chain.
    MultiSlot(Vec<CatalogSlot>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CatalogSlot {
    Single(String),
    Fallback(Vec<String>),
}

#[derive(Deserialize)]
struct Language {
    servers: CatalogServers,
    roots: Vec<String>,
    language_id: String,
}

pub fn catalog() -> Result<
    (
        BTreeMap<String, ServerConfig>,
        BTreeMap<String, Rc<ServerProfile>>,
    ),
    String,
> {
    let catalog: Catalog = serde_json::from_str(include_str!("../../runtime/lsp.json"))
        .map_err(|error| format!("Default LSP catalog: {error}"))?;
    let servers: BTreeMap<_, _> = catalog
        .servers
        .into_iter()
        .map(|(name, mut server)| {
            server.name = name.clone();
            server
                .command
                .first()
                .filter(|first| !first.is_empty())
                .ok_or_else(|| format!("Default LSP catalog: {name} needs an executable"))?;
            Ok((name, Rc::new(server)))
        })
        .collect::<Result<_, String>>()?;
    let lookup = |language: &str, server: &str| {
        servers.get(server).cloned().ok_or_else(|| {
            format!("Default LSP catalog: {language} references unknown server {server}")
        })
    };
    let languages = catalog
        .languages
        .into_iter()
        .map(|(name, language)| {
            let slots: Vec<Vec<Rc<ServerProfile>>> = match language.servers {
                CatalogServers::SingleSlot(candidates) => {
                    if candidates.is_empty() {
                        return Err(format!(
                            "Default LSP catalog: {name} needs at least one server"
                        ));
                    }
                    vec![
                        candidates
                            .iter()
                            .map(|server| lookup(&name, server))
                            .collect::<Result<_, _>>()?,
                    ]
                }
                CatalogServers::MultiSlot(slot_defs) => {
                    if slot_defs.is_empty() {
                        return Err(format!(
                            "Default LSP catalog: {name} needs at least one server"
                        ));
                    }
                    slot_defs
                        .into_iter()
                        .map(|slot| match slot {
                            CatalogSlot::Single(server) => Ok(vec![lookup(&name, &server)?]),
                            CatalogSlot::Fallback(candidates) => {
                                if candidates.is_empty() {
                                    return Err(format!(
                                        "Default LSP catalog: {name} has an empty server slot"
                                    ));
                                }
                                candidates
                                    .iter()
                                    .map(|server| lookup(&name, server))
                                    .collect()
                            }
                        })
                        .collect::<Result<_, String>>()?
                }
            };
            let mut roots = language.roots;
            if name == "rust" && !roots.iter().any(|marker| marker == "rust-project.json") {
                roots.push("rust-project.json".into());
            }
            if !roots.iter().any(|marker| marker == ".git") {
                roots.push(".git".into());
            }
            let flat: Vec<Rc<ServerProfile>> = slots.iter().flatten().cloned().collect();
            Ok((
                name,
                ServerConfig {
                    enabled: true,
                    configured: false,
                    language_id: language.language_id,
                    servers: flat,
                    slots,
                    root_markers: roots,
                },
            ))
        })
        .collect::<Result<_, String>>()?;
    Ok((languages, servers))
}

#[cfg(test)]
pub fn defaults() -> Result<BTreeMap<String, ServerConfig>, String> {
    catalog().map(|(languages, _)| languages)
}

impl ServerConfig {
    pub fn root_markers(&self) -> &[String] {
        &self.root_markers
    }

    pub fn slots(&self) -> &[Vec<Rc<ServerProfile>>] {
        &self.slots
    }

    fn set_slots(&mut self, slots: Vec<Vec<Rc<ServerProfile>>>) {
        self.servers = slots.iter().flatten().cloned().collect();
        self.slots = slots;
    }

    pub fn with_override(
        previous: Option<Self>,
        overrides: ServerOverride,
        language: &str,
        base: &Path,
        catalog_servers: &BTreeMap<String, Rc<ServerProfile>>,
    ) -> Result<Self, String> {
        let mut config = previous.unwrap_or_else(|| Self {
            enabled: true,
            configured: false,
            language_id: language.to_owned(),
            servers: Vec::new(),
            slots: Vec::new(),
            root_markers: vec![".git".into()],
        });
        config.configured = true;
        match overrides {
            ServerOverride::Single(table) => {
                if let Some(enabled) = table.enabled {
                    config.enabled = enabled;
                }
                if let Some(markers) = table.root_markers {
                    config.root_markers = markers;
                }
                if table.servers.is_some() && (table.command.is_some() || table.name.is_some()) {
                    return Err(format!(
                        "Language {language}: specify either lsp.servers or lsp.command/name, not both"
                    ));
                }
                if table.command.is_some() && table.name.is_some() {
                    return Err(format!(
                        "Language {language}: specify either lsp.command or lsp.name, not both"
                    ));
                }
                if let Some(command) = table.command {
                    let profile = apply_profile_overrides(
                        profile_from_command(command, language, base)?,
                        table.environment,
                        table.options,
                    );
                    config.set_slots(vec![vec![profile]]);
                } else if let Some(name) = table.name {
                    let profile = apply_profile_overrides(
                        profile_from_name(&name, language, catalog_servers)?,
                        table.environment,
                        table.options,
                    );
                    config.set_slots(vec![vec![profile]]);
                } else if let Some(items) = table.servers {
                    let (mut slots, markers) =
                        resolve_items(items, language, base, catalog_servers)?;
                    if table.environment.is_some() || table.options.is_some() {
                        slots = slots
                            .into_iter()
                            .map(|slot| {
                                slot.into_iter()
                                    .map(|profile| {
                                        apply_profile_overrides(
                                            profile,
                                            table.environment.clone(),
                                            table.options.clone(),
                                        )
                                    })
                                    .collect()
                            })
                            .collect();
                    }
                    if let Some(markers) = markers {
                        config.root_markers = markers;
                    }
                    if slots.is_empty() {
                        if table.enabled == Some(true) {
                            return Err(format!(
                                "Language {language}: lsp requires at least one enabled server"
                            ));
                        }
                        config.enabled = false;
                    }
                    config.set_slots(slots);
                } else if table.environment.is_some() || table.options.is_some() {
                    let slots = config
                        .slots
                        .iter()
                        .map(|slot| {
                            slot.iter()
                                .map(|profile| {
                                    apply_profile_overrides(
                                        profile.clone(),
                                        table.environment.clone(),
                                        table.options.clone(),
                                    )
                                })
                                .collect()
                        })
                        .collect();
                    config.set_slots(slots);
                }
            }
            ServerOverride::Multiple(items) => {
                let (slots, markers) = resolve_items(items, language, base, catalog_servers)?;
                if let Some(markers) = markers {
                    config.root_markers = markers;
                }
                if slots.is_empty() {
                    config.enabled = false;
                }
                config.set_slots(slots);
            }
        }
        if config.enabled && config.slots.is_empty() {
            return Err(format!(
                "Language {language}: lsp.command needs an executable"
            ));
        }
        Ok(config)
    }

    pub fn root<'a>(&'a self, directory: &'a Path) -> (&'a Path, Option<&'a str>) {
        for ancestor in directory.ancestors() {
            if let Some(marker) = self
                .root_markers
                .iter()
                .find(|marker| ancestor.join(marker).exists())
            {
                return (ancestor, Some(marker));
            }
        }
        (directory, None)
    }
}

fn profile_from_command(
    mut command: Vec<String>,
    language: &str,
    base: &Path,
) -> Result<Rc<ServerProfile>, String> {
    let executable = command
        .first_mut()
        .filter(|first| !first.is_empty())
        .ok_or_else(|| format!("Language {language}: lsp.command needs an executable"))?;
    let path = Path::new(executable);
    if path.is_relative() && path.components().count() > 1 {
        *executable = std::path::absolute(base.join(path))
            .map_err(|error| error.to_string())?
            .to_string_lossy()
            .into_owned();
    }
    Ok(Rc::new(ServerProfile {
        name: executable.clone(),
        command,
        environment: BTreeMap::new(),
        options: Value::Null,
    }))
}

fn merge_json(base: Value, overlay: Value) -> Value {
    match (base, overlay) {
        (Value::Object(mut base_map), Value::Object(overlay_map)) => {
            for (key, value) in overlay_map {
                let merged = match base_map.remove(&key) {
                    Some(existing) => merge_json(existing, value),
                    None => value,
                };
                base_map.insert(key, merged);
            }
            Value::Object(base_map)
        }
        (_, overlay) => overlay,
    }
}

fn apply_profile_overrides(
    profile: Rc<ServerProfile>,
    environment: Option<BTreeMap<String, String>>,
    options: Option<Value>,
) -> Rc<ServerProfile> {
    if environment.is_none() && options.is_none() {
        return profile;
    }
    let mut updated = (*profile).clone();
    if let Some(env_overrides) = environment {
        updated.environment.extend(env_overrides);
    }
    if let Some(opt_overrides) = options {
        updated.options = merge_json(updated.options, opt_overrides);
    }
    Rc::new(updated)
}

fn profile_from_name(
    name: &str,
    language: &str,
    catalog_servers: &BTreeMap<String, Rc<ServerProfile>>,
) -> Result<Rc<ServerProfile>, String> {
    catalog_servers
        .get(name)
        .cloned()
        .ok_or_else(|| format!("Language {language}: unknown LSP server {name}"))
}

fn resolve_items(
    items: Vec<ServerItemOverride>,
    language: &str,
    base: &Path,
    catalog_servers: &BTreeMap<String, Rc<ServerProfile>>,
) -> Result<(Vec<Vec<Rc<ServerProfile>>>, Option<Vec<String>>), String> {
    if items.is_empty() {
        return Err(format!(
            "Language {language}: lsp requires at least one server"
        ));
    }
    let mut slots = Vec::new();
    let mut markers: Option<Vec<String>> = None;
    for item in items {
        match item {
            ServerItemOverride::Name(name) => {
                slots.push(vec![profile_from_name(&name, language, catalog_servers)?]);
            }
            ServerItemOverride::Table(entry) => {
                let profile = match (entry.command, entry.name) {
                    (Some(_), Some(_)) => {
                        return Err(format!(
                            "Language {language}: specify either command or name, not both"
                        ));
                    }
                    (None, None) => {
                        return Err(format!(
                            "Language {language}: lsp server entry requires command or name"
                        ));
                    }
                    (Some(command), None) => profile_from_command(command, language, base)?,
                    (None, Some(name)) => profile_from_name(&name, language, catalog_servers)?,
                };
                if entry.enabled == Some(false) {
                    continue;
                }
                let profile = apply_profile_overrides(profile, entry.environment, entry.options);
                slots.push(vec![profile]);
                if let Some(item_markers) = entry.root_markers {
                    let target = markers.get_or_insert_with(Vec::new);
                    for marker in item_markers {
                        if !target.contains(&marker) {
                            target.push(marker);
                        }
                    }
                }
            }
        }
    }
    Ok((slots, markers))
}

pub fn resolve_executable(command: &str, root: &Path) -> Result<PathBuf, String> {
    let command_path = Path::new(command);
    let executable = if command_path.is_absolute() || command_path.components().count() > 1 {
        executable_at(root.join(command_path))
    } else {
        env::var_os("PATH").and_then(|paths| {
            env::split_paths(&paths)
                .find_map(|path| executable_at(root.join(path).join(command_path)))
        })
    };
    let executable = executable.ok_or_else(|| format!("{command} not found or not executable"))?;
    if executable
        .file_stem()
        .is_some_and(|name| name == "rust-analyzer")
    {
        let rustup = executable.with_file_name(if cfg!(windows) {
            "rustup.exe"
        } else {
            "rustup"
        });
        if same_executable(&executable, &rustup) {
            let result = Command::new(&rustup)
                .args(["which", "rust-analyzer"])
                .env("RUSTUP_AUTO_INSTALL", "0")
                .current_dir(root)
                .output()
                .map_err(|error| format!("rustup: {error}"))?;
            if !result.status.success() {
                return Err(String::from_utf8_lossy(&result.stderr)
                    .lines()
                    .next()
                    .unwrap_or("rustup has no rust-analyzer for this toolchain")
                    .to_owned());
            }
            let path = PathBuf::from(String::from_utf8_lossy(&result.stdout).trim_end());
            return executable_at(path).ok_or_else(|| "rustup did not return an executable".into());
        }
    }
    Ok(executable)
}

fn executable_at(path: PathBuf) -> Option<PathBuf> {
    if is_executable(&path) {
        return Some(path);
    }
    #[cfg(windows)]
    if path.extension().is_none() {
        let extensions = env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.COM;.BAT;.CMD".into());
        for extension in extensions
            .split(';')
            .filter(|extension| !extension.is_empty())
        {
            let candidate = path.with_extension(extension.trim_start_matches('.'));
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Whether `path` names a runnable file. Symlinks are followed, since a command on `PATH` is
/// often a link. Off unix the execute bits do not exist, so a plain file is enough there.
fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| {
        metadata.is_file() && (!cfg!(unix) || crate::paths::has_execute_bits(&metadata))
    })
}

fn same_executable(first: &Path, second: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        matches!((fs::metadata(first), fs::metadata(second)),
            (Ok(first), Ok(second)) if (first.dev(), first.ino()) == (second.dev(), second.ino()))
    }
    #[cfg(not(unix))]
    {
        matches!((first.canonicalize(), second.canonicalize()),
            (Ok(first), Ok(second)) if first == second)
    }
}
