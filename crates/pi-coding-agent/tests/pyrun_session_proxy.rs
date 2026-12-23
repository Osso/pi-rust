use pi_coding_agent::bundled_extensions::pyrun::runner::{
    CanonicalPyrunEvalParams, CanonicalPyrunEvalResult, PiRequest, PyrunProgressCallback, PyrunRunnerOptions,
};
use pi_coding_agent::bundled_extensions::pyrun::session_proxy::{
    PyrunSessionClient, PyrunSessionProxyTarget, ensure_pyrun_session_proxy_with_executable, release_pyrun_session,
};
use pi_coding_agent::core::extensions::types::BoxFuture;
use pi_coding_agent::core::runtime_process::read_process_identity;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue as Value};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const BUSY_ERROR: &str = "Pyrun session work is busy with another evaluation. Wait for it to finish (wait_agent if it moved to the background), cancel its background job with close_agent, or use another session_id. Do not kill the runner process.";

static PROXY_START_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn ensure_proxy(target: PyrunSessionProxyTarget, idle_ms: Option<u64>) -> std::path::PathBuf {
    let _guard = PROXY_START_LOCK.lock().await;
    let previous = pi_js_compat::process_env::get("PI_PYRUN_SESSION_IDLE_MS");
    match idle_ms {
        Some(value) => pi_js_compat::process_env::set("PI_PYRUN_SESSION_IDLE_MS", &value.to_string()),
        None => pi_js_compat::process_env::remove("PI_PYRUN_SESSION_IDLE_MS"),
    }
    let result =
        ensure_pyrun_session_proxy_with_executable(target, std::path::PathBuf::from(env!("CARGO_BIN_EXE_pi"))).await;
    match previous {
        Some(value) => pi_js_compat::process_env::set("PI_PYRUN_SESSION_IDLE_MS", &value),
        None => pi_js_compat::process_env::remove("PI_PYRUN_SESSION_IDLE_MS"),
    }
    result.unwrap()
}

fn write_runner(directory: &Path, body: &str) -> String {
    let path = directory.join("fake-pyrun");
    crate::shared_executable_script::write_executable_script(&path, &format!("#!/usr/bin/env python3\n{body}"));
    path.to_str().expect("utf-8 test path").to_owned()
}

fn params(code: &str, session_id: Option<&str>) -> CanonicalPyrunEvalParams {
    CanonicalPyrunEvalParams {
        code: code.into(),
        session_id: session_id.map(JsString::from),
        ..Default::default()
    }
}

fn owner() -> pi_coding_agent::core::runtime_process::ProcessIdentity {
    read_process_identity(std::process::id()).unwrap()
}

async fn wait_for(predicate: impl Fn() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(target_os = "linux")]
fn process_parent(pid: u32) -> u32 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let command_end = stat.rfind(')').unwrap();
    stat[command_end + 2..]
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap()
}

fn target(directory: &TempDir, runner: &str) -> PyrunSessionProxyTarget {
    target_at(directory.path(), runner)
}

fn target_at(directory: &Path, runner: &str) -> PyrunSessionProxyTarget {
    PyrunSessionProxyTarget {
        runner_options: PyrunRunnerOptions {
            command: Some(runner.into()),
            args: Some(Vec::new()),
            cwd: Some(directory.to_str().expect("utf-8 test path").into()),
            detached: Some(false),
            ..Default::default()
        },
        session_path: directory
            .join("session.jsonl")
            .to_str()
            .expect("utf-8 test path")
            .into(),
    }
}

fn session_client(socket: std::path::PathBuf, directory: &TempDir) -> PyrunSessionClient {
    PyrunSessionClient::new(
        socket,
        owner(),
        directory.path().to_str().expect("utf-8 test path").into(),
        "pi-session".into(),
    )
}

async fn evaluate(
    client: &PyrunSessionClient,
    code: &str,
    session_id: Option<&str>,
) -> Result<CanonicalPyrunEvalResult, JsString> {
    client.evaluate(params(code, session_id), None, None, None).await
}

