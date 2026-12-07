use crate::{
    keymap::{Keymap, KeymapConfig},
    layout::ViewOptions,
    syntax::config::{GrammarOverride, Languages},
    theme::{self, Theme, ThemeFile},
};
use serde::Deserialize;
use std::{collections::BTreeMap, fs, io, num::NonZeroUsize, path::Path};

pub struct Settings {
    pub editor: EditorSettings,
    pub view: ViewOptions,
    pub ui: UiOptions,
    pub autocomplete: AutocompleteOptions,
    pub git: GitOptions,
    pub finder: FinderOptions,
    pub grep: GrepOptions,
}

/// Limits of the goto palette's grep.
#[derive(Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GrepOptions {
    /// Matches kept per search. A search stops there, and the list says it has more.
    pub max_matches: usize,
    /// Files larger than this are skipped.
    pub max_file_bytes: u64,
    /// Matching lines are cut to this many characters for display.
    pub max_text_chars: usize,
    /// Milliseconds a query waits, so typing does not start one search per key.
    pub debounce_ms: u64,
}

impl Default for GrepOptions {
    fn default() -> Self {
        Self {
            max_matches: 65_536,
            max_file_bytes: 4 * 1024 * 1024,
            max_text_chars: 300,
            debounce_ms: 100,
        }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FinderOptions {
    /// Wrap the preview's long lines. When false, they are cut at the pane's edge.
    pub preview_wrap: bool,
}

impl Default for FinderOptions {
    fn default() -> Self {
        Self {
            preview_wrap: false,
        }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AutocompleteOptions {
    pub enabled: bool,
    pub max_height: NonZeroUsize,
    pub border: bool,
}

impl Default for AutocompleteOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            max_height: NonZeroUsize::new(6).unwrap(),
            border: true,
        }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GitOptions {
    pub enabled: bool,
    pub gutter_base: GitBase,
}

impl Default for GitOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            gutter_base: GitBase::Head,
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitBase {
    Head,
    Index,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiOptions {
    pub cursor_in: usize,
    pub mouse: MouseOptions,
    pub diagnostics: DiagnosticOptions,
    pub status_bar_left: Vec<StatusItem>,
    pub status_bar_right: Vec<StatusItem>,
}

impl Default for UiOptions {
    fn default() -> Self {
        Self {
            cursor_in: 4,
            mouse: MouseOptions::default(),
            diagnostics: DiagnosticOptions::default(),
            status_bar_left: vec![StatusItem::Path],
            status_bar_right: vec![
                StatusItem::Lsp,
                StatusItem::Diagnostics,
                StatusItem::Selections,
                StatusItem::Format,
                StatusItem::Pos,
            ],
        }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DiagnosticOptions {
    pub popup: bool,
    pub minimum_severity: crate::lsp::Severity,
    /// Width of the diagnostic overlay in the top-right corner, in cells.
    pub max_width: usize,
}

impl Default for DiagnosticOptions {
    fn default() -> Self {
        Self {
            popup: true,
            minimum_severity: crate::lsp::Severity::Hint,
            max_width: 50,
        }
    }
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
#[serde(default, deny_unknown_fields)]
pub struct MouseOptions {
    /// `None` means detect terminal support.
    pub enabled: Option<bool>,
    pub scroll_lines: usize,
}

impl Default for MouseOptions {
    fn default() -> Self {
        Self {
            enabled: None,
            scroll_lines: 3,
        }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EditorSettings {
    pub undo_limit: usize,
    /// Save through a temporary file and rename it over the target. When false, every save
    /// rewrites the target in place.
    pub atomic_save: bool,
    pub auto_detect_indent: bool,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            undo_limit: 2048,
            atomic_save: true,
            auto_detect_indent: true,
        }
    }
}

/// The user file. Missing fields fall back to `Default` values.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ConfigFile {
    theme: String,
    themes: ThemeConfig,
    editor: EditorSettings,
    view: ViewOptions,
    ui: UiOptions,
    autocomplete: AutocompleteOptions,
    git: GitOptions,
    finder: FinderOptions,
    grep: GrepOptions,
    keymap: KeymapConfig,
    grammar: BTreeMap<String, GrammarOverride>,
    /// `[languages.default]` applies to every language. `[languages.NAME]` applies to one.
    languages: BTreeMap<String, toml::Table>,
}

impl Default for ConfigFile {
    fn default() -> Self {
        Self {
            theme: "default".into(),
            themes: ThemeConfig::default(),
            editor: EditorSettings::default(),
            view: ViewOptions::default(),
            ui: UiOptions::default(),
            autocomplete: AutocompleteOptions::default(),
            git: GitOptions::default(),
            finder: FinderOptions::default(),
            grep: GrepOptions::default(),
            keymap: KeymapConfig::default(),
            grammar: BTreeMap::new(),
            languages: BTreeMap::new(),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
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
        match fs::read_to_string(path) {
            Ok(contents) => toml::from_str(&contents).map_err(|error| error.to_string()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(ConfigFile::default()),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        Self::compile(Self::read(path)?, path)
    }

    pub fn theme_files(path: &Path) -> Result<Vec<ThemeFile>, String> {
        Ok(Self::read(path)?.themes.files(path))
    }

    pub fn defaults() -> Result<Self, String> {
        Self::compile(ConfigFile::default(), Path::new("config.toml"))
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
                grep: file.grep,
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
