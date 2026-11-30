use crossterm::style::Colored;
use serde::{Deserialize, Deserializer};
use std::{
    collections::{BTreeMap, HashMap},
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

/// The name of the built-in theme, `runtime/theme.toml`.
pub const DEFAULT_THEME: &str = "default";

/// The built-in theme file. `lu --theme` prints it.
pub const BUILTIN_SOURCE: &str = include_str!("../runtime/theme.toml");

#[derive(Clone)]
pub struct Theme {
    styles: HashMap<String, TextStyle>,
}

/// An inline or included theme.
pub struct ThemeFile {
    pub path: PathBuf,
    /// The `name` key, or why the file is not a usable theme.
    pub name: Result<String, String>,
    pub(crate) styles: toml::Table,
}

/// Loads explicit theme files and the TOML files directly inside included directories.
pub fn scan(includes: impl IntoIterator<Item = PathBuf>) -> Vec<ThemeFile> {
    let mut files = Vec::new();
    for include in includes {
        if include.is_dir() {
            let entries = match fs::read_dir(&include) {
                Ok(entries) => entries,
                Err(error) => {
                    files.push(ThemeFile {
                        path: include,
                        name: Err(error.to_string()),
                        styles: toml::Table::new(),
                    });
                    continue;
                }
            };
            let mut paths: Vec<_> = entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| path.extension().is_some_and(|ext| ext == "toml") && path.is_file())
                .collect();
            paths.sort();
            files.extend(paths.into_iter().map(read_file));
        } else {
            files.push(read_file(include));
        }
    }
    files
}

fn read_file(path: PathBuf) -> ThemeFile {
    let (name, styles) = parse_theme_file(&path);
    ThemeFile { path, name, styles }
}

fn parse_theme_file(path: &Path) -> (Result<String, String>, toml::Table) {
    let parsed = fs::read_to_string(path)
        .map_err(|error| error.to_string())
        .and_then(|text| toml::from_str::<toml::Table>(&text).map_err(|error| error.to_string()));
    let mut table = match parsed {
        Ok(table) => table,
        Err(error) => return (Err(error), toml::Table::new()),
    };
    let name = match table.remove("name") {
        Some(toml::Value::String(name)) if !name.is_empty() => Ok(name),
        _ => Err("missing top-level name = \"...\"".into()),
    };
    (name, table)
}

impl Theme {
    pub fn load(name: &str, files: Vec<ThemeFile>) -> Result<Self, String> {
        let found = files
            .into_iter()
            .find(|file| file.name.as_deref() == Ok(name));
        match found {
            Some(file) => Self::with_overrides(file.styles)
                .map_err(|error| format!("{}: {name}: {error}", file.path.display())),
            None if name == DEFAULT_THEME => Self::default_theme(),
            None => Err(format!(
                "Unknown theme {name}. Check [themes] and lu --themes."
            )),
        }
    }

    pub fn default_theme() -> Result<Self, String> {
        Self::with_overrides(toml::Table::new())
    }

    pub(crate) fn with_overrides(user: toml::Table) -> Result<Self, String> {
        let depth = ColorDepth::detect(
            &env::var("TERM").unwrap_or_default(),
            &env::var("COLORTERM").unwrap_or_default(),
        );
        Self::with_depth(user, depth)
    }

    fn with_depth(user: toml::Table, depth: ColorDepth) -> Result<Self, String> {
        let mut defaults: toml::Table =
            toml::from_str(BUILTIN_SOURCE).map_err(|error| format!("Default theme: {error}"))?;
        defaults.remove("name");
        // Scopes merge by name, so a user style replaces the built-in style as a whole.
        let mut scopes = BTreeMap::new();
        collect_scopes("", &defaults, &mut scopes);
        collect_scopes("", &user, &mut scopes);
        let styles = scopes
            .into_iter()
            .map(|(scope, value)| {
                let style: StyleConfig = value
                    .try_into()
                    .map_err(|error| format!("Theme {scope}: {error}"))?;
                Ok((scope, style.resolve(depth)))
            })
            .collect::<Result<_, String>>()?;
        Ok(Self { styles })
    }

