//! Differential tests for the bundled `loop`, `codex-fast`, and `effort`
//! extensions against the pinned TypeScript modules.

use crate::shared_bundled as bundled;
use pi_js_compat::js_json::JsString;

use std::sync::Arc;

use bundled::{Harness, HarnessOptions, test_model};
use pi_coding_agent::core::extensions::types::{ExtensionEvent, SessionStartEvent, SessionStartReason};
use pi_coding_agent::core::extensions::{create_extension_runtime, load_extension_from_factory};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsValue as Value;

fn fast_model(case: &Value) -> Option<pi_ai::types::Model> {
    let model = case.get("model")?;
    if model.is_null() {
        return None;
    }
    let mut test_model = test_model(model.get("reasoning").and_then(Value::as_bool).unwrap_or(true));
    test_model.id = model
        .get("modelId")
        .and_then(Value::as_string)
        .map(|tag| tag.to_utf8().expect("scalar model tag"))
        .unwrap_or_else(|| "test-model".to_owned());
    test_model.provider = model
        .get("provider")
        .and_then(Value::as_string)
        .map(|tag| tag.to_utf8().expect("scalar model tag"))
        .unwrap_or_else(|| "openai-codex".to_owned());
    test_model.api = model
        .get("api")
        .and_then(Value::as_string)
        .map(|tag| tag.to_utf8().expect("scalar model tag"))
        .unwrap_or_else(|| "openai-codex-responses".to_owned());
    Some(test_model)
}

#[tokio::test]
async fn codex_fast_status_reads_current_authority_and_display_override() {
    use pi_coding_agent::bundled_extensions::codex_fast::{
        CodexFastOptions, FastModeAuthority, FastServiceTier, codex_fast_extension,
    };
    use pi_coding_agent::core::footer_data_provider::FooterSessionOverride;

    let runtime = create_extension_runtime();
    let authority = FastModeAuthority::new();
    let shared = authority.clone();
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let result = codex_fast_extension(
                pi,
                &CodexFastOptions {
                    authority: shared.clone(),
                },
            );
            Box::pin(async move { result })
        }),
        &"/repo".into(),
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"<first-party:codex-fast>".into(),
    )
    .await
    .expect("extension");
    let mut options = HarnessOptions::new("/repo");
    options.model = fast_model(&json!({"model": {}}));
    let harness = Harness::new(vec![extension], runtime, options).await;
    let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
        reason: SessionStartReason::Resume,
        previous_session_file: None,
    });
    harness.runner.emit(&mut event).await;
    let status = harness
        .ui
        .status_values
        .lock()
        .unwrap()
        .get(&JsString::from("codex-fast"))
        .cloned()
        .flatten()
        .expect("status callback remains registered when off");
    assert_eq!(status.evaluate(None).expect("off"), None);
    authority.set_service_tier(Some(FastServiceTier::Ultrafast));
    assert_eq!(
        status.evaluate(None).expect("live authority"),
        Some("fast ultra".into())
    );
    let mut view = FooterSessionOverride {
        cwd: "/repo".into(),
        session_manager: None,
        model: fast_model(&json!({"model": {"provider": "anthropic"}})),
        thinking_level: "off".into(),
        context_usage: None,
    };
    assert_eq!(status.evaluate(Some(view.clone())).expect("unsupported display"), None);
    view.model = fast_model(&json!({"model": {"provider": "openai-codex-team"}}));
    assert_eq!(
        status.evaluate(Some(view.clone())).expect("team display"),
        Some("fast ultra".into())
    );
    view.model = None;
    assert_eq!(status.evaluate(Some(view)).expect("missing display model"), None);
    authority.set_service_tier(None);
    assert_eq!(status.evaluate(None).expect("cleared authority"), None);
}
