//! Test-only executable: the same binary owns tool scenarios and real runner children.
use pi_agent_core::agent::AgentTool;
use pi_ai::request::BoxFuture;
use pi_coding_agent::core::detached_bash_runner::run_detached_bash_runner;
use pi_coding_agent::core::detached_job_runner::{
    DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions,
};
use pi_coding_agent::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};
use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions, is_active_lifecycle};
use pi_coding_agent::core::runtime_process::read_process_identity;
use pi_coding_agent::core::tools::bash::{BashBackgroundJobs, BashTool, BashToolDetachRegistry, BashToolOptions};
use pi_coding_agent::internal_runner::{DetachedRunnerHost, run_internal_detached_runner};
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString, JsValue};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

struct RunnerHost;
impl DetachedRunnerHost for RunnerHost {
    fn run_bash<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, Result<(), JsString>> {
        Box::pin(async move {
            run_detached_bash_runner(path, None)
                .await
                .map(|_| ())
                .map_err(|error| error.message().clone())
        })
    }
    fn run_pyrun<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, Result<(), JsString>> {
        Box::pin(async { Err("Unexpected pyrun invocation in bash-only test target".into()) })
    }
}
#[path = "../support/custom_harness.rs"]
mod custom_harness;

fn main() {
    if custom_harness::answer_list_request("bash_runner_lifecycle") {
        return;
    }
    pi_coding_agent::utils::uncaught::install_uncaught_handler();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let Some(outcome) = runtime
        .block_on(run_internal_detached_runner(&args, &RunnerHost))
        .unwrap()
    {
        std::process::exit(outcome.exit_code.unwrap_or(0));
    }
    runtime.block_on(run_cases());
}
fn controller(
    root: &Path,
    observe_activation_intent: bool,
    activation_intent_observed: Arc<AtomicBool>,
) -> Arc<DetachedJobLifecycleController> {
    let control_db_path: JsString = root.join("control.sqlite").to_str().unwrap().into();
    let session_path: JsString = root.join("session.jsonl").to_str().unwrap().into();
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let registration_root = root.to_path_buf();
    let now = Arc::new(move || {
        let intent_path = registration_root.join("detached-jobs/session/bash_1/activation.json.pending");
        if observe_activation_intent && intent_path.exists() && !activation_intent_observed.swap(true, Ordering::SeqCst)
        {
            // Release the gated payload only once registration is under way, then hold
            // registration until it finishes, so the foreground result wins regardless
            // of scheduling.
            std::fs::write(registration_root.join("release"), "release").unwrap();
            wait_for_bash_completion_marker(
                &registration_root.join("detached-jobs/session/bash_1/foreground-completed"),
            );
        }
        "2026-10-24T00:00:00.000Z".to_owned()
    });
    let coordinator = Arc::new(LifecycleCoordinator::new(LifecycleCoordinatorOptions {
        control_db_path: control_db_path.clone(),
        session_path: session_path.clone(),
        create_agent_id: Arc::new(|| Ok("unused".into())),
        now,
        process_identity: read_process_identity(std::process::id()).unwrap(),
    }));
    Arc::new(DetachedJobLifecycleController::new(
        DetachedJobLifecycleControllerOptions {
            artifact_root: root.to_str().unwrap().into(),
            control_db_path,
            session_path,
            coordinator,
            store,
            owner_session_id: "main".into(),
            owner_agent_id: None,
            write_bash_launch_manifest: None,
        },
    ))
}
fn lifecycle_cases() -> Vec<JsValue> {
    vec![
        json!({"mode":"plain","command":"printf foreground"}),
        json!({"mode":"environment-undefined","command":"printf '%s:%s' \"${BASH_REMOVE-absent}\" \"${BASH_KEEP-absent}\""}),
        json!({"mode":"nonzero","command":"printf failure; exit 7"}),
        // The timeout must outlast bash startup under load so ready is observed first.
        json!({"mode":"timeout","command":"printf ready; sleep 5","timeout":0.5}),
        json!({"mode":"abort","command":"printf ready; sleep 2"}),
        json!({"mode":"abort-term-resistant","command":r#"trap '' TERM; printf ready; while [ ! -f "$BASH_TEST_ROOT/release" ]; do sleep 0.01; done; printf survived > "$BASH_TEST_ROOT/abort-survived""#}),
        completion_case(
            "completion-fraction",
            r#"{"exitCode":1.25,"timedOut":false,"signal":null}"#,
            true,
        ),
        completion_case(
            "completion-empty-reason",
            r#"{"exitCode":0,"cancelReason":"","timedOut":false,"signal":null}"#,
            true,
        ),
        completion_case(
            "completion-string",
            r#"{"exitCode":"status-\ud800","timedOut":false,"signal":null}"#,
            false,
        ),
        completion_case(
            "completion-bool",
            r#"{"exitCode":false,"timedOut":false,"signal":null}"#,
            false,
        ),
        json!({"mode":"completion-directory","command":r#"mkdir "$BASH_TEST_ROOT/detached-jobs/session/bash_1/foreground-completed"; sleep .2"#}),
        json!({"mode":"completion-invalid-utf8","command":r#"printf '\377' > "$BASH_TEST_ROOT/detached-jobs/session/bash_1/foreground-completed"; sleep .2"#}),
        json!({"mode":"output-directory","command":r#"printf ready; while [ ! -f "$BASH_TEST_ROOT/release" ]; do sleep 0.01; done"#,"timeout":10}),
        json!({"mode":"runner-error","command":r#"printf '\357\273\277runner error\357\273\277' > "$BASH_TEST_ROOT/detached-jobs/session/bash_1/launch.json.runner-error"; kill -KILL "$PPID"; sleep .1"#}),
        json!({"mode":"runner-error-directory","command":r#"mkdir "$BASH_TEST_ROOT/detached-jobs/session/bash_1/launch.json.runner-error"; kill -KILL "$PPID"; sleep .1"#}),
        json!({"mode":"detach-activation-error","command":r#"mkdir "$BASH_TEST_ROOT/detached-jobs/session/bash_1/activation.json.tmp"; printf ready; while [ ! -f "$BASH_TEST_ROOT/release" ]; do sleep 0.01; done"#,"timeout":10}),
        completion_case("completion-missing-code", r#"{"timedOut":false,"signal":null}"#, false),
        completion_case(
            "completion-null-code",
            r#"{"exitCode":null,"timedOut":false,"signal":null}"#,
            true,
        ),
        completion_case(
            "completion-truthy-timeout",
            r#"{"exitCode":0,"timedOut":"yes","signal":null}"#,
            false,
        ),
        json!({"mode":"detach-completed","command":r#"printf ready; while [ ! -f "$BASH_TEST_ROOT/release" ]; do sleep 0.01; done"#,"timeout":10}),
        json!({"mode":"signal-exit","command":"kill -TERM $$"}),
        json!({"mode":"detach-from-update","command":r#"printf 'start-of-output\n'; while [ ! -f "$BASH_TEST_ROOT/release" ]; do sleep 0.02; done; printf 'end-of-output\n'"#,"timeout":10}),
        json!({"mode":"detach-intent-observed","command":r#"printf ready; while [ ! -f "$BASH_TEST_ROOT/release" ]; do sleep 0.01; done; printf 'released payload output'"#,"timeout":10}),
        json!({"mode":"detach","command":r#"printf ready; while [ ! -f "$BASH_TEST_ROOT/release" ]; do sleep 0.01; done; printf tail"#,"timeout":10}),
        json!({"mode":"detach-abort","command":r#"printf ready; while [ ! -f "$BASH_TEST_ROOT/release" ]; do sleep 0.01; done; printf tail"#,"timeout":10}),
    ]
}

async fn run_cases() {
    pi_js_compat::process_env::set("BASH_REMOVE", "inherited");
    let temp = tempfile::tempdir().unwrap();
    check_completion_published_during_runner_exit(temp.path()).await;
    bash_gap_tool_launch_preserves_fractional_milliseconds_and_omits_undefined_env(temp.path()).await;
    let cases = lifecycle_cases();
    let expected = js_json::parse_lossless(include_str!("../fixtures/bash_runner_lifecycle.json")).unwrap();
    let expected = expected.as_array().unwrap();
    assert_eq!(cases.len(), expected.len());
    for (index, (input, expected)) in cases.iter().zip(expected).enumerate() {
        let mode = input["mode"].as_string().unwrap().to_utf8().unwrap();
        assert_eq!(input["mode"], expected["mode"]);
        let root = temp.path().join(format!("case-{index}"));
        std::fs::create_dir(&root).unwrap();
        let actual = execute_case(&root, input).await;
        let root: JsString = root.to_str().unwrap().into();
        let actual = normalize(&actual, &root);
        assert!(
            actual == expected["history"],
            "{mode}:\nexpected: {}\nactual: {}",
            js_json::stringify_lossless(&expected["history"]),
            js_json::stringify_lossless(&actual),
        );
    }
    println!("real bash lifecycle: {} histories passed", cases.len() + 2);
}
async fn check_completion_published_during_runner_exit(root: &Path) {
    // Opening the FIFO pairs with the observer's first read. Keep that read empty
    // until the real runner has replaced the FIFO with its receipt and exited.
    let command = r#"
        receipt="$BASH_TEST_ROOT/detached-jobs/session/bash_1/foreground-completed"
        mkfifo "$receipt" && exec 3>"$receipt" || exit 1
        timeout 10 tail --pid="$PPID" -s 0.01 -f /dev/null >&3 &
        printf 'before-kill\n'; kill -TERM $$
    "#;
    let case = json!({"mode":"signal-exit", "command":command, "timeout":10});
    let actual = execute_case(root, &case).await;
    assert_eq!(
        actual["result"],
        json!({"ok":false,"error":"before-kill\n\n\nCommand exited with code 143"})
    );
    assert_eq!(actual["hasRunningAfter"], json!(false));
}

const RELEASE_WAIT: &str = r#"while [ ! -f "$BASH_TEST_ROOT/release" ]; do sleep 0.01; done"#;

/// An accepted receipt is gated on release, so the runner cannot replace it with its own
/// receipt before the tool reads it. A rejected receipt needs the payload to exit.
fn completion_case(mode: &str, body: &str, receipt_accepted: bool) -> JsValue {
    let receipt = r#""$BASH_TEST_ROOT/detached-jobs/session/bash_1/foreground-completed""#;
    if receipt_accepted {
        json!({"mode":mode,"command":format!("printf '%s' '{body}' > {receipt}; {RELEASE_WAIT}"),"timeout":10})
    } else {
        json!({"mode":mode,"command":format!("printf '%s' '{body}' > {receipt}; sleep .2")})
    }
}
async fn execute_case(root: &Path, input: &JsValue) -> JsValue {
    let activation_intent_observed = Arc::new(AtomicBool::new(false));
    let lifecycle = controller(
        root,
        input["mode"] == json!("detach-intent-observed"),
        activation_intent_observed.clone(),
    );
    let registry = Arc::new(BashToolDetachRegistry::default());
    let abort = AbortController::new();
    let hook_root: JsString = root.to_str().unwrap().into();
    let undefined_env = input["mode"] == json!("environment-undefined");
    let tool = BashTool::with_options(
        hook_root.clone(),
        BashToolOptions {
            background_jobs: Some(Arc::new(BashBackgroundJobs {
                get_lifecycle: None,
                lifecycle: Some(lifecycle.clone()),
            })),
            detach_registry: Some(registry.clone()),
            spawn_hook: Some(Arc::new(move |mut context| {
                context.env.insert("BASH_TEST_ROOT".into(), Some(hook_root.clone()));
                if undefined_env {
                    context.env.insert("BASH_REMOVE".into(), None);
                    context.env.insert("BASH_KEEP".into(), Some("kept".into()));
                }
                Ok(context)
            })),
            ..Default::default()
        },
    );
    let synchronous = Arc::new(Mutex::new(Vec::new()));
    let captures = synchronous.clone();
    let updates = Arc::new(Mutex::new(Vec::new()));
    let update_frames = updates.clone();
    let callback_registry = registry.clone();
    let callback_abort = abort.clone();
    let mode = input["mode"].as_string().unwrap().to_utf8().unwrap();
    let on_update =
        bash_lifecycle_update_callback(root, mode, captures, update_frames, callback_registry, callback_abort);
    let mut params = json!({"command":input["command"]});
    if let Some(timeout) = input.get("timeout") {
        params["timeout"] = timeout.clone();
    }
    let result = match tool
        .execute("runner".into(), params, Some(abort.signal()), on_update, None)
        .await
    {
        Ok(value) => json!({"ok":true,"value":js_json::to_value(&value).unwrap()}),
        Err(error) => json!({"ok":false,"error":error.message}),
    };
    if input["mode"].as_string().unwrap().starts_with("completion-") {
        std::fs::write(root.join("release"), "release").unwrap();
    }
    if input["mode"] == json!("output-directory") {
        std::fs::write(root.join("release"), "release").unwrap();
        wait_for_bash_completion_marker(&root.join("detached-jobs/session/bash_1/foreground-completed"));
    }
    let mut actual = json!({"result":result,"synchronous":synchronous.lock().unwrap().clone(),"updates":updates.lock().unwrap().clone(),"hasRunningAfter":registry.has_running()});
    if let Some(job) = result["value"]["details"]["backgroundJobId"].as_string() {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(agent) = lifecycle.observe(job).unwrap()
                && !is_active_lifecycle(agent.lifecycle)
            {
                actual["terminal"] = js_json::to_value(&agent.lifecycle).unwrap();
                break;
            }
            assert!(Instant::now() < deadline, "detached runner did not terminate");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    if input["mode"].as_string().unwrap() == "abort-term-resistant" {
        // The payload ignores TERM and writes its marker only after release; a payload
        // that outlived the aborted result would write it within this window.
        std::fs::write(root.join("release"), "release").unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        actual["payloadSurvived"] = json!(root.join("abort-survived").exists());
    }
    if input["mode"] == json!("detach-intent-observed") {
        let output = root.join("detached-jobs/session/bash_1/output.log");
        let contains_released_output =
            std::fs::read_to_string(output).is_ok_and(|text| text.contains("released payload output"));
        actual["activationIntentPresentDuringRegistration"] = json!(activation_intent_observed.load(Ordering::SeqCst));
        actual["payloadOutputContainsReleased"] = json!(contains_released_output);
    }
    actual
}

fn bash_lifecycle_update_callback(
    root: &Path,
    mode: String,
    captures: Arc<Mutex<Vec<JsValue>>>,
    update_frames: Arc<Mutex<Vec<JsValue>>>,
    callback_registry: Arc<BashToolDetachRegistry>,
    callback_abort: AbortController,
) -> pi_agent_core::agent::types::AgentToolUpdateCallback {
    let probe = LifecycleUpdateProbe {
        mode,
        activation: root.join("detached-jobs/session/bash_1/activation.json"),
        release_path: root.join("release"),
        output_path: root.join("detached-jobs/session/bash_1/output.log"),
        completion_path: root.join("detached-jobs/session/bash_1/foreground-completed"),
        captures,
        registry: callback_registry,
        abort: callback_abort,
    };
    let fired = AtomicBool::new(false);
    Arc::new(move |update: pi_agent_core::agent::AgentToolResult| {
        update_frames
            .lock()
            .unwrap()
            .push(json!({"text":update_text(&update),"activationExists":probe.activation.exists()}));
        if !probe.triggers_on(&update) || fired.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        probe.react();
        Ok(())
    })
}

/// Performs the mode's one-shot reaction to the first triggering runner update.
struct LifecycleUpdateProbe {
    mode: String,
    activation: PathBuf,
    release_path: PathBuf,
    output_path: PathBuf,
    completion_path: PathBuf,
    captures: Arc<Mutex<Vec<JsValue>>>,
    registry: Arc<BashToolDetachRegistry>,
    abort: AbortController,
}

impl LifecycleUpdateProbe {
    fn triggers_on(&self, update: &pi_agent_core::agent::AgentToolResult) -> bool {
        let marker = if self.mode == "detach-from-update" {
            "start-of-output"
        } else {
            "ready"
        };
        update
            .content
            .iter()
            .any(|entry| matches!(entry, pi_ai::types::TextOrImageContent::Text(text) if text.text.contains(marker)))
    }

    fn react(&self) {
        self.prepare_mode_files();
        if self.mode.starts_with("abort") {
            self.abort.abort(None);
        }
        if self.mode == "detach-activation-error" {
            self.spawn_delayed_detach();
        }
        if matches!(
            self.mode.as_str(),
            "detach" | "detach-abort" | "detach-completed" | "detach-intent-observed" | "detach-from-update"
        ) {
            self.detach_now();
        }
    }

    fn prepare_mode_files(&self) {
        match self.mode.as_str() {
            "output-directory" => {
                // The observer has finished reading ready; no poll can see the removal gap.
                std::fs::remove_file(&self.output_path).unwrap();
                std::fs::create_dir(&self.output_path).unwrap();
            }
            "detach-completed" => {
                // Publish the synthetic receipt only after ready has been observed,
                // but before attempting to detach the still-running payload.
                std::fs::write(
                    &self.completion_path,
                    r#"{"exitCode":0,"timedOut":false,"signal":null}"#,
                )
                .unwrap();
            }
            "detach-from-update" => {
                std::fs::write(&self.release_path, "release").unwrap();
                wait_for_bash_completion_marker(&self.completion_path);
            }
            _ => {}
        }
    }

    fn spawn_delayed_detach(&self) {
        let registry = self.registry.clone();
        let capture = self.captures.clone();
        let activation = self.activation.clone();
        let release = self.release_path.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let detached = registry.detach_running().expect("fixture detach callback");
            capture
                .lock()
                .unwrap()
                .push(json!({"detached":detached,"activationExists":activation.exists()}));
            std::fs::write(release, "release").unwrap();
        });
    }

    fn detach_now(&self) {
        let detached = self.registry.detach_running().expect("fixture detach callback");
        self.captures
            .lock()
            .unwrap()
            .push(json!({"detached":detached,"activationExists":self.activation.exists()}));
        if self.mode == "detach-abort" {
            self.abort.abort(None);
        }
        if matches!(self.mode.as_str(), "detach" | "detach-completed" | "detach-abort") {
            std::fs::write(&self.release_path, "release").unwrap();
        }
    }
}

fn update_text(update: &pi_agent_core::agent::AgentToolResult) -> JsString {
    JsString::join(
        update.content.iter().filter_map(|entry| match entry {
            pi_ai::types::TextOrImageContent::Text(text) => Some(&text.text),
            _ => None,
        }),
        "",
    )
}

fn normalize(value: &JsValue, root: &JsString) -> JsValue {
    match value {
        JsValue::String(text) => {
            let text = text.replace(root, "<ROOT>");
            let Ok(utf8) = text.to_utf8() else {
                return JsValue::String(text);
            };
            if utf8.contains("\n    at ") {
                // Stack frames contain runtime-specific paths and positions.
                let first_line = utf8.lines().next().unwrap_or_default();
                JsValue::String(first_line.strip_prefix("Error: ").unwrap_or(first_line).into())
            } else {
                JsValue::String(text)
            }
        }
        JsValue::Array(items) => JsValue::Array(items.iter().map(|item| normalize(item, root)).collect()),
        JsValue::Object(items) => JsValue::Object(
            items
                .iter()
                .map(|(key, value)| (key.clone(), normalize(value, root)))
                .collect(),
        ),
        value => value.clone(),
    }
}

fn wait_for_bash_completion_marker(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "foreground runner did not publish completion"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

async fn bash_gap_tool_launch_preserves_fractional_milliseconds_and_omits_undefined_env(root: &Path) {
    let root = root.join("fractional-timeout");
    std::fs::create_dir(&root).unwrap();
    let command = r#"cp "$BASH_TEST_ROOT/detached-jobs/session/bash_1/launch.json" "$BASH_TEST_ROOT/captured.json" && printf captured"#;
    let actual = execute_case(
        &root,
        &json!({"mode":"environment-undefined","command":command,"timeout":5.00025}),
    )
    .await;
    assert_eq!(actual["result"]["ok"], json!(true), "{actual:?}");
    assert_eq!(actual["result"]["value"]["content"][0]["text"], json!("captured"));
    let captured = root.join("captured.json");
    let manifest = pi_coding_agent::core::detached_bash_runner::read_detached_bash_launch_manifest(
        &captured.to_str().unwrap().into(),
    )
    .unwrap();
    assert_eq!(manifest.data.timeout_ms, Some(5000.25));
    assert_eq!(manifest.data.env.get(&JsString::from("BASH_REMOVE")), None);
    assert_eq!(
        manifest.data.env.get(&JsString::from("BASH_KEEP")),
        Some(&json!("kept"))
    );
}
