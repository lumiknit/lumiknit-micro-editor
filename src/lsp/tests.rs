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
        servers: vec![DocumentServer {
            server: 0,
            pending_text: None,
            diagnostics: Diagnostics::default(),
        }],
        language: String::new(),
        uri: Url::parse("file:///tmp/a.rs").unwrap(),
        version: 1,
        text: Rope::from_str(text),
        history: VecDeque::new(),
        full_sync: false,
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

#[test]
fn catalog_parses_python_with_two_simultaneous_slots_and_single_slot_fallbacks() {
    let configs = defaults().unwrap();
    let python = &configs["python"];
    let python_slots: Vec<Vec<&str>> = python
        .slots()
        .iter()
        .map(|slot| slot.iter().map(|profile| profile.name.as_str()).collect())
        .collect();
    assert_eq!(
        python_slots,
        vec![vec!["ty", "jedi", "pylsp"], vec!["ruff"]]
    );

    let rust_slots: Vec<Vec<&str>> = configs["rust"]
        .slots()
        .iter()
        .map(|slot| slot.iter().map(|profile| profile.name.as_str()).collect())
        .collect();
    assert_eq!(rust_slots, vec![vec!["rust-analyzer"]]);

    let markdown_slots: Vec<Vec<&str>> = configs["markdown"]
        .slots()
        .iter()
        .map(|slot| slot.iter().map(|profile| profile.name.as_str()).collect())
        .collect();
    assert_eq!(markdown_slots, vec![vec!["marksman", "markdown-oxide"]]);
}

#[test]
fn server_override_supports_single_and_multi_server_forms() {
    #[derive(serde::Deserialize)]
    struct Holder {
        lsp: ServerOverride,
    }
    let (mut configs, servers) = catalog().unwrap();
    let python = configs.remove("python");
    let apply = |toml_text: &str, previous: Option<ServerConfig>| {
        let holder: Holder = toml::from_str(toml_text).unwrap();
        ServerConfig::with_override(previous, holder.lsp, "python", Path::new("."), &servers)
    };

    // Single table: disabled keeps catalog servers but disables.
    let disabled = apply(
        "lsp = { enabled = false }",
        defaults().unwrap().remove("python"),
    )
    .unwrap();
    assert!(!disabled.enabled);
    assert_eq!(disabled.slots().len(), 2);

    // Single table: custom command.
    let custom = apply(
        r#"lsp = { command = ["gopls", "serve"], root_markers = ["go.mod"] }"#,
        None,
    )
    .unwrap();
    assert!(custom.enabled);
    assert_eq!(custom.slots().len(), 1);
    assert_eq!(custom.slots()[0][0].command, ["gopls", "serve"]);
    assert_eq!(custom.root_markers(), ["go.mod"]);

    // Array of catalog server names.
    let named = apply(r#"lsp = ["ty", "ruff"]"#, None).unwrap();
    assert!(named.enabled);
    let slot_names: Vec<&str> = named.slots().iter().map(|s| s[0].name.as_str()).collect();
    assert_eq!(slot_names, ["ty", "ruff"]);

    // Table with `servers` and `root_markers`.
    let table_servers = apply(
        r#"lsp = { servers = ["ty", "ruff"], root_markers = ["pyproject.toml"] }"#,
        None,
    )
    .unwrap();
    assert_eq!(table_servers.slots().len(), 2);
    assert_eq!(table_servers.root_markers(), ["pyproject.toml"]);

    // Array of server override tables with mixed command/name/enabled/root_markers.
    let tables = apply(
        r#"lsp = [
            { command = ["ty", "server"], root_markers = ["pyproject.toml"] },
            { name = "ruff" }
        ]"#,
        None,
    )
    .unwrap();
    assert!(tables.enabled);
    assert_eq!(tables.slots().len(), 2);
    assert_eq!(tables.slots()[0][0].command, ["ty", "server"]);
    assert_eq!(tables.slots()[1][0].name, "ruff");
    assert_eq!(tables.root_markers(), ["pyproject.toml"]);

    // Partial disable in array drops only the disabled entry.
    let partial = apply(
        r#"lsp = [{ name = "ty", enabled = false }, { name = "ruff" }]"#,
        None,
    )
    .unwrap();
    assert!(partial.enabled);
    assert_eq!(partial.slots().len(), 1);
    assert_eq!(partial.slots()[0][0].name, "ruff");

    // All entries disabled -> config.enabled = false.
    let all_disabled = apply(
        r#"lsp = [{ name = "ty", enabled = false }, { name = "ruff", enabled = false }]"#,
        None,
    )
    .unwrap();
    assert!(!all_disabled.enabled);
    assert!(all_disabled.slots().is_empty());

    // Keep unused warning away for python binding if unused.
    let _ = python;

    // Invalid configs return clear errors.
    for invalid in [
        r#"lsp = ["does-not-exist"]"#,
        r#"lsp = []"#,
        r#"lsp = { servers = [] }"#,
        r#"lsp = { command = [] }"#,
        r#"lsp = { command = ["ty"], name = "ty" }"#,
        r#"lsp = { servers = ["ty"], command = ["ty"] }"#,
        r#"lsp = [{}]"#,
    ] {
        assert!(
            apply(invalid, None).is_err(),
            "expected error for {invalid}"
        );
    }
}

