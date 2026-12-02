use crate::shared_oracle as oracle;

use pi_coding_agent::utils::child_process::{SpawnSyncOptions, spawn_sync};
use pi_js_compat::js_json::{JsString, JsValue, to_value};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[test]
fn explicit_sync_limits_and_result_errors_match_node() {
    let state = tempfile::tempdir().unwrap();
    std::fs::write(state.path().join("config.json"), "{}").unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/spawn_sync.py");
    let marker = state.path().join("signal");
    let mut source = oracle::TsOracle::spawn_with_environment(
        "clipboard-image-module-oracle.mts",
        "packages/coding-agent/src",
        &[("PI_CLIPBOARD_MATRIX_STATE", state.path().as_os_str().to_owned())],
    );
    let mut failures = Vec::new();
    for (case, options) in [
        ("out", json!({})),
        ("signal", json!({})),
        ("stdout", json!({"maxBuffer":12})),
        ("stderr", json!({"maxBuffer":12})),
        ("combined", json!({"maxBuffer":12})),
        ("idle", json!({"timeout":250})),
        ("closed", json!({"timeout":250})),
        ("idle", json!({"timeout":250,"killSignal":"SIGKILL"})),
        ("out", json!({"maxBuffer":0,"timeout":0})),
        ("missing", json!({})),
        ("null-arg", json!({})),
        ("out", json!({"cwd":state.path().join("missing-directory")})),
        ("out", json!({"cwd":"/tmp/invalid\u{0}cwd"})),
    ] {
        let program: JsString = if case == "missing" {
            state.path().join("missing-program").to_str().unwrap().into()
        } else {
            "/usr/bin/python3".into()
        };
        let arguments: Vec<JsString> = if case == "null-arg" {
            vec![JsString::from_utf16(vec![0x61, 0, 0x62])]
        } else {
            vec![
                fixture.to_str().unwrap().into(),
                case.into(),
                marker.to_str().unwrap().into(),
            ]
        };
        let mut request =
            JsValue::from(json!({"operation":"sync","bin":"","temporary":state.path(),"options":options}));
        request
            .as_object_mut()
            .unwrap()
            .insert("program".into(), JsValue::String(program.clone()));
        request
            .as_object_mut()
            .unwrap()
            .insert("arguments".into(), to_value(&arguments).unwrap());
        let closed_timeout = (case == "closed").then(|| closed_timeout_result(&request));
        let (expected, expected_signal) =
            spawn_with_markers("Node", &marker, closed_timeout.as_ref(), || source.request(&request));
        let cwd: Option<PathBuf> = options["cwd"].as_str().map(PathBuf::from);
        let (actual, actual_signal) = spawn_with_markers("Rust", &marker, closed_timeout.as_ref(), || {
            spawn_native(
                &program,
                &arguments,
                SpawnSyncOptions {
                    cwd: cwd.as_deref(),
                    timeout: options["timeout"].as_u64().map(Duration::from_millis),
                    max_buffer: options["maxBuffer"].as_u64().map(|value| value as usize),
                    kill_signal: if options["killSignal"] == "SIGKILL" {
                        rustix::process::Signal::KILL
                    } else {
                        rustix::process::Signal::TERM
                    },
                    ..Default::default()
                },
            )
        });
        if actual != expected {
            failures.push(format!("{case}/{options}: actual={actual:?}, expected={expected:?}"));
        }
        if actual_signal != expected_signal {
            failures.push(format!(
                "{case}/{options}: signal actual={actual_signal:?}, expected={expected_signal:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn spawn_native(program: &JsString, arguments: &[JsString], options: SpawnSyncOptions<'_>) -> JsValue {
    match spawn_sync(program, arguments, options) {
        Ok(output) => JsValue::from(
            json!({"pidPresent":output.pid>0,"status":output.status,"signal":output.signal,"stdout":output.stdout,"stderr":output.stderr,"error":output.error.map(|error|error.value().to_serde().unwrap())}),
        ),
        Err(error) => {
            let mut value = pi_js_compat::js_json::JsObject::new();
            value.insert("error".into(), error.value());
            JsValue::Object(value)
        }
    }
}

fn closed_timeout_result(request: &JsValue) -> JsValue {
    let request = request.to_serde().unwrap();
    let program = request["program"].as_str().unwrap();
    let syscall = format!("spawnSync {program}");
    JsValue::from(json!({
        "pidPresent": true,
        "status": 0,
        "signal": null,
        "stdout": [],
        "stderr": [],
        "error": {
            "name": "Error",
            "message": format!("{syscall} ETIMEDOUT"),
            "errno": -rustix::io::Errno::TIMEDOUT.raw_os_error(),
            "code": "ETIMEDOUT",
            "syscall": syscall,
            "path": program,
            "spawnargs": request["arguments"],
        },
    }))
}

const MAX_CLOSED_SETUP_ATTEMPTS: usize = 4;

fn spawn_with_markers(
    side: &str,
    marker: &Path,
    closed_timeout: Option<&JsValue>,
    mut spawn: impl FnMut() -> JsValue,
) -> (JsValue, Option<String>) {
    let Some(handled_timeout) = closed_timeout else {
        return (spawn(), read_and_remove_marker(marker));
    };
    let ready_marker = marker.with_extension("ready");
    let mut unhandled_timeout = handled_timeout.clone();
    let fields = unhandled_timeout.as_object_mut().unwrap();
    fields.insert("status".into(), JsValue::Null);
    fields.insert("signal".into(), JsValue::String("SIGTERM".into()));
    for attempt in 1..=MAX_CLOSED_SETUP_ATTEMPTS {
        let result = spawn();
        let signal = read_and_remove_marker(marker);
        if read_and_remove_marker(&ready_marker).is_some() {
            assert_eq!(&result, handled_timeout, "{side} closed-stdio timeout after readiness");
            assert_eq!(signal.as_deref(), Some("SIGTERM"), "{side} closed-stdio handler marker");
            return (result, signal);
        }
        // The synchronous deadline can expire before Python closes both pipes.
        // Retry only the exact timeout result, with proof of termination before readiness.
        let pre_ready_timeout = match signal.as_deref() {
            None => result == unhandled_timeout,
            Some("SIGTERM") => &result == handled_timeout,
            _ => false,
        };
        assert!(
            pre_ready_timeout,
            "{side} closed-stdio fixture did not become ready or prove pre-readiness timeout: \
             result={result:?}, signal marker={signal:?}"
        );
        eprintln!(
            "{side} closed-stdio fixture setup attempt {attempt}/{MAX_CLOSED_SETUP_ATTEMPTS}: \
             timeout before readiness (signal marker={signal:?})"
        );
    }
    panic!("{side} closed-stdio: no qualified run after {MAX_CLOSED_SETUP_ATTEMPTS} pre-readiness timeouts");
}

fn read_and_remove_marker(path: &Path) -> Option<String> {
    match std::fs::read_to_string(path) {
        Ok(contents) => {
            std::fs::remove_file(path).unwrap_or_else(|error| panic!("remove marker {path:?}: {error}"));
            Some(contents)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("read marker {path:?}: {error}"),
    }
}

#[test]
fn explicit_sync_stdio_and_input_match_node() {
    use pi_coding_agent::utils::child_process::{ChildStdio, ChildStdioOptions};
    let state = tempfile::tempdir().unwrap();
    std::fs::write(state.path().join("config.json"), "{}").unwrap();
    let mut source = oracle::TsOracle::spawn_with_environment(
        "clipboard-image-module-oracle.mts",
        "packages/coding-agent/src",
        &[("PI_CLIPBOARD_MATRIX_STATE", state.path().as_os_str().to_owned())],
    );
    for (script, stdio, input, timeout) in [
        (
            "import sys; sys.stdout.buffer.write(sys.stdin.buffer.read()); sys.stderr.write('ignored')",
            ["pipe", "null", "ignore"],
            Some("input\x00bytes".to_owned()),
            None,
        ),
        (
            "import sys; print('ignored'); print('ignored',file=sys.stderr)",
            ["ignore", "ignore", "ignore"],
            None,
            None,
        ),
        (
            "import time; time.sleep(5)",
            ["pipe", "ignore", "ignore"],
            Some("x".repeat(4 * 1024 * 1024)),
            Some(100),
        ),
    ] {
        let args = vec![JsString::from("-c"), JsString::from(script)];
        let node_stdio: Vec<_> = stdio
            .iter()
            .map(|mode| {
                if *mode == "null" {
                    serde_json::Value::Null
                } else {
                    json!(mode)
                }
            })
            .collect();
        let mut options = json!({"stdio":node_stdio});
        if let Some(input) = &input {
            options["input"] = json!(input);
        }
        if let Some(timeout) = timeout {
            options["timeout"] = json!(timeout);
        }
        let request = JsValue::from(
            json!({"operation":"sync","bin":"","temporary":state.path(),"program":"/usr/bin/python3","arguments":["-c",script],"options":options}),
        );
        let expected = source.request(&request);
        let mode = |mode: &str| match mode {
            "pipe" => ChildStdio::Pipe,
            "ignore" => ChildStdio::Ignore,
            "null" => ChildStdio::Null,
            _ => unreachable!(),
        };
        let output = spawn_sync(
            &"/usr/bin/python3".into(),
            &args,
            SpawnSyncOptions {
                stdio: ChildStdioOptions {
                    stdin: mode(stdio[0]),
                    stdout: mode(stdio[1]),
                    stderr: mode(stdio[2]),
                },
                input: input.as_deref().map(str::as_bytes),
                timeout: timeout.map(Duration::from_millis),
                ..Default::default()
            },
        )
        .unwrap();
        let actual = JsValue::from(
            json!({"pidPresent":output.pid>0,"status":output.status,"signal":output.signal,"stdout":output.stdout,"stderr":output.stderr,"error":output.error.map(|error|error.value().to_serde().unwrap())}),
        );
        assert_eq!(actual, expected, "stdio/input script {script}");
    }
}
