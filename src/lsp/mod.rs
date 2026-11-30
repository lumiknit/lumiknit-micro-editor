mod config;
mod position;
mod server;
mod transport;

use crate::edit::{ChangeSet, Replacement, apply_batch};
use crate::textutil::{contains_lone_cr, contains_lone_cr_str, splits_crlf};
pub use config::{ServerConfig, ServerOverride, defaults, resolve_executable};
use lsp_types::{
    CodeAction, CodeActionOrCommand, Command, CompletionItem, CompletionResponse,
    DiagnosticSeverity, DocumentChangeOperation, DocumentChanges, DocumentSymbol,
    DocumentSymbolResponse, GotoDefinitionResponse, Hover, HoverContents, Location, MarkedString,
    Position, PublishDiagnosticsParams, WorkspaceEdit,
};
pub use position::{Encoding, Positions};
use ropey::Rope;
use serde_json::{Value, json};
use server::{Capabilities, Server, Sync};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};
use url::Url;

/// Number of past document versions whose changes are kept so that diagnostics
/// published for an older version can still be mapped onto the current text.
const HISTORY_LIMIT: usize = 64;

#[derive(Clone)]
pub struct Target {
    pub path: PathBuf,
    pub position: Position,
    pub encoding: Encoding,
}

/// Text edits of one file from a `WorkspaceEdit`. Positions are still LSP positions.
pub struct FileEdits {
    pub path: PathBuf,
    /// The document version the server based the edits on, when it sent one.
    pub version: Option<i32>,
    pub edits: Vec<lsp_types::TextEdit>,
}

/// The text edits of a `WorkspaceEdit`, grouped by file.
#[derive(Default)]
pub struct WorkspaceChanges {
    pub files: Vec<FileEdits>,
    /// File creates, renames and deletes, and non-file URIs. They are not applied.
    pub skipped: Vec<String>,
}

pub struct Symbol {
    pub label: String,
    pub target: Target,
}

pub struct Origin {
    pub path: PathBuf,
    pub offset: usize,
    pub version: i32,
}

/// The "go to" requests. They share one result shape, so one list and one jump handle all.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Jump {
    Definition,
    Declaration,
    TypeDefinition,
    Implementation,
}

impl Jump {
    /// Name used in messages, such as `No declaration found`.
    pub fn noun(self) -> &'static str {
        match self {
            Self::Definition => "definition",
            Self::Declaration => "declaration",
            Self::TypeDefinition => "type definition",
            Self::Implementation => "implementation",
        }
    }

    fn supported(self, caps: &Capabilities) -> bool {
        match self {
            Self::Definition => caps.definition,
            Self::Declaration => caps.declaration,
            Self::TypeDefinition => caps.type_definition,
            Self::Implementation => caps.implementation,
        }
    }

    fn method(self) -> &'static str {
        match self {
            Self::Definition => "textDocument/definition",
            Self::Declaration => "textDocument/declaration",
            Self::TypeDefinition => "textDocument/typeDefinition",
            Self::Implementation => "textDocument/implementation",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestId {
    server: usize,
    id: u64,
}

pub struct EditRequest {
    server: usize,
    id: Value,
}

pub enum Event {
    Error(String),
    DiagnosticsChanged,
    /// Work-done progress or server state changed, so the status line should redraw.
    Progress,
    Definition(Jump, Origin, Result<Vec<Target>, String>),
    Symbols(PathBuf, Result<Vec<Symbol>, String>),
    Completion(Origin, Positions, Vec<CompletionItem>),
    Formatting(
        RequestId,
        Origin,
        Positions,
        Result<Vec<lsp_types::TextEdit>, String>,
    ),
    Hover(Origin, Result<Option<String>, String>),
    SignatureHelp(Origin, Result<Option<String>, String>),
    Rename(Encoding, Result<WorkspaceChanges, String>),
    References(Result<Vec<Target>, String>),
    CodeActions(Encoding, Result<Vec<CodeActionOrCommand>, String>),
    ResolvedAction(Encoding, Result<Box<CodeAction>, String>),
    CommandDone(Result<(), String>),
    /// `workspace/applyEdit` from a server, usually after a command ran.
    ServerEdit(EditRequest, Encoding, Result<WorkspaceChanges, String>),
}

pub(super) enum Request {
    Jump(Jump),
    Symbols,
    Completion,
    Formatting,
    Hover,
    SignatureHelp,
    Rename,
    References,
    CodeAction,
    ResolveCodeAction,
    ExecuteCommand,
}

impl Request {
    fn method(&self) -> &'static str {
        match self {
            Self::Jump(jump) => jump.method(),
            Self::Symbols => "textDocument/documentSymbol",
            Self::Completion => "textDocument/completion",
            Self::Formatting => "textDocument/formatting",
            Self::Hover => "textDocument/hover",
            Self::SignatureHelp => "textDocument/signatureHelp",
            Self::Rename => "textDocument/rename",
            Self::References => "textDocument/references",
            Self::CodeAction => "textDocument/codeAction",
            Self::ResolveCodeAction => "codeAction/resolve",
            Self::ExecuteCommand => "workspace/executeCommand",
        }
    }
}