#[tokio::test]
async fn one_proxy_hosts_named_sessions_and_separate_cwd_contexts() {
    let directory = tempfile::tempdir().unwrap();
    let other_cwd = tempfile::tempdir().unwrap();
    let runner = write_runner(
        directory.path(),
        r#"
import json, os, sys
ctx = globals().setdefault("ctx", {})
for line in sys.stdin:
    request = json.loads(line)
    session = request.get("session_id") or "unnamed"
    calls = ctx.get(session, 0) + 1
    ctx[session] = calls
    print(json.dumps({"type":"progress","text":os.getcwd()}), flush=True)
    print(json.dumps({"type":"completed","executed":request["code"],"value":[session,calls,os.getpid(),os.getcwd(),os.getppid()]}), flush=True)
"#,
    );
    let socket = ensure_proxy(target(&directory, &runner), None).await;
    let client = session_client(socket.clone(), &directory);
    let first = evaluate(&client, "first", Some("work")).await.unwrap();
    let second = evaluate(&client, "second", Some("work")).await.unwrap();
    let other_socket = ensure_proxy(target(&directory, &runner), None).await;
    assert_eq!(other_socket, socket);
    let other_client = session_client(other_socket, &directory);
    let other = evaluate(&other_client, "other", Some("other")).await.unwrap();
    let different_cwd_client = session_client(socket.clone(), &other_cwd);
    let different_cwd = evaluate(&different_cwd_client, "different cwd", Some("work"))
        .await
        .unwrap();

    let first_value = first.value.as_ref().unwrap();
    let second_value = second.value.as_ref().unwrap();
    let other_value = other.value.as_ref().unwrap();
    let different_cwd_value = different_cwd.value.as_ref().unwrap();
    assert_eq!(
        (first_value[0].clone(), first_value[1].clone()),
        (json!("work"), json!(1))
    );
    assert_eq!(
        (second_value[0].clone(), second_value[1].clone()),
        (json!("work"), json!(2))
    );
    assert_eq!(
        (other_value[0].clone(), other_value[1].clone()),
        (json!("other"), json!(1))
    );
    assert_eq!(different_cwd_value[0], json!("work"));
    assert_eq!(different_cwd_value[1], json!(1));
    assert_eq!(first_value[3], json!(directory.path().to_str().unwrap()));
    assert_eq!(different_cwd_value[3], json!(other_cwd.path().to_str().unwrap()));
    assert_eq!(first_value[4], second_value[4]);
    assert_eq!(first_value[4], other_value[4]);
    assert_eq!(first_value[4], different_cwd_value[4]);
    #[cfg(target_os = "linux")]
    assert_ne!(
        process_parent(first_value[4].as_u64().unwrap() as u32),
        std::process::id()
    );
    assert_eq!(first_value[2], second_value[2]);
    assert_ne!(first_value[2], other_value[2]);
    assert_ne!(first_value[2], different_cwd_value[2]);
}

#[tokio::test]
async fn busy_named_session_rejects_immediately_and_disconnect_cancels_python() {
    let directory = tempfile::tempdir().unwrap();
    let started = directory.path().join("started");
    let cancelled = directory.path().join("cancelled");
    let runner = write_runner(
        directory.path(),
        &format!(
            r#"
import json, signal, sys, time
from pathlib import Path
signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
for line in sys.stdin:
    request = json.loads(line)
    Path({started:?}).write_text("started")
    if request["code"] == "long":
        try:
            while True: time.sleep(0.01)
        finally:
            Path({cancelled:?}).write_text("cancelled")
    else:
        print(json.dumps({{"type":"completed","value":"after"}}), flush=True)
"#,
        ),
    );
    let socket = ensure_proxy(target(&directory, &runner), None).await;
    let client = session_client(socket.clone(), &directory);
    let long_client = session_client(socket, &directory);
    let long = tokio::spawn(async move {
        long_client
            .evaluate(params("long", Some("work")), None, None, None)
            .await
    });
    wait_for(|| started.exists(), "long evaluation").await;
    let error = evaluate(&client, "busy", Some("work")).await.unwrap_err();
    assert_eq!(error, BUSY_ERROR);
    long.abort();
    let _ = long.await;
    wait_for(|| cancelled.exists(), "disconnect cancellation").await;
    let after = evaluate(&client, "after", Some("work")).await.unwrap();
    assert_eq!(after.result_type, "completed");
}