    pub fn style(&self, capture: &str) -> Option<TextStyle> {
        if let Some(style) = self.lookup(capture) {
            return (style != TextStyle::default()).then_some(style);
        }
        let alias = match capture {
            "text.title" => "markup.heading",
            "text.literal" => "markup.raw.inline",
            "text.uri" | "text.reference" => "markup.link",
            "text.emphasis" => "markup.italic",
            "text.strong" => "markup.bold",
            "text.strike" => "markup.strikethrough",
            _ => match capture.split('.').next()? {
                "conditional" | "repeat" | "exception" | "include" | "storage" => "keyword",
                "character" | "regex" => "string",
                "escape" => "string.special",
                "number" | "float" => "constant.numeric",
                "boolean" => "constant.builtin",
                "method" => "function",
                "module" => "namespace",
                "property" => "variable",
                _ => return None,
            },
        };
        self.lookup(alias)
            .filter(|style| *style != TextStyle::default())
    }

    /// The style of `scope` as `T`, or `fallback` when the theme has none for it.
    pub fn style_or<T: From<TextStyle>>(&self, scope: &str, fallback: T) -> T {
        self.style(scope).map_or(fallback, T::from)
    }

    fn lookup(&self, mut scope: &str) -> Option<TextStyle> {
        loop {
            if let Some(style) = self.styles.get(scope) {
                return Some(*style);
            }
            scope = scope.rsplit_once('.')?.0;
        }
    }
}

/// Flattens a theme table into `scope -> style value`. A table with style keys, or an
/// empty table, is a style. Any other table is a group, and its keys get the group
/// name as a prefix, so `[file_list] directory = {...}` is `"file_list.directory"`.
fn collect_scopes(prefix: &str, table: &toml::Table, scopes: &mut BTreeMap<String, toml::Value>) {
    for (key, value) in table {
        let scope = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            toml::Value::Table(inner) if !is_style(inner) => collect_scopes(&scope, inner, scopes),
            _ => {
                scopes.insert(scope, value.clone());
            }
        }
    }
}

