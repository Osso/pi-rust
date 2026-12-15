use super::discover_tools;
use pi_ai::request::{BoxFuture, CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse};
use pi_ai::types::TextOrImageContent;
use pi_js_compat::abort::AbortSignal;
use serde_json::{Value, json};
use std::sync::Arc;

const ENDPOINT: &str = "https://gateway.invalid/mcp/";
const TOKEN: &str = "synthetic-pat";

struct Body(std::vec::IntoIter<Vec<u8>>);

impl HttpBody for Body {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        Box::pin(async { self.0.next().map(Ok) })
    }
}

fn reply(status: u16, mime: &str, body: String) -> HttpResponse {
    let chunks: Vec<_> = body.as_bytes().chunks(7).map(<[u8]>::to_vec).collect();
    HttpResponse {
        status,
        status_text: String::new(),
        headers: vec![("content-type".into(), mime.into())],
        body: Box::new(Body(chunks.into_iter())),
    }
}

fn schema() -> Value {
    json!({"type":"object","properties":{"run":{"type":"integer","description":"Run number"}},"required":["run"]})
}

struct Gateway {
    version: &'static str,
}

impl Fetch for Gateway {
    fn fetch(
        &self,
        request: HttpRequest,
        _: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        Box::pin(async move {
            assert_eq!(request.method, "POST");
            assert_eq!(request.url, ENDPOINT);
            let headers: std::collections::HashMap<_, _> = request
                .headers
                .into_iter()
                .map(|(name, value)| (name.to_ascii_lowercase(), value))
                .collect();
            if headers["authorization"] != format!("Bearer {TOKEN}") {
                return Ok(reply(401, "text/plain", headers["authorization"].clone()));
            }
            assert!(headers["accept"].contains("application/json"));
            assert!(headers["accept"].contains("text/event-stream"));
            let message: Value = serde_json::from_slice(&request.body.unwrap()).unwrap();
            assert_eq!(message["jsonrpc"], "2.0");
            assert!(!message["id"].is_null());
            assert_eq!(message["method"], headers["mcp-method"]);
            if message["method"] == "tools/call" {
                assert_eq!(message["params"]["name"], headers["mcp-name"]);
            }
            let meta = &message["params"]["_meta"];
            assert_eq!(meta["io.modelcontextprotocol/clientCapabilities"], json!({}));
            assert_eq!(meta["io.modelcontextprotocol/protocolVersion"], "2026-07-28");
            assert_eq!(headers["mcp-protocol-version"], "2026-07-28");
            if headers["mcp-protocol-version"] != self.version {
                let error = json!({"code":-32022,"message":"Unsupported protocol version",
                    "data":{"supported":[self.version],"requested":"2026-07-28"}});
                let response = json!({"jsonrpc":"2.0","id":message["id"],"error":error});
                return Ok(reply(400, "application/json", response.to_string()));
            }
            Ok(handle_message(&message))
        })
    }
}

fn json_reply(message: &Value, result: Value) -> HttpResponse {
    let response = json!({"jsonrpc":"2.0", "id":message["id"], "result": result});
    reply(200, "application/json", response.to_string())
}

fn handle_message(message: &Value) -> HttpResponse {
    match message["method"].as_str().unwrap() {
        "tools/list" if message["params"]["cursor"].is_null() => json_reply(
            message,
            json!({
                "tools":[
                    {"name":"af_list_runs","description":"List runs","inputSchema":{"type":"object"}},
                    {"name":"af.dotted","inputSchema":{"type":"object"}},
                    {"name":"af_region","inputSchema":{"type":"object","properties":{"region":{"type":"string","x-mcp-header":"Region"}}}}
                ],"nextCursor":"next"
            }),
        ),
        "tools/list" => {
            assert_eq!(message["params"]["cursor"], "next");
            json_reply(
                message,
                json!({"tools":[{"name":"af_get_run","description":"Lookup run","inputSchema":schema()}]}),
            )
        }
        "tools/call" if message["params"]["name"] == "af_list_runs" => json_reply(
            message,
            json!({"content":[{"type":"text","text":"denied"}],"isError":true}),
        ),
        "tools/call" => {
            assert_eq!(message["params"]["name"], "af_get_run");
            assert_eq!(message["params"]["arguments"], json!({"run":17}));
            let result = json!({"content":[{"type":"text","text":"Run 17"}],"structuredContent":{"run":17}});
            let event = json!({"jsonrpc":"2.0", "id":message["id"], "result":result});
            reply(
                200,
                "text/event-stream; charset=utf-8",
                format!(": ping\r\n\r\nevent: message\r\ndata: {event}\r\n\r\n"),
            )
        }
        method => panic!("unexpected method {method}"),
    }
}

#[tokio::test]
async fn discovers_individual_schemas_and_calls_remote_name_with_per_request_version() {
    let gateway = Arc::new(Gateway { version: "2026-07-28" });
    let discovery = discover_tools("atlas", ENDPOINT, TOKEN, gateway).await.unwrap();
    let names: Vec<_> = discovery.tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names, ["mcp__atlas__af_list_runs", "mcp__atlas__af_get_run"]);
    assert_eq!(discovery.skipped.len(), 2);
    assert!(discovery.skipped[0].contains("af.dotted"));
    assert!(discovery.skipped[1].contains("af_region"));
    let lookup = &discovery.tools[1];
    assert_eq!(lookup.parameters, schema());
    assert_eq!(lookup.description.to_utf8().unwrap(), "Lookup run");
    let result = (lookup.execute)("call".into(), json!({"run":17}).into(), None, None, None)
        .await
        .unwrap();
    let [TextOrImageContent::Text(text)] = result.content.as_slice() else {
        panic!("expected text result")
    };
    assert_eq!(text.text.to_utf8().unwrap(), "Run 17");
    assert_eq!(result.details, Some(json!({"run":17}).into()));
    assert_eq!(result.is_error, None);
}

#[tokio::test]
async fn marks_tool_level_errors() {
    let gateway = Arc::new(Gateway { version: "2026-07-28" });
    let discovery = discover_tools("atlas", ENDPOINT, TOKEN, gateway).await.unwrap();
    let list = &discovery.tools[0];
    let result = (list.execute)("call".into(), json!({}).into(), None, None, None)
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true));
}

#[tokio::test]
async fn rejects_unsupported_version_and_does_not_echo_failed_authentication() {
    let gateway = Arc::new(Gateway { version: "2025-11-25" });
    let error = discover_tools("atlas", ENDPOINT, TOKEN, gateway.clone())
        .await
        .err()
        .unwrap();
    assert!(error.contains("-32022"), "{error}");
    assert!(error.contains("2025-11-25"), "{error}");
    let error = discover_tools("atlas", ENDPOINT, "invalid-pat", gateway)
        .await
        .err()
        .unwrap();
    assert!(error.contains("401"), "{error}");
    assert!(!error.contains("invalid-pat"), "{error}");
}
