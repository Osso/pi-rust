//! Test-only executable (QA r146 EEE F1/F2): runner-owned bash under a fast output burst. The same
//! binary owns the tool scenarios and the real runner children.
use pi_agent_core::agent::AgentTool;
use pi_agent_core::agent::types::AgentToolUpdateCallback;
use pi_ai::request::BoxFuture;
use pi_coding_agent::core::detached_bash_runner::{read_detached_bash_payload_env, run_detached_bash_runner};
use pi_coding_agent::core::detached_job_runner::{
    DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions,
};
use pi_coding_agent::core::lifecycle_coordinator::{LifecycleCoordinator, LifecycleCoordinatorOptions};
use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};
use pi_coding_agent::core::runtime_process::read_process_identity;
use pi_coding_agent::core::tools::bash::{BashBackgroundJobs, BashTool, BashToolDetachRegistry, BashToolOptions};
use pi_coding_agent::internal_runner::{DetachedRunnerHost, run_internal_detached_runner};
use pi_js_compat::abort::{AbortController, AbortSignal};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct RunnerHost;
impl DetachedRunnerHost for RunnerHost {
    fn run_bash<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, Result<(), JsString>> {
        Box::pin(async move {
            let env = read_detached_bash_payload_env(std::io::stdin()).map_err(|error| error.message().clone())?;
            run_detached_bash_runner(path, &env, None)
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
    if custom_harness::answer_list_request("bash_runner_output_burst") {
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

/// One scenario, run in its own directory.
type BurstCase = fn(PathBuf) -> BoxFuture<'static, ()>;

async fn run_cases() {
    // The test sandbox's TMPDIR is disk-backed; each case deletes its large outputs.
    let temp = tempfile::tempdir().unwrap();
    // The tool's full-output files land in the test directory too.
    pi_js_compat::process_env::set("TMPDIR", temp.path().to_str().unwrap());
    let cases: [(&str, BurstCase); 3] = [
        ("burst_backlog_keeps_peak_memory_bounded", |root| {
            Box::pin(burst_backlog_keeps_peak_memory_bounded(root))
        }),
        ("abort_during_a_burst_returns_promptly_and_stops_the_payload", |root| {
            Box::pin(abort_during_a_burst_returns_promptly_and_stops_the_payload(root))
        }),
        ("large_output_keeps_the_full_output_file_and_tail", |root| {
            Box::pin(large_output_keeps_the_full_output_file_and_tail(root))
        }),
    ];
    for (name, case) in cases {
        let root = temp.path().join(name);
        std::fs::create_dir(&root).unwrap();
        let started = Instant::now();
        case(root.clone()).await;
        std::fs::remove_dir_all(&root).unwrap();
        println!("{name}: ok ({:.1}s)", started.elapsed().as_secs_f64());
    }
}

/// The payload prints `ready` and starts its burst only once the observer has shown `ready`.
const READY_THEN_WAIT_FOR_RELEASE: &str =
    r#"printf 'ready\n'; while [ ! -f "$BASH_TEST_ROOT/release" ]; do sleep 0.01; done"#;

/// QA r146 F1: a backlog read at once made peak memory follow the burst (600 MB -> 1.8 GiB).
/// The first update holds the observer until the whole burst is on disk, so it all waits as one
/// backlog; the peak RSS of this (observer) process must not follow it.
async fn burst_backlog_keeps_peak_memory_bounded(root: PathBuf) {
    const BURST_BYTES: u64 = 400_000_000;
    const MAX_GROWTH_KIB: u64 = 64 * 1024;
    let command = format!(
        r#"{READY_THEN_WAIT_FOR_RELEASE}; yes abcdefghij | head -c {BURST_BYTES}; : > "$BASH_TEST_ROOT/burst-done"; printf 'END\n'"#
    );
    let burst_done = root.join("burst-done");
    let on_update = release_on_ready_update(&root, move || wait_for(|| burst_done.exists(), "the burst to finish"));
    reset_peak_rss();
    let before = peak_rss_kib();

    let result = run_bash(&root, &command, None, on_update).await;

    let growth = peak_rss_kib() - before;
    let text = result_text(&result.expect("burst command succeeds"));
    // 400,000,000 = 36,363,636 lines of 11 bytes + `abcd`.
    assert!(
        text.contains("abcdefghij\nabcdEND\n\n[Showing lines"),
        "tail: {}",
        tail(&text)
    );
    assert!(
        growth < MAX_GROWTH_KIB,
        "peak RSS grew by {growth} KiB for a {BURST_BYTES}-byte backlog"
    );
}

/// QA r146 F2: abort was serviced only after the backlog was processed, and a burst that ended
/// meanwhile returned success. The abort arrives through the observer's runtime, as from RPC/TUI.
async fn abort_during_a_burst_returns_promptly_and_stops_the_payload(root: PathBuf) {
    const BURST_BYTES: u64 = 1_500_000_000;
    const BACKLOG_BYTES: u64 = 300_000_000;
    const MAX_ABORT_LATENCY: Duration = Duration::from_millis(1500);
    let command = format!("{READY_THEN_WAIT_FOR_RELEASE}; yes abcdefghij | head -c {BURST_BYTES}");
    let output_log = root.join("detached-jobs/session/bash_1/output.log");
    let abort = AbortController::new();
    let aborted_at = Arc::new(Mutex::new(None));
    let on_update = abort_once_backlog_reaches(&root, &output_log, BACKLOG_BYTES, &abort, &aborted_at);

    let result = run_bash(&root, &command, Some(abort.signal()), on_update).await;

    let returned_at = Instant::now();
    let error = match result {
        Ok(value) => panic!("an aborted run returned success: {}", tail(&result_text(&value))),
        Err(error) => error.message.to_utf8_lossy(),
    };
    assert!(error.ends_with("Command aborted"), "{}", tail(&error));
    let aborted_at = aborted_at.lock().unwrap().expect("abort was delivered");
    let latency = returned_at - aborted_at;
    assert!(latency < MAX_ABORT_LATENCY, "abort took {latency:?}");
    let size = file_len(&output_log);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(file_len(&output_log), size, "the payload still writes after the abort");
    assert!(size < BURST_BYTES, "the payload finished its burst despite the abort");
}

/// Holds the observer until `backlog_bytes` wait unread, then aborts 100 ms later from a runtime
/// task and records when.
fn abort_once_backlog_reaches(
    root: &Path,
    output_log: &Path,
    backlog_bytes: u64,
    abort: &AbortController,
    aborted_at: &Arc<Mutex<Option<Instant>>>,
) -> AgentToolUpdateCallback {
    let (log, controller, abort_time) = (output_log.to_path_buf(), abort.clone(), aborted_at.clone());
    release_on_ready_update(root, move || {
        wait_for(|| file_len(&log) >= backlog_bytes, "a burst backlog");
        let (controller, abort_time) = (controller.clone(), abort_time.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            *abort_time.lock().unwrap() = Some(Instant::now());
            controller.abort(None);
        });
    })
}

/// Chunked polling still forwards every byte once and in order: the full-output file equals the
/// runner's output and the result shows the true tail.
async fn large_output_keeps_the_full_output_file_and_tail(root: PathBuf) {
    // 4,545,454 lines of `abcdefghij`, a partial `abcdef`, then `END`.
    let command = "yes abcdefghij | head -c 50000000; printf 'END\\n'";
    let result = run_bash(&root, command, None, Arc::new(|_| Ok(()))).await;

    let value = js_json::to_value(&result.expect("large output succeeds")).unwrap();
    let text = value["content"][0]["text"].as_string().unwrap().to_utf8().unwrap();
    assert!(
        text.contains("abcdefghij\nabcdefEND\n\n[Showing lines"),
        "tail: {}",
        tail(&text)
    );
    assert_eq!(value["details"]["truncation"]["totalLines"], json!(4_545_455));
    assert_eq!(value["details"]["truncation"]["totalBytes"], json!(50_000_004));
    let full_output_path = value["details"]["fullOutputPath"]
        .as_string()
        .unwrap()
        .to_utf8()
        .unwrap();
    let runner_output = std::fs::read(root.join("detached-jobs/session/bash_1/output.log")).unwrap();
    assert_eq!(runner_output.len(), 50_000_004);
    assert!(
        std::fs::read(&full_output_path).unwrap() == runner_output,
        "full output differs"
    );
    std::fs::remove_file(full_output_path).unwrap();
}

async fn run_bash(
    root: &Path,
    command: &str,
    signal: Option<AbortSignal>,
    on_update: AgentToolUpdateCallback,
) -> Result<pi_agent_core::agent::AgentToolResult, pi_agent_core::agent::ToolError> {
    let test_root: JsString = root.to_str().unwrap().into();
    let tool = BashTool::with_options(
        test_root.clone(),
        BashToolOptions {
            background_jobs: Some(Arc::new(BashBackgroundJobs {
                get_lifecycle: None,
                lifecycle: Some(controller(root)),
            })),
            detach_registry: Some(Arc::new(BashToolDetachRegistry::default())),
            spawn_hook: Some(Arc::new(move |mut context| {
                context.env.insert("BASH_TEST_ROOT".into(), Some(test_root.clone()));
                Ok(context)
            })),
            ..Default::default()
        },
    );
    let params = json!({"command": command, "timeout": 60});
    tool.execute("runner".into(), params, signal, on_update, None).await
}

fn controller(root: &Path) -> Arc<DetachedJobLifecycleController> {
    let control_db_path: JsString = root.join("control.sqlite").to_str().unwrap().into();
    let session_path: JsString = root.join("session.jsonl").to_str().unwrap().into();
    let coordinator = Arc::new(LifecycleCoordinator::new(LifecycleCoordinatorOptions {
        control_db_path: control_db_path.clone(),
        session_path: session_path.clone(),
        create_agent_id: Arc::new(|| Ok("unused".into())),
        now: Arc::new(|| "2026-12-11T00:00:00.000Z".to_owned()),
        process_identity: read_process_identity(std::process::id()).unwrap(),
    }));
    Arc::new(DetachedJobLifecycleController::new(
        DetachedJobLifecycleControllerOptions {
            artifact_root: root.to_str().unwrap().into(),
            control_db_path,
            session_path,
            coordinator,
            store: Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default())),
            owner_session_id: "main".into(),
            owner_agent_id: None,
            write_bash_launch_manifest: None,
        },
    ))
}

/// At the first update that shows `ready`, releases the payload and runs `react` synchronously on
/// the observer.
fn release_on_ready_update(root: &Path, react: impl Fn() + Send + Sync + 'static) -> AgentToolUpdateCallback {
    let release = root.join("release");
    let fired = AtomicBool::new(false);
    Arc::new(move |update| {
        if result_text(&update).contains("ready") && !fired.swap(true, Ordering::SeqCst) {
            std::fs::write(&release, "release").unwrap();
            react();
        }
        Ok(())
    })
}

fn result_text(result: &pi_agent_core::agent::AgentToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|entry| match entry {
            pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.to_utf8_lossy()),
            _ => None,
        })
        .collect()
}

fn tail(text: &str) -> &str {
    &text[text.len().saturating_sub(300)..]
}

fn wait_for(condition: impl Fn() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |metadata| metadata.len())
}

/// Resets VmHWM to the current RSS (proc(5) `clear_refs` value 5).
fn reset_peak_rss() {
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
}

fn peak_rss_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("VmHWM:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}
