//! `schelix lsp`: a small language server that only evaluates code.
//!
//! It runs next to a "real" SuperCollider language server (sclang-lsp), keeps
//! a copy of the open documents, and offers `workspace/executeCommand`
//! commands that Helix keybindings call, e.g.
//!
//! ```toml
//! ret = ':lsp-workspace-command schelix.evalBlock "%{buffer_name}" %{cursor_line}'
//! ```
//!
//! Results go to the statusline (`window/showMessage`), errors become
//! diagnostics on the evaluated lines.

mod commands;
mod docs;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use crossbeam_channel::Sender;
use lsp_server::{Connection, Message, Notification, Request, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, Notification as _,
    PublishDiagnostics, ShowMessage,
};
use lsp_types::request::{ExecuteCommand, Request as _};
use lsp_types::{
    ExecuteCommandOptions, InitializeParams, MessageType, PositionEncodingKind,
    PublishDiagnosticsParams, ServerCapabilities, ServerInfo, ShowMessageParams,
    TextDocumentSyncCapability, TextDocumentSyncKind, Url,
};
use serde::Deserialize;

use crate::osc;
use docs::{Docs, Encoding};

/// `initializationOptions` (Helix: `[language-server.schelix.config]`).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Options {
    /// Override the sclang port from the state file.
    port: Option<u16>,
    /// Override the state file location.
    state_file: Option<std::path::PathBuf>,
    /// How long to wait for sclang to answer, in milliseconds.
    timeout_ms: Option<u64>,
}

/// Shared between the main loop and evaluation threads.
#[derive(Clone)]
pub(crate) struct Ctx {
    docs: Arc<Mutex<Docs>>,
    sender: Sender<Message>,
    osc: osc::Settings,
}

impl Ctx {
    fn notify<N: lsp_types::notification::Notification>(&self, params: N::Params) {
        let note = Notification::new(N::METHOD.to_owned(), params);
        let _ = self.sender.send(Message::Notification(note));
    }

    fn show(&self, typ: MessageType, message: impl Into<String>) {
        self.notify::<ShowMessage>(ShowMessageParams {
            typ,
            message: message.into(),
        });
    }

    fn publish(&self, uri: &Url) {
        let diagnostics = self.docs.lock().unwrap().diagnostics(uri);
        self.notify::<PublishDiagnostics>(PublishDiagnosticsParams {
            uri: uri.clone(),
            diagnostics,
            version: None,
        });
    }
}

pub fn run() -> Result<()> {
    let (connection, io_threads) = Connection::stdio();

    let (id, params) = connection.initialize_start()?;
    let params: InitializeParams = serde_json::from_value(params).context("initialize params")?;

    let client_utf8 = params
        .capabilities
        .general
        .as_ref()
        .and_then(|g| g.position_encodings.as_ref())
        .is_some_and(|encs| encs.contains(&PositionEncodingKind::UTF8));
    let encoding = if client_utf8 {
        Encoding::Utf8
    } else {
        Encoding::Utf16
    };

    let options: Options = params
        .initialization_options
        .map(serde_json::from_value)
        .transpose()
        .unwrap_or_else(|err| {
            eprintln!("schelix: ignoring invalid initializationOptions: {err}");
            None
        })
        .unwrap_or_default();

    let capabilities = ServerCapabilities {
        position_encoding: Some(match encoding {
            Encoding::Utf8 => PositionEncodingKind::UTF8,
            Encoding::Utf16 => PositionEncodingKind::UTF16,
        }),
        text_document_sync: Some(TextDocumentSyncCapability::Kind(
            TextDocumentSyncKind::INCREMENTAL,
        )),
        execute_command_provider: Some(ExecuteCommandOptions {
            commands: commands::ALL.iter().map(|c| c.to_string()).collect(),
            work_done_progress_options: Default::default(),
        }),
        ..Default::default()
    };
    let result = serde_json::json!({
        "capabilities": capabilities,
        "serverInfo": ServerInfo {
            name: "schelix".into(),
            version: Some(env!("CARGO_PKG_VERSION").into()),
        },
    });
    connection.initialize_finish(id, result)?;

    let defaults = osc::Settings::default();
    let osc_settings = osc::Settings {
        port: options.port,
        state_file: options
            .state_file
            .map(|p| commands::expand_tilde(&p.to_string_lossy())),
        timeout: options
            .timeout_ms
            .map_or(defaults.timeout, Duration::from_millis),
    };
    let ctx = Ctx {
        docs: Arc::new(Mutex::new(Docs::new(encoding))),
        sender: connection.sender.clone(),
        osc: osc_settings,
    };

    main_loop(&connection, &ctx)?;
    // every Sender clone must be gone or the stdout writer thread never ends
    drop(ctx);
    drop(connection);
    io_threads.join()?;
    Ok(())
}

fn main_loop(connection: &Connection, ctx: &Ctx) -> Result<()> {
    for msg in &connection.receiver {
        match msg {
            Message::Request(req) => {
                if connection.handle_shutdown(&req)? {
                    return Ok(());
                }
                handle_request(ctx, req);
            }
            Message::Notification(note) => handle_notification(ctx, note),
            Message::Response(_) => {}
        }
    }
    Ok(())
}

fn handle_request(ctx: &Ctx, req: Request) {
    let response = match req.method.as_str() {
        ExecuteCommand::METHOD => {
            match serde_json::from_value::<lsp_types::ExecuteCommandParams>(req.params) {
                Ok(params) => {
                    // answer right away; the evaluation reports back on its own
                    commands::execute(ctx, params.command, params.arguments);
                    Response::new_ok(req.id, serde_json::Value::Null)
                }
                Err(err) => Response::new_err(
                    req.id,
                    lsp_server::ErrorCode::InvalidParams as i32,
                    err.to_string(),
                ),
            }
        }
        _ => Response::new_err(
            req.id,
            lsp_server::ErrorCode::MethodNotFound as i32,
            format!("unhandled method {}", req.method),
        ),
    };
    let _ = ctx.sender.send(Message::Response(response));
}

fn handle_notification(ctx: &Ctx, note: Notification) {
    match note.method.as_str() {
        DidOpenTextDocument::METHOD => {
            if let Ok(p) =
                serde_json::from_value::<lsp_types::DidOpenTextDocumentParams>(note.params)
            {
                ctx.docs
                    .lock()
                    .unwrap()
                    .open(p.text_document.uri, p.text_document.text);
            }
        }
        DidChangeTextDocument::METHOD => {
            if let Ok(p) =
                serde_json::from_value::<lsp_types::DidChangeTextDocumentParams>(note.params)
            {
                let uri = p.text_document.uri;
                let dirty = ctx.docs.lock().unwrap().change(&uri, p.content_changes);
                if dirty {
                    ctx.publish(&uri);
                }
            }
        }
        DidCloseTextDocument::METHOD => {
            if let Ok(p) =
                serde_json::from_value::<lsp_types::DidCloseTextDocumentParams>(note.params)
            {
                ctx.docs.lock().unwrap().close(&p.text_document.uri);
            }
        }
        _ => {}
    }
}
