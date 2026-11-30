use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
};

#[derive(Deserialize, PartialEq)]
pub struct ServerProfile {
    #[serde(skip)]
    pub name: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default)]
    pub options: Value,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerOverride {
    enabled: Option<bool>,
    command: Option<Vec<String>>,
    root_markers: Option<Vec<String>>,
}

impl ServerOverride {
    /// Whether the override names a server command, so it can start a server of its own.
    pub fn has_command(&self) -> bool {
        self.command.is_some()
    }
}

pub struct ServerConfig {
    pub enabled: bool,
    pub configured: bool,
    pub language_id: String,
    pub servers: Vec<Rc<ServerProfile>>,
    root_markers: Vec<String>,
}

#[derive(Deserialize)]
struct Catalog {
    languages: BTreeMap<String, Language>,
    servers: BTreeMap<String, ServerProfile>,
}

#[derive(Deserialize)]
struct Language {
    servers: Vec<String>,
    roots: Vec<String>,
    language_id: String,
}

pub fn defaults() -> Result<BTreeMap<String, ServerConfig>, String> {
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
    catalog
        .languages
        .into_iter()
        .map(|(name, language)| {
            let profiles = language
                .servers
                .iter()
                .map(|server| {
                    servers.get(server).cloned().ok_or_else(|| {
                        format!("Default LSP catalog: {name} references unknown server {server}")
                    })
                })
                .collect::<Result<_, _>>()?;
            let mut roots = language.roots;
            if name == "rust" && !roots.iter().any(|marker| marker == "rust-project.json") {
                roots.push("rust-project.json".into());
            }
            if !roots.iter().any(|marker| marker == ".git") {
                roots.push(".git".into());
            }
            Ok((
                name,
                ServerConfig {
                    enabled: true,
                    configured: false,
                    language_id: language.language_id,
                    servers: profiles,
                    root_markers: roots,
                },
            ))
        })
        .collect()
}

impl ServerConfig {
    pub fn root_markers(&self) -> &[String] {
        &self.root_markers
    }
    pub fn with_override(
        previous: Option<Self>,
        overrides: ServerOverride,
        language: &str,
        base: &Path,
    ) -> Result<Self, String> {
        let mut config = previous.unwrap_or_else(|| Self {
            enabled: true,
            configured: false,
            language_id: language.to_owned(),
            servers: Vec::new(),
            root_markers: vec![".git".into()],
        });
        config.configured = true;
        if let Some(enabled) = overrides.enabled {
            config.enabled = enabled;
        }
        if let Some(markers) = overrides.root_markers {
            config.root_markers = markers;
        }
        if let Some(mut command) = overrides.command {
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
            config.servers = vec![Rc::new(ServerProfile {
                name: executable.clone(),
                command,
                environment: BTreeMap::new(),
                options: Value::Null,
            })];
        }
        if config.enabled && config.servers.is_empty() {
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
