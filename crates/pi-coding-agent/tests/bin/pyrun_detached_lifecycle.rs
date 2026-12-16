//! Own the real initial launch and the internal runner dispatch in one executable.
use crate::shared_bundled as bundled;
use pi_ai::request::BoxFuture;
use pi_coding_agent::bundled_extensions::pyrun::{
    detached_evaluation::{DurablePyrunEvaluationInput, run_durable_detachable_pyrun_evaluation},
    detached_runner::run_detached_pyrun_runner,
    eval_tool::PyrunEvalParams,
    runner::PyrunRunnerOptions,
    session_proxy::{PYRUN_SESSION_PROXY_MODE, run_pyrun_session_proxy},
};
use pi_coding_agent::core::{
    extensions::create_extension_runtime,
    multi_agent_store::{AgentLifecycle, MultiAgentStore, MultiAgentStoreOptions},
    session_control_db::read_multi_agent_agent,
    session_manager::SessionManager,
    tool_detach_registry::ToolDetachRegistry,
};
use pi_coding_agent::internal_runner::{DetachedRunnerHost, run_internal_detached_runner};
use pi_js_compat::{js_json as json, js_json::JsString};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

struct RunnerHost;
impl DetachedRunnerHost for RunnerHost {
    fn run_bash<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, Result<(), JsString>> {
        Box::pin(async { Err("unexpected bash runner in Pyrun fixture".into()) })
    }
    fn run_pyrun<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, Result<(), JsString>> {
        Box::pin(async move { run_detached_pyrun_runner(path).await.map(|_| ()) })
    }
}

#[path = "../support/custom_harness.rs"]
mod custom_harness;