#[test]
fn multi_server_diagnostics_merge_and_preserve_other_servers() {
    let mut doc = OpenDocument {
        servers: vec![
            DocumentServer {
                server: 0,
                pending_text: None,
                diagnostics: Diagnostics::default(),
            },
            DocumentServer {
                server: 1,
                pending_text: None,
                diagnostics: Diagnostics::default(),
            },
        ],
        language: "python".into(),
        uri: Url::parse("file:///tmp/a.py").unwrap(),
        version: 1,
        text: Rope::from_str("abcdef\n"),
        history: VecDeque::new(),
        full_sync: false,
        diagnostics: Rc::default(),
        filtered: RefCell::default(),
    };

    assert!(doc.set_server_diagnostics(0, Diagnostics::new(vec![diagnostic(4..6)])));
    assert!(doc.set_server_diagnostics(1, Diagnostics::new(vec![diagnostic(0..2)])));
    let ranges: Vec<_> = doc
        .diagnostics
        .as_slice()
        .iter()
        .map(|d| d.range.clone())
        .collect();
    assert_eq!(ranges, vec![0..2, 4..6]);

    // Clearing server 0 keeps server 1's diagnostic intact.
    assert!(doc.set_server_diagnostics(0, Diagnostics::default()));
    let ranges: Vec<_> = doc
        .diagnostics
        .as_slice()
        .iter()
        .map(|d| d.range.clone())
        .collect();
    assert_eq!(ranges, vec![0..2]);

    // Crashing server 1 clears server 1's diagnostic while keeping server 0's.
    assert!(doc.set_server_diagnostics(0, Diagnostics::new(vec![diagnostic(3..5)])));
    assert!(doc.clear_server_state(1));
    let ranges: Vec<_> = doc
        .diagnostics
        .as_slice()
        .iter()
        .map(|d| d.range.clone())
        .collect();
    assert_eq!(ranges, vec![3..5]);
}

