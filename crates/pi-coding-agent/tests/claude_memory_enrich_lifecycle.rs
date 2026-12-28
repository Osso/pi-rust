//! Real child-process boundaries for the frozen enrich queue and shutdown hooks.
use pi_coding_agent::core::extensions::{
    ExtensionRunner, create_extension_runtime,
    loader::{ExtensionFactory, load_extension_from_factory},
    types::*,
};
use pi_coding_agent::core::{
    event_bus::{EventBus, EventBusController},
    model_registry::ModelRegistry,
    session_manager::SessionManager,
};
use pi_js_compat::{js_json::JsString, process_env};
use std::{
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};

#[tokio::test]
async fn queues_enrichment_and_shutdown_waits_for_graceful_close() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("enrich.py");
    let started = temp.path().join("started");
    let release = temp.path().join("release");
    let terminated = temp.path().join("terminated");
    let body = format!(
        r"#!/usr/bin/python3
import json, pathlib, signal, sys, time
root = pathlib.Path({root:?})
def terminate(*args):
    time.sleep(0.15)
    (root / 'terminated').write_text('closed')
    sys.exit(0)
signal.signal(signal.SIGTERM, terminate)
prompt = json.loads(sys.stdin.readline())['prompt']
with (root / 'started').open('a') as log:
    log.write(prompt + '\n')
while not (root / 'release').exists():
    time.sleep(0.01)
print(json.dumps({{'hookSpecificOutput': {{'additionalContext': prompt}}}}))
",
        root = temp.path().to_str().unwrap()
    );
    executable_script::write_executable_script(&script, &body);
    let (extension, runner) = create_enrich_extension_runner(&script).await;
    let before = extension.read().handlers.before_agent_start[0].clone();
    let first = before.call(event("first"), runner.create_context());
    let second = before.call(event("second"), runner.create_context());
    let flow = async {
        wait_for_file(&started).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            fs::read_to_string(&started).unwrap(),
            "first\n",
            "only one child may start at a time"
        );
        fs::write(&release, "go").unwrap();
    };
    let (first, second, ()) = tokio::join!(first, second, flow);
    assert_enrichment_message(first.unwrap().unwrap(), "first");
    assert_enrichment_message(second.unwrap().unwrap(), "second");
    let agent_mail = BeforeAgentStartEvent {
        source: InputSource::Extension,
        ..event("agent mail")
    };
    assert!(
        before
            .call(agent_mail, runner.create_context())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        enrich_in_child_agent(&script, "sub-agent task").await.is_none(),
        "a sub-agent starts without old session text"
    );
    assert_eq!(fs::read_to_string(&started).unwrap(), "first\nsecond\n");
    fs::remove_file(&release).unwrap();
    fs::remove_file(&started).unwrap();
    let shutdown = extension
        .read()
        .handlers
        .session_shutdown
        .first()
        .cloned()
        .expect("frozen shutdown hook");
    let active = before.call(event("active"), runner.create_context());
    let shutdown_flow = async {
        wait_for_file(&started).await;
        shutdown
            .call(
                SessionShutdownEvent {
                    reason: SessionShutdownReason::Quit,
                    target_session_file: None,
                    close_transcript: None,
                },
                runner.create_context(),
            )
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(&terminated).unwrap(),
            "closed",
            "shutdown waits for SIGTERM completion"
        );
    };
    let (result, ()) = tokio::join!(active, shutdown_flow);
    assert!(result.unwrap().is_none(), "shutdown does not inject partial context");
    assert!(
        before
            .call(event("after-shutdown"), runner.create_context())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(fs::read_to_string(&started).unwrap(), "active\n");
    process_env::clear();
}

/// A pre-aborted turn fails with its Error reason (Node's DOMException is an Error) and
/// otherwise with "operation aborted", before any child starts (index.ts `runEnrich`); the
/// handler reports it on stderr and injects nothing.
#[test]
fn pre_aborted_signal_reports_its_error_reason_without_starting_a_child() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("enrich.py");
    let started = temp.path().join("started");
    let body = format!(
        "#!/usr/bin/python3\nimport pathlib\npathlib.Path({:?}).write_text('started')\n",
        started.to_str().unwrap()
    );
    executable_script::write_executable_script(&script, &body);
    for (case, expected) in [
        ("error", "claude-memory-enrich: turn interrupted"),
        ("default", "claude-memory-enrich: This operation was aborted"),
        ("plain", "claude-memory-enrich: operation aborted"),
    ] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "pre_aborted_enrich_child", "--nocapture"])
            .env("PI_ENRICH_ABORT_CASE", case)
            .env("PI_ENRICH_SCRIPT", &script)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{case}: {stderr}");
        assert!(stderr.lines().any(|line| line == expected), "{case}: {stderr}");
        assert!(!started.exists(), "{case}: no enrich child starts after a pre-abort");
    }
}