fn is_style(table: &toml::Table) -> bool {
    table.is_empty()
        || table
            .keys()
            .any(|key| matches!(key.as_str(), "fg" | "bg" | "modifiers" | "underline"))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextStyle {
    fg: Option<Color>,
    bg: Option<Color>,
    modifiers: u8,
    underline: Option<Underline>,
}

/// An underline with its shape and an optional color (the terminal's default otherwise).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Underline {
    shape: UnderlineShape,
    color: Option<Color>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnderlineShape {
    #[default]
    Line,
    Curl,
    Dotted,
    Dashed,
    Double,
}

impl UnderlineShape {
    /// The SGR parameter for this shape. Curly, dotted and dashed use the colon subparameter
    /// form, which terminals without support show as a plain underline.
    fn sgr(self) -> &'static str {
        match self {
            Self::Line => "4",
            Self::Curl => "4:3",
            Self::Dotted => "4:4",
            Self::Dashed => "4:5",
            Self::Double => "21",
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StyleConfig {
    fg: Option<ColorChoice>,
    bg: Option<ColorChoice>,
    modifiers: Vec<Modifier>,
    underline: Option<UnderlineConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnderlineConfig {
    #[serde(default)]
    style: UnderlineShape,
    color: Option<ColorChoice>,
}

impl StyleConfig {
    fn resolve(self, depth: ColorDepth) -> TextStyle {
        TextStyle {
            fg: self.fg.and_then(|choice| choice.resolve(depth)),
            bg: self.bg.and_then(|choice| choice.resolve(depth)),
            modifiers: self
                .modifiers
                .into_iter()
                .fold(0, |bits, modifier| bits | modifier.bit()),
            underline: self.underline.map(|underline| Underline {
                shape: underline.style,
                color: underline.color.and_then(|choice| choice.resolve(depth)),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ColorDepth {
    Ansi,
    Indexed,
    TrueColor,
}

impl ColorDepth {
    fn detect(term: &str, colorterm: &str) -> Self {
        if colorterm.eq_ignore_ascii_case("truecolor")
            || colorterm.eq_ignore_ascii_case("24bit")
            || term.ends_with("-direct")
            || term.ends_with("-truecolor")
        {
            Self::TrueColor
        } else if term.contains("256color") {
            Self::Indexed
        } else {
            Self::Ansi
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ColorChoice {
    Single(Color),
    Fallback(Vec<Color>),
}

impl ColorChoice {
    fn resolve(self, depth: ColorDepth) -> Option<Color> {
        match self {
            Self::Single(color) => Some(color),
            Self::Fallback(colors) => colors.into_iter().find(|color| color.depth() <= depth),
        }
    }
}

impl TextStyle {
    /// A style that only reverses the text.
    pub fn reversed() -> Self {
        Self {
            modifiers: Modifier::Reversed.bit(),
            ..Self::default()
        }
    }

    pub fn underline(self) -> Option<Underline> {
        self.underline
    }

    /// This style with the given underline. The underline is set, not added to a modifier.
    pub fn underlined_by(self, underline: Underline) -> Self {
        Self {
            underline: Some(underline),
            ..self
        }
    }

    pub fn without_underline(self) -> Self {
        Self {
            underline: None,
            ..self
        }
    }

    /// This style with `other` on top: its colors and underline when it sets them, and both
    /// sets of modifiers.
    pub fn overlay(self, other: TextStyle) -> Self {
        Self {
            fg: other.fg.or(self.fg),
            bg: other.bg.or(self.bg),
            modifiers: self.modifiers | other.modifiers,
            underline: other.underline.or(self.underline),
        }
    }
    pub fn write(self, out: &mut impl Write) -> io::Result<()> {
        self.write_sgr(out, !Colored::ansi_color_disabled_memoized())
    }

    fn write_sgr(self, out: &mut impl Write, color: bool) -> io::Result<()> {
        write!(out, "\x1b[0")?;
        for modifier in [
            Modifier::Bold,
            Modifier::Dim,
            Modifier::Italic,
            Modifier::Underline,
            Modifier::Reversed,
            Modifier::Strikethrough,
        ] {
            // A styled underline replaces the plain underline modifier.
            if matches!(modifier, Modifier::Underline) && self.underline.is_some() {
                continue;
            }
            if self.modifiers & modifier.bit() != 0 {
                write!(out, ";{}", modifier.code())?;
            }
        }
        if let Some(underline) = self.underline {
            write!(out, ";{}", underline.shape.sgr())?;
            if let (true, Some(color)) = (color, underline.color) {
                color.write_underline_sgr(out)?;
            }
        }
        if color {
            if let Some(fg) = self.fg {
                fg.write_sgr(out, false)?;
            }
            if let Some(bg) = self.bg {
                bg.write_sgr(out, true)?;
            }
        }
        write!(out, "m")
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Modifier {
    Bold,
    Dim,
    Italic,
    #[serde(alias = "underlined")]
    Underline,
    #[serde(alias = "reverse")]
    Reversed,
    Strikethrough,
}

impl Modifier {
    fn bit(self) -> u8 {
        1 << self as u8
    }

    fn code(self) -> u8 {
        match self {
            Self::Bold => 1,
            Self::Dim => 2,
            Self::Italic => 3,
            Self::Underline => 4,
            Self::Reversed => 7,
            Self::Strikethrough => 9,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Color {
    Ansi(u8),
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl Color {
    fn depth(self) -> ColorDepth {
        match self {
            Self::Ansi(_) => ColorDepth::Ansi,
            Self::Indexed(_) => ColorDepth::Indexed,
            Self::Rgb(..) => ColorDepth::TrueColor,
        }
    }

    fn parse(value: &str) -> Option<Self> {
        if let Some(hex) = value.strip_prefix('#') {
            if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            let rgb = u32::from_str_radix(hex, 16).ok()?;
            return Some(Self::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8));
        }
        if matches!(value, "gray" | "grey") {
            return Some(Self::Ansi(8));
        }
        let (name, offset) = value
            .strip_prefix("bright-")
            .map_or((value, 0), |name| (name, 8));
        let index = [
            "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
        ]
        .iter()
        .position(|&candidate| candidate == name)?;
        Some(Self::Ansi(index as u8 + offset))
    }

    /// The underline color parameters, `58;5;N` or `58;2;R;G;B`.
    fn write_underline_sgr(self, out: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Ansi(index) | Self::Indexed(index) => write!(out, ";58;5;{index}"),
            Self::Rgb(red, green, blue) => write!(out, ";58;2;{red};{green};{blue}"),
        }
    }

    fn write_sgr(self, out: &mut impl Write, background: bool) -> io::Result<()> {
        let offset = if background { 10 } else { 0 };
        match self {
            Self::Ansi(index @ 0..=7) => write!(out, ";{}", 30 + index + offset),
            Self::Ansi(index) => write!(out, ";{}", 90 + index - 8 + offset),
            Self::Indexed(index) => write!(out, ";{};5;{index}", 38 + offset),
            Self::Rgb(red, green, blue) => write!(out, ";{};2;{red};{green};{blue}", 38 + offset),
        }
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Value {
            Name(String),
            Index(u8),
        }

        match Value::deserialize(deserializer)? {
            Value::Name(value) => Self::parse(&value).ok_or_else(|| {
                serde::de::Error::custom(format!(
                    "Unknown color {value:?}; use an ANSI color name, a 0–255 index, or #RRGGBB"
                ))
            }),
            Value::Index(index) => Ok(Self::Indexed(index)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sgr(style: TextStyle, colors: bool) -> String {
        let mut output = Vec::new();
        style.write_sgr(&mut output, colors).unwrap();
        String::from_utf8(output).unwrap()
    }

    #[test]
    fn default_theme_uses_ansi_slots_and_resolves_specific_scopes() {
        let theme = Theme::with_overrides(toml::Table::new()).unwrap();
        assert_eq!(
            sgr(theme.style("keyword.control").unwrap(), true),
            "\x1b[0;1;31m"
        );
        assert_eq!(
            sgr(theme.style("comment.documentation").unwrap(), true),
            "\x1b[0;3;36m"
        );
        assert_eq!(
            sgr(theme.style("type.builtin").unwrap(), true),
            "\x1b[0;1;34m"
        );
        assert_eq!(
            sgr(theme.style("variable.parameter").unwrap(), true),
            "\x1b[0;3m"
        );
        assert_eq!(
            sgr(theme.style("markup.link.url").unwrap(), true),
            "\x1b[0;4;32m"
        );
        assert_eq!(sgr(theme.style("escape").unwrap(), true), "\x1b[0;1;32m");
        assert!(theme.style("punctuation").is_none());
    }

    #[test]
    fn overrides_support_true_color_and_no_color_keeps_decorations() {
        let styles =
            toml::from_str(r##""function" = { fg = "#ddb66a", modifiers = ["underline"] }"##)
                .unwrap();
        let theme = Theme::with_overrides(styles).unwrap();
        let style = theme.style("function.method").unwrap();
        assert_eq!(sgr(style, true), "\x1b[0;4;38;2;221;182;106m");
        assert_eq!(sgr(style, false), "\x1b[0;4m");
    }

    #[test]
    fn grouped_tables_flatten_and_styles_replace_whole() {
        // `[file_list] directory` is the same scope as "file_list.directory". A user style
        // replaces the built-in style entirely, so the default bold is gone.
        let user: toml::Table = toml::from_str(
            "[file_list]\ndirectory = { fg = \"red\" }\n\n[markup]\nlink = { fg = \"cyan\" }\n",
        )
        .unwrap();
        let theme = Theme::with_overrides(user).unwrap();
        assert_eq!(
            sgr(theme.style("file_list.directory").unwrap(), true),
            "\x1b[0;31m"
        );
        assert_eq!(sgr(theme.style("markup.link").unwrap(), true), "\x1b[0;36m");
        // Groups from the built-in file still apply.
        assert!(theme.style("file_list.symlink").is_some());
        // Nested dotted names and grouped tables mean the same thing.
        let dotted: toml::Table =
            toml::from_str("\"file_list.directory\" = { fg = \"red\" }").unwrap();
        let theme = Theme::with_overrides(dotted).unwrap();
        assert_eq!(
            sgr(theme.style("file_list.directory").unwrap(), true),
            "\x1b[0;31m"
        );
    }

    #[test]
    fn underline_shape_and_color_are_written_as_sgr() {
        let styles: toml::Table = toml::from_str(
            "\"keyword\" = { fg = \"red\", underline = { style = \"curl\", color = \"#ff0000\" } }\n\"type\" = { underline = { style = \"dotted\" } }\n",
        )
        .unwrap();
        let theme = Theme::with_overrides(styles).unwrap();
        let keyword = theme.style("keyword").unwrap();
        assert_eq!(sgr(keyword, true), "\x1b[0;4:3;58;2;255;0;0;31m");
        // Without color support the shape stays and the color goes.
        assert_eq!(sgr(keyword, false), "\x1b[0;4:3m");
        assert_eq!(sgr(theme.style("type").unwrap(), true), "\x1b[0;4:4m");
        // The built-in diagnostics underline: errors curl, hints dotted.
        let defaults = Theme::with_overrides(toml::Table::new()).unwrap();
        let error = defaults
            .style("diagnostic.error")
            .unwrap()
            .underline()
            .unwrap();
        assert_eq!(error.shape, UnderlineShape::Curl);
        assert_eq!(error.color, Some(Color::Ansi(1)));
        let hint = defaults
            .style("diagnostic.hint")
            .unwrap()
            .underline()
            .unwrap();
        assert_eq!(hint.shape, UnderlineShape::Dotted);
        assert_eq!(
            sgr(defaults.style("diagnostic.hint").unwrap(), true),
            "\x1b[0;4:4;58;5;8;32m"
        );
    }

    #[test]
    fn unknown_style_keys_are_errors() {
        let user: toml::Table =
            toml::from_str("\"keyword\" = { fg = \"red\", underline = true }").unwrap();
        assert!(Theme::with_overrides(user).is_err());
    }

    #[test]
    fn markdown_capture_aliases_use_markup_styles_and_respect_overrides() {
        let theme = Theme::with_overrides(Default::default()).unwrap();
        for (capture, scope) in [
            ("text.title", "markup.heading"),
            ("text.strong", "markup.bold"),
            ("text.emphasis", "markup.italic"),
            ("text.uri", "markup.link"),
            ("text.literal", "markup.raw.inline"),
        ] {
            assert!(theme.style(capture).is_some());
            assert_eq!(theme.style(capture), theme.style(scope));
        }
        let styles = toml::from_str(r#""text.title" = { fg = "cyan" }"#).unwrap();
        let theme = Theme::with_overrides(styles).unwrap();
        assert_eq!(sgr(theme.style("text.title").unwrap(), true), "\x1b[0;36m");
    }

    #[test]
    fn color_arrays_pick_the_first_supported_foreground_and_background() {
        let source = r##"
            "function" = { fg = ["#ddb66a", 178, "yellow"], bg = [236, "black"], modifiers = ["italic"] }
            "keyword" = { fg = ["red", 178], modifiers = ["bold"] }
            "type" = { fg = ["#446688"], modifiers = ["underline"] }
        "##;
        for (term, colorterm, expected) in [
            (
                "xterm-256color",
                "truecolor",
                "\x1b[0;3;38;2;221;182;106;48;5;236m",
            ),
            ("xterm-256color", "", "\x1b[0;3;38;5;178;48;5;236m"),
            ("xterm", "", "\x1b[0;3;33;40m"),
        ] {
            let depth = ColorDepth::detect(term, colorterm);
            let theme = Theme::with_depth(toml::from_str(source).unwrap(), depth).unwrap();
            assert_eq!(sgr(theme.style("function").unwrap(), true), expected);
            assert_eq!(sgr(theme.style("keyword").unwrap(), true), "\x1b[0;1;31m");
            if depth == ColorDepth::Ansi {
                assert_eq!(sgr(theme.style("type").unwrap(), true), "\x1b[0;4m");
            }
        }
        assert_eq!(
            ColorDepth::detect("xterm-direct", ""),
            ColorDepth::TrueColor
        );
        assert_eq!(ColorDepth::detect("xterm", "24bit"), ColorDepth::TrueColor);
    }
}
