mod config;
mod transport;

use crate::edit::{ChangeSet, Replacement, apply_batch};
use config::ServerProfile;
pub use config::{ServerConfig, ServerOverride, defaults, resolve_executable};
use lsp_types::{
    Diagnostic, DiagnosticSeverity, GotoDefinitionResponse, Position, PublishDiagnosticsParams,
    Range,
};
use ropey::Rope;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};
use transport::Transport;
use url::Url;

#[derive(Clone, Copy, Default)]
pub enum Encoding {
    Utf8,
    #[default]
    Utf16,
    Utf32,
}

impl Encoding {
    fn position(self, text: &Rope, offset: usize) -> Position {
        let line = text.char_to_line(offset);
        let start = text.line_to_char(line);
        let column = match self {
            Self::Utf8 => text.char_to_byte(offset) - text.char_to_byte(start),
            Self::Utf16 => text.char_to_utf16_cu(offset) - text.char_to_utf16_cu(start),
            Self::Utf32 => offset - start,
        };
        Position::new(line as u32, column as u32)
    }

    pub fn offset(self, text: &Rope, position: Position) -> Option<usize> {
        let line = position.line as usize;
        if line >= text.len_lines() {
            return None;
        }
        let start = text.line_to_char(line);
        let mut end = text.line_to_char(line + 1);
        while end > start && matches!(text.char(end - 1), '\r' | '\n') {
            end -= 1;
        }
        let column = position.character as usize;
        Some(match self {
            Self::Utf8 => {
                text.byte_to_char((text.char_to_byte(start) + column).min(text.char_to_byte(end)))
            }
            Self::Utf16 => text.utf16_cu_to_char(
                (text.char_to_utf16_cu(start) + column).min(text.char_to_utf16_cu(end)),
            ),
            Self::Utf32 => (start + column).min(end),
        })
    }

    fn changes(self, change: &ChangeSet, text: &Rope) -> Vec<Value> {
        let mut before = change.before.clone();
        let mut changes = Vec::new();
        for (index, batch) in change.batches.iter().enumerate() {
            for edit in batch.iter().rev() {
                let splits_crlf = |offset| {
                    before.get_char(offset) == Some('\n')
                        && offset.checked_sub(1).and_then(|prev| before.get_char(prev))
                            == Some('\r')
                };
                if splits_crlf(edit.range.start) || splits_crlf(edit.range.end) {
                    let range = Range::new(
                        Position::new(0, 0),
                        self.position(&change.before, change.before.len_chars()),
                    );
                    return vec![json!({ "range": range, "text": text.to_string() })];
                }
                let range = Range::new(
                    self.position(&before, edit.range.start),
                    self.position(&before, edit.range.end),
                );
                changes.push(match &edit.replacement {
                    Replacement::Empty => json!({ "range": range, "text": "" }),
                    Replacement::Text(text) => json!({ "range": range, "text": text.as_ref() }),
                    Replacement::Rope(text) => json!({ "range": range, "text": text.to_string() }),
                });
            }
            if index + 1 < change.batches.len() {
                apply_batch(&mut before, batch);
            }
        }
        changes
    }
}

pub struct Target {
    pub path: PathBuf,
    pub position: Position,
    pub encoding: Encoding,
}

pub struct Origin {
    pub path: PathBuf,
    pub offset: usize,
    version: i32,
}

pub enum Event {
    Error(String),
    DiagnosticsChanged,
    Definition(Origin, Result<Vec<Target>, String>),
}

#[derive(Clone, Copy)]
enum Sync {
    None,
    Full,
    Incremental,
}

struct Capabilities {
    encoding: Encoding,
    sync: Sync,
    open: bool,
    save: Option<bool>,
    definition: bool,
}