/// A diagnostic whose range is expressed as character offsets into the current text.
#[derive(Clone, PartialEq)]
pub struct Diagnostic {
    pub range: Range<usize>,
    pub severity: Severity,
    pub message: String,
}

/// Diagnostics sorted by range start, so lookups can use binary search.
#[derive(Clone, Default, PartialEq)]
pub struct Diagnostics {
    items: Vec<Diagnostic>,
    /// Longest cell length (empty ranges count as one cell); bounds overlap searches.
    longest: usize,
}

impl Diagnostics {
    fn new(mut items: Vec<Diagnostic>) -> Self {
        items.sort_by_key(|item| item.range.start);
        let mut diagnostics = Self { items, longest: 1 };
        diagnostics.refresh();
        diagnostics
    }

    fn refresh(&mut self) {
        self.longest = self
            .items
            .iter()
            .map(|item| item.range.len())
            .max()
            .unwrap_or(0)
            .max(1);
    }

    pub fn as_slice(&self) -> &[Diagnostic] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Diagnostics whose start lies within `range`.
    pub fn starting_in(&self, range: Range<usize>) -> &[Diagnostic] {
        let first = self
            .items
            .partition_point(|item| item.range.start < range.start);
        let last = self
            .items
            .partition_point(|item| item.range.start < range.end);
        &self.items[first..last.max(first)]
    }

    /// Index of the diagnostic after `offset` when `forward`, else the one before it. Only
    /// diagnostics starting strictly after (before) `offset` count, so the one under the
    /// cursor is skipped. The search wraps around at both ends.
    pub fn step(&self, offset: usize, forward: bool) -> Option<usize> {
        let len = self.items.len();
        if len == 0 {
            return None;
        }
        if forward {
            let next = self
                .items
                .partition_point(|item| item.range.start <= offset);
            Some(if next < len { next } else { 0 })
        } else {
            let before = self.items.partition_point(|item| item.range.start < offset);
            Some(if before > 0 { before - 1 } else { len - 1 })
        }
    }

    /// Diagnostics intersecting `range`. Empty diagnostics count as one cell.
    pub fn overlapping(&self, range: Range<usize>) -> impl Iterator<Item = &Diagnostic> + '_ {
        let first = self
            .items
            .partition_point(|item| item.range.start + self.longest <= range.start);
        let last = self
            .items
            .partition_point(|item| item.range.start < range.end);
        self.items[first..last.max(first)]
            .iter()
            .filter(move |item| item.range.end.max(item.range.start + 1) > range.start)
    }

    fn filtered(&self, minimum: Severity) -> Self {
        Self::new(
            self.items
                .iter()
                .filter(|item| item.severity <= minimum)
                .cloned()
                .collect(),
        )
    }

    /// Moves every range through the edit so it keeps pointing at the same text.
    fn remap(&mut self, change: &ChangeSet) {
        for item in &mut self.items {
            let start = change.map_offset(item.range.start);
            item.range = start..change.map_offset(item.range.end).max(start);
        }
        self.refresh();
    }
}

/// A change that moved the document from `version` to the next one.
struct HistoryEntry {
    version: i32,
    change: ChangeSet,
}

struct OpenDocument {
    server: usize,
    language: String,
    uri: Url,
    version: i32,
    /// Text at `version`.
    text: Rope,
    history: VecDeque<HistoryEntry>,
    /// Set when the text may contain a CR that is not part of CRLF. LSP treats it as a
    /// line break while ropey does not, so every change is sent as a full document, and
    /// positions use LSP's line breaks. Sticky: once set it stays set, so `false` means no
    /// text since the document was opened contained a lone CR.
    full_sync: bool,
    pending_text: Option<Rope>,
    diagnostics: Rc<Diagnostics>,
    /// Cache of `diagnostics` filtered by a minimum severity.
    filtered: RefCell<Option<(Severity, Rc<Diagnostics>)>>,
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

    fn set_diagnostics(&mut self, diagnostics: Diagnostics) {
        self.diagnostics = Rc::new(diagnostics);
        *self.filtered.get_mut() = None;
    }

    /// Converts diagnostics published for `version` (`None` means the latest version)
    /// into character ranges of the current text. Returns `None` for versions that are
    /// no longer tracked.
    fn received(
        &self,
        version: Option<i32>,
        items: Vec<lsp_types::Diagnostic>,
        encoding: Encoding,
    ) -> Option<Diagnostics> {
        let version = version.unwrap_or(self.version);
        let (text, first) = if version == self.version {
            (&self.text, self.history.len())
        } else {
            let index = self
                .history
                .iter()
                .position(|entry| entry.version == version)?;
            (&self.history[index].change.before, index)
        };
        let positions = Positions::new(encoding, self.full_sync);
        let items = items
            .into_iter()
            .filter_map(|item| {
                let start = positions.offset(text, item.range.start)?;
                let end = positions.offset(text, item.range.end)?.max(start);
                Some(Diagnostic {
                    range: start..end,
                    severity: Severity::from(item.severity),
                    message: item.message,
                })
            })
            .collect();
        let mut diagnostics = Diagnostics::new(items);
        for entry in self.history.iter().skip(first) {
            diagnostics.remap(&entry.change);
        }
        Some(diagnostics)
    }
}

