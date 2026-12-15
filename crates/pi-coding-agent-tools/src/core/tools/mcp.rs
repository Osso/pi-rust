//! MCP Streamable HTTP client (protocol revision 2026-07-28, stateless): lists a server's tools
//! and turns each one into a `mcp__<server>__<tool>` tool definition with its own input schema.

use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use pi_agent_core::agent::AgentToolResult;
use pi_ai::request::{Fetch, HttpRequest, read_body_text};
use pi_ai::types::{ImageContent, TextContent, TextOrImageContent};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::JsValue;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::core::extensions::types::{HandlerError, ToolDefinition};

const PROTOCOL_VERSION: &str = "2026-07-28";
/// Provider tool-name constraint shared by the Anthropic and OpenAI APIs.
static MODEL_TOOL_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9_-]{1,64}$").expect("valid regex"));

/// Registrable tools plus one reason per remote tool that was left out.
pub struct Discovery {
    pub tools: Vec<ToolDefinition>,
    pub skipped: Vec<String>,
}

/// Lists every tool of the MCP server at `endpoint`, following `nextCursor` pagination.
pub async fn discover_tools(
    server: &str,
    endpoint: &str,
    token: &str,
    fetch: Arc<dyn Fetch>,
) -> Result<Discovery, String> {
    let connection = Arc::new(Connection {
        server: server.to_owned(),
        endpoint: endpoint.to_owned(),
        token: token.to_owned(),
        fetch,
        next_id: AtomicU64::new(1),
    });
    let mut discovery = Discovery {
        tools: Vec::new(),
        skipped: Vec::new(),
    };
    let mut cursor: Option<String> = None;
    loop {
        let mut params = Map::new();
        if let Some(cursor) = cursor.take() {
            params.insert("cursor".to_owned(), Value::String(cursor));
        }
        let page = connection.send("tools/list", None, params, None).await?;
        for tool in page["tools"].as_array().into_iter().flatten() {
            match create_tool_definition(&connection, tool) {
                Ok(definition) => discovery.tools.push(definition),
                Err(reason) => discovery.skipped.push(reason),
            }
        }
        match page["nextCursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => return Ok(discovery),
        }
    }
}

struct Connection {
    server: String,
    endpoint: String,
    token: String,
    fetch: Arc<dyn Fetch>,
    next_id: AtomicU64,
}

impl Connection {
    /// Sends one JSON-RPC request and returns its `result`. Errors never contain the token or
    /// raw response bodies.
    async fn send(
        &self,
        method: &str,
        name: Option<&str>,
        mut params: Map<String, Value>,
        signal: Option<AbortSignal>,
    ) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        params.insert("_meta".to_owned(), request_meta());
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let request = HttpRequest {
            method: "POST".to_owned(),
            url: self.endpoint.clone(),
            headers: self.request_headers(method, name),
            body: Some(body.to_string().into_bytes()),
        };
        let context = format!("MCP server {} {method}", self.server);
        let response = self
            .fetch
            .fetch(request, signal)
            .await
            .map_err(|error| format!("{context} failed: {error}"))?;
        let status = response.status;
        let content_type = header(&response.headers, "content-type").unwrap_or_default();
        let text = read_body_text(response.body)
            .await
            .map_err(|error| format!("{context} failed reading the response: {error}"))?;
        let message = find_response_message(&content_type, &text, id);
        if !(200..300).contains(&status) {
            let detail = message.as_ref().map(format_rpc_error).unwrap_or_default();
            return Err(format!("{context} failed: HTTP {status}{detail}"));
        }
        let message = message.ok_or_else(|| format!("{context} failed: no JSON-RPC response with id {id}"))?;
        if message.get("error").is_some() {
            return Err(format!("{context} failed{}", format_rpc_error(&message)));
        }
        let result = message.get("result").cloned().unwrap_or(Value::Null);
        if result["resultType"] == "input_required" {
            return Err(format!(
                "{context} failed: the server requires interactive input, which Pi does not support"
            ));
        }
        Ok(result)
    }

    fn request_headers(&self, method: &str, name: Option<&str>) -> Vec<(String, String)> {
        let mut headers = vec![
            ("content-type".to_owned(), "application/json".to_owned()),
            ("accept".to_owned(), "application/json, text/event-stream".to_owned()),
            ("authorization".to_owned(), format!("Bearer {}", self.token)),
            ("mcp-protocol-version".to_owned(), PROTOCOL_VERSION.to_owned()),
            ("mcp-method".to_owned(), method.to_owned()),
        ];
        // Registered names match MODEL_TOOL_NAME, so they are header-safe without Base64 encoding.
        if let Some(name) = name {
            headers.push(("mcp-name".to_owned(), name.to_owned()));
        }
        headers
    }
}

