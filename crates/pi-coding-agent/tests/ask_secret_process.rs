//! Native provisioning against a private fake authsudo, never a live broker.
#[path = "support/env_probe.rs"]
mod env_probe;
use crate::shared_bundled_extensions as support;
use crate::shared_executable_script as executable_script;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pi_coding_agent::bundled_extensions::ask_secret::{AskSecretToolOptions, create_ask_secret_tool_definition};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};

fn params() -> JsValue {
    json!({"record":"browser/private-fixture","fields":[
        {"type":"email","name":"Username","selector":"#login"},
        {"name":"Password","selector":"#password","type":"password"}
    ]})
}

fn inputs() -> Vec<JsString> {
    vec![
        "fixture-user".into(),
        JsString::from_utf16(vec![0xd800, 0x61, 0x0a, 0x62]),
    ]
}

fn write_fake_authsudo(directory: &Path) -> OsString {
    executable_script::write_executable_script(
        &directory.join("authsudo"),
        r#"#!/usr/bin/python3
import json, os, pathlib, signal, sys, time
capture = pathlib.Path(os.environ["PI_SECRET_CAPTURE"])
raw = sys.stdin.buffer.read().decode("utf8")
capture.write_text(json.dumps({"argv":sys.argv[1:],"stdin":raw}))
if os.environ["PI_SECRET_MODE"] == "abort":
    def terminate(_signal, _frame):
        capture.with_suffix(".term").write_text("SIGTERM")
        sys.exit(0)
    signal.signal(signal.SIGTERM, terminate)
    capture.with_suffix(".ready").write_text("ready")
    while True:
        time.sleep(0.01)
sys.exit(7 if os.environ["PI_SECRET_MODE"] == "failure" else 0)
"#,
    );
    directory.as_os_str().to_owned()
}

fn environment(path: &OsString, capture: &Path, mode: &str, result: &Path) -> Vec<(&'static str, OsString)> {
    vec![
        ("PATH", path.clone()),
        ("PI_SECRET_CAPTURE", capture.as_os_str().to_owned()),
        ("PI_SECRET_MODE", mode.into()),
        ("PI_SECRET_RESULT", result.as_os_str().to_owned()),
    ]
}

fn read_provision_wire(capture: &Path, mode: &str) -> Option<String> {
    if mode == "missing" || mode == "preaborted" {
        assert!(!capture.exists(), "{mode} must not start the provisioner");
        return None;
    }
    let raw = std::fs::read_to_string(capture).unwrap();
    let wire = pi_js_compat::js_json::parse_lossless(&raw).unwrap();
    assert_eq!(
        wire["argv"],
        json!([
            "-u",
            "secrets-broker",
            "/usr/bin/secrets-broker-admin",
            "provision-browser",
            "--record",
            "browser/private-fixture",
            "--fields-json",
            r##"[{"type":"email","name":"Username","selector":"#login"},{"name":"Password","selector":"#password","type":"password"}]"##
        ])
    );
    assert_eq!(wire["stdin"], json!(r#"["fixture-user","\ud800a\nb"]"#));
    if mode == "abort" {
        assert_eq!(
            std::fs::read_to_string(capture.with_extension("term")).unwrap(),
            "SIGTERM"
        );
    }
    Some(raw)
}

#[test]
fn gap_ask_secret_default_process_protocol_and_masking() {
    for mode in ["success", "failure", "abort", "preaborted", "missing"] {
        let directory = tempfile::tempdir().unwrap();
        let path = if mode == "missing" {
            directory.path().as_os_str().to_owned()
        } else {
            write_fake_authsudo(directory.path())
        };
        let capture = directory.path().join("native.json");
        let result = directory.path().join("result.json");
        env_probe::run_probe(
            "ask_secret_process::gap_ask_secret_default_process_probe",
            &environment(&path, &capture, mode, &result),
        );
        let native = pi_js_compat::js_json::parse_lossless(std::fs::read_to_string(&result).unwrap()).unwrap();
        let expected_error = match mode {
            "success" => json!(null),
            "abort" | "preaborted" => json!({"name":"Error","message":"ask_secret cancelled"}),
            _ => json!({"name":"Error","message":"Secrets Broker provisioning failed"}),
        };
        assert_eq!(native["error"], expected_error, "{mode}");
        if mode == "success" {
            assert_eq!(
                native["result"]["content"],
                json!([{"type":"text","text":"Provisioned Secrets Broker record browser/private-fixture."}])
            );
            assert_eq!(
                native["result"]["details"],
                json!({"record":"browser/private-fixture","status":"provisioned"})
            );
            assert!(!pi_js_compat::js_json::stringify_lossless(&native["result"]).contains("fixture-user"));
        } else {
            assert_eq!(native["result"], json!(null));
        }
        let calls = native["calls"]["inputs"].as_array().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0][0], json!("Username"));
        assert_eq!(calls[0][1], json!("Enter Username"));
        assert!(calls[0][2].get("secret").is_none());
        assert_eq!(calls[1][0], json!("Password"));
        assert_eq!(calls[1][1], json!("Enter Password"));
        assert_eq!(calls[1][2]["secret"], json!(true));
        read_provision_wire(&capture, mode);
    }
}