impl Capabilities {
    fn from_result(value: &Value) -> Self {
        let result = &value["capabilities"];
        let sync = &result["textDocumentSync"];
        let sync_kind = sync.as_u64().or_else(|| sync["change"].as_u64());
        let save = &sync["save"];
        Self {
            encoding: match result["positionEncoding"].as_str() {
                Some("utf-8") => Encoding::Utf8,
                Some("utf-32") => Encoding::Utf32,
                _ => Encoding::Utf16,
            },
            sync: match sync_kind {
                Some(1) => Sync::Full,
                Some(2) => Sync::Incremental,
                _ => Sync::None,
            },
            open: sync["openClose"]
                .as_bool()
                .unwrap_or(matches!(sync_kind, Some(1 | 2))),
            save: if save.is_object() {
                Some(save["includeText"].as_bool().unwrap_or(false))
            } else {
                save.as_bool().filter(|enabled| *enabled).map(|_| false)
            },
            definition: provides(&result["definitionProvider"]),
        }
    }
}

fn provides(value: &Value) -> bool {
    value == &Value::Bool(true) || value.is_object()
}

struct Server {
    root: PathBuf,
    profile: Rc<ServerProfile>,
    folder: Value,
    transport: Option<Transport>,
    capabilities: Option<Capabilities>,
    requests: HashMap<u64, Origin>,
    next_id: u64,
    started: Instant,
}

impl Server {
    fn start(root: PathBuf, profile: Rc<ServerProfile>, executable: &Path) -> Result<Self, String> {
        let uri = Url::from_directory_path(&root).map_err(|()| "Invalid workspace path")?;
        let folder = json!({ "uri": uri.as_str(), "name": root.file_name().unwrap_or(root.as_os_str()).to_string_lossy() });
        let transport = Transport::spawn(
            executable,
            &profile.command[1..],
            &profile.environment,
            &root,
        )
        .map_err(|error| format!("LSP {}: {error}", profile.name))?;
        transport.send(json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "clientInfo": { "name": "lu" },
                "rootUri": uri.as_str(),
                "workspaceFolders": [&folder],
                "initializationOptions": profile.options,
                "capabilities": {
                    "general": { "positionEncodings": ["utf-8", "utf-16", "utf-32"] },
                    "workspace": { "workspaceFolders": true, "configuration": true },
                    "textDocument": {
                        "definition": { "linkSupport": true },
                        "publishDiagnostics": { "versionSupport": true }
                    }
                }
            }
        }));
        Ok(Self {
            root,
            profile,
            folder,
            transport: Some(transport),
            capabilities: None,
            requests: HashMap::new(),
            next_id: 1,
            started: Instant::now(),
        })
    }

    fn notify(&self, method: &str, params: Value) {
        if let Some(transport) = &self.transport {
            transport.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
        }
    }

    fn request(&mut self, method: &str, params: Value, origin: Origin) {
        if let Some(transport) = &self.transport {
            let id = self.next_id;
            self.next_id += 1;
            if transport
                .send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            {
                self.requests.insert(id, origin);
            }
        }
    }

    fn answer(&self, id: &Value, method: &str, params: &Value) {
        let result = match method {
            "workspace/configuration" => {
                let values: Vec<_> = params["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|item| {
                        let section = item["section"].as_str().unwrap_or_default();
                        if section.is_empty() || section == self.profile.name {
                            return &self.profile.options;
                        }
                        let prefix = format!("{}.", self.profile.name);
                        let section = section.strip_prefix(&prefix).unwrap_or(section);
                        section
                            .split('.')
                            .fold(&self.profile.options, |value, key| &value[key])
                    })
                    .collect();
                Ok(json!(values))
            }
            "workspace/workspaceFolders" => Ok(json!([&self.folder])),
            "window/workDoneProgress/create" => Ok(Value::Null),
            _ => Err(json!({ "code": -32601, "message": "Method not supported" })),
        };
        if let Some(transport) = &self.transport {
            transport.send(match result {
                Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
            });
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if self.capabilities.is_some()
            && let Some(transport) = &mut self.transport
        {
            let id = self.next_id;
            transport.send(json!({ "jsonrpc": "2.0", "id": id, "method": "shutdown" }));
            let deadline = Instant::now() + Duration::from_millis(150);
            while Instant::now() < deadline
                && let Ok(Ok(message)) = transport
                    .input
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                if message["id"] == id && message.get("method").is_none() {
                    break;
                }
            }
            transport.send(json!({ "jsonrpc": "2.0", "method": "exit" }));
            transport.wait_for_exit();
        }
    }
}

