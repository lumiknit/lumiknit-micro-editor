use crate::textobject::BRACKET_PAIRS;
use serde::{Deserialize, Deserializer};
use std::{num::NonZeroUsize, rc::Rc};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IndentStyle {
    Tabs,
    Spaces,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectedIndent {
    Tabs,
    Spaces(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Indentation {
    pub tabs: bool,
    pub width: usize,
}

impl Indentation {
    pub fn unit(self) -> String {
        if self.tabs {
            "\t".to_owned()
        } else {
            " ".repeat(self.width)
        }
    }

    pub fn label(self) -> String {
        let kind = if self.tabs { "Tabs" } else { "Spaces" };
        format!("{kind}:{}", self.width)
    }
}

/// The standard auto pairs: the three bracket pairs of `textobject`, and the double quote.
/// Rust lifetimes and other apostrophe syntax can use a single quote, so it is left out.
const STANDARD_PAIRS: [(char, char); 4] = [
    BRACKET_PAIRS[0],
    BRACKET_PAIRS[1],
    BRACKET_PAIRS[2],
    ('"', '"'),
];

#[derive(Clone, Default)]
pub enum AutoPairs {
    /// The fallback when no layer sets `auto_pairs`.
    #[default]
    Standard,
    Custom(Rc<[(char, char)]>),
}

impl AutoPairs {
    pub fn from_strs(entries: &[&str]) -> Result<Self, String> {
        let mut pairs = Vec::with_capacity(entries.len());
        for entry in entries {
            let mut chars = entry.chars();
            let (Some(open), Some(close), None) = (chars.next(), chars.next(), chars.next()) else {
                return Err("auto_pairs entries must contain exactly two characters".into());
            };
            if [open, close]
                .iter()
                .any(|ch| ch.is_control() || ch.is_whitespace())
            {
                return Err("auto_pairs entries cannot contain control or whitespace".into());
            }
            pairs.push((open, close));
        }
        Ok(Self::Custom(pairs.into()))
    }

    pub fn pairs(&self) -> &[(char, char)] {
        match self {
            Self::Standard => &STANDARD_PAIRS,
            Self::Custom(pairs) => pairs,
        }
    }
}

impl<'de> Deserialize<'de> for AutoPairs {
    /// An array of two-character strings such as `"()"`. An empty array disables pairing.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entries = Vec::<String>::deserialize(deserializer)?;
        let mut pairs = Vec::new();
        for entry in entries {
            let mut chars = entry.chars();
            let (Some(open), Some(close), None) = (chars.next(), chars.next(), chars.next()) else {
                return Err(serde::de::Error::custom(
                    "auto_pairs entries must contain exactly two characters",
                ));
            };
            if [open, close]
                .iter()
                .any(|ch| ch.is_control() || ch.is_whitespace())
            {
                return Err(serde::de::Error::custom(
                    "auto_pairs entries must be printable and non-whitespace",
                ));
            }
            if pairs.iter().any(|&(existing, _)| existing == open) {
                return Err(serde::de::Error::custom(format!(
                    "Duplicate auto_pairs opener: {open}"
                )));
            }
            pairs.push((open, close));
        }
        Ok(Self::Custom(Rc::from(pairs)))
    }
}

/// Editing settings of one buffer. `None` means the layer did not set it, and
/// [`EditingOptions::resolve`] fills in the fallback.
#[derive(Clone, Default)]
pub struct EditingOptions {
    pub indent_style: Option<IndentStyle>,
    pub tab_size: Option<NonZeroUsize>,
    pub auto_pairs: Option<AutoPairs>,
    pub auto_indent: Option<bool>,
    /// Line comment token, such as `//`. Used by `edit:toggle_comment` first.
    pub comment: Option<String>,
    /// Block comment delimiters, such as `["/*", "*/"]`. Used when there is no `comment`.
    pub block_comment: Option<(String, String)>,
    /// Remove trailing spaces and tabs on every line when saving.
    pub trim_trailing_whitespace: Option<bool>,
    /// Remove every line break at the end of the file when saving. Runs before
    /// `ensure_final_newline`.
    pub trim_final_newline: Option<bool>,
    /// End the file with a line break when saving, if it does not already end with one.
    pub ensure_final_newline: Option<bool>,
    /// Run the formatter before saving. The save waits for it to finish.
    pub format_on_save: Option<bool>,
}

impl EditingOptions {
    pub fn resolve(self, detected: Option<DetectedIndent>, auto_detect_indent: bool) -> Editing {
        let default_width = self.tab_size.map_or(4, NonZeroUsize::get);
        let preferred_tabs = matches!(self.indent_style, Some(IndentStyle::Tabs));
        let indent = if auto_detect_indent {
            match detected {
                Some(DetectedIndent::Tabs) => Indentation {
                    tabs: true,
                    width: default_width,
                },
                Some(DetectedIndent::Spaces(width)) => Indentation { tabs: false, width },
                None => Indentation {
                    tabs: preferred_tabs,
                    width: default_width,
                },
            }
        } else {
            Indentation {
                tabs: preferred_tabs,
                width: default_width,
            }
        };
        Editing {
            indent,
            pairs: self.auto_pairs.unwrap_or_default(),
            auto_indent: self.auto_indent.unwrap_or(true),
            comment: self.comment.filter(|token| !token.trim().is_empty()),
            block_comment: self.block_comment,
            trim_trailing_whitespace: self.trim_trailing_whitespace.unwrap_or(true),
            trim_final_newline: self.trim_final_newline.unwrap_or(true),
            ensure_final_newline: self.ensure_final_newline.unwrap_or(true),
            format_on_save: self.format_on_save.unwrap_or(false),
        }
    }
}

#[derive(Clone)]
pub struct Editing {
    pub indent: Indentation,
    pub pairs: AutoPairs,
    pub auto_indent: bool,
    pub comment: Option<String>,
    pub block_comment: Option<(String, String)>,
    pub trim_trailing_whitespace: bool,
    pub trim_final_newline: bool,
    pub ensure_final_newline: bool,
    pub format_on_save: bool,
}
