use crate::shared_oracle as oracle;
use crate::shared_tool_context as tool_context;

use pi_ai::request::BoxFuture;
use pi_coding_agent::core::tools::read::{ReadOperations, ReadToolOptions, create_read_tool_definition};
use pi_js_compat::js_json::{JsString, JsValue, to_value};
use serde_json::{Value, json};
use std::{
    io,
    sync::{Arc, Mutex},
};

struct ImageOperations(String);
impl ReadOperations for ImageOperations {
    fn read_file<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(async { Ok(b"not-an-image".to_vec()) })
    }
    fn access<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn detect_image_mime_type<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<Option<String>>> {
        Box::pin(async { Ok(Some(self.0.clone())) })
    }
}

#[tokio::test]
async fn read_image_notes_use_the_live_optional_context_model() {
    let cwd = tempfile::tempdir().unwrap();
    let cwd = JsString::from(cwd.path().to_str().unwrap());
    let cases: Vec<Value> = ["image/png", "image/tiff"]
        .into_iter()
        .flat_map(|mime| {
            [
                json!({"mime":mime}),
                json!({"mime":mime,"input":["text"]}),
                json!({"mime":mime,"input":["image"]}),
                json!({"mime":mime,"input":["text","image"]}),
            ]
        })
        .collect();
    let mut oracle = oracle::TsOracle::spawn(
        "read-model-note-oracle.ts",
        "packages/coding-agent/src/core/tools/read.ts",
    );
    let expected: Value = oracle.request(&json!({"id":81,"cwd":cwd.to_utf8().unwrap(),"cases":cases}));
    assert_eq!(expected["ok"], json!(true), "{expected}");
    let mut mismatches = Vec::new();
    for (case, expected) in cases.iter().zip(expected["output"].as_array().unwrap()) {
        let context = if let Some(input) = case.get("input") {
            let model: pi_ai::types::Model = serde_json::from_value(json!({
                "id":"fixture", "name":"Fixture", "api":"openai-responses", "provider":"fixture", "baseUrl":"https://invalid.example",
                "reasoning":false,"input":input,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":100,"maxTokens":10,
            })).unwrap();
            let (_, context) = tool_context::TestContextBuilder::new(
                cwd.clone(),
                tool_context::in_memory_session(cwd.clone(), "image-note"),
            )
            .model(model)
            .build()
            .await;
            Some(context)
        } else {
            None
        };
        let definition = create_read_tool_definition(
            cwd.clone(),
            ReadToolOptions {
                auto_resize_images: Some(false),
                operations: Some(Arc::new(ImageOperations(case["mime"].as_str().unwrap().into()))),
            },
        );
        let result = (definition.execute)(
            "image-note".into(),
            JsValue::from(json!({"path":"image"})),
            None,
            None,
            context,
        )
        .await
        .unwrap();
        let actual = to_value(&result).unwrap().to_serde().unwrap();
        if actual != *expected {
            mismatches.push(format!("{case}: {actual} != {expected}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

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
