//! `navigator-lsp` — Language Server Protocol entry point for
//! Neon Law Navigator's markdown rules. Speaks JSON-RPC over stdio so any
//! LSP-aware editor (Neovim, Helix, VS Code, Zed, Emacs) can attach
//! by setting `cmd = "navigator-lsp"` against `*.md` files.

use std::io::{self, BufRead, Write};

use anyhow::{Context, Result};
use lsp::Server;
use lsp_types::{
    CompletionParams, DidChangeTextDocumentParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, HoverParams, InitializeParams,
};
use serde_json::{json, Value};

fn main() -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut input = stdin.lock();
    let mut output = stdout.lock();
    let mut server = Server::new();
    let mut shutdown_requested = false;
    while let Some(message) = read_message(&mut input)? {
        if let Some(reply) = handle(&mut server, &message, &mut shutdown_requested)? {
            write_message(&mut output, &reply)?;
        }
    }
    Ok(())
}

fn read_message<R: BufRead>(reader: &mut R) -> Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut header = String::new();
        let n = reader.read_line(&mut header).context("read header")?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = header.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
            content_length = Some(rest.trim().parse().context("parse Content-Length")?);
        }
    }
    let len = content_length.context("missing Content-Length header")?;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).context("read body")?;
    let value = serde_json::from_slice(&buf).context("parse JSON-RPC body")?;
    Ok(Some(value))
}

fn write_message<W: Write>(writer: &mut W, value: &Value) -> Result<()> {
    let body = serde_json::to_string(value)?;
    write!(writer, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    writer.flush()?;
    Ok(())
}

fn handle(
    server: &mut Server,
    message: &Value,
    shutdown_requested: &mut bool,
) -> Result<Option<Value>> {
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let id = message.get("id").cloned();
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    match method {
        "initialize" => {
            let _: InitializeParams =
                serde_json::from_value(params).unwrap_or_else(|_| InitializeParams::default());
            let result = lsp::state::InitializeResult::default_payload();
            Ok(Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result,
            })))
        }
        "initialized" => Ok(None),
        "shutdown" => {
            *shutdown_requested = true;
            Ok(Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": null,
            })))
        }
        // Status 0 follows a received `shutdown`. Status 1 means the request never arrived.
        "exit" => std::process::exit(i32::from(!*shutdown_requested)),
        "textDocument/didOpen" => {
            let params: DidOpenTextDocumentParams = serde_json::from_value(params)?;
            let out = server.did_open(params);
            Ok(Some(notification(out)))
        }
        "textDocument/didChange" => {
            let params: DidChangeTextDocumentParams = serde_json::from_value(params)?;
            let out = server.did_change(params);
            Ok(Some(notification(out)))
        }
        "textDocument/didClose" => {
            let params: DidCloseTextDocumentParams = serde_json::from_value(params)?;
            server.did_close(&params);
            Ok(None)
        }
        "textDocument/codeAction" => {
            let params: lsp_types::CodeActionParams = serde_json::from_value(params)?;
            let actions = server.code_actions(&params.text_document.uri, params.range);
            Ok(Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": actions,
            })))
        }
        "textDocument/hover" => {
            let params: HoverParams = serde_json::from_value(params)?;
            let hover = server.hover(
                &params.text_document_position_params.text_document.uri,
                params.text_document_position_params.position,
            );
            Ok(Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": hover,
            })))
        }
        "textDocument/completion" => {
            let params: CompletionParams = serde_json::from_value(params)?;
            let items = server.completion(
                &params.text_document_position.text_document.uri,
                params.text_document_position.position,
            );
            Ok(Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": items,
            })))
        }
        _ => {
            // Unknown method: respond with method-not-found for
            // requests, ignore notifications.
            if id.is_some() {
                Ok(Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("method not found: {method}") },
                })))
            } else {
                Ok(None)
            }
        }
    }
}

