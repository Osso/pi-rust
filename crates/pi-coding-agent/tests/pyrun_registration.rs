use crate::shared_extensions as support;

use pi_coding_agent::core::extensions::ExtensionRunner;
use pi_js_compat::js_json as json;

#[tokio::test]
async fn pyrun_agent_messages_call_the_messaging_tools_like_frozen() {
    use pi_agent_core::AgentToolResult;
    use pi_ai::types::TextOrImageContent;
    use pi_coding_agent::bundled_extensions::pyrun::{index::create_pyrun_pi_dispatcher, runner::PiRequest};
    use std::sync::{Arc, Mutex};
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap();
    let runtime = support::runtime();
    let api = Arc::new(Mutex::new(None));
    let capture = api.clone();
    let extension = support::extension(&runtime, cwd, "agent-messages", move |api| {
        *capture.lock().unwrap() = Some(api.clone())
    })
    .await;
    let mut runner = ExtensionRunner::new(
        vec![extension],
        runtime,
        cwd,
        support::session_manager(cwd),
        support::model_registry().await,
        None,
    );
    let calls = Arc::new(Mutex::new(Vec::new()));
    let recorded = calls.clone();
    let mut actions = support::actions();
    actions.call_tool = Arc::new(move |name: String, params, _, _| {
        recorded.lock().unwrap().push((name.clone(), params));
        let status = if name == "steer_agent" { "failed" } else { "queued" };
        Box::pin(async move {
            Ok(AgentToolResult {
                content: vec![TextOrImageContent::Text(pi_ai::types::TextContent::new(format!(
                    "{name} {status}"
                )))],
                details: Some(json!({"message":{"status":status}})),
                is_error: None,
                terminate: None,
            })
        })
    });
    runner.bind_core(actions, support::context_actions(), None).unwrap();
    let dispatcher = create_pyrun_pi_dispatcher(&api.lock().unwrap().take().unwrap(), &Default::default());
    let request = |method: &str| PiRequest {
        method: method.into(),
        params: json!({"agentId":"agent_7","message":"hi"}),
    };

    let sent = dispatcher(request("agents.send_message"), runner.create_context(), None, None)
        .await
        .unwrap();
    let steered = dispatcher(request("agents.steer"), runner.create_context(), None, None)
        .await
        .unwrap_err();

    assert_eq!(sent, Some(json!({"message":{"status":"queued"}})));
    assert_eq!(steered.message, "steer_agent failed");
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["send_agent_message", "steer_agent"]
    );
}

// Shared support is compiled once per integration target.
#[path = "support/extensions.rs"]
pub mod shared_extensions;