#[tokio::test]
async fn named_session_relays_progress_and_pi_bridge_replies() {
    let directory = tempfile::tempdir().unwrap();
    let runner = write_runner(
        directory.path(),
        r#"
import json, sys
for line in sys.stdin:
    request = json.loads(line)
    print(json.dumps({"type":"console","text":"progress"}), flush=True)
    print(json.dumps({"type":"pi_request","id":1,"method":"echo","params":{"x":1}}), flush=True)
    reply = json.loads(sys.stdin.readline())
    print(json.dumps({"type":"completed","value":reply}), flush=True)
"#,
    );
    let socket = ensure_proxy(target(&directory, &runner), None).await;
    let client = session_client(socket, &directory);
    let updates = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&updates);
    let handler = Arc::new(|request: PiRequest| {
        assert_eq!(request.method, "echo");
        Box::pin(async move { Ok(Some(json!({"ok":true}))) })
            as BoxFuture<'static, Result<Option<Value>, pi_coding_agent::core::extensions::types::HandlerError>>
    });
    let callback: PyrunProgressCallback = Arc::new(move |update| {
        captured.lock().unwrap().push(update.raw);
        Ok(())
    });
    let result = client
        .evaluate(params("bridge", Some("work")), Some(callback), None, Some(handler))
        .await
        .unwrap();
    assert_eq!(result.value, Some(json!({"id":1,"result":{"ok":true}})));
    assert_eq!(
        updates.lock().unwrap().as_slice(),
        &[json!({"type":"console","text":"progress"})]
    );
}

#[tokio::test]
async fn named_session_routes_concurrent_pi_bridge_replies_by_id() {
    let directory = tempfile::tempdir().unwrap();
    let runner = write_runner(
        directory.path(),
        r#"
import json, sys
for line in sys.stdin:
    request = json.loads(line)
    for n in (1, 2, 3):
        print(json.dumps({"type":"pi_request","id":n,"method":"echo","params":{"n":n}}), flush=True)
    replies = [json.loads(sys.stdin.readline()) for _ in range(3)]
    print(json.dumps({"type":"completed","value":{"order":[r["id"] for r in replies],"byId":{str(r["id"]):r["result"] for r in replies}}}), flush=True)
"#,
    );
    let socket = ensure_proxy(target(&directory, &runner), None).await;
    let client = session_client(socket, &directory);
    let handler = Arc::new(|request: PiRequest| {
        let n = request.params["n"].as_f64().unwrap();
        Box::pin(async move {
            // Later requests answer first, so replies arrive out of request order.
            tokio::time::sleep(Duration::from_millis(((4.0 - n) * 150.0) as u64)).await;
            Ok(Some(json!({"n": n})))
        }) as BoxFuture<'static, Result<Option<Value>, pi_coding_agent::core::extensions::types::HandlerError>>
    });
    let result = client
        .evaluate(params("bridge", Some("work")), None, None, Some(handler))
        .await
        .unwrap();
    assert_eq!(
        result.value,
        Some(json!({"order":[3,2,1],"byId":{"1":{"n":1},"2":{"n":2},"3":{"n":3}}}))
    );
}

#[tokio::test]
async fn idle_named_session_exits_and_restarts_with_empty_context() {
    let directory = tempfile::tempdir().unwrap();
    let runner = write_runner(
        directory.path(),
        r#"
import json, os, sys
ctx = globals().setdefault("ctx", {})
for line in sys.stdin:
    ctx["calls"] = ctx.get("calls", 0) + 1
    print(json.dumps({"type":"completed","value":[ctx["calls"],os.getpid()]}), flush=True)
"#,
    );
    let socket = ensure_proxy(target(&directory, &runner), Some(500)).await;
    let client = session_client(socket.clone(), &directory);
    let first = evaluate(&client, "first", Some("work")).await.unwrap();
    wait_for(|| !socket.exists(), "idle proxy cleanup").await;
    let restarted = ensure_proxy(target(&directory, &runner), Some(500)).await;
    assert_eq!(restarted, socket);
    let second = evaluate(&client, "second", Some("work")).await.unwrap();
    assert_eq!(first.value.as_ref().unwrap()[0], json!(1));
    assert_eq!(second.value.as_ref().unwrap()[0], json!(1));
    assert_ne!(first.value.as_ref().unwrap()[1], second.value.as_ref().unwrap()[1]);
}