#[test]
fn multi_server_lsp_sync_routing_and_code_action_aggregation() {
    let root = std::env::temp_dir().join("lu-multi-lsp-test");
    let path = root.join("main.py");
    let uri = Url::from_file_path(&path).unwrap();

    let (s0, in0, out0) = Server::for_test(root.clone(), "ty");
    let (s1, in1, out1) = Server::for_test(root, "ruff");

    let mut lsp = Lsp::default();
    lsp.servers.push(s0);
    lsp.servers.push(s1);
    lsp.version = 1;
    let initial = Rope::from_str("x = 1\n");
    let mut doc = OpenDocument {
        servers: vec![
            DocumentServer {
                server: 0,
                pending_text: Some(initial.clone()),
                diagnostics: Diagnostics::default(),
            },
            DocumentServer {
                server: 1,
                pending_text: Some(initial.clone()),
                diagnostics: Diagnostics::default(),
            },
        ],
        language: "python".into(),
        uri: uri.clone(),
        version: 1,
        text: initial.clone(),
        history: VecDeque::new(),
        full_sync: false,
        diagnostics: Rc::default(),
        filtered: RefCell::default(),
    };
    doc.open_all(&lsp.servers);
    lsp.documents.insert(path.clone(), doc);

    // While both initialize, progress_title shows both names.
    assert_eq!(lsp.progress_title().as_deref(), Some("ty, ruff"));

    // Server 0 finishes initializing with hover + definition + codeAction (incremental sync).
    in0.send(Ok(json!({
        "jsonrpc": "2.0",
        "id": 0,
        "result": {
            "capabilities": {
                "positionEncoding": "utf-8",
                "textDocumentSync": 2,
                "hoverProvider": true,
                "definitionProvider": true,
                "codeActionProvider": true
            }
        }
    })))
    .unwrap();
    lsp.poll();
    assert_eq!(lsp.progress_title().as_deref(), Some("ruff"));

    let msg0 = out0.recv().unwrap();
    assert_eq!(msg0["method"], "initialized");
    let open0 = out0.recv().unwrap();
    assert_eq!(open0["method"], "textDocument/didOpen");
    assert_eq!(open0["params"]["textDocument"]["text"], "x = 1\n");
    assert!(out1.try_recv().is_err(), "server 1 not initialized yet");

    // Edit document before server 1 finishes initializing.
    let edit = insert("x = 1\n", 0, "y = 2\n");
    let updated = Rope::from_str("y = 2\nx = 1\n");
    lsp.change(&path, &edit, &updated);
    let change0 = out0.recv().unwrap();
    assert_eq!(change0["method"], "textDocument/didChange");
    assert!(out1.try_recv().is_err());

    // Server 1 finishes initializing with formatting + codeAction(resolve) + executeCommand.
    in1.send(Ok(json!({
        "jsonrpc": "2.0",
        "id": 0,
        "result": {
            "capabilities": {
                "textDocumentSync": 1,
                "documentFormattingProvider": true,
                "codeActionProvider": { "resolveProvider": true },
                "executeCommandProvider": { "commands": ["ruff.fix"] }
            }
        }
    })))
    .unwrap();
    lsp.poll();
    assert_eq!(lsp.progress_title(), None);

    let msg1 = out1.recv().unwrap();
    assert_eq!(msg1["method"], "initialized");
    let open1 = out1.recv().unwrap();
    assert_eq!(open1["method"], "textDocument/didOpen");
    assert_eq!(
        open1["params"]["textDocument"]["text"], "y = 2\nx = 1\n",
        "late-initializing server receives latest text on didOpen"
    );

    // Capability-based routing: formatting goes to server 1; definition & hover go to server 0.
    let fmt_id = lsp.formatting(&path, 4, true).unwrap();
    assert_eq!(fmt_id.server, 1);
    let fmt_req = out1.recv().unwrap();
    assert_eq!(fmt_req["method"], "textDocument/formatting");

    lsp.jump(Jump::Definition, &path, 0, &updated).unwrap();
    let def_req = out0.recv().unwrap();
    assert_eq!(def_req["method"], "textDocument/definition");

    // Diagnostics from both servers merge, and clearing server 0 preserves server 1.
    in0.send(Ok(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": {
            "uri": uri.as_str(),
            "diagnostics": [{
                "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 1 } },
                "severity": 1,
                "message": "ty error"
            }]
        }
    })))
    .unwrap();
    in1.send(Ok(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": {
            "uri": uri.as_str(),
            "diagnostics": [{
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } },
                "severity": 2,
                "message": "ruff warn"
            }]
        }
    })))
    .unwrap();
    let events = lsp.poll();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::DiagnosticsChanged))
    );
    let diags = lsp.diagnostics(&path, Severity::Hint).unwrap();
    let messages: Vec<&str> = diags
        .as_slice()
        .iter()
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(messages, ["ruff warn", "ty error"]);

    // Code actions fan out to both servers and merge in slot order regardless of reply order.
    lsp.code_actions(&path, 0..1, &updated, &[]).unwrap();
    let ca_req0 = out0.recv().unwrap();
    let ca_req1 = out1.recv().unwrap();
    assert_eq!(ca_req0["method"], "textDocument/codeAction");
    assert_eq!(ca_req1["method"], "textDocument/codeAction");

    // Server 1 replies first, server 0 replies second.
    in1.send(Ok(json!({
        "jsonrpc": "2.0",
        "id": ca_req1["id"],
        "result": [{ "title": "Ruff fix", "data": { "k": 1 } }]
    })))
    .unwrap();
    let mid_events = lsp.poll();
    assert!(
        !mid_events
            .iter()
            .any(|e| matches!(e, Event::CodeActions(_))),
        "waits for all supporting servers before emitting CodeActions"
    );

    in0.send(Ok(json!({
        "jsonrpc": "2.0",
        "id": ca_req0["id"],
        "result": [{ "title": "Ty fix" }]
    })))
    .unwrap();
    let done_events = lsp.poll();
    let entries = done_events
        .into_iter()
        .find_map(|event| match event {
            Event::CodeActions(Ok(entries)) => Some(entries),
            _ => None,
        })
        .expect("expected merged CodeActions event");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].server, ServerId(0));
    assert_eq!(entries[1].server, ServerId(1));
    assert!(!lsp.supports_resolve(entries[0].server));
    assert!(lsp.supports_resolve(entries[1].server));

    // Resolve and executeCommand route back to ServerId(1).
    let CodeActionOrCommand::CodeAction(ruff_action) = &entries[1].action else {
        panic!("expected CodeAction");
    };
    lsp.resolve_code_action(&path, entries[1].server, ruff_action)
        .unwrap();
    let resolve_req = out1.recv().unwrap();
    assert_eq!(resolve_req["method"], "codeAction/resolve");

    let cmd = Command {
        title: "Fix".into(),
        command: "ruff.fix".into(),
        arguments: None,
    };
    lsp.execute_command(&path, entries[1].server, &cmd).unwrap();
    let exec_req = out1.recv().unwrap();
    assert_eq!(exec_req["method"], "workspace/executeCommand");

    // Server 0 crashing clears only server 0's diagnostics and emits DiagnosticsChanged.
    in0.send(Err("server exited".into())).unwrap();
    drop(in0);
    let crash_events = lsp.poll();
    assert!(
        crash_events
            .iter()
            .any(|e| matches!(e, Event::DiagnosticsChanged))
    );
    assert!(crash_events.iter().any(|e| matches!(e, Event::Error(_))));
    let remaining_diags = lsp.diagnostics(&path, Severity::Hint).unwrap();
    assert_eq!(remaining_diags.as_slice().len(), 1);
    assert_eq!(remaining_diags.as_slice()[0].message, "ruff warn");

    // Clean up transport channels before Drop so Server::drop doesn't wait for shutdown timeout.
    drop(in1);
}

