use super::*;
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use pi_js_compat::js_json::JsValue;
use std::convert::Infallible;
use std::time::Duration;
use tokio::net::TcpListener;

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

async fn serve_image_request(listener: TcpListener, expected: serde_json::Value, status: u16, body: String) {
    let (socket, _) = listener.accept().await.unwrap();
    let service = service_fn(|request: Request<Incoming>| async {
        assert_eq!(request.method(), "POST");
        assert_eq!(request.uri(), "/custom/v1/images/generations");
        assert_eq!(request.headers()["authorization"], "Bearer proxy-key");
        assert_eq!(request.headers().get_all("authorization").iter().count(), 1);
        assert_eq!(request.headers()["x-route"], "pool");
        assert_eq!(request.headers()["content-type"], "application/json");
        let bytes = request.into_body().collect().await.unwrap().to_bytes();
        let payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(payload, expected);
        Ok::<_, Infallible>(
            Response::builder()
                .status(status)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from(body.clone())))
                .unwrap(),
        )
    });
    http1::Builder::new()
        .keep_alive(false)
        .serve_connection(TokioIo::new(socket), service)
        .await
        .unwrap();
}

async fn generate(
    output: &std::path::Path,
    status: u16,
    body: serde_json::Value,
) -> Result<pi_agent_core::AgentToolResult, JsString> {
    generate_from_session_api(output, "openai-completions", "/custom/v1/", status, body).await
}

fn default_request() -> serde_json::Value {
    serde_json::json!({
        "model": "gpt-image-2.6-sunburst", "prompt": "Blue sail", "size": "auto", "quality": "medium",
        "output_format": "png"
    })
}

async fn generate_from_session_api(
    output: &std::path::Path,
    session_api: &str,
    session_base_path: &str,
    status: u16,
    body: serde_json::Value,
) -> Result<pi_agent_core::AgentToolResult, JsString> {
    let session = model_with(session_api, "proxy");
    let call = json!({"prompt":"  Blue sail  "});
    generate_with_call(
        output,
        (session, session_base_path),
        call,
        default_request(),
        (status, body),
    )
    .await
}

async fn generate_with_call(
    output: &std::path::Path,
    (mut model, session_base_path): (pi_ai::types::Model, &str),
    arguments: JsValue,
    expected: serde_json::Value,
    (status, body): (u16, serde_json::Value),
) -> Result<pi_agent_core::AgentToolResult, JsString> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    model.base_url = format!("{origin}{session_base_path}").into();
    let mut openai_model = model_with("openai-completions", "proxy");
    openai_model.id = "openai-route".to_owned();
    openai_model.base_url = format!("{origin}/custom/v1/").into();
    let server = tokio::spawn(serve_image_request(listener, expected, status, body.to_string()));
    let runtime = create_extension_runtime();
    let extension = load_image_gen(&runtime, ImageGenerationToolOptions::default()).await;
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap();
    registry
        .register_provider(
            "proxy",
            ProviderConfigInput {
                api_key: Some("proxy-key".into()),
                base_url: Some(origin.into()),
                models: Some(vec![model.clone().into(), openai_model.into()]),
                auth_header: Some(true),
                headers: Some([("X-Route".to_owned(), "pool".into())].into()),
                ..Default::default()
            },
        )
        .unwrap();
    let mut options = HarnessOptions::new(output.to_str().unwrap());
    options.model_registry = Some(Arc::new(registry));
    options.model = Some(model);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let tool = extension.read().tools.get("image_gen").unwrap().definition.clone();
    let call = (tool.execute)("proxy".to_owned(), arguments, None, None, Some(harness.context()));
    let (result, served) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(call, server) })
        .await
        .unwrap();
    served.unwrap();
    result.map_err(|error| error.message)
}

#[tokio::test]
async fn image_generation_posts_to_proxy_and_saves_png() {
    let output = tempfile::tempdir().unwrap();
    let body = serde_json::json!({
        "model":"gpt-image-2.6-sunburst","size":"1024x1024","quality":"medium",
        "data":[{"b64_json":PNG,"encrypted_edit_state":"secret-state","generation_id":"gen-1"}],
        "usage":{"input_tokens":9,"output_tokens":1056}
    });
    let result = generate(output.path(), 200, body).await.unwrap();
    let text = text_of(&result).to_utf8().unwrap();
    let (path, model) = text.split_once('\n').unwrap();
    assert_eq!(model, "Model: gpt-image-2.6-sunburst");
    assert_eq!(
        result.details,
        Some(json!({"size":"1024x1024","quality":"medium","usage":{"input_tokens":9,"output_tokens":1056}}))
    );
    let path = std::path::Path::new(path.strip_prefix("Generated image: ").unwrap());
    assert_eq!(path.parent(), Some(output.path()));
    assert_eq!(
        std::fs::read(path).unwrap(),
        pi_js_compat::base64::buffer_from_base64(PNG)
    );
    assert_eq!(
        result.content[1],
        TextOrImageContent::Image(ImageContent::new(PNG, "image/png"))
    );
}

