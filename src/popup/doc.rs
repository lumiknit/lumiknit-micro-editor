//! Read-only text: language server hover, and short reports such as the indentation.

use super::Outcome;
use crossterm::event::{KeyCode, KeyEvent};

/// Where the text is drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    /// A card beside the cursor, over the side with more room.
    Cursor,
    /// A box in the top-right corner of the editor.
    Corner,
}

/// What a key does while the text is open.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Dismiss {
    /// Any key closes the text and still runs.
    Passthrough,
    /// Enter closes it. Other keys are ignored. Esc closes it too.
    Enter,
}

pub struct Doc {
    pub title: &'static str,
    pub text: String,
    pub anchor: Anchor,
    /// Simple markdown: fences and emphasis markers are dropped, and code keeps its text.
    pub markdown: bool,
    pub dismiss: Dismiss,
}

impl Doc {
    /// Text lines as drawn. Markdown is reduced to plain text.
    pub fn body(&self) -> String {
        if self.markdown {
            plain_markdown(&self.text)
        } else {
            self.text.clone()
        }
    }

    pub fn key(&mut self, event: KeyEvent) -> Outcome {
        match self.dismiss {
            Dismiss::Passthrough => Outcome::Passthrough(event),
            Dismiss::Enter if event.code == KeyCode::Enter => Outcome::Done,
            Dismiss::Enter => Outcome::None,
        }
    }
}

/// Drops code fences and emphasis and inline code markers, and keeps the text.
fn plain_markdown(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("```"))
        .map(|line| {
            let line = line.trim_start_matches('#').trim_start();
            line.replace("**", "").replace("__", "").replace('`', "")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::plain_markdown;

    #[test]
    fn markdown_drops_fences_and_markers() {
        let text = "# Title\n```rust\nfn main() {}\n```\nSee **this** and `that`.";
        assert_eq!(
            plain_markdown(text),
            "Title\nfn main() {}\nSee this and that."
        );
    }
}
