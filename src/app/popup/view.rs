use super::*;

impl App {
    /// The rows of a list as the app would draw them now.
    pub(in crate::app) fn list_rows(&self, list: &List) -> Rc<[Row]> {
        match &list.body {
            Body::Finder(finder) => {
                self.finder_rows(list, finder, GotoInput::parse(list.input.text()))
            }
            _ => list.rows(self.finder_hidden),
        }
    }

    /// Everything the list frame needs, computed from the app's state.
    pub fn list_view<'a>(&self, list: &'a List) -> ListView<'a> {
        let query = list.input.text();
        let goto = match &list.body {
            Body::Finder(_) => Some(GotoInput::parse(query)),
            _ => None,
        };
        let finder = match &list.body {
            Body::Explorer(_) => true,
            _ => goto.is_some_and(GotoInput::is_file_query),
        };
        let (rows, explorer_total): (Rc<[Row]>, Option<usize>) = match (&list.body, goto) {
            (Body::Finder(found), Some(goto)) => (self.finder_rows(list, found, goto), None),
            (Body::Explorer(explorer), _) => {
                let (rows, total) = explorer.rows_with_total(query, self.finder_hidden);
                (Rc::from(rows), Some(total))
            }
            _ => (self.list_rows(list), None),
        };
        let title = match goto {
            Some(GotoInput::Command(_)) => "Command palette".to_owned(),
            Some(GotoInput::Symbol(_)) => "Document symbols".to_owned(),
            Some(GotoInput::Line { file: "", .. }) => "Go to line".to_owned(),
            Some(GotoInput::Line { .. }) => "Go to file and line".to_owned(),
            _ => list.title.clone(),
        };
        // How many rows the query could match, for the `matched / total` count.
        let total = match (&list.body, goto) {
            (Body::Finder(found), Some(goto)) => Some(match goto {
                GotoInput::Command(_) => commands::all().len(),
                GotoInput::Symbol(_) => found.symbols.iter().flatten().count(),
                GotoInput::Grep(_) => found.searched.get(),
                _ => found.targets.len(),
            }),
            _ => explorer_total,
        };
        let count = match (goto, total) {
            (Some(GotoInput::Grep(_)), Some(total)) => Some(self.grep_count_label(total)),
            (Some(GotoInput::Line { file: "", .. }), _) => None,
            (_, Some(total)) if finder => Some(format!("{} / {total} ", rows.len())),
            _ => None,
        };
        let quiet = matches!(
            goto,
            Some(GotoInput::Line { file: "", .. } | GotoInput::Grep(""))
        );
        let empty = (rows.is_empty() && !quiet).then(|| match goto {
            Some(GotoInput::Regex(pattern)) if regex::Regex::new(pattern).is_err() => {
                " Invalid regex".to_owned()
            }
            Some(GotoInput::Grep(_)) => match self.grep_error() {
                Some(error) => format!(" Invalid regex: {error}"),
                None if self.grep_active() => " Searching…".to_owned(),
                None => " No matches".to_owned(),
            },
            _ => " No matches".to_owned(),
        });
        let footer = finder.then(|| {
            format!(
                "hidden: {} · ctrl+.",
                if self.finder_hidden { "on" } else { "off" }
            )
        });
        let selected = list.selected.min(rows.len().saturating_sub(1));
        // Finders, explorers, and choices with previews use the wide layout, which draws
        // the preview beside the rows when there is room. A corner list never does.
        let fixed_preview = match &list.body {
            Body::Fixed(items) => rows
                .get(selected)
                .and_then(|row| items.get(row.index))
                .and_then(|item| item.preview.as_ref()),
            _ => None,
        };
        let has_previews = matches!(&list.body, Body::Fixed(items) if items.iter().any(|item| item.preview.is_some()));
        let wide = !list.corner && (finder || has_previews);
        let preview = if !wide {
            None
        } else {
            match &list.body {
                Body::Finder(found) => rows.get(selected).and_then(|row| {
                    let target = self.finder_target_line(goto, row);
                    self.finder_preview(list, found, row, target)
                        .map(|text| PreviewView { text, target })
                }),
                Body::Explorer(_) => rows
                    .get(selected)
                    .and_then(|row| row.path.as_ref())
                    .and_then(|path| self.cached_preview(list, &Preview::Path(path.clone()), None))
                    .map(|text| PreviewView { text, target: None }),
                Body::Fixed(_) => fixed_preview
                    .and_then(|preview| self.cached_preview(list, preview, None))
                    .map(|text| PreviewView { text, target: None }),
                _ => None,
            }
        };
        ListView {
            title,
            input: &list.input,
            count,
            rows,
            selected,
            empty,
            footer,
            preview,
            preview_wrap: self.config.settings.finder.preview_wrap,
            finder,
            wide,
            corner: list.corner.then_some(56),
        }
    }
}
