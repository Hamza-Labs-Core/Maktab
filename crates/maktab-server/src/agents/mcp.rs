//! MCP over HTTP: JSON-RPC messages in the body of `POST /mcp`.
//!
//! Each request gets its whole answer at once. There is no stream to open and no session to
//! keep, so any server of the region can answer the next one.
use super::{
    admit, json_answer, not_allowed,
    operations::{AgentService, Caller, Surface},
    refusal, HttpAnswer,
};
use crate::http::{
    origin::{with_auth_security_headers, RegionalSite},
    Method, RequestHead, ResponseHead,
};
use maktab_protocol::agents::{
    agent_mcp_tools, mcp_initialize_result, AgentErrorCode, McpId, McpMethod, McpRequest,
    McpResponse, McpToolResult, JSONRPC_VERSION, MAX_MCP_BATCH, RPC_INVALID_REQUEST,
    RPC_METHOD_NOT_FOUND, RPC_PARSE_ERROR,
};
use serde::Deserialize;
use serde_json::{json, Value};

pub const MCP_PATH: &str = "/mcp";

type Response = McpResponse<Value>;

/// Answer `POST /mcp`.
pub fn handle_mcp(
    service: &AgentService,
    site: &RegionalSite,
    head: &RequestHead,
    body: &[u8],
) -> HttpAnswer {
    if head.path() != MCP_PATH {
        return refusal(&AgentErrorCode::NotFound.into());
    }
    if head.method != Method::Post {
        return not_allowed("POST");
    }
    let caller = match admit(service, site, head, body) {
        Ok(caller) => caller,
        Err(error) => {
            service.refused(Surface::Mcp, &error);
            return refusal(&error);
        }
    };
    match serde_json::from_slice(body) {
        Ok(Value::Array(batch)) if batch.is_empty() || batch.len() > MAX_MCP_BATCH => {
            let why = "a batch has 1 to 20 requests";
            json_answer(400, &Response::error(None, RPC_INVALID_REQUEST, why))
        }
        Ok(Value::Array(batch)) => {
            let answers = batch
                .into_iter()
                .filter_map(|one| answer(service, &caller, one));
            let answers: Vec<Response> = answers.collect();
            if answers.is_empty() {
                nothing()
            } else {
                json_answer(200, &answers)
            }
        }
        Ok(request) => match answer(service, &caller, request) {
            Some(answer) => json_answer(200, &answer),
            None => nothing(),
        },
        Err(_) => json_answer(
            400,
            &Response::error(None, RPC_PARSE_ERROR, "not valid JSON"),
        ),
    }
}

/// There were only notifications.
fn nothing() -> HttpAnswer {
    let head = with_auth_security_headers(ResponseHead::new(202));
    (head, Vec::new())
}

fn answer(service: &AgentService, caller: &Caller, request: Value) -> Option<Response> {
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
        Some(McpMethod::ToolsCall) => json!(tool(service, caller, request.params)),
        None => {
            let why = "there is no such method";
            return Some(Response::error(id, RPC_METHOD_NOT_FOUND, why));
        }
    };
    Some(Response::result(id, result))
}

fn tool(service: &AgentService, caller: &Caller, params: Option<Value>) -> McpToolResult {
    let mut params = params.unwrap_or_default();
    let arguments = match params.get_mut("arguments").map(Value::take) {
        None | Some(Value::Null) => json!({}),
        Some(arguments) => arguments,
    };
    let name = params.get("name").and_then(Value::as_str);
    let name = name.unwrap_or_default();
    let answer = service.request(Surface::Mcp, caller, name, arguments);
    let written = match &answer {
        Ok(reply) => serde_json::to_string(reply),
        Err(error) => serde_json::to_string(error),
    };
    match written {
        Ok(json) => McpToolResult::new(json, answer.is_err()),
        Err(_) => McpToolResult::new(AgentErrorCode::Internal.as_str().to_owned(), true),
    }
}
