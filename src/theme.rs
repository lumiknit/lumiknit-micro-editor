use crossterm::style::Colored;
use serde::{Deserialize, Deserializer};
use std::{
    collections::HashMap,
    env,
    io::{self, Write},
};

pub struct Theme {
    styles: HashMap<String, TextStyle>,
}

impl Theme {
    pub fn load(overrides: HashMap<String, StyleConfig>) -> Result<Self, String> {
        let depth = ColorDepth::detect(
            &env::var("TERM").unwrap_or_default(),
            &env::var("COLORTERM").unwrap_or_default(),
        );
        Self::with_depth(overrides, depth)
    }

    fn with_depth(
        overrides: HashMap<String, StyleConfig>,
        depth: ColorDepth,
    ) -> Result<Self, String> {
        let mut styles: HashMap<String, StyleConfig> =
            toml::from_str(include_str!("../runtime/theme.toml"))
                .map_err(|error| format!("Default theme: {error}"))?;
        styles.extend(overrides);
        Ok(Self {
            styles: styles
                .into_iter()
                .map(|(scope, style)| (scope, style.resolve(depth)))
                .collect(),
        })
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
            "punctuation.special" => "special",
            "string.escape" => "string.special",
            _ => match capture.split('.').next()? {
                "conditional" | "repeat" | "exception" | "include" | "storage" => "keyword",
                "character" | "regex" => "string",
                "escape" => "string.special",
                "number" | "float" => "constant.numeric",
                "boolean" => "constant.builtin",
                "constructor" | "method" => "function",
                "module" => "namespace",
                "property" => "variable",
                _ => return None,
            },
        };
        self.lookup(alias)
            .filter(|style| *style != TextStyle::default())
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextStyle {
    fg: Option<Color>,
    bg: Option<Color>,
    modifiers: u8,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StyleConfig {
    fg: Option<ColorChoice>,
    bg: Option<ColorChoice>,
    modifiers: Vec<Modifier>,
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
            if self.modifiers & modifier.bit() != 0 {
                write!(out, ";{}", modifier.code())?;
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
        let theme = Theme::load(HashMap::new()).unwrap();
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
        let theme = Theme::load(styles).unwrap();
        let style = theme.style("function.method").unwrap();
        assert_eq!(sgr(style, true), "\x1b[0;4;38;2;221;182;106m");
        assert_eq!(sgr(style, false), "\x1b[0;4m");
    }

    #[test]
    fn markdown_capture_aliases_use_markup_styles_and_respect_overrides() {
        let theme = Theme::load(Default::default()).unwrap();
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
        let theme = Theme::load(styles).unwrap();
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
