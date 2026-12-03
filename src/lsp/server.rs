use super::{Origin, Request, config::ServerProfile, position::Encoding, transport::Transport};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};
use url::Url;

#[derive(Clone, Copy)]
pub(super) enum Sync {
    None,
    Full,
    Incremental,
}

pub(super) struct Capabilities {
    pub(super) encoding: Encoding,
    pub(super) sync: Sync,
    pub(super) open: bool,
    pub(super) save: Option<bool>,
    pub(super) definition: bool,
    pub(super) declaration: bool,
    pub(super) type_definition: bool,
    pub(super) implementation: bool,
    pub(super) document_symbol: bool,
    pub(super) formatting: bool,
    pub(super) completion: bool,
    pub(super) completion_triggers: Vec<String>,
    pub(super) hover: bool,
    pub(super) signature_help: bool,
    pub(super) rename: bool,
    pub(super) references: bool,
    pub(super) code_action: bool,
    pub(super) code_action_resolve: bool,
    pub(super) execute_command: bool,
}

impl Capabilities {
    pub(super) fn from_result(value: &Value) -> Self {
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
            declaration: provides(&result["declarationProvider"]),
            type_definition: provides(&result["typeDefinitionProvider"]),
            implementation: provides(&result["implementationProvider"]),
            document_symbol: provides(&result["documentSymbolProvider"]),
            formatting: provides(&result["documentFormattingProvider"]),
            completion: provides(&result["completionProvider"]),
            completion_triggers: serde_json::from_value(
                result["completionProvider"]["triggerCharacters"].clone(),
            )
            .unwrap_or_default(),
            hover: provides(&result["hoverProvider"]),
            signature_help: provides(&result["signatureHelpProvider"]),
            rename: provides(&result["renameProvider"]),
            references: provides(&result["referencesProvider"]),
            code_action: provides(&result["codeActionProvider"]),
            code_action_resolve: result["codeActionProvider"]["resolveProvider"]
                == Value::Bool(true),
            execute_command: result["executeCommandProvider"].is_object(),
        }
    }

    pub(super) fn summary(&self) -> Vec<&'static str> {
        let mut list = Vec::new();
        if self.hover {
            list.push("hover");
        }
        if self.completion {
            list.push("completion");
        }
        if self.signature_help {
            list.push("signature help");
        }
        if self.definition {
            list.push("definition");
        }
        if self.declaration {
            list.push("declaration");
        }
        if self.type_definition {
            list.push("type definition");
        }
        if self.implementation {
            list.push("implementation");
        }
        if self.references {
            list.push("references");
        }
        if self.rename {
            list.push("rename");
        }
        if self.code_action {
            list.push("code action");
        }
        if self.formatting {
            list.push("formatting");
        }
        if self.document_symbol {
            list.push("symbols");
        }
        list
    }
}

fn provides(value: &Value) -> bool {
    value == &Value::Bool(true) || value.is_object()
}

pub(super) struct Server {
    pub(super) root: PathBuf,
    pub(super) profile: Rc<ServerProfile>,
    folder: Value,
    pub(super) transport: Option<Transport>,
    pub(super) capabilities: Option<Capabilities>,
    pub(super) requests: HashMap<u64, (Origin, Request)>,
    next_id: u64,
    pub(super) started: Instant,
    /// Work-done progress reports that have begun and not ended, by token. The value is the
    /// title shown while the work runs.
    pub(super) progress: std::collections::BTreeMap<String, String>,
    pub(super) last_error: Option<String>,
}

impl Server {
    pub(super) fn start(
        root: PathBuf,
        profile: Rc<ServerProfile>,
        executable: &Path,
    ) -> Result<Self, String> {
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
                    "workspace": {
                        "workspaceFolders": true,
                        "configuration": true,
                        "applyEdit": true,
                        // Text edits only: file create, rename and delete are not applied.
                        "workspaceEdit": { "documentChanges": true, "failureHandling": "transactional" },
                        "executeCommand": { "dynamicRegistration": false }
                    },
                    "textDocument": {
                        "definition": { "linkSupport": true },
                        "declaration": { "linkSupport": true },
                        "typeDefinition": { "linkSupport": true },
                        "implementation": { "linkSupport": true },
                        "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                        "formatting": { "dynamicRegistration": false },
                        "hover": { "contentFormat": ["markdown", "plaintext"] },
                        "signatureHelp": {
                            "signatureInformation": {
                                "documentationFormat": ["markdown", "plaintext"],
                                "parameterInformation": { "labelOffsetSupport": true },
                                "activeParameterSupport": true
                            }
                        },
                        "rename": { "prepareSupport": false },
                        "references": {},
                        "codeAction": {
                            "codeActionLiteralSupport": {
                                "codeActionKind": { "valueSet": [
                                    "", "quickfix", "refactor", "refactor.extract",
                                    "refactor.inline", "refactor.rewrite", "source",
                                    "source.organizeImports", "source.fixAll"
                                ] }
                            },
                            "isPreferredSupport": true,
                            "dataSupport": true,
                            "resolveSupport": { "properties": ["edit"] }
                        },
                        "completion": {
                            "contextSupport": true,
                            "completionItem": { "snippetSupport": false, "insertReplaceSupport": true, "documentationFormat": ["plaintext", "markdown"] }
                        },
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
            progress: std::collections::BTreeMap::new(),
            last_error: None,
        })
    }

    #[cfg(test)]
    pub(super) fn for_test(
        root: PathBuf,
        name: &str,
    ) -> (
        Self,
        std::sync::mpsc::Sender<Result<Value, String>>,
        std::sync::mpsc::Receiver<Value>,
    ) {
        let (transport, in_tx, out_rx) = Transport::dummy();
        let profile = Rc::new(ServerProfile {
            name: name.to_owned(),
            command: vec![name.to_owned()],
            environment: std::collections::BTreeMap::new(),
            options: Value::Null,
        });
        let server = Self {
            root,
            profile,
            folder: Value::Null,
            transport: Some(transport),
            capabilities: None,
            requests: HashMap::new(),
            next_id: 1,
            started: Instant::now(),
            progress: std::collections::BTreeMap::new(),
            last_error: None,
        };
        (server, in_tx, out_rx)
    }

    pub(super) fn notify(&self, method: &str, params: Value) {
        if let Some(transport) = &self.transport {
            transport.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
        }
    }

    pub(super) fn request(
        &mut self,
        request: Request,
        params: Value,
        origin: Origin,
    ) -> Option<u64> {
        if let Some(transport) = &self.transport {
            let id = self.next_id;
            self.next_id += 1;
            if transport.send(
                json!({ "jsonrpc": "2.0", "id": id, "method": request.method(), "params": params }),
            ) {
                self.requests.insert(id, (origin, request));
                return Some(id);
            }
        }
        None
    }

    pub(super) fn answer(&self, id: &Value, method: &str, params: &Value) {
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
            // Accepted without doing anything: dynamic registration is not supported,
            // progress is not shown and message requests have no UI.
            "client/registerCapability"
            | "client/unregisterCapability"
            | "window/workDoneProgress/create"
            | "window/showMessageRequest" => Ok(Value::Null),
            _ => Err(json!({ "code": -32601, "message": "Method not supported" })),
        };
        self.reply(id, result);
    }

    pub(super) fn reply(&self, id: &Value, result: Result<Value, Value>) {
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