#[test]
fn status_report_shows_ready_initializing_stopped_and_missing_slots() {
    #[derive(serde::Deserialize)]
    struct Holder {
        lsp: ServerOverride,
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let path = root.join("main.py");
    let uri = Url::from_file_path(&path).unwrap();

    let (_, servers) = catalog().unwrap();
    let holder: Holder = toml::from_str(
        r#"lsp = [
            { command = ["ty"] },
            { command = ["ruff"] },
            { command = ["definitely-missing-lsp-bin"] }
        ]"#,
    )
    .unwrap();
    let config =
        ServerConfig::with_override(None, holder.lsp, "python", Path::new("."), &servers).unwrap();

    let (s0, in0, _out0) = Server::for_test(root.clone(), "ty");
    let (s1, in1, _out1) = Server::for_test(root.clone(), "ruff");

    let mut lsp = Lsp::default();
    lsp.servers.push(s0);
    lsp.servers.push(s1);
    lsp.version = 1;
    let doc = OpenDocument {
        servers: vec![
            DocumentServer {
                server: 0,
                pending_text: None,
                diagnostics: Diagnostics::default(),
            },
            DocumentServer {
                server: 1,
                pending_text: None,
                diagnostics: Diagnostics::default(),
            },
        ],
        language: "python".into(),
        uri,
        version: 1,
        text: Rope::from_str("x = 1\n"),
        history: VecDeque::new(),
        full_sync: false,
        diagnostics: Rc::default(),
        filtered: RefCell::default(),
    };
    lsp.documents.insert(path.clone(), doc);

    // Before initialize finishes, both active slots report initializing.
    let initial = lsp.status_report(Some(&path), Some("python"), Some(&config), true);
    assert!(initial.contains("Language: python"), "{initial}");
    assert!(initial.contains("Status: enabled"), "{initial}");
    assert!(
        initial.contains(&format!("Root: {}", root.display())),
        "{initial}"
    );
    assert!(initial.contains("ty: initializing"), "{initial}");
    assert!(initial.contains("ruff: initializing"), "{initial}");
    assert!(
        initial.contains("definitely-missing-lsp-bin: missing"),
        "{initial}"
    );

    // Server 0 finishes initializing with selected capabilities.
    in0.send(Ok(json!({
        "jsonrpc": "2.0",
        "id": 0,
        "result": {
            "capabilities": {
                "hoverProvider": true,
                "definitionProvider": true,
                "codeActionProvider": true,
                "documentSymbolProvider": true
            }
        }
    })))
    .unwrap();
    lsp.poll();

    let mid = lsp.status_report(Some(&path), Some("python"), Some(&config), true);
    assert!(
        mid.contains("ty: ready (hover, definition, code action, symbols)"),
        "{mid}"
    );
    assert!(mid.contains("ruff: initializing"), "{mid}");
    assert!(mid.contains("definitely-missing-lsp-bin: missing"), "{mid}");

    // Server 1 crashes: status shows stopped with the error reason.
    in1.send(Err("server exited".into())).unwrap();
    drop(in1);
    lsp.poll();

    let after_crash = lsp.status_report(Some(&path), Some("python"), Some(&config), true);
    assert!(
        after_crash.contains("ty: ready (hover, definition, code action, symbols)"),
        "{after_crash}"
    );
    assert!(
        after_crash.contains("ruff: stopped (server exited)"),
        "{after_crash}"
    );
    assert!(
        after_crash.contains("definitely-missing-lsp-bin: missing"),
        "{after_crash}"
    );

    drop(in0);
}

