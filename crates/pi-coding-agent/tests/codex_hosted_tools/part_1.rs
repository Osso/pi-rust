use super::*;

#[test]
fn image_generation_payload_injection_matches_source() {
    assert_eq!(
        add_image_generation_tool_to_payload(&json!({
            "model": "gpt",
            "tools": [
                {"type": "function", "name": "image_gen"},
                {"type": "function", "name": "read"}
            ]
        })),
        Some(json!({
            "model": "gpt",
            "tools": [
                {"type": "function", "name": "read"},
                {"type": "image_generation", "output_format": "png"}
            ]
        }))
    );
    assert_eq!(
        add_image_generation_tool_to_payload(&json!({"tools": [{"type": "image_generation", "output_format": "png"}]})),
        None
    );
}

#[test]
fn identifies_hosted_models() {
    assert!(is_openai_hosted_image_generation_model(Some(&model_with(
        "openai-codex-responses",
        "openai-codex"
    ))));
    assert!(is_openai_hosted_image_generation_model(Some(&model_with(
        "openai-codex-responses",
        "openai-codex-gc"
    ))));
    assert!(!is_openai_hosted_image_generation_model(Some(&model_with(
        "openai-responses",
        "openai"
    ))));
}

/// A network-disabled session gets no hosted search in its provider payload.
#[tokio::test(start_paused = true)]
async fn image_generation_registers_tool_without_payload_handler() {
    let runtime = create_extension_runtime();
    let extension = load_image_gen(&runtime, ImageGenerationToolOptions::default()).await;
    let tool = extension
        .read()
        .tools
        .get("image_gen")
        .expect("image_gen tool")
        .definition
        .clone();
    assert_eq!(tool.name, "image_gen");
    assert_eq!(tool.label, "Image Generation");
    assert_eq!(tool.approval_required, Some(true));
    assert_eq!(
        pi_js_compat::js_json::JsValue::from(tool.parameters),
        json!({
            "type": "object",
            "required": ["prompt"],
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "Detailed description of the image to generate."
                }
            }
        })
    );
    assert!(extension.read().handlers.before_provider_request.is_empty());
}
