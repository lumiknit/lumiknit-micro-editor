use super::*;
use crate::edit::TextEdit;
use std::sync::Arc;

#[test]
fn workspace_edit_groups_text_edits_per_file_and_skips_file_operations() {
    use lsp_types::{
        AnnotatedTextEdit, DocumentChangeOperation, DocumentChanges, OneOf, Range, ResourceOp,
        TextDocumentEdit, TextEdit as LspEdit, WorkspaceEdit,
    };
    let uri = |name: &str| {
        Url::from_file_path(std::env::temp_dir().join(name))
            .unwrap()
            .as_str()
            .parse::<lsp_types::Uri>()
            .unwrap()
    };
    let edit = |text: &str| LspEdit::new(Range::default(), text.to_owned());
    let document = |name: &str, version, edits| TextDocumentEdit {
        text_document: lsp_types::OptionalVersionedTextDocumentIdentifier {
            uri: uri(name),
            version,
        },
        edits,
    };
    let changes = workspace_changes(WorkspaceEdit {
        changes: None,
        document_changes: Some(DocumentChanges::Operations(vec![
            DocumentChangeOperation::Edit(document(
                "a.rs",
                Some(3),
                vec![
                    OneOf::Left(edit("x")),
                    OneOf::Right(AnnotatedTextEdit {
                        text_edit: edit("y"),
                        annotation_id: "id".into(),
                    }),
                ],
            )),
            DocumentChangeOperation::Op(ResourceOp::Delete(lsp_types::DeleteFile {
                uri: uri("gone.rs"),
                options: None,
            })),
            DocumentChangeOperation::Edit(document("a.rs", None, vec![OneOf::Left(edit("z"))])),
        ])),
        ..Default::default()
    });
    assert_eq!(changes.skipped, ["delete file"]);
    assert_eq!(changes.files.len(), 1);
    let file = &changes.files[0];
    assert!(file.path.ends_with("a.rs"));
    assert_eq!(file.version, Some(3));
    let texts: Vec<_> = file
        .edits
        .iter()
        .map(|edit| edit.new_text.as_str())
        .collect();
    assert_eq!(texts, ["x", "y", "z"]);
}

fn insert(before: &str, at: usize, text: &str) -> ChangeSet {
    ChangeSet {
        before_version: 0,
        after_version: 1,
        before: Rope::from_str(before),
        batches: vec![Arc::from(vec![TextEdit::new(
            at..at,
            Replacement::from(text),
        )])],
    }
}

fn diagnostic(range: Range<usize>) -> Diagnostic {
    Diagnostic {
        range,
        severity: Severity::Error,
        message: String::new(),
    }
}

fn document(text: &str) -> OpenDocument {
    OpenDocument {
        server: 0,
        language: String::new(),
        uri: Url::parse("file:///tmp/a.rs").unwrap(),
        version: 1,
        text: Rope::from_str(text),
        history: VecDeque::new(),
        full_sync: false,
        pending_text: None,
        diagnostics: Rc::default(),
        filtered: RefCell::default(),
    }
}

#[test]
fn remapped_diagnostics_follow_inserted_and_removed_text() {
    let mut diagnostics = Diagnostics::new(vec![diagnostic(4..6), diagnostic(0..1)]);
    diagnostics.remap(&insert("abcdef", 0, "xx"));
    let ranges: Vec<_> = diagnostics
        .as_slice()
        .iter()
        .map(|d| d.range.clone())
        .collect();
    assert_eq!(ranges, vec![2..3, 6..8]);
    assert_eq!(diagnostics.starting_in(6..7).len(), 1);
    assert_eq!(diagnostics.overlapping(2..3).count(), 1);
    assert_eq!(diagnostics.overlapping(4..5).count(), 0);
}