#[tokio::test]
#[ignore = "run by pre_aborted_signal_reports_its_error_reason_without_starting_a_child"]
async fn pre_aborted_enrich_child() {
    use pi_js_compat::abort::{AbortController, AbortReason};
    use pi_js_compat::js_json::JsValue;
    use pi_js_compat::node_error::NativeNodeError;

    let script = std::env::var("PI_ENRICH_SCRIPT").unwrap();
    let reason = match std::env::var("PI_ENRICH_ABORT_CASE").unwrap().as_str() {
        "error" => Some(AbortReason::Error(NativeNodeError::new("Error", "turn interrupted"))),
        "default" => None,
        _ => Some(AbortReason::Value(JsValue::String("plain".into()))),
    };
    let (extension, mut runner) = create_enrich_extension_runner(std::path::Path::new(&script)).await;
    let controller = AbortController::new();
    controller.abort(reason);
    let signal = controller.signal();
    let mut context_actions = shared_extensions::context_actions();
    context_actions.get_signal = Arc::new(move || Some(signal.clone()));
    runner
        .bind_core(shared_extensions::actions(), context_actions, None)
        .unwrap();
    let before = extension.read().handlers.before_agent_start[0].clone();
    let result = before.call(event("prompt"), runner.create_context()).await.unwrap();
    assert!(result.is_none(), "an aborted enrichment injects nothing");
}

/// Memory text can repeat a secret from an old session; the message is saved and sent to the model.
#[test]
fn memory_text_has_no_secret_values() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("enrich.py");
    let body = r"#!/usr/bin/python3
import json
print(json.dumps({'hookSpecificOutput': {'additionalContext': 'old note: key=dummy-memory-value-42 end'}}))
";
    executable_script::write_executable_script(&script, body);
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "secret_memory_enrich_child", "--nocapture"])
        .env("PI_ENRICH_SCRIPT", &script)
        .env("DUMMY_MEMORY_API_KEY", "dummy-memory-value-42")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[tokio::test]
#[ignore = "run by memory_text_has_no_secret_values"]
async fn secret_memory_enrich_child() {
    let script = std::env::var("PI_ENRICH_SCRIPT").unwrap();
    let (extension, runner) = create_enrich_extension_runner(std::path::Path::new(&script)).await;
    let before = extension.read().handlers.before_agent_start[0].clone();
    let result = before.call(event("prompt"), runner.create_context()).await.unwrap();
    assert_enrichment_message(result.unwrap(), "old note: key=[secret:DUMMY_MEMORY_ end");
}

async fn enrich_in_child_agent(script: &std::path::Path, prompt: &str) -> Option<BeforeAgentStartEventResult> {
    let (extension, mut runner) = create_enrich_extension_runner(script).await;
    let mut context_actions = shared_extensions::context_actions();
    context_actions.get_multi_agent_agent_id = Some(Arc::new(|| Some("agent_1".into())));
    runner
        .bind_core(shared_extensions::actions(), context_actions, None)
        .unwrap();
    let before = extension.read().handlers.before_agent_start[0].clone();
    before.call(event(prompt), runner.create_context()).await.unwrap()
}

async fn create_enrich_extension_runner(
    script: &std::path::Path,
) -> (pi_coding_agent::core::extensions::Extension, ExtensionRunner) {
    process_env::set("PI_CLAUDE_MEMORY", script.to_str().unwrap());
    let runtime = create_extension_runtime();
    let factory: ExtensionFactory = Arc::new(|api| {
        let result = pi_coding_agent::bundled_extensions::claude_memory_enrich::claude_memory_enrich_extension(api);
        Box::pin(async move { result })
    });
    let bus: Arc<dyn EventBus> = Arc::new(EventBusController::new());
    let extension = load_extension_from_factory(
        factory,
        &JsString::from("/tmp"),
        bus,
        runtime.clone(),
        &JsString::from("<test>"),
    )
    .await
    .unwrap();
    let sessions = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from("/tmp")), None).unwrap(),
    ));
    let models = Arc::new(
        ModelRegistry::in_memory(pi_coding_agent::core::auth_storage::AuthStorage::in_memory(
            serde_json::Map::new(),
        ))
        .unwrap(),
    );
    let runner = ExtensionRunner::new(vec![extension.clone()], runtime, "/tmp", sessions, models, None);
    (extension, runner)
}

fn event(prompt: &str) -> BeforeAgentStartEvent {
    BeforeAgentStartEvent {
        prompt: prompt.into(),
        images: None,
        source: InputSource::Interactive,
        system_prompt: "BASE".into(),
        system_prompt_options: Default::default(),
    }
}

/// Waits for the child's first complete log line; the file exists before the line is flushed.
async fn wait_for_file(path: &std::path::Path) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !fs::read_to_string(path).is_ok_and(|log| log.ends_with('\n')) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("child started");
}

use crate::shared_executable_script as executable_script;

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
#[path = "support/extensions.rs"]
pub mod shared_extensions;

fn assert_enrichment_message(
    result: pi_coding_agent::core::extensions::types::BeforeAgentStartEventResult,
    expected: &str,
) {
    assert!(
        result.system_prompt.is_none(),
        "enrichment must not change the system prompt"
    );
    let message = result.message.expect("enrichment message");
    assert!(!message.display);
    let pi_coding_agent::core::extensions::types::CustomMessageContent::Text(text) = message.content else {
        panic!("enrichment message must be text");
    };
    assert!(text.contains(expected));
}
