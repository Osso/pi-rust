//! A tool can finish after teardown invalidates its session's extension runner.

use super::*;
use std::sync::Mutex;

use pi_ai::providers::faux::faux_tool_call;
use pi_ai::request::BoxFuture;
use pi_ai::types::{StopReason, TextContent, TextOrImageContent};
use pi_coding_agent::core::event_bus::EventBusController;
use pi_coding_agent::core::extensions::types::{
    ExtensionContext, ExtensionError, HandlerError, LoadExtensionsResult, ToolDefinition, ToolResultEvent,
    ToolResultEventResult,
};
use pi_coding_agent::core::extensions::{ExtensionFactory, create_extension_runtime, load_extension_from_factory};

type SessionHolder = Arc<Mutex<Option<AgentSession>>>;
type HookCalls = Arc<Mutex<Vec<String>>>;

fn dispose_session(holder: &SessionHolder) {
    let session = holder.lock().unwrap().take().expect("session to dispose");
    session.dispose();
}

fn dispose_tool(holder: SessionHolder) -> ToolDefinition {
    let mut tool = pi_coding_agent::core::tools::ask_questions::create_ask_questions_tool_definition();
    tool.name = "dispose_session".into();
    tool.parameters = serde_json::json!({"type":"object","properties":{}});
    tool.execute = Arc::new(move |id, _, _, _, _| {
        let holder = holder.clone();
        Box::pin(async move {
            if id == "dispose-call" {
                dispose_session(&holder);
            }
            Ok(pi_agent_core::AgentToolResult {
                content: vec![TextOrImageContent::Text(TextContent::new("tool finished"))],
                details: None,
                is_error: None,
                terminate: None,
            })
        })
    });
    tool
}

async fn session_reading_extension(holder: SessionHolder, hook_calls: HookCalls) -> LoadExtensionsResult {
    let runtime = create_extension_runtime();
    let factory: ExtensionFactory = Arc::new(move |api| {
        let holder = holder.clone();
        let hook_calls = hook_calls.clone();
        let registered = api
            .on_tool_result(
                move |event: ToolResultEvent,
                      ctx: ExtensionContext|
                      -> BoxFuture<'static, Result<Option<ToolResultEventResult>, HandlerError>> {
                    let holder = holder.clone();
                    let hook_calls = hook_calls.clone();
                    Box::pin(async move {
                        hook_calls.lock().unwrap().push(event.tool_call_id.clone());
                        if event.tool_call_id == "dispose-in-hook" {
                            dispose_session(&holder);
                        }
                        // The bundled goal handler also reads the session through this context.
                        ctx.session_manager()?;
                        Err(HandlerError::new("active hook error"))
                    })
                },
            )
            .map_err(HandlerError::from);
        Box::pin(async move { registered })
    });
    let extension = load_extension_from_factory(
        factory,
        &"/fixture".into(),
        Arc::new(EventBusController::new()),
        runtime.clone(),
        &"/fixture/goal-like.rs".into(),
    )
    .await
    .expect("load extension");
    LoadExtensionsResult {
        extensions: vec![extension],
        errors: Vec::new(),
        runtime,
    }
}

async fn prompt_with_tool(env: &TestEnv, id: &str) {
    env.faux.set_responses(vec![
        faux_assistant_message(
            vec![faux_tool_call("dispose_session", Default::default(), Some(id.into()))],
            FauxAssistantMessageOptions {
                stop_reason: Some(StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", Default::default()).into(),
    ]);
    let _ = env.session.prompt("run tool", PromptOptions::default()).await;
}

async fn assert_disposed_tool_result(dispose_call_id: &str, expected_hooks: &[&str]) {
    let holder = SessionHolder::default();
    let hook_calls = HookCalls::default();
    let extensions = session_reading_extension(holder.clone(), hook_calls.clone()).await;
    let env = test_env_with_resources(false, vec![dispose_tool(holder.clone())], Some(extensions)).await;
    *holder.lock().unwrap() = Some(env.session.clone());
    let errors = Arc::new(Mutex::new(Vec::<ExtensionError>::new()));
    let sink = errors.clone();
    env.session
        .bind_extensions(ExtensionBindings {
            on_error: Some(Arc::new(move |error| sink.lock().unwrap().push(error.clone()))),
            ..Default::default()
        })
        .await
        .expect("bind extensions");
    env.session
        .set_active_tools_by_name(&["dispose_session".into()])
        .unwrap();

    prompt_with_tool(&env, "active-call").await;
    let active_errors = std::mem::take(&mut *errors.lock().unwrap());
    assert_eq!(active_errors.len(), 1, "{active_errors:?}");
    assert_eq!(active_errors[0].event, "tool_result");
    assert_eq!(active_errors[0].error, "active hook error");

    prompt_with_tool(&env, dispose_call_id).await;
    assert!(holder.lock().unwrap().is_none(), "tool never disposed the session");
    let errors = errors.lock().unwrap();
    assert!(errors.is_empty(), "stale-runner hook errors reached the UI: {errors:?}");
    assert_eq!(hook_calls.lock().unwrap().as_slice(), expected_hooks);
}

#[tokio::test]
async fn tool_result_hooks_do_not_run_after_the_session_is_disposed() {
    assert_disposed_tool_result("dispose-call", &["active-call"]).await;
}

#[tokio::test]
async fn tool_result_hook_errors_are_not_reported_after_inflight_disposal() {
    assert_disposed_tool_result("dispose-in-hook", &["active-call", "dispose-in-hook"]).await;
}