struct OpenDocument {
    server: usize,
    language: String,
    uri: Url,
    version: i32,
    pending_text: Option<Rope>,
    diagnostics: Rc<Vec<Diagnostic>>,
}

impl OpenDocument {
    fn open(&mut self, server: &Server) {
        if let Some(capabilities) = &server.capabilities
            && let Some(text) = self.pending_text.take()
            && capabilities.open
        {
            server.notify(
                "textDocument/didOpen",
                json!({ "textDocument": {
                    "uri": self.uri.as_str(), "languageId": self.language,
                    "version": self.version, "text": text.to_string()
                }}),
            );
        }
    }
}

#[derive(Default)]
pub struct Lsp {
    servers: Vec<Server>,
    documents: BTreeMap<PathBuf, OpenDocument>,
    version: i32,
}

impl Lsp {
    pub fn attach(
        &mut self,
        path: &Path,
        config: &ServerConfig,
        text: &Rope,
    ) -> Result<(), String> {
        if !config.enabled {
            return Ok(());
        }
        let uri = Url::from_file_path(path).map_err(|()| "LSP: invalid document path")?;
        let directory = path.parent().ok_or("LSP: missing workspace path")?;
        let (root, _) = config.root(directory);
        let Some(index) = self.server_for(root, config)? else {
            return Ok(());
        };
        self.version += 1;
        let mut document = OpenDocument {
            server: index,
            language: config.language_id.clone(),
            uri,
            version: self.version,
            pending_text: Some(text.clone()),
            diagnostics: Rc::default(),
        };
        document.open(&self.servers[index]);
        self.documents.insert(path.to_owned(), document);
        Ok(())
    }

    fn server_for(&mut self, root: &Path, config: &ServerConfig) -> Result<Option<usize>, String> {
        let mut error = None;
        for profile in &config.servers {
            if let Some(index) = self.servers.iter().position(|server| {
                server.root == root && server.profile == *profile && server.transport.is_some()
            }) {
                return Ok(Some(index));
            }
            match resolve_executable(&profile.command[0], root) {
                Ok(executable) => {
                    match Server::start(root.to_owned(), profile.clone(), &executable) {
                        Ok(server) => {
                            let index = self.servers.len();
                            self.servers.push(server);
                            return Ok(Some(index));
                        }
                        Err(reason) => error = Some(reason),
                    }
                }
                Err(reason) if config.configured => error = Some(format!("LSP: {reason}")),
                Err(_) => {}
            }
        }
        error.map_or(Ok(None), Err)
    }