/// A busy Python finishes its evaluation before the release stops it, and the same name in
/// another Pi session keeps its context.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_released_pi_session_loses_only_its_own_contexts() {
    let directory = tempfile::tempdir().unwrap();
    let runner = write_runner(
        directory.path(),
        r#"
import json, os, sys, time
from pathlib import Path
calls = 0
for line in sys.stdin:
    calls += 1
    if json.loads(line)["code"] == "hold":
        Path("started").touch()
        while not Path("finish").exists():
            if not Path.cwd().is_dir():
                sys.exit("fixture removed")
            time.sleep(0.02)
    print(json.dumps({"type":"completed","value":[calls,os.getpid()]}), flush=True)
"#,
    );
    let target = target(&directory, &runner);
    let socket = ensure_proxy(target.clone(), None).await;
    let client_of = |pi_session: &str| {
        PyrunSessionClient::new(
            socket.clone(),
            owner(),
            directory.path().to_str().unwrap().into(),
            pi_session.into(),
        )
    };
    let (parent, child) = (client_of("parent"), client_of("child"));
    let kept = evaluate(&parent, "count", Some("work")).await.unwrap().value.unwrap();
    let idle = evaluate(&child, "count", Some("work")).await.unwrap().value.unwrap();
    assert_eq!(
        (&kept[0], &idle[0]),
        (&json!(1), &json!(1)),
        "the sessions share a context"
    );
    let busy = client_of("child");
    let held = tokio::spawn(async move { evaluate(&busy, "hold", Some("busy")).await });
    let started = directory.path().join("started");
    wait_for(|| started.exists(), "busy interpreter").await;

    release_pyrun_session(&target, &"child".into()).await.unwrap();
    let process = |value: &Value| std::path::PathBuf::from(format!("/proc/{}", value[1].as_u64().unwrap()));
    wait_for(|| !process(&idle).exists(), "idle interpreter of the released session").await;
    assert!(!held.is_finished());
    std::fs::write(directory.path().join("finish"), "").unwrap();
    let finished = held.await.unwrap().unwrap().value.unwrap();
    wait_for(
        || !process(&finished).exists(),
        "busy interpreter of the released session",
    )
    .await;

    let resumed = evaluate(&child, "count", Some("work")).await.unwrap().value.unwrap();
    assert_eq!(resumed[0], json!(1));
    let parent_again = evaluate(&parent, "count", Some("work")).await.unwrap().value.unwrap();
    assert_eq!(parent_again[0], json!(2));
    assert_eq!(parent_again[1], kept[1]);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_idle_interpreter_is_reaped_while_another_name_is_busy() {
    let directory = tempfile::tempdir().unwrap();
    let runner = write_runner(
        directory.path(),
        r#"
import json, os, sys, time
from pathlib import Path
for line in sys.stdin:
    request = json.loads(line)
    if request['code'] == 'hold':
        Path('started').write_text(str(os.getpid()))
        deadline = time.monotonic() + 15
        while not Path('release').exists():
            if time.monotonic() >= deadline:
                sys.exit('missing release')
            time.sleep(0.02)
    print(json.dumps({'type':'completed','value':os.getpid()}), flush=True)
"#,
    );
    let socket = ensure_proxy(target(&directory, &runner), Some(500)).await;
    let active = session_client(socket.clone(), &directory);
    let held = tokio::spawn(async move { evaluate(&active, "hold", Some("active")).await.unwrap() });
    let started = directory.path().join("started");
    wait_for(|| started.exists(), "active interpreter").await;
    let client = session_client(socket.clone(), &directory);
    let idle = evaluate(&client, "finish", Some("idle")).await.unwrap();
    let idle_pid = idle.value.unwrap().as_u64().unwrap();
    let path = std::path::PathBuf::from(format!("/proc/{idle_pid}"));
    assert!(path.exists());
    wait_for(|| !path.exists(), "idle interpreter to be reaped").await;
    assert!(socket.exists());
    assert!(!held.is_finished());
    std::fs::write(directory.path().join("release"), "").unwrap();
    let active_pid = std::fs::read_to_string(started).unwrap().parse::<u64>().unwrap();
    let result = tokio::time::timeout(Duration::from_secs(5), held)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.value, Some(json!(active_pid)));
    assert_ne!(active_pid, idle_pid);
    wait_for(|| !socket.exists(), "proxy exit after both names expire").await;
}

