use crate::{
    buffer::{Buffer, Selection},
    diff::Alignment,
    layout::View,
    syntax::Syntax,
};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Split {
    SideBySide,
    Stacked,
}

#[derive(Default)]
pub struct Pane {
    pub document: usize,
    pub views: HashMap<usize, PaneView>,
}

#[derive(Clone, Default)]
pub struct PaneView {
    pub viewport: View,
    pub selections: Option<Vec<Selection>>,
}

pub struct Comparison {
    pub saved: Option<Buffer>,
    pub saved_syntax: Option<Syntax>,
    pub saved_view: View,
    pub alignment: Option<Alignment>,
    pub top: usize,
    pub follow: bool,
}

impl Comparison {
    pub fn new(saved: Option<Buffer>) -> Self {
        Self {
            saved,
            saved_syntax: None,
            saved_view: View::default(),
            alignment: None,
            top: 0,
            follow: true,
        }
    }

    pub fn scroll(&mut self, down: bool, rows: usize) {
        self.top = if down {
            self.top.saturating_add(rows)
        } else {
            self.top.saturating_sub(rows)
        };
        self.follow = false;
    }
}

#[derive(Default)]
pub struct Panes {
    pub entries: [Pane; 2],
    pub active: usize,
    pub split: Option<Split>,
    pub comparison: Option<Comparison>,
}

impl Panes {
    pub fn close(&mut self, keep: usize) {
        self.entries[0] = std::mem::take(&mut self.entries[keep]);
        self.entries[1] = Pane::default();
        self.comparison = None;
        self.split = None;
        self.active = 0;
    }

    pub fn showing_saved(&self, pane: usize) -> bool {
        pane == 0
            && self
                .comparison
                .as_ref()
                .is_some_and(|diff| diff.saved.is_some())
    }
}