    pub fn change(&mut self, path: &Path, change: &ChangeSet, text: &Rope) {
        let Some(document) = self.documents.get_mut(path) else {
            return;
        };
        self.version += 1;
        document.version = self.version;
        if !document.diagnostics.is_empty() {
            document.diagnostics = Rc::default();
        }
        let server = &self.servers[document.server];
        let Some(capabilities) = &server.capabilities else {
            if server.transport.is_some() {
                document.pending_text = Some(text.clone());
            }
            return;
        };
        let changes = match capabilities.sync {
            Sync::None => return,
            Sync::Full => vec![json!({ "text": text.to_string() })],
            Sync::Incremental => capabilities.encoding.changes(change, text),
        };
        server.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": document.uri.as_str(), "version": document.version },
                "contentChanges": changes,
            }),
        );
    }

    pub fn save(&self, path: &Path, text: &Rope) {
        if let Some(document) = self.documents.get(path) {
            let server = &self.servers[document.server];
            if let Some(include) = server.capabilities.as_ref().and_then(|caps| caps.save) {
                let mut params = json!({ "textDocument": { "uri": document.uri.as_str() } });
                if include {
                    params["text"] = json!(text.to_string());
                }
                server.notify("textDocument/didSave", params);
            }
        }
    }

    pub fn close(&mut self, path: &Path) {
        if let Some(document) = self.documents.remove(path) {
            self.notify_close(&document);
        }
    }

    fn notify_close(&self, document: &OpenDocument) {
        let server = &self.servers[document.server];
        if server.capabilities.as_ref().is_some_and(|caps| caps.open) {
            server.notify(
                "textDocument/didClose",
                json!({ "textDocument": { "uri": document.uri.as_str() } }),
            );
        }
    }

    pub fn active(&self) -> bool {
        self.servers.iter().any(|server| server.transport.is_some())
    }

    pub fn diagnostics(&self, path: &Path) -> Option<(Encoding, Rc<Vec<Diagnostic>>)> {
        let document = self.documents.get(path)?;
        let encoding = self.servers[document.server]
            .capabilities
            .as_ref()?
            .encoding;
        (!document.diagnostics.is_empty()).then(|| (encoding, document.diagnostics.clone()))
    }

    pub fn definition(&mut self, path: &Path, offset: usize, text: &Rope) -> Result<(), String> {
        let document = self
            .documents
            .get(path)
            .ok_or("No language server for this buffer")?;
        let server = &mut self.servers[document.server];
        if server.transport.is_none() {
            return Err("Language server disconnected. Use Restart Language Servers.".into());
        }
        let capabilities = server
            .capabilities
            .as_ref()
            .ok_or("Language server is starting")?;
        if !capabilities.definition {
            return Err("Language server does not provide definitions".into());
        }
        let position = capabilities.encoding.position(text, offset);
        server.request(
            "textDocument/definition",
            json!({
                "textDocument": { "uri": document.uri.as_str() }, "position": position,
            }),
            Origin {
                path: path.to_owned(),
                offset,
                version: document.version,
            },
        );
        Ok(())
    }

    pub fn poll(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        for (index, server) in self.servers.iter_mut().enumerate() {
            // Limit the amount of work competing with terminal input in each iteration.
            for _ in 0..64 {
                let Some(transport) = &server.transport else {
                    break;
                };
                let message = match transport.input.try_recv() {
                    Ok(message) => message,
                    Err(_)
                        if server.capabilities.is_none()
                            && server.started.elapsed() >= Duration::from_secs(10) =>
                    {
                        Err("initialization timed out".into())
                    }
                    Err(_) => break,
                };
                let result = message.and_then(|message| {
                    Self::handle(index, server, &mut self.documents, &mut events, message)
                });
                if let Err(error) = result {
                    server.transport = None;
                    server.capabilities = None;
                    server.requests.clear();
                    for document in self
                        .documents
                        .values_mut()
                        .filter(|doc| doc.server == index)
                    {
                        document.diagnostics = Rc::default();
                        document.pending_text = None;
                    }
                    events.push(Event::Error(format!(
                        "LSP {}: {error}",
                        server.profile.name
                    )));
                    break;
                }
            }
        }
        events
    }

    fn handle(
        index: usize,
        server: &mut Server,
        documents: &mut BTreeMap<PathBuf, OpenDocument>,
        events: &mut Vec<Event>,
        message: Value,
    ) -> Result<(), String> {
        if let Some(method) = message["method"].as_str() {
            if let Some(id) = message.get("id") {
                server.answer(id, method, &message["params"]);
            } else if method == "textDocument/publishDiagnostics"
                && let Ok(mut params) =
                    serde_json::from_value::<PublishDiagnosticsParams>(message["params"].clone())
                && let Some(path) = file_path(params.uri.as_str())
                && let Some(document) = documents.get_mut(&path)
                && document.server == index
                && params
                    .version
                    .is_none_or(|version| version == document.version)
            {
                params
                    .diagnostics
                    .sort_by_key(|diagnostic| diagnostic.range.start);
                if *document.diagnostics != params.diagnostics {
                    document.diagnostics = Rc::new(params.diagnostics);
                    events.push(Event::DiagnosticsChanged);
                }
            }
            return Ok(());
        }
        match message["id"].as_u64() {
            Some(0) if server.capabilities.is_none() => {
                if let Some(error) = message["error"]["message"].as_str() {
                    return Err(error.to_owned());
                }
                let result = &message["result"];
                if !result["capabilities"].is_object() {
                    return Err("invalid initialize response".into());
                }
                server.capabilities = Some(Capabilities::from_result(result));
                server.notify("initialized", json!({}));
                for document in documents.values_mut().filter(|doc| doc.server == index) {
                    document.open(server);
                }
            }
            Some(id) => {
                if let Some(origin) = server.requests.remove(&id)
                    && documents
                        .get(&origin.path)
                        .is_some_and(|doc| doc.server == index && doc.version == origin.version)
                    && let Some(caps) = &server.capabilities
                {
                    let result = if let Some(error) = message["error"]["message"].as_str() {
                        Err(error.to_owned())
                    } else {
                        definition_targets(message["result"].clone(), caps.encoding)
                    };
                    events.push(Event::Definition(origin, result));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl Drop for Lsp {
    fn drop(&mut self) {
        for document in self.documents.values() {
            self.notify_close(document);
        }
    }
}

pub fn severity(value: Option<DiagnosticSeverity>) -> &'static str {
    match value.unwrap_or(DiagnosticSeverity::ERROR) {
        DiagnosticSeverity::ERROR => "Error",
        DiagnosticSeverity::WARNING => "Warning",
        DiagnosticSeverity::INFORMATION => "Info",
        _ => "Hint",
    }
}

fn file_path(uri: &str) -> Option<PathBuf> {
    Url::parse(uri).ok()?.to_file_path().ok()
}

fn definition_targets(value: Value, encoding: Encoding) -> Result<Vec<Target>, String> {
    let result: Option<GotoDefinitionResponse> = serde_json::from_value(value)
        .map_err(|error| format!("Invalid definition result: {error}"))?;
    let target = |uri: lsp_types::Uri, position| {
        Some(Target {
            path: file_path(uri.as_str())?,
            position,
            encoding,
        })
    };
    let targets = match result {
        None => Vec::new(),
        Some(GotoDefinitionResponse::Scalar(location)) => {
            target(location.uri, location.range.start)
                .into_iter()
                .collect()
        }
        Some(GotoDefinitionResponse::Array(locations)) => locations
            .into_iter()
            .filter_map(|location| target(location.uri, location.range.start))
            .collect(),
        Some(GotoDefinitionResponse::Link(links)) => links
            .into_iter()
            .filter_map(|link| target(link.target_uri, link.target_selection_range.start))
            .collect(),
    };
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::{Buffer, Edit, Selection};

    #[test]
    fn positions_count_negotiated_columns_and_clamp_before_crlf() {
        let text = Rope::from_str("한😀x\r\nnext");
        for (encoding, column) in [
            (Encoding::Utf8, 7),
            (Encoding::Utf16, 3),
            (Encoding::Utf32, 2),
        ] {
            assert_eq!(encoding.position(&text, 2), Position::new(0, column));
            assert_eq!(encoding.offset(&text, Position::new(0, column)), Some(2));
            assert_eq!(encoding.offset(&text, Position::new(0, 500)), Some(3));
            assert_eq!(encoding.offset(&text, Position::new(1, 0)), Some(5));
            assert_eq!(encoding.offset(&text, Position::new(2, 0)), None);
        }
    }

    #[test]
    fn incrementally_replays_multicursor_edits_and_undo_in_protocol_order() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("😀a\n😀b", Edit::Command, 10);
        buffer.set_selections(vec![Selection::cursor(1), Selection::cursor(4)]);
        let original = buffer.text().clone();
        let change = buffer.type_text("한\n", Edit::Command, 10).unwrap();
        let updated = buffer.text().clone();
        let changes = Encoding::Utf16.changes(&change, &updated);
        assert_eq!(
            changes[0]["range"]["start"],
            json!({ "line": 1, "character": 2 })
        );
        assert_eq!(
            changes[1]["range"]["start"],
            json!({ "line": 0, "character": 2 })
        );
        assert_eq!(replay(original.clone(), &changes), updated);
        let undo = buffer.history(false).unwrap();
        assert_eq!(
            replay(updated, &Encoding::Utf16.changes(&undo, buffer.text())),
            original
        );
    }

    fn replay(mut text: Rope, changes: &[Value]) -> Rope {
        for edit in changes {
            let range: Range = serde_json::from_value(edit["range"].clone()).unwrap();
            let start = Encoding::Utf16.offset(&text, range.start).unwrap();
            let end = Encoding::Utf16.offset(&text, range.end).unwrap();
            text.remove(start..end);
            text.insert(start, edit["text"].as_str().unwrap());
        }
        text
    }
}