#[tokio::test]
async fn proxy_exits_after_its_owner_is_gone_and_python_is_idle() {
    let directory = tempfile::tempdir().unwrap();
    let runner = write_runner(
        directory.path(),
        r#"
import json, sys
for line in sys.stdin:
    print(json.dumps({"type":"completed","value":42}), flush=True)
"#,
    );
    let mut owner_process = Command::new("sleep").arg("30").spawn().unwrap();
    let owner_identity = read_process_identity(owner_process.id()).unwrap();
    owner_process.kill().unwrap();
    owner_process.wait().unwrap();

    let socket = ensure_proxy(target(&directory, &runner), None).await;
    let client = PyrunSessionClient::new(
        socket.clone(),
        owner_identity,
        directory.path().to_str().expect("utf-8 test path").into(),
        "pi-session".into(),
    );
    evaluate(&client, "finish", Some("work")).await.unwrap();
    wait_for(|| !socket.exists(), "proxy exit after owner shutdown").await;
}

#[tokio::test]
async fn concurrent_ensures_share_one_proxy_start() {
    let directory = tempfile::tempdir().unwrap();
    let runner = write_runner(
        directory.path(),
        r#"
import json, os, sys
for line in sys.stdin:
    print(json.dumps({"type":"completed","value":os.getpid()}), flush=True)
"#,
    );
    let target = target(&directory, &runner);
    let executable = std::path::PathBuf::from(env!("CARGO_BIN_EXE_pi"));
    let (first, second) = tokio::join!(
        ensure_pyrun_session_proxy_with_executable(target.clone(), executable.clone()),
        ensure_pyrun_session_proxy_with_executable(target, executable),
    );
    assert_eq!(first.unwrap(), second.unwrap());
}

#[tokio::test]
async fn a_new_owner_takes_over_a_named_session_before_the_old_owner_is_reaped() {
    let directory = tempfile::tempdir().unwrap();
    let runner = write_runner(
        directory.path(),
        r#"
import json, os, sys
ctx = globals().setdefault("ctx", {})
for line in sys.stdin:
    ctx["calls"] = ctx.get("calls", 0) + 1
    print(json.dumps({"type":"completed","value":[ctx["calls"],os.getpid()]}), flush=True)
"#,
    );
    let mut old_owner = Command::new("sleep").arg("30").spawn().unwrap();
    let old_identity = read_process_identity(old_owner.id()).unwrap();
    old_owner.kill().unwrap();
    old_owner.wait().unwrap();
    let socket = directory.path().join("transfer.sock");
    let target = target(&directory, &runner);
    let config = json!({
        "owner": old_identity,
        "runnerOptions": target.runner_options,
        "socketPath": socket.to_str().unwrap(),
    });
    let mut proxy = Command::new(env!("CARGO_BIN_EXE_pi"))
        .arg("--internal-pyrun-session-proxy")
        .current_dir(directory.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        proxy.stdin.as_mut().unwrap(),
        format!("{}\n", json::stringify_lossless(&config)).as_bytes(),
    )
    .unwrap();
    drop(proxy.stdin.take());
    wait_for(|| socket.exists(), "proxy listener").await;
    let client = session_client(socket.clone(), &directory);
    let first = evaluate(&client, "first", Some("work")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(2_200)).await;
    let second = evaluate(&client, "second", Some("work")).await.unwrap();
    assert_eq!(first.value.as_ref().unwrap()[0], json!(1));
    assert_eq!(second.value.as_ref().unwrap()[0], json!(2));
    assert_eq!(first.value.as_ref().unwrap()[1], second.value.as_ref().unwrap()[1]);
    proxy.kill().unwrap();
    proxy.wait().unwrap();
}

