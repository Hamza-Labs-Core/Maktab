//! MCP over standard input and output: one JSON-RPC message on each line.
use crate::workspace::{Surface, Workspace};
use maktab_protocol::agents::{
    agent_mcp_tools, mcp_initialize_result, AgentErrorCode, McpId, McpMethod, McpRequest,
    McpResponse, McpToolResult, JSONRPC_VERSION, MAX_MCP_BATCH, RPC_INVALID_REQUEST,
    RPC_METHOD_NOT_FOUND, RPC_PARSE_ERROR,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{self, BufRead, Read, Write};

/// Longer messages are refused without reading them into memory.
const MAX_MESSAGE_BYTES: u64 = 16 * 1024 * 1024;

type Response = McpResponse<Value>;

/// Answer messages until the input ends.
pub fn serve(
    workspace: &Workspace,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut part = (&mut *input).take(MAX_MESSAGE_BYTES);
        if part.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let is_whole = line.ends_with(b"\n") || (line.len() as u64) < MAX_MESSAGE_BYTES;
        let answer = if !is_whole {
            input.skip_until(b'\n')?;
            text(&refused("the message is too long"))
        } else if line.trim_ascii().is_empty() {
            None
        } else {
            answer(workspace, &line)
        };
        if let Some(answer) = answer {
            output.write_all(answer.as_bytes())?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
}

/// Answer one message, or a batch. Notifications get no answer.
pub fn answer(workspace: &Workspace, message: &[u8]) -> Option<String> {
    match serde_json::from_slice(message) {
        Ok(Value::Array(batch)) if batch.is_empty() || batch.len() > MAX_MCP_BATCH => {
            text(&refused("a batch has 1 to 20 requests"))
        }
        Ok(Value::Array(batch)) => {
            let answers: Vec<Response> = batch
                .into_iter()
                .filter_map(|request| one(workspace, request))
                .collect();
            if answers.is_empty() {
                None
            } else {
                text(&answers)
            }
        }
        Ok(request) => one(workspace, request).and_then(|answer| text(&answer)),
        Err(_) => text(&Response::error(None, RPC_PARSE_ERROR, "not valid JSON")),
    }
}

fn refused(why: &'static str) -> Response {
    Response::error(None, RPC_INVALID_REQUEST, why)
}

fn text<T: Serialize>(answer: &T) -> Option<String> {
    serde_json::to_string(answer).ok()
}

fn one(workspace: &Workspace, request: Value) -> Option<Response> {
    let id = request.get("id").and_then(|id| McpId::deserialize(id).ok());
    let request = match serde_json::from_value::<McpRequest<Value>>(request) {
        Ok(request) if request.jsonrpc == JSONRPC_VERSION => request,
        _ => {
            let why = "the message is not a JSON-RPC 2.0 request";
            return Some(Response::error(id, RPC_INVALID_REQUEST, why));
        }
    };
    // Without an id it is a notification. Those have no answer, so they never start a tool.
    let id = Some(request.id?);
    let result = match McpMethod::from_name(&request.method) {
        Some(McpMethod::Initialize) => {
            let params = request.params.as_ref();
            let version = params.and_then(|p| p.get("protocolVersion")?.as_str());
            json!(mcp_initialize_result(version, env!("CARGO_PKG_VERSION")))
        }
        Some(McpMethod::Initialized | McpMethod::Ping) => json!({}),
        Some(McpMethod::ToolsList) => json!({ "tools": agent_mcp_tools() }),
        Some(McpMethod::ToolsCall) => json!(tool(workspace, request.params)),
        None => {
            let why = "there is no such method";
            return Some(Response::error(id, RPC_METHOD_NOT_FOUND, why));
        }
    };
    Some(Response::result(id, result))
}

fn tool(workspace: &Workspace, params: Option<Value>) -> McpToolResult {
    let mut params = params.unwrap_or_default();
    let arguments = match params.get_mut("arguments").map(Value::take) {
        None | Some(Value::Null) => json!({}),
        Some(arguments) => arguments,
    };
    let name = params.get("name").and_then(Value::as_str);
    let answer = workspace.request(Surface::Mcp, name.unwrap_or_default(), arguments);
    let written = match &answer {
        Ok(reply) => serde_json::to_string(reply),
        Err(error) => serde_json::to_string(error),
    };
    match written {
        Ok(json) => McpToolResult::new(json, answer.is_err()),
        Err(_) => McpToolResult::new(AgentErrorCode::Internal.as_str().to_owned(), true),
    }
}
