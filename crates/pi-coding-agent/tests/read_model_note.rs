use crate::shared_tool_context as tool_context;

use pi_ai::request::BoxFuture;
use pi_coding_agent::core::tools::read::{ReadOperations, ReadToolOptions, create_read_tool_definition};
use pi_js_compat::js_json::{JsString, JsValue, to_value};
use serde_json::json;
use std::{
    io,
    sync::{Arc, Mutex},
};

fn fixture_model(input: &[&str]) -> pi_ai::types::Model {
    serde_json::from_value(json!({
        "id":"fixture", "name":"Fixture", "api":"openai-responses", "provider":"fixture", "baseUrl":"https://invalid.example",
        "reasoning":false,"input":input,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":100,"maxTokens":10,
    }))
    .unwrap()
}

/// Reads a real PNG and switches the session model while the read is pending.
struct ModelSwitchingRead(Arc<Mutex<Option<pi_ai::types::Model>>>);
impl ReadOperations for ModelSwitchingRead {
    fn read_file<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        *self.0.lock().unwrap() = Some(fixture_model(&["text"]));
        Box::pin(async {
            Ok(vec![
                0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00,
                0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00,
                0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05,
                0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42,
                0x60, 0x82,
            ])
        })
    }
    fn access<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn detect_image_mime_type<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<Option<String>>> {
        Box::pin(async { Ok(Some("image/png".into())) })
    }
}

/// Frozen read.ts:577 consults `ctx.model` after the image is read and processed.
#[tokio::test]
async fn read_image_note_uses_the_model_selected_when_the_image_finishes_processing() {
    let cwd = tempfile::tempdir().unwrap();
    let cwd = JsString::from(cwd.path().to_str().unwrap());
    let model = Arc::new(Mutex::new(Some(fixture_model(&["text", "image"]))));
    let (_runner, context) = tool_context::TestContextBuilder::new(
        cwd.clone(),
        tool_context::in_memory_session(cwd.clone(), "image-note-switch"),
    )
    .model_handle(Arc::clone(&model))
    .build()
    .await;
    let definition = create_read_tool_definition(
        cwd.clone(),
        ReadToolOptions {
            auto_resize_images: Some(false),
            operations: Some(Arc::new(ModelSwitchingRead(model))),
        },
    );

    let result = (definition.execute)(
        "image-note".into(),
        JsValue::from(json!({"path":"image.png"})),
        None,
        None,
        Some(context),
    )
    .await
    .unwrap();

    assert_eq!(
        to_value(&result).unwrap().to_serde().unwrap()["details"],
        json!({"imageUnsupportedByModel":"fixture"})
    );
}
