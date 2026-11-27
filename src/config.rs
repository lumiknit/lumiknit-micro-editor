use crate::{
    editing::{AutoPairs, EditingOptions, IndentStyle},
    keymap::{Binding, Keymap},
    layout::ViewOptions,
    syntax::config::{GrammarOverride, LanguageOverride, Languages},
    theme::{StyleConfig, Theme},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap},
    env, fs, io,
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

pub struct Settings {
    pub editor: EditorSettings,
    pub view: ViewOptions,
    pub ui: UiOptions,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiOptions {
    pub cursor_in: usize,
    pub mouse: MouseOptions,
    pub status_bar_left: Vec<StatusItem>,
    pub status_bar_right: Vec<StatusItem>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusItem {
    File,
    Path,
    Pos,
    IndentStyle,
    Palette,
    GotoPalette,
    Help,
}

impl Default for UiOptions {
    fn default() -> Self {
        Self {
            cursor_in: 0,
            mouse: MouseOptions::default(),
            status_bar_left: vec![StatusItem::Path, StatusItem::Pos],
            status_bar_right: vec![StatusItem::IndentStyle, StatusItem::Palette],
        }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MouseOptions {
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
    indent_style: Option<IndentStyle>,
    tab_size: Option<NonZeroUsize>,
    auto_pairs: Option<AutoPairs>,
    auto_indent: Option<bool>,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            undo_limit: 1000,
            indent_style: None,
            tab_size: None,
            auto_pairs: None,
            auto_indent: None,
        }
    }
}

impl EditorSettings {
    pub fn editing(&self) -> EditingOptions {
        EditingOptions {
            indent_style: self.indent_style,
            tab_size: self.tab_size,
            auto_pairs: self.auto_pairs.clone(),
            auto_indent: self.auto_indent,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ConfigFile {
    editor: EditorSettings,
    view: ViewOptions,
    ui: UiOptions,
    bindings: Vec<Binding>,
    grammar: BTreeMap<String, GrammarOverride>,
    language: BTreeMap<String, LanguageOverride>,
    languages: BTreeMap<String, LanguageOverride>,
    theme: HashMap<String, StyleConfig>,
}

pub struct Config {
    pub settings: Settings,
    pub keymap: Keymap,
    pub languages: Languages,
    pub theme: Theme,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, String> {
        let file = match fs::read_to_string(path) {
            Ok(contents) => toml::from_str(&contents).map_err(|error| error.to_string())?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => ConfigFile::default(),
            Err(error) => return Err(error.to_string()),
        };
        Self::compile(file, path.parent().unwrap_or(Path::new(".")))
    }

    pub fn defaults() -> Result<Self, String> {
        Self::compile(ConfigFile::default(), Path::new("."))
    }

    fn compile(file: ConfigFile, base: &Path) -> Result<Self, String> {
        Ok(Self {
            settings: Settings {
                editor: file.editor,
                view: file.view,
                ui: file.ui,
            },
            keymap: Keymap::compile(file.bindings)?,
            languages: Languages::compile(
                file.grammar,
                file.language.into_iter().chain(file.languages),
                base,
            )?,
            theme: Theme::load(file.theme)?,
        })
    }
}

pub fn path() -> PathBuf {
    if let Some(path) = env::var_os("LUMIKNIT_CONFIG") {
        return path.into();
    }
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("lumiknit-editor").join("config.toml")
}