#[tokio::test]
async fn image_generation_from_a_claude_proxy_model_uses_the_openai_base_url() {
    let output = tempfile::tempdir().unwrap();
    let body = serde_json::json!({"data":[{"b64_json":PNG}]});
    let result = generate_from_session_api(output.path(), "anthropic-messages", "", 200, body)
        .await
        .unwrap();
    assert!(text_of(&result).to_utf8().unwrap().ends_with("\nModel: not reported"));
    assert_eq!(
        result.content[1],
        TextOrImageContent::Image(ImageContent::new(PNG, "image/png"))
    );
}

#[tokio::test]
async fn image_generation_reports_proxy_quota_and_missing_image_without_saving() {
    let output = tempfile::tempdir().unwrap();
    let body = serde_json::json!({"error":{"message":"Image pool exhausted","code":"insufficient_quota"}});
    let error = generate(output.path(), 429, body).await.unwrap_err().to_utf8().unwrap();
    assert!(
        error.contains("429") && error.contains("Image pool exhausted"),
        "{error}"
    );
    let subscription = serde_json::json!({"model":"gpt-image-2-codex","data":[{"b64_json":PNG}]});
    assert_eq!(
        generate(output.path(), 200, subscription).await.unwrap_err(),
        "Proxy image generation used gpt-image-2-codex instead of gpt-image-2.6-sunburst; the image was not saved"
    );
    let without_image = serde_json::json!({"data":[{"generation_id":"gen-1","url":"https://example.test/x"}]});
    let missing = generate(output.path(), 200, without_image).await.unwrap_err();
    assert_eq!(
        missing,
        "OpenAI hosted image generation returned no image: the reply item has no b64_json (keys: generation_id, url)"
    );
    assert_eq!(std::fs::read_dir(output.path()).unwrap().count(), 0);
}

const JPEG: &str = "/9j/4AAQSkZJRgABAQ==";

async fn generate_with_nano_banana(
    output: &std::path::Path,
    status: u16,
    body: serde_json::Value,
) -> Result<pi_agent_core::AgentToolResult, JsString> {
    let codex_session = model_with("openai-codex-responses", "openai-codex");
    let expected = serde_json::json!({
        "model": "openrouter-gmail/google/gemini-nano-banana-3", "prompt": "Blue sail",
        "resolution": "2K", "aspect_ratio": "3:2"
    });
    let arguments = json!({"prompt":"Blue sail","model":"nano-banana-3"});
    generate_with_call(output, (codex_session, ""), arguments, expected, (status, body)).await
}

#[tokio::test]
async fn nano_banana_uses_the_proxy_and_saves_the_format_of_the_reply() {
    let output = tempfile::tempdir().unwrap();
    let body = serde_json::json!({"data":[{"b64_json":JPEG}],"usage":{"total_tokens":1700,"cost":0.0669}});
    let result = generate_with_nano_banana(output.path(), 200, body).await.unwrap();
    let text = text_of(&result).to_utf8().unwrap();
    let (path, model) = text.split_once('\n').unwrap();
    assert!(path.ends_with(".jpg"), "{path}");
    assert_eq!(
        model,
        "Model: openrouter-gmail/google/gemini-nano-banana-3 (requested; the reply names no model)"
    );
    assert_eq!(result.details.unwrap()["usage"]["cost"], json!(0.0669));
    assert_eq!(
        result.content[1],
        TextOrImageContent::Image(ImageContent::new(JPEG, "image/jpeg"))
    );
}

/// The server accepts one connection: a second request would fail the call with another error.
#[tokio::test]
async fn nano_banana_reports_the_upstream_error_and_saves_nothing() {
    let output = tempfile::tempdir().unwrap();
    let body = serde_json::json!({"error":{"code":402,"message":"Insufficient credits"}});
    let error = generate_with_nano_banana(output.path(), 402, body).await.unwrap_err();
    let error = error.to_utf8().unwrap();
    assert!(
        error.contains("402") && error.contains("Insufficient credits"),
        "{error}"
    );
    let unknown = serde_json::json!({"data":[{"b64_json":"AAAA"}]});
    assert_eq!(
        generate_with_nano_banana(output.path(), 200, unknown)
            .await
            .unwrap_err(),
        "Proxy image generation returned data that is not a PNG, JPEG, GIF or WebP picture"
    );
    assert_eq!(std::fs::read_dir(output.path()).unwrap().count(), 0);
}