#[test]
fn status_report_handles_disabled_and_unconfigured_languages() {
    #[derive(serde::Deserialize)]
    struct Holder {
        lsp: ServerOverride,
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    let lsp = Lsp::default();

    let no_lang = lsp.status_report(Some(&path), None, None, false);
    assert!(no_lang.contains("Language: (none)"), "{no_lang}");
    assert!(no_lang.contains("Status: not configured"), "{no_lang}");

    let unconfigured = lsp.status_report(Some(&path), Some("text"), None, false);
    assert!(unconfigured.contains("Language: text"), "{unconfigured}");
    assert!(
        unconfigured.contains("Status: not configured"),
        "{unconfigured}"
    );

    let (mut configs, servers) = catalog().unwrap();
    let enabled_cfg = configs.remove("python").unwrap();

    let session_disabled =
        lsp.status_report(Some(&path), Some("python"), Some(&enabled_cfg), false);
    assert!(
        session_disabled.contains("Status: disabled (session)"),
        "{session_disabled}"
    );
    assert!(
        session_disabled.contains("ty, jedi, pylsp: not started"),
        "{session_disabled}"
    );
    assert!(
        session_disabled.contains("ruff: not started"),
        "{session_disabled}"
    );

    let holder: Holder = toml::from_str("lsp = { enabled = false }").unwrap();
    let disabled_cfg = ServerConfig::with_override(
        Some(enabled_cfg),
        holder.lsp,
        "python",
        Path::new("."),
        &servers,
    )
    .unwrap();
    let config_disabled =
        lsp.status_report(Some(&path), Some("python"), Some(&disabled_cfg), false);
    assert!(
        config_disabled.contains("Status: disabled (config)"),
        "{config_disabled}"
    );
    assert!(config_disabled.contains("not started"), "{config_disabled}");

    let unsaved = lsp.status_report(None, Some("python"), Some(&disabled_cfg), true);
    assert!(unsaved.contains("Status: enabled"), "{unsaved}");
    assert!(!unsaved.contains("Root:"), "{unsaved}");
    assert!(unsaved.contains("ruff: not started"), "{unsaved}");
}

#[test]
fn server_override_merges_environment_and_options_for_tables_and_arrays() {
    #[derive(serde::Deserialize)]
    struct Holder {
        lsp: ServerOverride,
    }
    let (mut configs, servers) = catalog().unwrap();

    // Array form with per-entry environment and options.
    let holder: Holder = toml::from_str(
        r#"
        lsp = [
            { name = "ty", environment = { PYTHONPATH = "/tmp/py" }, options = { logLevel = "debug" } },
            { command = ["ruff", "server"], options = { settings = { lineLength = 100 } } }
        ]
        "#,
    )
    .unwrap();
    let py = ServerConfig::with_override(
        configs.remove("python"),
        holder.lsp,
        "python",
        Path::new("."),
        &servers,
    )
    .unwrap();
    assert_eq!(py.slots().len(), 2);
    assert_eq!(
        py.slots()[0][0]
            .environment
            .get("PYTHONPATH")
            .map(String::as_str),
        Some("/tmp/py")
    );
    assert_eq!(py.slots()[0][0].options["logLevel"], json!("debug"));
    assert_eq!(
        py.slots()[1][0].options["settings"]["lineLength"],
        json!(100)
    );

    // Single table form merges into existing catalog profile options recursively.
    let holder: Holder = toml::from_str(
        r#"
        [lsp]
        environment = { RUST_LOG = "info" }
        [lsp.options.inlayHints]
        typeHints = { hideClosureInitialization = true }
        "#,
    )
    .unwrap();
    let rust = ServerConfig::with_override(
        configs.remove("rust"),
        holder.lsp,
        "rust",
        Path::new("."),
        &servers,
    )
    .unwrap();
    let profile = &rust.slots()[0][0];
    assert_eq!(
        profile.environment.get("RUST_LOG").map(String::as_str),
        Some("info")
    );
    assert_eq!(
        profile.options["inlayHints"]["typeHints"]["hideClosureInitialization"],
        json!(true)
    );
    // Existing catalog option keys remain intact after recursive merge.
    assert_eq!(profile.options["files"]["watcher"], json!("server"));
}
