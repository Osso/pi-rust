#[path = "../../pi-agent-core/tests/support/mod.rs"]
pub mod agent_support;
use crate::shared_extensions as extension_support;
use crate::shared_tool_context as tool_context;

use pi_coding_agent::core::extensions::types::{
    BoxFuture, ContextTool, ExtensionContext, ExtensionMode, ExtensionUiContext, ExtensionUiCustomFactory,
    ExtensionUiCustomOptions, ToolDefinition,
};
use pi_coding_agent::core::tools::{
    ask_questions::{AskQuestionsTool, create_ask_questions_tool_definition},
    tool_definition_wrapper::wrap_definition,
};
use pi_js_compat::{
    abort::AbortReason,
    callback_error::CallbackError,
    js_json as json,
    js_json::{JsString, JsValue},
    node_error::{NativeErrorClass, NativeNodeError},
};
use std::sync::Arc;

struct RejectingCustom(CallbackError);
impl ExtensionUiContext for RejectingCustom {
    fn custom<'a>(
        &'a self,
        _: ExtensionUiCustomFactory,
        _: Option<ExtensionUiCustomOptions>,
    ) -> BoxFuture<'a, Result<Option<JsValue>, CallbackError>> {
        let reason = self.0.clone();
        Box::pin(async move { Err(reason) })
    }
}
fn snapshot(error: CallbackError) -> JsValue {
    let value = error.thrown_value();
    let kind = if matches!(value, AbortReason::Error(_) | AbortReason::DomException(_)) {
        "error"
    } else {
        "value"
    };
    json!({"kind":kind,"value":value.value()})
}
fn fixture_rejection(input: &JsValue) -> CallbackError {
    let reason = if input["kind"] == json!("error") {
        AbortReason::Error(
            NativeNodeError::from_constructor(NativeErrorClass::TypeError, input["value"].as_string().unwrap().clone())
                .with_property("code", json!("E_CUSTOM")),
        )
    } else {
        AbortReason::Value(input["value"].clone())
    };
    CallbackError::from_rejection(reason)
}
async fn runtime_result(definition: ToolDefinition, context: Option<ExtensionContext>, params: JsValue) -> JsValue {
    let factory = context.map(|context| {
        Arc::new(move || context.clone()) as pi_coding_agent::core::tools::tool_definition_wrapper::ToolContextFactory
    });
    let tool = wrap_definition(definition, factory);
    let stream = pi_agent_core::agent::agent_loop(
        vec![agent_support::user("Ask").into()],
        pi_agent_core::agent::AgentContext {
            system_prompt: JsString::default(),
            messages: Vec::new(),
            tools: Some(vec![tool]),
        },
        pi_agent_core::agent::AgentLoopConfig::new(agent_support::model(), agent_support::identity_convert()),
        None,
        Some(agent_support::scripted_stream_fn(vec![
            agent_support::Script::message(agent_support::tool_use(vec![pi_ai::types::AssistantContent::ToolCall(
                agent_support::tool_call("call", "ask_questions", params),
            )])),
            agent_support::Script::message(agent_support::text_assistant("")),
        ])),
    );
    let (_, messages) = agent_support::collect_events(stream).await;
    let runtime = messages
        .unwrap()
        .into_iter()
        .filter_map(|message| match message {
            pi_agent_core::agent::AgentMessage::ToolResult(message) => Some(message.content),
            _ => None,
        })
        .collect::<Vec<_>>();
    json!(runtime)
}
async fn native_history(input: &JsValue) -> JsValue {
    let ui = Arc::new(RejectingCustom(fixture_rejection(input)));
    let context = tool_context::TestContextBuilder::new("/repo", extension_support::session_manager("/repo"))
        .mode(ExtensionMode::Tui)
        .ui(ui)
        .build()
        .await
        .1;
    let context = (input["missingContext"] != json!(true)).then_some(context);
    let params = json!({"blocking":true,"questions":[{"question":"Question"}]});
    let definition = create_ask_questions_tool_definition();
    let error = (definition.execute)("call".into(), params.clone(), None, None, context.clone())
        .await
        .unwrap_err();
    let direct = snapshot(error.into());
    let adapter = AskQuestionsTool::new()
        .execute("call".into(), params.clone(), None, None, context.clone(), None)
        .await
        .unwrap_err();
    let runtime = runtime_result(definition, context, params).await;
    json!({"direct":direct,"runtime":runtime,"adapterText":adapter.message})
}
#[tokio::test]
async fn custom_rejection_survives_factory_and_agent_loop() {
    let raw = JsString::from_utf16(vec![0xd800]);
    let missing = "Cannot read properties of undefined (reading 'hasUI')";
    let cases = [
        (json!({"kind":"value","value":raw}), raw.clone()),
        (json!({"kind":"error","value":raw}), raw.clone()),
        (json!({"kind":"value","value":null}), "null".into()),
        (json!({"kind":"value","value":false}), "false".into()),
        (json!({"kind":"value","value":42}), "42".into()),
        (
            json!({"kind":"value","value":{"message":raw}}),
            "[object Object]".into(),
        ),
        (
            json!({"kind":"value","value":raw,"missingContext":true}),
            missing.into(),
        ),
        (
            json!({"kind":"value","value":{"toString":null}}),
            "Cannot convert object to primitive value".into(),
        ),
    ];
    for (input, text) in cases {
        let actual = native_history(&input).await;
        let direct = &actual["direct"];
        if input["missingContext"] == json!(true) {
            assert_eq!(direct["kind"], json!("error"));
            assert_eq!(direct["value"]["name"], json!("TypeError"));
            assert_eq!(direct["value"]["message"], json!(missing));
        } else if input["kind"] == json!("error") {
            assert_eq!(direct["kind"], json!("error"));
            assert_eq!(direct["value"]["name"], json!("TypeError"));
            assert_eq!(direct["value"]["message"], json!(raw));
            assert_eq!(direct["value"]["code"], json!("E_CUSTOM"));
        } else {
            assert_eq!(*direct, json!({"kind":"value","value":input["value"]}));
        }
        assert_eq!(actual["adapterText"], json!(text), "{input:?}");
        assert_eq!(actual["runtime"], json!([[{"type":"text","text":text}]]), "{input:?}");
    }
}
