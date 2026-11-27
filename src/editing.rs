use serde::{Deserialize, Deserializer};
use std::{num::NonZeroUsize, rc::Rc};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IndentStyle {
    Auto,
    Tabs,
    Spaces,
}

#[derive(Clone, Copy)]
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

#[derive(Clone, Default)]
pub enum AutoPairs {
    Disabled,
    #[default]
    Standard,
    Custom(Rc<[(char, char)]>),
}

impl AutoPairs {
    pub fn pairs(&self) -> &[(char, char)] {
        match self {
            Self::Disabled => &[],
            // Rust lifetimes and other apostrophe syntax can use a single quote.
            Self::Standard => &[('(', ')'), ('[', ']'), ('{', '}'), ('"', '"')],
            Self::Custom(pairs) => pairs,
        }
    }
}

impl<'de> Deserialize<'de> for AutoPairs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Value {
            Enabled(bool),
            Pairs(Vec<String>),
        }

        match Value::deserialize(deserializer)? {
            Value::Enabled(false) => Ok(Self::Disabled),
            Value::Enabled(true) => Ok(Self::Standard),
            Value::Pairs(entries) => {
                let mut pairs = Vec::new();
                for entry in entries {
                    let mut chars = entry.chars();
                    let (Some(open), Some(close), None) =
                        (chars.next(), chars.next(), chars.next())
                    else {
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
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EditingOptions {
    pub indent_style: Option<IndentStyle>,
    pub tab_size: Option<NonZeroUsize>,
    pub auto_pairs: Option<AutoPairs>,
    pub auto_indent: Option<bool>,
}

impl EditingOptions {
    pub fn overlay(self, base: &Self) -> Self {
        Self {
            indent_style: self.indent_style.or(base.indent_style),
            tab_size: self.tab_size.or(base.tab_size),
            auto_pairs: self.auto_pairs.or_else(|| base.auto_pairs.clone()),
            auto_indent: self.auto_indent.or(base.auto_indent),
        }
    }

    pub fn resolve(self, detected: Indentation) -> Editing {
        let (tabs, width) = match self.indent_style.unwrap_or(IndentStyle::Spaces) {
            IndentStyle::Auto => (detected.tabs, detected.width),
            IndentStyle::Tabs => (true, 4),
            IndentStyle::Spaces => (false, 4),
        };
        Editing {
            indent: Indentation {
                tabs,
                width: self.tab_size.map_or(width, NonZeroUsize::get),
            },
            pairs: self.auto_pairs.unwrap_or_default(),
            auto_indent: self.auto_indent.unwrap_or(true),
        }
    }
}

pub struct Editing {
    pub indent: Indentation,
    pub pairs: AutoPairs,
    pub auto_indent: bool,
}
