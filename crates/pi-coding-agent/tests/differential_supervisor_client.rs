use crate::SUPERVISOR_CLIENT_TEST_LOCK;
use crate::shared_oracle as oracle;
use pi_coding_agent::core::session_control_db::{SupervisorRequestKind, read_supervisor_request};
use pi_coding_agent::supervisor::client::*;
use pi_coding_agent::supervisor::ensure_running::EnsureSupervisorAvailabilityError;
use pi_coding_agent::supervisor::mail::SupervisorAddress;
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString, JsValue};
use pi_js_compat::node_error::NativeNodeError;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn timeout_abort_and_startup_results_match_frozen_client() {
    let _watcher_lock = SUPERVISOR_CLIENT_TEST_LOCK.lock().await;
    let mut oracle = oracle::TsOracle::spawn(
        "supervisor-client-oracle.ts",
        "packages/coding-agent/src/supervisor/client.ts",
    );
    let cases = [
        json!({"preAbort":true}),
        json!({"abortStartup":true}),
        json!({"startupError":"cannot resolve Supervisor"}),
        json!({"abortStartup":true,"startupError":"cannot resolve Supervisor"}),
        json!({"timeout":0}),
        json!({"timeout":-1}),
        json!({"timeout":0.5}),
        json!({"timeout":2.5}),
        json!({"timeoutTag":"NaN"}),
        json!({"timeoutTag":"Infinity"}),
        json!({"abortLater":true,"timeout":1000}),
    ];
    for (index, case) in cases.into_iter().enumerate() {
        let temp = tempfile::TempDir::new().unwrap();
        let source_path = temp.path().join("source.sqlite").to_str().unwrap().to_owned();
        let native_path: JsString = temp.path().join("native.sqlite").to_str().unwrap().into();
        let timeout = case["timeout"].as_f64().unwrap_or(1_000.0);
        let mut wire = case.clone();
        wire["input"] = json!({
            "controlDbPath":source_path,
            "kind":"supervisor_advisory",
            "payload":{"question":"evidence"},
            "projectId":"pi",
            "senderSessionId":"main",
            "timeoutMs":timeout
        });
        wire["id"] = json!(index);
        let expected = oracle.request(&wire);
        assert_eq!(expected["ok"], JsValue::Bool(true), "{expected:?}");

        let controller = AbortController::new();
        if case["preAbort"] == JsValue::Bool(true) {
            controller.abort(None);
        }
        let startups = Arc::new(AtomicUsize::new(0));
        let dependencies = startup_dependencies(&case, &startups, &controller);
        let timer = if case["abortLater"] == JsValue::Bool(true) {
            let controller = controller.clone();
            Some(tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                controller.abort(None);
            }))
        } else {
            None
        };
        let timeout = case["timeoutTag"]
            .as_string()
            .and_then(|tag| tag.to_utf8().ok())
            .map(|tag| match tag.as_str() {
                "NaN" => f64::NAN,
                "Infinity" => f64::INFINITY,
                _ => timeout,
            })
            .unwrap_or(timeout);
        let input = RequestSupervisorDecisionInput {
            control_db_path: native_path.clone(),
            kind: SupervisorRequestKind::SupervisorAdvisory,
            payload: json!({"question":"evidence"}).as_object().unwrap().clone(),
            project_id: "pi".into(),
            sender_session_id: "main".into(),
            sender_agent_id: None,
            timeout_ms: timeout,
            signal: Some(controller.signal()),
        };
        let outcome = request_supervisor_decision_with_dependencies(&input, &dependencies).await;
        if let Some(timer) = timer {
            timer.abort();
        }

        let mut actual = json!({"startups":startups.load(Ordering::SeqCst)});
        match outcome {
            Ok(result) => actual["result"] = js_json::to_value(&result).unwrap(),
            Err(error) => actual["error"] = json!({"name":error.name,"message":error.message}),
        }
        let mut requests = Vec::new();
        for id in 1.. {
            let Some(row) = read_supervisor_request(&native_path, id).unwrap() else {
                break;
            };
            let mut value = json!({"status":row.status});
            if let Some(response) = row.response {
                value["response"] = js_json::to_value(&response).unwrap();
            }
            requests.push(value);
        }
        actual["requests"] = JsValue::Array(requests);
        assert_eq!(actual, expected["output"], "case {index}");
    }
}

fn startup_dependencies(
    case: &JsValue,
    startups: &Arc<AtomicUsize>,
    controller: &AbortController,
) -> SupervisorClientDependencies {
    let startup_count = startups.clone();
    let startup_case = case.clone();
    let startup_controller = controller.clone();
    SupervisorClientDependencies {
        ensure_running: Some(Arc::new(move |_| {
            startup_count.fetch_add(1, Ordering::SeqCst);
            let case = startup_case.clone();
            let controller = startup_controller.clone();
            Box::pin(async move {
                if case["abortStartup"] == JsValue::Bool(true) {
                    controller.abort(None);
                }
                if let Some(message) = case["startupError"].as_string() {
                    return Err(EnsureSupervisorAvailabilityError::Error(NativeNodeError::new(
                        "Error",
                        message.clone(),
                    )));
                }
                Ok(SupervisorAddress {
                    session_id: "supervisor-session".into(),
                    host: None,
                })
            })
        })),
        restart_grace_ms: None,
    }
}