fn notification(out: lsp::state::Outgoing) -> Value {
    match out {
        lsp::state::Outgoing::Notification { method, params } => json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }),
        lsp::state::Outgoing::Response { id, result } => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(body: &str) -> Vec<u8> {
        format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
    }

    fn call(server: &mut Server, message: &Value) -> Option<Value> {
        handle(server, message, &mut false).unwrap()
    }

    #[test]
    fn framing_round_trips_and_rejects_malformed_headers() {
        let mut out = Vec::new();
        write_message(&mut out, &json!({"id": 1})).unwrap();
        let mut reader = io::Cursor::new(out);
        assert_eq!(read_message(&mut reader).unwrap(), Some(json!({"id": 1})));
        assert_eq!(read_message(&mut reader).unwrap(), None);

        let mut missing = io::Cursor::new(b"X-Other: 1\r\n\r\n{}".to_vec());
        let error = read_message(&mut missing).unwrap_err();
        assert!(error.to_string().contains("missing Content-Length"));
        let mut bad_length = io::Cursor::new(b"Content-Length: many\r\n\r\n".to_vec());
        assert!(read_message(&mut bad_length).is_err());
        let mut bad_json = io::Cursor::new(frame("{not json"));
        assert!(read_message(&mut bad_json).is_err());
        let mut short = io::Cursor::new(b"Content-Length: 10\r\n\r\n{}".to_vec());
        assert!(read_message(&mut short).is_err());
    }

    #[test]
    fn document_lifecycle_answers_each_request() {
        let mut server = Server::new();
        let uri = "file:///tmp/example.md";
        let init = call(
            &mut server,
            &json!({"id": 1, "method": "initialize", "params": {}}),
        )
        .unwrap();
        assert_eq!(init["id"], 1);
        assert!(init["result"].is_object());
        assert!(call(&mut server, &json!({"method": "initialized"})).is_none());

        let opened = call(
            &mut server,
            &json!({"method": "textDocument/didOpen", "params": {"textDocument": {
                "uri": uri, "languageId": "markdown", "version": 1, "text": "# Title\n"
            }}}),
        )
        .unwrap();
        assert_eq!(opened["method"], "textDocument/publishDiagnostics");
        let changed = call(
            &mut server,
            &json!({"method": "textDocument/didChange", "params": {
                "textDocument": {"uri": uri, "version": 2},
                "contentChanges": [{"text": "# Title\n\nBody.\n"}]
            }}),
        )
        .unwrap();
        assert_eq!(changed["method"], "textDocument/publishDiagnostics");

        let position =
            json!({"textDocument": {"uri": uri}, "position": {"line": 0, "character": 0}});
        let hover = call(
            &mut server,
            &json!({"id": 2, "method": "textDocument/hover", "params": position}),
        )
        .unwrap();
        assert_eq!(hover["id"], 2);
        let completion = call(
            &mut server,
            &json!({"id": 3, "method": "textDocument/completion", "params": position}),
        )
        .unwrap();
        assert!(completion["result"].is_array());
        let actions = call(
            &mut server,
            &json!({"id": 4, "method": "textDocument/codeAction", "params": {
                "textDocument": {"uri": uri},
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                "context": {"diagnostics": []}
            }}),
        )
        .unwrap();
        assert!(actions["result"].is_array());
        assert!(call(
            &mut server,
            &json!({"method": "textDocument/didClose", "params": {"textDocument": {"uri": uri}}}),
        )
        .is_none());

        let mut shutdown = false;
        let reply = handle(
            &mut server,
            &json!({"id": 5, "method": "shutdown"}),
            &mut shutdown,
        )
        .unwrap()
        .unwrap();
        assert!(shutdown);
        assert!(reply["result"].is_null());
    }

    #[test]
    fn unknown_methods_and_bad_params_are_reported() {
        let mut server = Server::new();
        let reply = call(
            &mut server,
            &json!({"id": 9, "method": "workspace/unknown"}),
        )
        .unwrap();
        assert_eq!(reply["error"]["code"], -32601);
        assert!(call(&mut server, &json!({"method": "$/cancelRequest"})).is_none());
        assert!(handle(
            &mut server,
            &json!({"method": "textDocument/didOpen", "params": {}}),
            &mut false
        )
        .is_err());
    }

    #[test]
    fn a_server_response_carries_the_id_it_answers() {
        let sent = notification(lsp::state::Outgoing::Response {
            id: json!(7),
            result: json!({"ok": true}),
        });
        assert_eq!(
            sent,
            json!({"jsonrpc": "2.0", "id": 7, "result": {"ok": true}})
        );
    }
}
