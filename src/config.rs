use crate::{
    keymap::{Keymap, KeymapConfig},
    layout::ViewOptions,
    syntax::config::{GrammarOverride, Languages},
    theme::{DEFAULT_THEME, Theme},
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
}

/// The user file. Settings come from the merged default and user tables. The map
/// tables are user-only and may be absent.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    theme: String,
    editor: EditorSettings,
    view: ViewOptions,
    ui: UiOptions,
    autocomplete: AutocompleteOptions,
    git: GitOptions,
    keymap: KeymapConfig,
    #[serde(default)]
    grammar: BTreeMap<String, GrammarOverride>,
    /// `[languages.default]` applies to every language. `[languages.NAME]` applies to one.
    #[serde(default)]
    languages: BTreeMap<String, toml::Table>,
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
    /// Loads the config file at `path`; a missing file means the defaults. Theme files come
    /// from the app home's themes directory.
    pub fn load(path: &Path) -> Result<Self, String> {
        let user = match fs::read_to_string(path) {
            Ok(contents) => toml::from_str(&contents).map_err(|error| error.to_string())?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => toml::Table::new(),
            Err(error) => return Err(error.to_string()),
        };
        let themes = crate::paths::themes().ok();
        Self::compile(user, path.parent().unwrap_or(Path::new(".")), themes.as_deref())
    }

    pub fn defaults() -> Result<Self, String> {
        Self::compile(toml::Table::new(), Path::new("."), None)
    }

    fn compile(user: toml::Table, base: &Path, themes: Option<&Path>) -> Result<Self, String> {
        let mut merged = toml::Value::Table(
            toml::from_str(DEFAULT_CONFIG).map_err(|error| format!("Default config: {error}"))?,
        );
        merge(&mut merged, toml::Value::Table(user));
        let file: ConfigFile = merged.try_into().map_err(|error| error.to_string())?;
        let keymap = Keymap::compile(&file.keymap)?;
        let (theme, theme_error) = match Theme::load(&file.theme, themes) {
            Ok(theme) => (theme, None),
            Err(error) => (Theme::load(DEFAULT_THEME, None)?, Some(error)),
        };
        Ok(Self {
            settings: Settings {
                editor: file.editor,
                view: file.view,
                ui: file.ui,
                autocomplete: file.autocomplete,
                git: file.git,
            },
            keymap,
            languages: Languages::compile(file.grammar, file.languages, base)?,
            theme,
            theme_error,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(source: &str) -> toml::Table {
        toml::from_str(source).unwrap()
    }

    #[test]
    fn default_config_deserializes_with_every_field() {
        // Missing or unknown fields fail here, so the default file stays complete.
        let file: toml::Table = toml::from_str(DEFAULT_CONFIG).unwrap();
        let file: Result<ConfigFile, _> = toml::Value::Table(file).try_into();
        assert!(file.is_ok(), "{:?}", file.err().map(|e| e.to_string()));
    }

    #[test]
    fn defaults_come_from_the_default_config() {
        let config = Config::defaults().unwrap();
        assert_eq!(config.settings.editor.undo_limit, 1000);
        assert!(config.settings.editor.atomic_save);
        assert_eq!(config.settings.view.gutter.error, "×");
        assert_eq!(config.settings.ui.status_bar_left.len(), 1);
        assert_eq!(config.settings.ui.status_bar_right.len(), 5);
        assert!(config.settings.autocomplete.enabled);
    }

    #[test]
    fn atomic_save_can_be_turned_off_in_the_editor_table() {
        let config = Config::compile(table("[editor]\natomic_save = false\n"), Path::new("."), None).unwrap();
        assert!(!config.settings.editor.atomic_save);
        assert_eq!(config.settings.editor.undo_limit, 1000);
    }

    #[test]
    fn user_tables_merge_key_by_key_and_arrays_replace() {
        let user = table(
            "[view]\nwrap = false\n[view.gutter]\nerror = \"E\"\n\
             [ui]\nstatus_bar_left = [\"file\"]\n",
        );
        let config = Config::compile(user, Path::new("."), None).unwrap();
        assert!(!config.settings.view.wrap);
        assert_eq!(config.settings.view.gutter.error, "E");
        assert!(config.settings.view.gutter.diff);
        assert_eq!(config.settings.ui.status_bar_left.len(), 1);
        assert_eq!(config.settings.ui.status_bar_right.len(), 5);
    }

    #[test]
    fn merge_replaces_non_table_values() {
        let mut base: toml::Value = toml::from_str("a = { x = 1, y = [1, 2] }").unwrap();
        let over: toml::Value = toml::from_str("a = { y = [3], z = \"s\" }").unwrap();
        merge(&mut base, over);
        let expected: toml::Value = toml::from_str("a = { x = 1, y = [3], z = \"s\" }").unwrap();
        assert_eq!(base, expected);
    }

    #[test]
    fn one_invalid_binding_makes_the_whole_user_config_an_error() {
        let user = table("[keymap.groups.user.any]\n\"ctrl+bogus\" = \"file:save\"\n\"ctrl+j\" = \"file:save\"\n");
        assert!(Config::compile(user, Path::new("."), None).is_err());
    }

    #[test]
    fn theme_files_are_selected_by_name_and_unknown_names_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("night.toml"),
            "name = \"night\"\n[file_list]\ndirectory = { fg = \"red\" }\n",
        )
        .unwrap();
        let default = Config::defaults().unwrap().theme;
        let directory = |theme: &Theme| theme.style("file_list.directory");

        let config = Config::compile(
            table("theme = \"night\""),
            Path::new("."),
            Some(dir.path()),
        )
        .unwrap();
        assert!(config.theme_error.is_none());
        assert_ne!(directory(&config.theme), directory(&default));
        assert_eq!(config.theme.style("file_list.symlink"), default.style("file_list.symlink"));

        let config = Config::compile(
            table("theme = \"missing\""),
            Path::new("."),
            Some(dir.path()),
        )
        .unwrap();
        assert!(config.theme_error.is_some());
        assert_eq!(directory(&config.theme), directory(&default));
    }

    #[test]
    fn theme_must_be_a_name_not_a_table() {
        assert!(Config::compile(table("[theme]\n\"keyword\" = { fg = \"red\" }\n"), Path::new("."), None).is_err());
    }

    #[test]
    fn unknown_user_keys_are_errors() {
        let user = table("[view]\nwrapp = false\n");
        assert!(Config::compile(user, Path::new("."), None).is_err());
    }
}