#[test]
fn publish_for_older_version_is_mapped_onto_current_text() {
    // Version 1: "ab\ncd". The server reports line 1 (cd) as 0..2 of version 1.
    let mut document = document("ab\ncd");
    let edit = insert("ab\ncd", 0, "xyz");
    document.history.push_back(HistoryEntry {
        version: 1,
        change: edit.clone(),
    });
    document.version = 2;
    document.text = Rope::from_str("xyzab\ncd");
    let items = vec![lsp_types::Diagnostic {
        range: lsp_types::Range::new(Position::new(1, 0), Position::new(1, 2)),
        message: "m".into(),
        severity: Some(DiagnosticSeverity::WARNING),
        ..Default::default()
    }];
    let received = document
        .received(Some(1), items.clone(), Encoding::Utf16)
        .unwrap();
    assert_eq!(received.as_slice()[0].range, 6..8);
    assert!(received.as_slice()[0].severity == Severity::Warning);
    // Versionless publishes refer to the current text.
    let latest = document.received(None, items, Encoding::Utf16).unwrap();
    assert_eq!(latest.as_slice()[0].range, 6..8);
    // Unknown versions are dropped.
    assert!(
        document
            .received(Some(9), Vec::new(), Encoding::Utf16)
            .is_none()
    );
}

#[test]
fn lone_cr_is_detected_and_splitting_crlf_is_flagged() {
    let crlf = |at, inserted: &str| insert("a\r\nb", at, inserted);
    assert!(!breaks_crlf(&crlf(0, "x")));
    assert!(!breaks_crlf(&crlf(3, "x")));
    assert!(!breaks_crlf(&crlf(2, "\n")));
    assert!(breaks_crlf(&crlf(2, "x")));
    assert!(breaks_crlf(&crlf(2, "\r\n")));
    assert!(breaks_crlf(&crlf(1, "\r")));
}

#[test]
fn diagnostic_step_moves_forward_and_back_and_wraps() {
    let items = Diagnostics::new(vec![diagnostic(0..2), diagnostic(5..6), diagnostic(9..10)]);
    // Forward starts strictly after the cursor.
    assert_eq!(items.step(0, true), Some(1));
    assert_eq!(items.step(3, true), Some(1));
    assert_eq!(items.step(5, true), Some(2));
    // Past the last one, forward wraps to the first.
    assert_eq!(items.step(9, true), Some(0));
    assert_eq!(items.step(20, true), Some(0));
    // Backward starts strictly before the cursor.
    assert_eq!(items.step(9, false), Some(1));
    assert_eq!(items.step(6, false), Some(1));
    assert_eq!(items.step(5, false), Some(0));
    // Before the first one, backward wraps to the last.
    assert_eq!(items.step(0, false), Some(2));
    assert_eq!(Diagnostics::default().step(3, true), None);
    assert_eq!(Diagnostics::default().step(3, false), None);
}

#[test]
fn signature_help_marks_active_parameter_and_shows_docs() {
    let ascii = json!({
        "signatures": [{
            "label": "fn add(a: i32, b: i32) -> i32",
            "documentation": "Adds two numbers.",
            "parameters": [
                { "label": [7, 13] },
                { "label": "b: i32", "documentation": "Second operand." }
            ]
        }],
        "activeSignature": 0,
        "activeParameter": 1
    });
    assert_eq!(
        signature_text(ascii).unwrap(),
        "fn add(a: i32, [b: i32]) -> i32\n\nSecond operand.\n\nAdds two numbers."
    );

    // Offsets count UTF-16 units, so the emoji takes two of them.
    let utf16 = json!({
        "signatures": [{
            "label": "f(\u{1F600}, x)",
            "parameters": [{ "label": [2, 4] }, { "label": [6, 7] }]
        }],
        "activeParameter": 0
    });
    assert_eq!(signature_text(utf16).unwrap(), "f([\u{1F600}], x)");

    // The per-signature active parameter wins, and several signatures show a counter.
    let overloads = json!({
        "signatures": [
            { "label": "g(a)", "parameters": [{ "label": "a" }], "activeParameter": 0 },
            { "label": "g(a, b)", "parameters": [{ "label": "a" }, { "label": "b" }] }
        ],
        "activeSignature": 1,
        "activeParameter": 0
    });
    assert_eq!(signature_text(overloads).unwrap(), "(2/2)\ng([a], b)");

    // Out-of-range offsets leave the label unmarked.
    let bad = json!({
        "signatures": [{ "label": "h()", "parameters": [{ "label": [9, 12] }] }],
        "activeParameter": 0
    });
    assert_eq!(signature_text(bad).unwrap(), "h()");

    assert!(signature_text(Value::Null).is_err());
    assert!(signature_text(json!({ "signatures": [] })).is_err());
    assert!(signature_text(json!("nope")).is_err());
}