#[tokio::test]
#[ignore = "child probe invoked by gap_ask_secret_default_process_protocol_and_masking"]
async fn gap_ask_secret_default_process_probe() {
    if !env_probe::in_probe() {
        return;
    }
    let ui = Arc::new(support::RecordingUi::default());
    ui.inputs.lock().unwrap().extend(inputs().into_iter().map(Some));
    let harness = support::Harness::load("/tmp", ui, |api| {
        pi_coding_agent::bundled_extensions::ask_secret::ask_secret_extension(api)
    })
    .await;
    let mode = std::env::var("PI_SECRET_MODE").unwrap();
    let abort = if mode == "abort" || mode == "preaborted" {
        Some(pi_js_compat::abort::AbortController::new())
    } else {
        None
    };
    if mode == "preaborted" {
        abort.as_ref().unwrap().abort(None);
    }
    let signal = abort.as_ref().map(pi_js_compat::abort::AbortController::signal);
    let watch = abort.filter(|_| mode == "abort").map(|controller| {
        tokio::spawn(async move {
            let ready = PathBuf::from(std::env::var("PI_SECRET_CAPTURE").unwrap()).with_extension("ready");
            let deadline = Instant::now() + Duration::from_secs(10);
            while !ready.exists() {
                if Instant::now() >= deadline {
                    controller.abort(None);
                    panic!("fake provisioner did not become ready");
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            controller.abort(None);
        })
    });
    let tool = create_ask_secret_tool_definition(AskSecretToolOptions::default());
    let outcome = (tool.execute)("call-1".to_owned(), params(), signal, None, Some(harness.context())).await;
    if let Some(watch) = watch {
        watch.await.unwrap();
    }
    let mut value = match outcome {
        Ok(result) => json!({"result":result,"error":null}),
        Err(error) => {
            let error = pi_ai::request::CallbackError::from(error);
            json!({"result":null,"error":{"name":error.name,"message":error.message}})
        }
    };
    value["calls"] = support::calls_json(&harness.take_calls());
    value["registrations"] = harness.registrations();
    std::fs::write(
        std::env::var("PI_SECRET_RESULT").unwrap(),
        pi_js_compat::js_json::stringify_lossless(&value),
    )
    .unwrap();
}

#[tokio::test]
async fn gap_ask_secret_unavailable_and_prompt_cancellation() {
    use pi_coding_agent::core::extensions::types::ExtensionMode;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("secret.txt");
    let ui = Arc::new(support::RecordingUi::default());
    let mut harness = support::Harness::load(root.path().to_str().unwrap(), ui.clone(), |api| {
        pi_coding_agent::bundled_extensions::ask_secret::ask_secret_extension(api)
    })
    .await;
    let tool = create_ask_secret_tool_definition(AskSecretToolOptions {
        provision: Some(Arc::new(|_, _, _| panic!("unexpected provision"))),
        ..Default::default()
    });
    let file = json!({"path":path.to_str().unwrap(),"label":"File secret"});
    for (mode, has_ui) in [
        (ExtensionMode::Tui, false),
        (ExtensionMode::Print, true),
        (ExtensionMode::Rpc, false),
    ] {
        harness.runner.set_ui_context(
            has_ui.then(|| ui.clone() as Arc<dyn pi_coding_agent::core::extensions::types::ExtensionUiContext>),
            mode,
        );
        let result = (tool.execute)("fixture".into(), file.clone(), None, None, Some(harness.context()))
            .await
            .unwrap();
        assert_eq!(result.details.unwrap(), json!({"status":"unavailable"}));
        assert!(harness.take_calls().inputs.is_empty());
        assert!(!path.exists());
    }
    harness.runner.set_ui_context(Some(ui.clone()), ExtensionMode::Tui);
    ui.inputs.lock().unwrap().push_back(None);
    let result = (tool.execute)("fixture".into(), file.clone(), None, None, Some(harness.context()))
        .await
        .unwrap();
    assert_eq!(
        result_text(&result),
        "The secret prompt was cancelled (Cancel or Esc). Nothing was saved."
    );
    assert_eq!(result.details.unwrap(), json!({"status":"cancelled"}));
    assert_eq!(harness.take_calls().inputs[0].2.as_ref().unwrap().secret, Some(true));
    assert!(!path.exists());
    ui.inputs.lock().unwrap().extend([Some("dummy-user".into()), None]);
    let result = (tool.execute)("fixture".into(), params(), None, None, Some(harness.context()))
        .await
        .unwrap();
    assert_eq!(result.details.unwrap(), json!({"status":"cancelled"}));
    assert_eq!(harness.take_calls().inputs.len(), 2);
    let interrupted = pi_js_compat::abort::AbortController::new();
    interrupted.abort(None);
    ui.inputs.lock().unwrap().push_back(None);
    let result = (tool.execute)(
        "fixture".into(),
        file,
        Some(interrupted.signal()),
        None,
        Some(harness.context()),
    )
    .await
    .unwrap();
    assert_eq!(
        result_text(&result),
        "The turn was interrupted while the secret prompt was open. Nothing was saved."
    );
    assert!(!path.exists());
}

fn result_text(result: &pi_agent_core::agent::AgentToolResult) -> String {
    match &result.content[0] {
        pi_ai::types::TextOrImageContent::Text(text) => text.text.to_utf8().unwrap(),
        other => panic!("expected text, got {other:?}"),
    }
}
