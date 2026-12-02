use super::*;

impl Buffer {
    pub(super) fn edit(
        &mut self,
        kind: Edit,
        undo_limit: usize,
        plan: impl Fn(&Self, Selection) -> PlannedEdit,
    ) -> Option<ChangeSet> {
        let edits: Vec<_> = self
            .selections
            .iter()
            .enumerate()
            .map(|(index, &selection)| (Some(index), plan(self, selection)))
            .collect();
        self.apply_plans(kind, undo_limit, edits, self.selections.clone())
    }

    pub(super) fn apply_plans(
        &mut self,
        kind: Edit,
        undo_limit: usize,
        edits: Vec<(Option<usize>, PlannedEdit)>,
        mut selections: Vec<Selection>,
    ) -> Option<ChangeSet> {
        // Edits are applied in position order, so the offsets below only move forward.
        let mut edits = edits;
        edits.sort_by_key(|(_, edit)| (edit.range.start, edit.range.end));
        let mut offset = 0isize;
        let mut occupied_until = 0;
        let mut forward = Vec::new();
        let mut inverse = Vec::new();
        for (index, edit) in edits {
            let PlannedEdit {
                mut range,
                replacement,
                inserted,
                selection,
            } = edit;
            if range.start < occupied_until {
                // Paired Backspace may extend into another cursor's deletion.
                debug_assert_eq!(inserted, 0);
                range = occupied_until..range.end.max(occupied_until);
            }
            occupied_until = range.end;
            let start = range.start.saturating_add_signed(offset);
            if let Some(index) = index {
                selections[index] = Selection {
                    anchor: start + selection.anchor,
                    head: start + selection.head,
                };
            }
            offset += inserted as isize - range.len() as isize;
            if range.is_empty() && inserted == 0 {
                continue;
            }
            if undo_limit != 0 {
                // The inverse puts back the removed text, which has `range.len()` chars.
                inverse.push(TextEdit::with_len(
                    start..start + inserted,
                    Replacement::from(self.text.slice(range.clone())),
                    range.len(),
                ));
            }
            forward.push(TextEdit::with_len(range, replacement, inserted));
        }
        if forward.is_empty() {
            if selections != self.selections {
                self.set_selections(selections);
            }
            return None;
        }
        let forward: EditBatch = Arc::from(forward);
        if undo_limit != 0 {
            self.record_history(
                kind,
                undo_limit,
                ReversibleBatch {
                    forward: Arc::clone(&forward),
                    inverse: Arc::from(inverse),
                },
            );
        }
        self.redo.clear();
        let before = self.text.clone();
        apply_batch(&mut self.text, &forward);
        self.revision = self.version + 1;
        self.replace_selections(
            selections
                .into_iter()
                .map(|selection| Selection {
                    anchor: self.snap_to_grapheme(selection.anchor),
                    head: self.snap_to_grapheme(selection.head),
                })
                .collect(),
        );
        self.goal_columns.clear();
        Some(self.finish_change(before, vec![forward]))
    }

    pub(super) fn record_history(&mut self, kind: Edit, limit: usize, batch: ReversibleBatch) {
        let now = Instant::now();
        if self.group.is_some_and(|(previous, start)| {
            kind == previous && now.duration_since(start) < Duration::from_secs(1)
        }) && let Some(entry) = self.undo.back_mut()
        {
            entry.batches.push(batch);
            return;
        }
        let excess = self.undo.len().saturating_sub(limit - 1);
        self.undo.drain(..excess);
        self.undo.push_back(HistoryEntry {
            snapshot: self.snapshot(),
            batches: vec![batch],
        });
        self.group = (kind != Edit::Command).then_some((kind, now));
    }

    pub(super) fn finish_change(&mut self, before: Rope, batches: Vec<EditBatch>) -> ChangeSet {
        let before_version = self.version;
        self.version += 1;
        ChangeSet {
            before_version,
            after_version: self.version,
            before,
            batches,
        }
    }

    pub(super) fn snap_to_grapheme(&self, position: usize) -> usize {
        ceil_grapheme_boundary(self.text.slice(..), position)
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            selections: self.selections.clone(),
            revision: self.revision,
        }
    }

    /// The stack that undo (`redo` false) or redo (`redo` true) takes its entries from.
    pub(super) fn history_stack(&mut self, redo: bool) -> &mut VecDeque<HistoryEntry> {
        if redo { &mut self.redo } else { &mut self.undo }
    }

    pub fn history(&mut self, redo: bool) -> Option<ChangeSet> {
        let HistoryEntry { snapshot, batches } = self.history_stack(redo).pop_back()?;
        // Undo replays the inverses newest first. Redo replays the forward edits oldest first.
        let changes = if redo {
            batches
                .iter()
                .map(|batch| Arc::clone(&batch.forward))
                .collect()
        } else {
            batches
                .iter()
                .rev()
                .map(|batch| Arc::clone(&batch.inverse))
                .collect()
        };
        let before = self.text.clone();
        let current = HistoryEntry {
            snapshot: self.snapshot(),
            batches,
        };
        // The state we leave goes to the other stack.
        self.history_stack(!redo).push_back(current);
        self.text = snapshot.text;
        self.revision = snapshot.revision;
        self.set_selections(snapshot.selections);
        Some(self.finish_change(before, changes))
    }
}
