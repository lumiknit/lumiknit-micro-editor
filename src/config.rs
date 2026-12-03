use crate::{
    keymap::{Keymap, KeymapConfig},
    layout::ViewOptions,
    syntax::config::{GrammarOverride, Languages},
    theme::{self, Theme, ThemeFile},
};
use serde::Deserialize;
use std::{collections::BTreeMap, fs, io, num::NonZeroUsize, path::Path};

/// The built-in configuration. It is the base for every user config, and it is what
/// `lu --config` prints. Every settings field must appear here.
const DEFAULT_CONFIG: &str = include_str!("../runtime/default-config.toml");

pub struct Settings {
    pub editor: EditorSettings,
    pub view: ViewOptions,
    pub ui: UiOptions,
    pub autocomplete: AutocompleteOptions,
    pub git: GitOptions,
    pub finder: FinderOptions,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinderOptions {
    /// Wrap the preview's long lines. When false, they are cut at the pane's edge.
    pub preview_wrap: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutocompleteOptions {
    pub enabled: bool,
    pub max_height: NonZeroUsize,
    pub border: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitOptions {
    pub enabled: bool,
    pub gutter_base: GitBase,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitBase {
    Head,
    Index,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiOptions {
    pub cursor_in: usize,
    pub mouse: MouseOptions,
    pub diagnostics: DiagnosticOptions,
    pub status_bar_left: Vec<StatusItem>,
    pub status_bar_right: Vec<StatusItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticOptions {
    pub popup: bool,
    pub minimum_severity: crate::lsp::Severity,
    /// Width of the diagnostic overlay in the top-right corner, in cells.
    pub max_width: usize,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusItem {
    /// The buffer's file name, with its state marker.
    File,
    /// The buffer's path, relative to the working directory, with its state marker.
    Path,
    /// The cursor position as `line:column`, and the cursor count when there are several.
    Pos,
    /// The indentation, always shown.
    IndentStyle,
    GotoPalette,
    Help,
    /// The language server spinner and its title while a server starts or works.
    Lsp,
    /// Error and warning counts of the buffer, hidden when there are none.
    Diagnostics,
    /// The number of selections, shown from two.
    Selections,
    /// Encoding, CRLF, and the indentation when it differs from the default. Hidden when
    /// everything is the default.
    Format,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MouseOptions {
    /// `None` means detect terminal support.
    pub enabled: Option<bool>,
    pub scroll_lines: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorSettings {
    pub undo_limit: usize,
    /// Save through a temporary file and rename it over the target. When false, every save
    /// rewrites the target in place.
    pub atomic_save: bool,
    pub auto_detect_indent: bool,
}

/// The user file. Settings come from the merged default and user tables. The map
/// tables are user-only and may be absent.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    theme: String,
    themes: ThemeConfig,
    editor: EditorSettings,
    view: ViewOptions,
    ui: UiOptions,
    autocomplete: AutocompleteOptions,
    git: GitOptions,
    finder: FinderOptions,
    keymap: KeymapConfig,
    #[serde(default)]
    grammar: BTreeMap<String, GrammarOverride>,
    /// `[languages.default]` applies to every language. `[languages.NAME]` applies to one.
    #[serde(default)]
    languages: BTreeMap<String, toml::Table>,
}

#[derive(Deserialize)]
struct ThemeConfig {
    includes: Vec<String>,
    #[serde(flatten)]
    inline: BTreeMap<String, toml::Table>,
}

impl ThemeConfig {
    fn files(self, path: &Path) -> Vec<ThemeFile> {
        let mut files = self.included_files(path);
        files.extend(self.inline.into_iter().map(|(name, styles)| ThemeFile {
            path: path.to_owned(),
            name: Ok(name),
            styles,
        }));
        files
    }

    fn included_files(&self, path: &Path) -> Vec<ThemeFile> {
        let base = path.parent().unwrap_or(Path::new("."));
        theme::scan(self.includes.iter().map(|include| base.join(include)))
    }

    fn load(mut self, name: &str, path: &Path) -> Result<Theme, String> {
        if let Some(styles) = self.inline.remove(name) {
            return Theme::with_overrides(styles);
        }
        Theme::load(name, self.included_files(path))
    }
}

pub struct Config {
    pub settings: Settings,
    pub keymap: Keymap,
    pub languages: Languages,
    pub theme: Theme,
    /// Why the configured theme could not load. The default theme is used then.
    pub theme_error: Option<String>,
}

/// Deep-merges `over` into `base`. Tables merge key by key. Any other value, including
/// an array, replaces the base value.
pub fn merge(base: &mut toml::Value, over: toml::Value) {
    match (base, over) {
        (toml::Value::Table(base), toml::Value::Table(over)) => {
            for (key, value) in over {
                match base.get_mut(&key) {
                    Some(existing) => merge(existing, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (base, over) => *base = over,
    }
}

impl Config {
    fn read(path: &Path) -> Result<ConfigFile, String> {
        let user = match fs::read_to_string(path) {
            Ok(contents) => toml::from_str(&contents).map_err(|error| error.to_string())?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => toml::Table::new(),
            Err(error) => return Err(error.to_string()),
        };
        Self::merge_user(user)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        Self::compile(Self::read(path)?, path)
    }

    pub fn theme_files(path: &Path) -> Result<Vec<ThemeFile>, String> {
        Ok(Self::read(path)?.themes.files(path))
    }

    pub fn defaults() -> Result<Self, String> {
        Self::compile(
            Self::merge_user(toml::Table::new())?,
            Path::new("config.toml"),
        )
    }

    fn merge_user(user: toml::Table) -> Result<ConfigFile, String> {
        let mut merged = toml::Value::Table(
            toml::from_str(DEFAULT_CONFIG).map_err(|error| format!("Default config: {error}"))?,
        );
        merge(&mut merged, toml::Value::Table(user));
        merged.try_into().map_err(|error| error.to_string())
    }

    fn compile(file: ConfigFile, path: &Path) -> Result<Self, String> {
        let base = path.parent().unwrap_or(Path::new("."));
        let keymap = Keymap::compile(&file.keymap)?;
        let (theme, theme_error) = match file.themes.load(&file.theme, path) {
            Ok(theme) => (theme, None),
            Err(error) => (Theme::default_theme()?, Some(error)),
        };
        Ok(Self {
            settings: Settings {
                editor: file.editor,
                view: file.view,
                ui: file.ui,
                autocomplete: file.autocomplete,
                git: file.git,
                finder: file.finder,
            },
            keymap,
            languages: Languages::compile(file.grammar, file.languages, base)?,
            theme,
            theme_error,
        })
    }
}

#[cfg(test)]
mod tests;