fn request_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": PROTOCOL_VERSION,
        "io.modelcontextprotocol/clientInfo": {"name": "pi", "version": env!("CARGO_PKG_VERSION")},
        "io.modelcontextprotocol/clientCapabilities": {},
    })
}

fn header(headers: &[(String, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.clone())
}

/// The JSON-RPC response for `id`, from a JSON body or an SSE stream of messages.
fn find_response_message(content_type: &str, text: &str, id: u64) -> Option<Value> {
    if !content_type.starts_with("text/event-stream") {
        return serde_json::from_str(text).ok();
    }
    read_sse_data(text)
        .iter()
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .find(|message| message["id"] == id)
}

/// The `data` payload of each SSE event, with multi-line data joined by `\n`.
fn read_sse_data(text: &str) -> Vec<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    normalized
        .split("\n\n")
        .filter_map(|event| {
            let lines: Vec<&str> = event
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(|data| data.strip_prefix(' ').unwrap_or(data))
                .collect();
            (!lines.is_empty()).then(|| lines.join("\n"))
        })
        .collect()
}

fn format_rpc_error(message: &Value) -> String {
    let error = &message["error"];
    if !error.is_object() {
        return String::new();
    }
    let mut detail = format!(
        ": JSON-RPC {} {}",
        error["code"],
        error["message"].as_str().unwrap_or_default()
    );
    if let Some(supported) = error["data"]["supported"].as_array() {
        detail.push_str(&format!(" (server supports {})", Value::Array(supported.clone())));
    }
    detail
}

fn create_tool_definition(connection: &Arc<Connection>, tool: &Value) -> Result<ToolDefinition, String> {
    let remote_name = tool["name"].as_str().unwrap_or_default().to_owned();
    let name = format!("mcp__{}__{remote_name}", connection.server);
    if !MODEL_TOOL_NAME.is_match(&name) {
        return Err(format!("{remote_name:?}: {name} is not a valid model tool name"));
    }
    let schema = tool
        .get("inputSchema")
        .cloned()
        .unwrap_or_else(|| json!({"type": "object"}));
    if contains_mcp_header_annotation(&schema) {
        return Err(format!("{remote_name}: x-mcp-header parameters are not supported"));
    }
    let description = tool["description"].as_str().unwrap_or_default();
    Ok(ToolDefinition {
        name,
        label: remote_name.as_str().into(),
        description: description.into(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: None,
        approval_kind: None,
        parameters: schema,
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: create_execute(Arc::clone(connection), remote_name),
        render_call: None,
        render_result: None,
    })
}

fn contains_mcp_header_annotation(schema: &Value) -> bool {
    match schema {
        Value::Object(object) => {
            object.contains_key("x-mcp-header") || object.values().any(contains_mcp_header_annotation)
        }
        Value::Array(items) => items.iter().any(contains_mcp_header_annotation),
        _ => false,
    }
}

fn create_execute(connection: Arc<Connection>, remote_name: String) -> crate::core::extensions::types::ToolExecute {
    Arc::new(move |_call_id, params: JsValue, signal, _on_update, _ctx| {
        let connection = Arc::clone(&connection);
        let remote_name = remote_name.clone();
        Box::pin(async move {
            let arguments = params
                .to_serde()
                .map_err(|error| HandlerError::new(error.to_string()))?;
            let mut call = Map::new();
            call.insert("name".to_owned(), Value::String(remote_name.clone()));
            call.insert("arguments".to_owned(), arguments);
            let result = connection
                .send("tools/call", Some(&remote_name), call, signal)
                .await
                .map_err(HandlerError::new)?;
            Ok(convert_call_result(&result))
        })
    })
}

fn convert_call_result(result: &Value) -> AgentToolResult {
    let structured = result.get("structuredContent").filter(|value| !value.is_null());
    let mut content: Vec<TextOrImageContent> = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .map(convert_content_block)
        .collect();
    if content.is_empty()
        && let Some(structured) = structured
    {
        content.push(TextOrImageContent::Text(TextContent::new(structured.to_string())));
    }
    AgentToolResult {
        content,
        details: structured.map(JsValue::from),
        is_error: (result["isError"] == true).then_some(true),
        terminate: None,
    }
}

fn convert_content_block(block: &Value) -> TextOrImageContent {
    match (block["type"].as_str(), block["text"].as_str()) {
        (Some("text"), Some(text)) => TextOrImageContent::Text(TextContent::new(text)),
        (Some("image"), _) => TextOrImageContent::Image(ImageContent::new(
            block["data"].as_str().unwrap_or_default(),
            block["mimeType"].as_str().unwrap_or_default(),
        )),
        _ => TextOrImageContent::Text(TextContent::new(block.to_string())),
    }
}

#[cfg(test)]
mod tests;