#[derive(Default)]
pub struct Lsp {
    servers: Vec<Server>,
    documents: BTreeMap<PathBuf, OpenDocument>,
    version: i32,
}

/// A document that is ready for a request, with the data needed to send it.
struct Ready {
    server: usize,
    uri: Url,
    origin: Origin,
    positions: Positions,
}

impl Lsp {
    pub fn attach(
        &mut self,
        path: &Path,
        config: &ServerConfig,
        text: &Rope,
    ) -> Result<(), String> {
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
            text: text.clone(),
            history: VecDeque::new(),
            full_sync: contains_lone_cr(text),
            pending_text: Some(text.clone()),
            diagnostics: Rc::default(),
            filtered: RefCell::default(),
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
        let previous = std::mem::replace(&mut document.version, self.version);
        document.history.push_back(HistoryEntry {
            version: previous,
            change: change.clone(),
        });
        if document.history.len() > HISTORY_LIMIT {
            document.history.pop_front();
        }
        if !document.full_sync && breaks_crlf(change) {
            document.full_sync = true;
        }
        document.text = text.clone();
        if !document.diagnostics.is_empty() {
            Rc::make_mut(&mut document.diagnostics).remap(change);
            *document.filtered.get_mut() = None;
        }
        let server = &self.servers[document.server];
        let Some(capabilities) = &server.capabilities else {
            if server.transport.is_some() {
                document.pending_text = Some(text.clone());
            }
            return;
        };
        let full = || vec![json!({ "text": text.to_string() })];
        let changes = match capabilities.sync {
            Sync::None => return,
            Sync::Full => full(),
            Sync::Incremental if document.full_sync => full(),
            Sync::Incremental => {
                Positions::new(capabilities.encoding, document.full_sync).changes(change, text)
            }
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

    /// Shuts down every server that no open document uses. A later attach starts one again.
    pub fn stop_unused_servers(&mut self) {
        for index in 0..self.servers.len() {
            if self
                .documents
                .values()
                .any(|document| document.server == index)
            {
                continue;
            }
            let server = &mut self.servers[index];
            // Dropping the transport stops the process. Requests in flight are dropped too.
            server.transport = None;
            server.capabilities = None;
            server.requests.clear();
        }
    }

    fn notify_close(&self, document: &OpenDocument) {
        // A document without a running server has nobody to tell.
        let Some(server) = self.servers.get(document.server) else {
            return;
        };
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

    /// Puts `items` on the document at `path`, as a server's publish would. For tests that
    /// need diagnostics without a server.
    #[cfg(test)]
    pub(crate) fn set_diagnostics_for_test(&mut self, path: &Path, items: Vec<Diagnostic>) {
        let document = self
            .documents
            .entry(path.to_path_buf())
            .or_insert_with(|| OpenDocument {
                server: 0,
                language: String::new(),
                uri: Url::from_file_path(path).expect("absolute test path"),
                version: 0,
                text: Rope::new(),
                history: VecDeque::new(),
                full_sync: false,
                pending_text: None,
                diagnostics: Rc::new(Diagnostics::default()),
                filtered: RefCell::new(None),
            });
        document.set_diagnostics(Diagnostics::new(items));
    }

    /// Whether a request is waiting for its response, so one is expected soon.
    pub fn busy(&self) -> bool {
        self.servers
            .iter()
            .any(|server| !server.requests.is_empty())
    }

    /// What the status line should say while a server starts or reports work: the server
    /// name while it initializes, else the title of its progress report. `None` when idle.
    pub fn progress_title(&self) -> Option<String> {
        self.servers.iter().find_map(|server| {
            if server.transport.is_none() {
                None
            } else if server.capabilities.is_none() {
                Some(server.profile.name.clone())
            } else {
                server.progress.values().next().map(|title| {
                    if title.is_empty() {
                        server.profile.name.clone()
                    } else {
                        title.clone()
                    }
                })
            }
        })
    }

    /// Diagnostics of `path` at or above `minimum` severity. `None` when there is nothing to show.
    pub fn diagnostics(&self, path: &Path, minimum: Severity) -> Option<Rc<Diagnostics>> {
        let document = self.documents.get(path)?;
        if document.diagnostics.is_empty() {
            return None;
        }
        if minimum == Severity::Hint {
            return Some(document.diagnostics.clone());
        }
        let mut cache = document.filtered.borrow_mut();
        let cached = cache
            .as_ref()
            .filter(|(severity, _)| *severity == minimum)
            .map(|(_, view)| view.clone());
        let view = match cached {
            Some(view) => view,
            None => {
                let view = Rc::new(document.diagnostics.filtered(minimum));
                *cache = Some((minimum, view.clone()));
                view
            }
        };
        (!view.is_empty()).then_some(view)
    }

    /// Looks up a document for a request and checks that the server can serve it.
    fn ready(
        &self,
        path: &Path,
        offset: usize,
        supported: impl Fn(&Capabilities) -> bool,
        unsupported: &str,
    ) -> Result<Ready, String> {
        let document = self
            .documents
            .get(path)
            .ok_or("No language server for this buffer")?;
        let server = &self.servers[document.server];
        if server.transport.is_none() {
            return Err("Language server disconnected. Use Restart Language Servers.".into());
        }
        let capabilities = server
            .capabilities
            .as_ref()
            .ok_or("Language server is starting")?;
        if !supported(capabilities) {
            return Err(unsupported.into());
        }
        Ok(Ready {
            server: document.server,
            uri: document.uri.clone(),
            origin: Origin {
                path: path.to_owned(),
                offset,
                version: document.version,
            },
            positions: Positions::new(capabilities.encoding, document.full_sync),
        })
    }

    fn send(&mut self, ready: Ready, request: Request, params: Value) -> Result<RequestId, String> {
        let server = ready.server;
        self.servers[server]
            .request(request, params, ready.origin)
            .map(|id| RequestId { server, id })
            .ok_or_else(|| "Language server is disconnected".into())
    }

    /// Sends a request about the position at `offset`. `feature` is the capability check and
    /// the message when it fails. `extra` holds the request's other params, merged into the
    /// `textDocument` and `position` body.
    fn position_request(
        &mut self,
        path: &Path,
        offset: usize,
        text: &Rope,
        feature: (impl Fn(&Capabilities) -> bool, &str),
        request: Request,
        extra: Value,
    ) -> Result<(), String> {
        let ready = self.ready(path, offset, feature.0, feature.1)?;
        let params = with_extra(
            json!({
                "textDocument": { "uri": ready.uri.as_str() },
                "position": ready.positions.position(text, offset),
            }),
            extra,
        );
        self.send(ready, request, params).map(|_| ())
    }

    /// Sends a request about the whole document. `extra` is merged into the body as in
    /// `position_request`.
    fn document_request(
        &mut self,
        path: &Path,
        supported: impl Fn(&Capabilities) -> bool,
        unsupported: &str,
        request: Request,
        extra: Value,
    ) -> Result<RequestId, String> {
        let ready = self.ready(path, 0, supported, unsupported)?;
        let params = with_extra(
            json!({ "textDocument": { "uri": ready.uri.as_str() } }),
            extra,
        );
        self.send(ready, request, params)
    }

    pub fn jump(
        &mut self,
        kind: Jump,
        path: &Path,
        offset: usize,
        text: &Rope,
    ) -> Result<(), String> {
        let unsupported = format!("Language server does not provide {}s", kind.noun());
        self.position_request(
            path,
            offset,
            text,
            (|caps: &Capabilities| kind.supported(caps), &unsupported),
            Request::Jump(kind),
            json!({}),
        )
    }

    pub fn document_symbols(&mut self, path: &Path) -> Result<(), String> {
        self.document_request(
            path,
            |caps| caps.document_symbol,
            "Language server does not provide document symbols",
            Request::Symbols,
            json!({}),
        )
        .map(|_| ())
    }

    pub fn completion(
        &mut self,
        path: &Path,
        offset: usize,
        text: &Rope,
        typed: Option<char>,
        word: bool,
    ) -> bool {
        let Ok(ready) = self.ready(path, offset, |caps| caps.completion, "") else {
            return false;
        };
        let Some(caps) = self.servers[ready.server].capabilities.as_ref() else {
            return false;
        };
        let trigger = typed
            .map(|ch| ch.to_string())
            .filter(|trigger| caps.completion_triggers.contains(trigger));
        if typed.is_some() && trigger.is_none() && !word {
            return false;
        }
        let context = match trigger {
            Some(trigger) => json!({ "triggerKind": 2, "triggerCharacter": trigger }),
            None => json!({ "triggerKind": 1 }),
        };
        let params = json!({
            "textDocument": { "uri": ready.uri.as_str() },
            "position": ready.positions.position(text, offset),
            "context": context,
        });
        self.send(ready, Request::Completion, params).is_ok()
    }

    pub fn formatting(
        &mut self,
        path: &Path,
        tab_size: usize,
        insert_spaces: bool,
    ) -> Result<RequestId, String> {
        self.document_request(
            path,
            |caps| caps.formatting,
            "Language server does not provide document formatting",
            Request::Formatting,
            json!({ "options": { "tabSize": tab_size, "insertSpaces": insert_spaces } }),
        )
    }

    pub fn formatting_pending(&self, request: RequestId) -> bool {
        self.servers
            .get(request.server)
            .and_then(|server| server.requests.get(&request.id))
            .is_some_and(|(origin, _)| self.document_version(&origin.path) == Some(origin.version))
    }

    pub fn cancel_formatting(&mut self, request: RequestId) {
        if let Some(server) = self.servers.get_mut(request.server)
            && server.requests.remove(&request.id).is_some()
        {
            server.notify("$/cancelRequest", json!({ "id": request.id }));
        }
    }

    pub fn answer_edit(&self, request: EditRequest, result: &Result<(), String>) {
        if let Some(server) = self.servers.get(request.server) {
            let result = match result {
                Ok(()) => json!({ "applied": true }),
                Err(reason) => json!({ "applied": false, "failureReason": reason }),
            };
            server.reply(&request.id, Ok(result));
        }
    }

    /// The version last sent to the server for `path`, if the document is open.
    pub fn document_version(&self, path: &Path) -> Option<i32> {
        self.documents.get(path).map(|document| document.version)
    }

    /// Whether the server for `path` can fill in code action edits on request.
    pub fn supports_resolve(&self, path: &Path) -> bool {
        self.documents
            .get(path)
            .and_then(|document| self.servers[document.server].capabilities.as_ref())
            .is_some_and(|caps| caps.code_action_resolve)
    }

    pub fn hover(&mut self, path: &Path, offset: usize, text: &Rope) -> Result<(), String> {
        self.position_request(
            path,
            offset,
            text,
            (|caps| caps.hover, "Language server does not provide hover"),
            Request::Hover,
            json!({}),
        )
    }

    /// Asks for signature help at `offset`. The answer comes back as `Event::SignatureHelp`.
    pub fn signature_help(
        &mut self,
        path: &Path,
        offset: usize,
        text: &Rope,
    ) -> Result<(), String> {
        self.position_request(
            path,
            offset,
            text,
            (
                |caps| caps.signature_help,
                "Language server does not provide signature help",
            ),
            Request::SignatureHelp,
            json!({}),
        )
    }

    pub fn rename(
        &mut self,
        path: &Path,
        offset: usize,
        text: &Rope,
        new_name: &str,
    ) -> Result<(), String> {
        self.position_request(
            path,
            offset,
            text,
            (
                |caps| caps.rename,
                "Language server does not support rename",
            ),
            Request::Rename,
            json!({ "newName": new_name }),
        )
    }

    pub fn references(&mut self, path: &Path, offset: usize, text: &Rope) -> Result<(), String> {
        self.position_request(
            path,
            offset,
            text,
            (
                |caps| caps.references,
                "Language server does not provide references",
            ),
            Request::References,
            json!({ "context": { "includeDeclaration": true } }),
        )
    }

    /// Asks for code actions for `range`, passing the diagnostics that overlap it.
    pub fn code_actions(
        &mut self,
        path: &Path,
        range: Range<usize>,
        text: &Rope,
        diagnostics: &[Diagnostic],
    ) -> Result<(), String> {
        let ready = self.ready(
            path,
            range.start,
            |caps| caps.code_action,
            "Language server does not provide code actions",
        )?;
        let positions = ready.positions;
        let context_diagnostics: Vec<Value> = diagnostics
            .iter()
            .map(|item| {
                json!({
                    "range": {
                        "start": positions.position(text, item.range.start),
                        "end": positions.position(text, item.range.end),
                    },
                    "severity": item.severity.number(),
                    "message": item.message,
                })
            })
            .collect();
        let params = json!({
            "textDocument": { "uri": ready.uri.as_str() },
            "range": {
                "start": positions.position(text, range.start),
                "end": positions.position(text, range.end),
            },
            "context": { "diagnostics": context_diagnostics, "triggerKind": 1 },
        });
        self.send(ready, Request::CodeAction, params).map(|_| ())
    }

    pub fn resolve_code_action(&mut self, path: &Path, action: &CodeAction) -> Result<(), String> {
        let ready = self.ready(
            path,
            0,
            |caps| caps.code_action_resolve,
            "Language server cannot resolve code actions",
        )?;
        let params = serde_json::to_value(action).map_err(|error| error.to_string())?;
        self.send(ready, Request::ResolveCodeAction, params)
            .map(|_| ())
    }

    pub fn execute_command(&mut self, path: &Path, command: &Command) -> Result<(), String> {
        let ready = self.ready(
            path,
            0,
            |caps| caps.execute_command,
            "Language server does not run commands",
        )?;
        let params = json!({
            "command": command.command,
            "arguments": command.arguments.clone().unwrap_or_default(),
        });
        self.send(ready, Request::ExecuteCommand, params)
            .map(|_| ())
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
                        document.set_diagnostics(Diagnostics::default());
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
                if method == "workspace/applyEdit" {
                    let encoding = server.capabilities.as_ref().map(|caps| caps.encoding);
                    let edit =
                        serde_json::from_value::<WorkspaceEdit>(message["params"]["edit"].clone())
                            .map(workspace_changes)
                            .map_err(|error| format!("Invalid edit from server: {error}"));
                    events.push(Event::ServerEdit(
                        EditRequest {
                            server: index,
                            id: id.clone(),
                        },
                        encoding.unwrap_or_default(),
                        edit,
                    ));
                } else {
                    server.answer(id, method, &message["params"]);
                }
            } else if method == "$/progress" {
                let params = &message["params"];
                let token = params["token"].to_string();
                match params["value"]["kind"].as_str() {
                    Some("begin") => {
                        let title = params["value"]["title"].as_str().unwrap_or_default();
                        server.progress.insert(token, title.to_owned());
                    }
                    Some("report") => {
                        if let Some(title) = params["value"]["title"].as_str()
                            && let Some(current) = server.progress.get_mut(&token)
                        {
                            *current = title.to_owned();
                        }
                    }
                    Some("end") => {
                        server.progress.remove(&token);
                    }
                    _ => {}
                }
                events.push(Event::Progress);
            } else if method == "textDocument/publishDiagnostics"
                && let Ok(params) =
                    serde_json::from_value::<PublishDiagnosticsParams>(message["params"].clone())
                && let Some(path) = file_path(params.uri.as_str())
                && let Some(document) = documents.get_mut(&path)
                && document.server == index
                && let Some(encoding) = server.capabilities.as_ref().map(|caps| caps.encoding)
                && let Some(diagnostics) =
                    document.received(params.version, params.diagnostics, encoding)
                && *document.diagnostics != diagnostics
            {
                document.set_diagnostics(diagnostics);
                events.push(Event::DiagnosticsChanged);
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
                if let Some((origin, request)) = server.requests.remove(&id)
                    && let Some(document) = documents
                        .get(&origin.path)
                        .filter(|doc| doc.server == index && doc.version == origin.version)
                    && let Some(caps) = &server.capabilities
                {
                    let positions = Positions::new(caps.encoding, document.full_sync);
                    let error = message["error"]["message"].as_str();
                    match request {
                        Request::Symbols => {
                            let result = error.map_or_else(
                                || {
                                    document_symbols(
                                        message["result"].clone(),
                                        &origin.path,
                                        caps.encoding,
                                    )
                                },
                                |error| Err(error.to_owned()),
                            );
                            events.push(Event::Symbols(origin.path, result));
                        }
                        Request::Jump(kind) => {
                            let result = error.map_or_else(
                                || definition_targets(message["result"].clone(), caps.encoding),
                                |error| Err(error.to_owned()),
                            );
                            events.push(Event::Definition(kind, origin, result));
                        }
                        Request::Completion => {
                            let response = serde_json::from_value::<Option<CompletionResponse>>(
                                message["result"].clone(),
                            );
                            let items = match response {
                                Ok(Some(CompletionResponse::Array(items))) => items,
                                Ok(Some(CompletionResponse::List(list))) => list.items,
                                _ => Vec::new(),
                            };
                            events.push(Event::Completion(origin, positions, items));
                        }
                        Request::Formatting => {
                            let result = error.map_or_else(
                                || {
                                    serde_json::from_value::<Option<Vec<lsp_types::TextEdit>>>(
                                        message["result"].clone(),
                                    )
                                    .map(Option::unwrap_or_default)
                                    .map_err(|error| format!("Invalid formatting result: {error}"))
                                },
                                |error| Err(error.to_owned()),
                            );
                            events.push(Event::Formatting(
                                RequestId { server: index, id },
                                origin,
                                positions,
                                result,
                            ));
                        }
                        Request::Hover => {
                            let result = error.map_or_else(
                                || hover_text(message["result"].clone()),
                                |error| Err(error.to_owned()),
                            );
                            events.push(Event::Hover(origin, result));
                        }
                        Request::SignatureHelp => {
                            let result = error.map_or_else(
                                || signature_text(message["result"].clone()).map(Some),
                                |error| Err(error.to_owned()),
                            );
                            events.push(Event::SignatureHelp(origin, result));
                        }
                        Request::Rename => {
                            let result = error.map_or_else(
                                || workspace_edit_result(message["result"].clone()),
                                |error| Err(error.to_owned()),
                            );
                            events.push(Event::Rename(caps.encoding, result));
                        }
                        Request::References => {
                            let result = error.map_or_else(
                                || reference_targets(message["result"].clone(), caps.encoding),
                                |error| Err(error.to_owned()),
                            );
                            events.push(Event::References(result));
                        }
                        Request::CodeAction => {
                            let result = error.map_or_else(
                                || {
                                    serde_json::from_value::<Option<Vec<CodeActionOrCommand>>>(
                                        message["result"].clone(),
                                    )
                                    .map(Option::unwrap_or_default)
                                    .map_err(|error| format!("Invalid code action result: {error}"))
                                },
                                |error| Err(error.to_owned()),
                            );
                            events.push(Event::CodeActions(caps.encoding, result));
                        }
                        Request::ResolveCodeAction => {
                            let result = error.map_or_else(
                                || {
                                    serde_json::from_value::<CodeAction>(message["result"].clone())
                                        .map(Box::new)
                                        .map_err(|error| format!("Invalid code action: {error}"))
                                },
                                |error| Err(error.to_owned()),
                            );
                            events.push(Event::ResolvedAction(caps.encoding, result));
                        }
                        Request::ExecuteCommand => {
                            let result = error.map_or(Ok(()), |error| Err(error.to_owned()));
                            events.push(Event::CommandDone(result));
                        }
                    }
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

/// Adds the members of the object `extra` to the object `params`.
fn with_extra(mut params: Value, extra: Value) -> Value {
    if let (Value::Object(base), Value::Object(extra)) = (&mut params, extra) {
        base.extend(extra);
    }
    params
}

/// Whether an edit may leave a lone CR, or separate the CR and LF of a CRLF pair.
/// Conservative: a CR at the very end of inserted text counts as lone.
fn breaks_crlf(change: &ChangeSet) -> bool {
    let mut text = change.before.clone();
    for batch in &change.batches {
        for edit in batch.iter().rev() {
            let (lone, starts_with_lf) = match &edit.replacement {
                Replacement::Empty => (false, false),
                Replacement::Text(replacement) => (
                    contains_lone_cr_str(replacement),
                    replacement.starts_with('\n'),
                ),
                Replacement::Rope(replacement) => (
                    contains_lone_cr(replacement),
                    replacement.get_char(0) == Some('\n'),
                ),
            };
            let splits = splits_crlf(&text, edit.range.start) && !starts_with_lf;
            if splits || lone {
                return true;
            }
        }
        apply_batch(&mut text, batch);
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

impl From<Option<DiagnosticSeverity>> for Severity {
    fn from(value: Option<DiagnosticSeverity>) -> Self {
        match value.unwrap_or(DiagnosticSeverity::ERROR) {
            DiagnosticSeverity::ERROR => Self::Error,
            DiagnosticSeverity::WARNING => Self::Warning,
            DiagnosticSeverity::INFORMATION => Self::Info,
            _ => Self::Hint,
        }
    }
}

impl Severity {
    /// The LSP number for the severity, as sent in code action requests.
    pub fn number(self) -> u8 {
        match self {
            Self::Error => 1,
            Self::Warning => 2,
            Self::Info => 3,
            Self::Hint => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warning => "Warning",
            Self::Info => "Info",
            Self::Hint => "Hint",
        }
    }
}

fn file_path(uri: &str) -> Option<PathBuf> {
    Url::parse(uri).ok()?.to_file_path().ok()
}

fn document_symbols(value: Value, path: &Path, encoding: Encoding) -> Result<Vec<Symbol>, String> {
    fn flatten(items: Vec<DocumentSymbol>, path: &Path, encoding: Encoding, out: &mut Vec<Symbol>) {
        for item in items {
            out.push(Symbol {
                label: item.name,
                target: Target {
                    path: path.to_owned(),
                    position: item.selection_range.start,
                    encoding,
                },
            });
            flatten(item.children.unwrap_or_default(), path, encoding, out);
        }
    }
    let response: Option<DocumentSymbolResponse> = serde_json::from_value(value)
        .map_err(|error| format!("Invalid document symbols result: {error}"))?;
    let mut symbols = Vec::new();
    match response {
        Some(DocumentSymbolResponse::Nested(items)) => flatten(items, path, encoding, &mut symbols),
        Some(DocumentSymbolResponse::Flat(items)) => {
            symbols.extend(items.into_iter().filter_map(|item| {
                Some(Symbol {
                    label: item.name,
                    target: Target {
                        path: Url::parse(item.location.uri.as_str())
                            .ok()?
                            .to_file_path()
                            .ok()?,
                        position: item.location.range.start,
                        encoding,
                    },
                })
            }));
        }
        None => {}
    }
    Ok(symbols)
}

/// Plain text of a hover result. Markdown is kept as it is.
fn hover_text(value: Value) -> Result<Option<String>, String> {
    let hover: Option<Hover> =
        serde_json::from_value(value).map_err(|error| format!("Invalid hover result: {error}"))?;
    let marked = |item: MarkedString| match item {
        MarkedString::String(text) => text,
        MarkedString::LanguageString(code) => code.value,
    };
    Ok(hover.map(|hover| match hover.contents {
        HoverContents::Scalar(item) => marked(item),
        HoverContents::Array(items) => items
            .into_iter()
            .map(marked)
            .collect::<Vec<_>>()
            .join("\n\n"),
        HoverContents::Markup(markup) => markup.value,
    }))
}

/// Plain text of a signature help result. It shows the active signature with the active
/// parameter in brackets, then the documentation of that parameter and of the signature.
/// An empty result is an error, so the app reports it as a failed request.
fn signature_text(value: Value) -> Result<String, String> {
    use lsp_types::{Documentation, ParameterLabel, SignatureHelp};
    let help: Option<SignatureHelp> = serde_json::from_value(value)
        .map_err(|error| format!("Invalid signature help result: {error}"))?;
    let none = "No signature help here";
    let help = help.ok_or(none)?;
    let wanted = help.active_signature.unwrap_or(0) as usize;
    let (shown, signature) = match help.signatures.get(wanted) {
        Some(signature) => (wanted, signature),
        None => (0, help.signatures.first().ok_or(none)?),
    };
    let active = signature
        .active_parameter
        .or(help.active_parameter)
        .map(|index| index as usize);
    let parameter = active.and_then(|index| signature.parameters.as_ref()?.get(index));
    let label = &signature.label;
    let span = parameter.and_then(|parameter| match &parameter.label {
        ParameterLabel::LabelOffsets([start, end]) => utf16_span(label, *start, *end),
        ParameterLabel::Simple(text) => label
            .find(text.as_str())
            .map(|start| start..start + text.len()),
    });
    let mut lines = Vec::new();
    if help.signatures.len() > 1 {
        lines.push(format!("({}/{})", shown + 1, help.signatures.len()));
    }
    lines.push(match span {
        Some(span) => format!(
            "{}[{}]{}",
            &label[..span.start],
            &label[span.clone()],
            &label[span.end..]
        ),
        None => label.clone(),
    });
    let text = |documentation: Option<&Documentation>| match documentation? {
        Documentation::String(text) => Some(text.clone()),
        Documentation::MarkupContent(markup) => Some(markup.value.clone()),
    };
    for doc in [
        parameter.and_then(|parameter| text(parameter.documentation.as_ref())),
        text(signature.documentation.as_ref()),
    ]
    .into_iter()
    .flatten()
    .filter(|doc| !doc.trim().is_empty())
    {
        lines.push(String::new());
        lines.push(doc);
    }
    Ok(lines.join("\n"))
}

/// Byte range of the UTF-16 offsets `start..end` in `text`. `None` when an offset falls
/// outside the text or inside a character.
fn utf16_span(text: &str, start: u32, end: u32) -> Option<Range<usize>> {
    // The byte where UTF-16 unit `wanted` starts. Units only grow, so a unit that a
    // character skips over (a surrogate pair's second half) is never found.
    let byte_at = |wanted: u32| {
        let mut units = 0u32;
        for (byte, ch) in text.char_indices() {
            if units == wanted {
                return Some(byte);
            }
            if units > wanted {
                return None;
            }
            units += ch.len_utf16() as u32;
        }
        (units == wanted).then_some(text.len())
    };
    let span = byte_at(start)?..byte_at(end)?;
    (span.start <= span.end).then_some(span)
}

fn workspace_edit_result(value: Value) -> Result<WorkspaceChanges, String> {
    let edit: Option<WorkspaceEdit> =
        serde_json::from_value(value).map_err(|error| format!("Invalid rename result: {error}"))?;
    Ok(edit.map_or_else(WorkspaceChanges::default, workspace_changes))
}

fn reference_targets(value: Value, encoding: Encoding) -> Result<Vec<Target>, String> {
    let locations: Option<Vec<Location>> = serde_json::from_value(value)
        .map_err(|error| format!("Invalid references result: {error}"))?;
    Ok(locations
        .unwrap_or_default()
        .into_iter()
        .filter_map(|location| {
            Some(Target {
                path: file_path(location.uri.as_str())?,
                position: location.range.start,
                encoding,
            })
        })
        .collect())
}

/// Splits a `WorkspaceEdit` into per-file text edits. `documentChanges` wins over `changes`
/// when both are present, as the specification says.
pub fn workspace_changes(edit: WorkspaceEdit) -> WorkspaceChanges {
    type Group = (lsp_types::Uri, Option<i32>, Vec<lsp_types::TextEdit>);
    let mut groups: Vec<Group> = Vec::new();
    let mut skipped = Vec::new();
    let add_document = |document: lsp_types::TextDocumentEdit, groups: &mut Vec<Group>| {
        let edits = document
            .edits
            .into_iter()
            .map(|edit| match edit {
                lsp_types::OneOf::Left(edit) => edit,
                lsp_types::OneOf::Right(annotated) => annotated.text_edit,
            })
            .collect();
        groups.push((
            document.text_document.uri,
            document.text_document.version,
            edits,
        ));
    };
    match edit.document_changes {
        Some(DocumentChanges::Edits(documents)) => {
            for document in documents {
                add_document(document, &mut groups);
            }
        }
        Some(DocumentChanges::Operations(operations)) => {
            for operation in operations {
                match operation {
                    DocumentChangeOperation::Edit(document) => add_document(document, &mut groups),
                    DocumentChangeOperation::Op(op) => skipped.push(
                        match op {
                            lsp_types::ResourceOp::Create(_) => "create file",
                            lsp_types::ResourceOp::Rename(_) => "rename file",
                            lsp_types::ResourceOp::Delete(_) => "delete file",
                        }
                        .to_owned(),
                    ),
                }
            }
        }
        None => {
            for (uri, edits) in edit.changes.unwrap_or_default() {
                groups.push((uri, None, edits));
            }
        }
    }
    let mut files: Vec<FileEdits> = Vec::new();
    for (uri, version, edits) in groups {
        let Some(path) = file_path(uri.as_str()) else {
            skipped.push(format!("{} (not a local file)", uri.as_str()));
            continue;
        };
        match files.iter_mut().find(|file| {
            file.path == path
                && (file.version.is_none() || version.is_none() || file.version == version)
        }) {
            Some(file) => {
                file.edits.extend(edits);
                file.version = file.version.or(version);
            }
            None => files.push(FileEdits {
                path,
                version,
                edits,
            }),
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    WorkspaceChanges { files, skipped }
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
}