fn main() {
    if custom_harness::answer_list_request("pyrun_detached_lifecycle") {
        return;
    }
    pi_coding_agent::utils::uncaught::install_uncaught_handler();
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.first().map(String::as_str) == Some(PYRUN_SESSION_PROXY_MODE) {
        if let Err(error) = run_pyrun_session_proxy() {
            eprintln!("{}", json::encode_node_utf8(&error));
            std::process::exit(1);
        }
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    if let Some(outcome) = runtime
        .block_on(run_internal_detached_runner(&args, &RunnerHost))
        .unwrap()
    {
        std::process::exit(outcome.exit_code.unwrap_or(0));
    }
    runtime.block_on(async {
        run_fresh_evaluation(FreshRun::Foreground).await;
        run_fresh_evaluation(FreshRun::Detached).await;
        run_fresh_evaluation(FreshRun::DetachedCompletesBeforeObserved).await;
        run_named_evaluations().await;
    });
    println!("PASS: fresh and named Pyrun evaluations complete through the real runner");
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FreshRun {
    Foreground,
    Detached,
    /// The detached job finalizes before the evaluation loop observes the detach.
    DetachedCompletesBeforeObserved,
}

async fn run_fresh_evaluation(run: FreshRun) {
    let detach = run != FreshRun::Foreground;
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap();
    let control_path: JsString = directory.path().join("control.sqlite").to_str().unwrap().into();
    let (session_path, store, harness) = create_pyrun_lifecycle_harness(cwd, &control_path).await;
    let mut ctx = harness.context();
    ctx.tool_execution_started_at = Some(pi_js_compat::date::js_now_millis());
    let registry = Arc::new(ToolDetachRegistry::new());
    let runner_path = directory.path().join("runner.py");
    std::fs::write(&runner_path, "import json,sys,time,pathlib\nrequest=json.loads(sys.stdin.readline())\nprint(json.dumps({'type':'progress','message':'ready'}),flush=True)\nif request['code']=='detached':\n while not pathlib.Path(sys.argv[1]).exists(): time.sleep(0.01)\nprint(json.dumps({'type':'completed','executed':request['code'],'value':42}),flush=True)\n").unwrap();
    let release = directory.path().join("release");
    let script_root = std::path::Path::new(&json::encode_node_utf8(&session_path))
        .file_stem()
        .unwrap()
        .to_owned();
    let artifacts = directory.path().join("detached-jobs").join(script_root).join("pyrun_1");
    assert!(!artifacts.exists(), "the test must launch, not replay or resume");
    let detach_registry = registry.clone();
    let release_output = release.clone();
    let callback_control_path = control_path.clone();
    let callback_session_path = session_path.clone();
    let result = run_durable_detachable_pyrun_evaluation(DurablePyrunEvaluationInput {
        agent_id: Some("pyrun_1".into()),
        ctx,
        detach_registry: registry.clone(),
        dispatch_pi_request: Arc::new(|_, _, _, _| Box::pin(async { Ok(None) })),
        on_update: Some(Arc::new(move |_| {
            if detach {
                assert!(detach_registry.detach_running().unwrap());
                std::fs::write(&release_output, "ready").unwrap();
                if run == FreshRun::DetachedCompletesBeforeObserved {
                    block_until_job_completed(&callback_control_path, &callback_session_path);
                }
            }
            Ok(())
        })),
        params: PyrunEvalParams {
            code: if detach { "detached" } else { "foreground" }.into(),
            session_id: None,
            ..Default::default()
        },
        pi_bridge_enabled: false,
        tool_call_id: Some("fresh-call".into()),
        runner_options: PyrunRunnerOptions {
            command: Some("python3".into()),
            args: Some(vec![
                runner_path.to_str().unwrap().into(),
                release.to_str().unwrap().into(),
            ]),
            ..Default::default()
        },
        signal: None,
        store,
    })
    .await
    .unwrap();
    assert!(!registry.has_running());
    let details = result.details.unwrap();
    if detach {
        assert_eq!(
            details["type"],
            json!("detached"),
            "{}",
            json::stringify_lossless(&details)
        );
        assert_eq!(details["backgroundJobId"], json!("pyrun_1"));
        wait_for_completed_job(&control_path, &session_path).await;
    } else {
        assert_eq!(details["value"], json!(42));
        assert_eq!(
            std::fs::read_to_string(artifacts.join("foreground-completed")).unwrap(),
            "completed\n"
        );
    }
    assert_runner_settled_once(&artifacts, if detach { "detached" } else { "foreground" }).await;
}

/// The artifact log holds exactly one result for the evaluated code, and the runner exits.
async fn assert_runner_settled_once(artifacts: &std::path::Path, executed: &str) {
    let records = std::fs::read_to_string(artifacts.join("output.log"))
        .unwrap()
        .lines()
        .map(|line| json::parse_lossless(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        records
            .iter()
            .filter(|record| record["kind"] == json!("result"))
            .count(),
        1
    );
    assert_eq!(records.last().unwrap()["result"]["value"], json!(42));
    assert_eq!(records.last().unwrap()["result"]["executed"], json!(executed));
    let manifest = pi_coding_agent::bundled_extensions::pyrun::detached_runner::read_detached_pyrun_launch_manifest(
        &artifacts.join("launch.json").to_str().unwrap().into(),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while pi_coding_agent::core::detached_bash_runner::is_process_identity_alive(&manifest.data.runner_process_identity)
    {
        assert!(Instant::now() < deadline, "fresh runner did not exit after settlement");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn create_pyrun_lifecycle_harness(
    cwd: &str,
    control_path: &JsString,
) -> (JsString, Arc<MultiAgentStore>, bundled::Harness) {
    let mut session = SessionManager::create(&cwd.into(), Some(&cwd.into()), None).unwrap();
    session
        .set_metadata_control_db_path(Some(control_path), Default::default())
        .unwrap();
    let session_path: JsString = session.get_session_file().unwrap().into();
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    store.set_persistence_session_manager(Some(&session));
    let mut options = bundled::HarnessOptions::new(cwd);
    options.session_manager = Arc::new(Mutex::new(session));
    let harness = bundled::Harness::new(Vec::new(), create_extension_runtime(), options).await;
    (session_path, store, harness)
}

async fn run_named_evaluations() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap();
    let control_path: JsString = directory.path().join("control.sqlite").to_str().unwrap().into();
    let (session_path, store, harness) = create_pyrun_lifecycle_harness(cwd, &control_path).await;
    let registry = Arc::new(ToolDetachRegistry::new());
    let runner_path = directory.path().join("runner.py");
    std::fs::write(
        &runner_path,
        r#"
import json, os, sys
ctx = globals().setdefault("ctx", {})
for line in sys.stdin:
    request = json.loads(line)
    session = request.get("session_id") or "unnamed"
    ctx["calls"] = ctx.get("calls", 0) + 1
    value = {"calls":ctx["calls"],"cwd":os.getcwd(),"pid":os.getpid(),"session":session}
    if request["code"].startswith("bridge"):
        print(json.dumps({"type":"pi_request","id":1,"method":"echo","params":{"ok":True}}), flush=True)
        value["bridge"] = json.loads(sys.stdin.readline())
    print(json.dumps({"type":"completed","value":value}), flush=True)
"#,
    )
    .unwrap();
    let runner_options = PyrunRunnerOptions {
        command: Some("python3".into()),
        args: Some(vec![runner_path.to_str().unwrap().into()]),
        ..Default::default()
    };
    let script_root = std::path::Path::new(&json::encode_node_utf8(&session_path))
        .file_stem()
        .unwrap()
        .to_owned();
    let job_root = directory.path().join("detached-jobs").join(script_root);
    let mut named_pid = None;
    let mut unnamed_pid = None;
    for (agent_id, session_id, expected_calls) in [
        ("pyrun_5", Some(""), 1),
        ("pyrun_1", Some("work"), 1),
        ("pyrun_2", None, 1),
        ("pyrun_3", Some("work"), 2),
        ("pyrun_4", Some("work"), 3),
    ] {
        let mut ctx = harness.context();
        ctx.tool_execution_started_at = Some(pi_js_compat::date::js_now_millis());
        let result = run_durable_detachable_pyrun_evaluation(DurablePyrunEvaluationInput {
            agent_id: Some(agent_id.into()),
            ctx,
            detach_registry: registry.clone(),
            dispatch_pi_request: Arc::new(|_, _, _, _| Box::pin(async { Ok(Some(json!({"ok": true}))) })),
            on_update: None,
            params: PyrunEvalParams {
                code: if agent_id == "pyrun_4" {
                    format!("bridge {agent_id}")
                } else {
                    format!("probe {agent_id}")
                }
                .into(),
                session_id: session_id.map(JsString::from),
                ..Default::default()
            },
            pi_bridge_enabled: false,
            tool_call_id: Some(format!("call-{agent_id}").into()),
            runner_options: runner_options.clone(),
            signal: None,
            store: store.clone(),
        })
        .await
        .unwrap();
        let value = result.details.unwrap()["value"].clone();
        assert_eq!(value["calls"], json!(expected_calls));
        assert_eq!(value["cwd"], json!(cwd));
        let named_session = session_id.filter(|id| !id.is_empty());
        assert_eq!(value["session"], json!(named_session.unwrap_or("unnamed")));
        if agent_id == "pyrun_4" {
            assert_eq!(value["bridge"], json!({"id": 1, "result": {"ok": true}}));
        }
        assert_session_manifest(&job_root.join(agent_id), session_id);
        let pid = value["pid"].as_u64().unwrap();
        if named_session.is_some() {
            if let Some(previous) = named_pid {
                assert_eq!(pid, previous);
            }
            named_pid = Some(pid);
        } else {
            unnamed_pid = Some(pid);
        }
    }
    assert_ne!(named_pid, unnamed_pid);
    assert!(!registry.has_running());
}

fn assert_session_manifest(job_directory: &std::path::Path, session_id: Option<&str>) {
    use pi_coding_agent::bundled_extensions::pyrun::detached_runner::read_detached_pyrun_launch_manifest;

    let path = job_directory.join("launch.json");
    let manifest = read_detached_pyrun_launch_manifest(&path.to_str().unwrap().into()).unwrap();
    assert_eq!(manifest.data.params.session_id, session_id.map(JsString::from));
    let expects_socket = session_id.is_some_and(|id| !id.is_empty());
    assert_eq!(
        manifest.data.session_socket_path.is_some(),
        expects_socket,
        "session {session_id:?}: the launch manifest must omit the proxy socket for unnamed calls"
    );
}

fn block_until_job_completed(control: &JsString, session: &JsString) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while read_multi_agent_agent(control, session, "pyrun_1")
        .unwrap()
        .is_none_or(|agent| agent.lifecycle != AgentLifecycle::Completed)
    {
        assert!(Instant::now() < deadline, "detached runner did not finalize");
        std::thread::sleep(Duration::from_millis(10));
    }
}

async fn wait_for_completed_job(control: &JsString, session: &JsString) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(agent) = read_multi_agent_agent(control, session, "pyrun_1").unwrap()
            && agent.lifecycle == AgentLifecycle::Completed
        {
            assert_eq!(agent.revision, 2);
            return;
        }
        assert!(Instant::now() < deadline, "fresh detached runner did not finalize");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

// Shared support is compiled once per integration target.
#[path = "../support/bundled.rs"]
pub mod shared_bundled;
#[path = "../support/extensions.rs"]
pub mod shared_extensions;