#[tokio::test]
async fn pre_aborted_named_session_does_not_connect() {
    let directory = tempfile::tempdir().unwrap();
    let runner = write_runner(directory.path(), "import sys\nsys.stdin.readline()\n");
    let socket = ensure_proxy(target(&directory, &runner), None).await;
    let client = session_client(socket, &directory);
    let abort = AbortSignal::abort(None);
    let error = client
        .evaluate(params("never", Some("work")), None, Some(abort), None)
        .await
        .unwrap_err();
    assert_eq!(error, "Pyrun evaluation aborted");
}

const SERVICE_PROOF_RUNNER: &str = r#"
import json, sys, time
context = {}
for line in sys.stdin:
    request = json.loads(line)
    if request["code"] == "set":
        context["value"] = 41
    else:
        time.sleep(2)
    print(json.dumps({"type":"completed","executed":request["code"],"value":context.get("value", 0) + (request["code"] != "set")}), flush=True)
"#;

/// Child for `named_context_and_running_evaluation_survive_owner_service_stop`: runs as the
/// systemd user service that owns the proxy, sets a named context, publishes the socket and waits.
#[tokio::test]
#[ignore = "started by named_context_and_running_evaluation_survive_owner_service_stop"]
async fn owner_service_child() {
    let directory = Path::new(&std::env::var("PI_PYRUN_SERVICE_PROOF_DIR").unwrap()).to_owned();
    let runner = directory.join("fake-pyrun").to_str().unwrap().to_owned();
    // A short idle limit lets the proxy exit soon after the proof's last evaluation.
    let socket = ensure_proxy(target_at(&directory, &runner), Some(5_000)).await;
    let client = PyrunSessionClient::new(
        socket.clone(),
        owner(),
        directory.to_str().unwrap().into(),
        "pi-session".into(),
    );
    assert_eq!(
        evaluate(&client, "set", Some("proof")).await.unwrap().value,
        Some(json!(41))
    );
    std::fs::write(directory.join("socket.tmp"), socket.to_str().unwrap()).unwrap();
    std::fs::rename(directory.join("socket.tmp"), directory.join("socket")).unwrap();
    tokio::time::sleep(Duration::from_secs(60)).await;
}

/// Live proof on the real systemd user manager (the test sandbox has no user bus): run the
/// suite_extensions binary outside the sandbox with `--ignored --exact` and this test's path.
/// Stopping the owning service kills its cgroup; the proxy must survive in its own scope, keep
/// the named context, and finish an evaluation that was running during the stop.
#[tokio::test]
#[ignore = "needs the real systemd user manager"]
async fn named_context_and_running_evaluation_survive_owner_service_stop() {
    let directory = tempfile::tempdir().unwrap();
    write_runner(directory.path(), SERVICE_PROOF_RUNNER);
    let unit = format!("pi-pyrun-proxy-proof-{}", std::process::id());
    let status = Command::new("systemd-run")
        .args(["--user", "--quiet", "--collect", "-p", "KillMode=control-group"])
        .arg(format!("--unit={unit}"))
        .arg(format!(
            "--setenv=PI_PYRUN_SERVICE_PROOF_DIR={}",
            directory.path().display()
        ))
        .arg(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "pyrun_session_proxy::owner_service_child"])
        .status()
        .unwrap();
    assert!(status.success());
    let published = directory.path().join("socket");
    wait_for(|| published.exists(), "the service to start the proxy").await;
    let socket = std::path::PathBuf::from(std::fs::read_to_string(&published).unwrap());
    let client = PyrunSessionClient::new(
        socket,
        owner(),
        directory.path().to_str().unwrap().into(),
        "pi-session".into(),
    );
    let running = tokio::spawn(async move { evaluate(&client, "add one", Some("proof")).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let stopped = Command::new("systemctl")
        .args(["--user", "stop", &unit])
        .status()
        .unwrap();
    assert!(stopped.success());
    let result = running
        .await
        .unwrap()
        .expect("the running evaluation survives the service stop");
    assert_eq!(
        result.value,
        Some(json!(42)),
        "the named context survives the service stop"
    );
}
