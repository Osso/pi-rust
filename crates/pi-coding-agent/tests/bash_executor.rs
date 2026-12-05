//! `core/bash-executor.ts` behavioral tests.

use pi_js_compat::js_json::{JsString, encode_node_utf8};
use std::fs;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use pi_ai::request::BoxFuture;
use pi_coding_agent::core::bash_executor::{BashExecutorOptions, execute_bash_with_operations};
use pi_coding_agent::core::tools::bash::{
    BashExecOptions, BashExecResult, BashOperationError, BashOperations, create_local_bash_operations,
};

fn operations() -> Arc<dyn pi_coding_agent::core::tools::bash::BashOperations> {
    Arc::new(create_local_bash_operations(None))
}

fn cwd() -> JsString {
    std::env::current_dir()
        .expect("current directory")
        .to_string_lossy()
        .into_owned()
        .into()
}

#[tokio::test]
async fn preserves_sanitization_when_using_local_bash_operations() {
    let result = execute_bash_with_operations(
        &"printf '\\033[31mred\\033[0m\\r\\n'".into(),
        &cwd(),
        operations(),
        &BashExecutorOptions::default(),
    )
    .await
    .expect("execute");
    assert_eq!(result.exit_code, Some(0.0));
    assert_eq!(result.output, "red\n");
    assert!(!result.cancelled);
    assert!(!result.truncated);
    assert_eq!(result.full_output_path, None);
}

#[tokio::test]
async fn persists_full_output_when_truncation_happens_by_line_count_only() {
    let result = execute_bash_with_operations(
        &"for i in $(seq 1 3000); do printf 'x\\n'; done".into(),
        &cwd(),
        operations(),
        &BashExecutorOptions::default(),
    )
    .await
    .expect("execute");
    assert_eq!(result.exit_code, Some(0.0));
    assert!(result.truncated);
    let full_output_path = result.full_output_path.expect("full output path");
    let full_output = fs::read_to_string(encode_node_utf8(&full_output_path)).expect("full output");
    assert_eq!(full_output.split('\n').filter(|line| *line == "x").count(), 3000);
    let _ = fs::remove_file(encode_node_utf8(&full_output_path));
}

struct ChunkedOperations(Vec<String>);

impl BashOperations for ChunkedOperations {
    fn exec<'a>(
        &'a self,
        _: &'a JsString,
        _: &'a JsString,
        options: BashExecOptions,
    ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
        Box::pin(async move {
            for chunk in &self.0 {
                (options.on_data)(chunk.as_bytes())
                    .map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
            }
            Ok(BashExecResult {
                exit_code: Some(0.0),
                detached: None,
            })
        })
    }
}

#[tokio::test]
async fn preserves_exact_tail_and_spill_across_multiple_retention_windows() {
    // 64,512 bytes in 63-byte chunks: more than two 20 KiB retention windows.
    // The 10 KiB tail limit fits exactly 162 complete lines without the final LF.
    let chunks: Vec<_> = (0..1024)
        .map(|index| format!("chunk-{index:04}:{}\n", "x".repeat(51)))
        .collect();
    let expected_spill = chunks.concat();
    let expected_tail = chunks[chunks.len() - 162..].concat();
    let expected_tail = expected_tail.strip_suffix('\n').expect("final LF");

    let result = execute_bash_with_operations(
        &"command".into(),
        &cwd(),
        Arc::new(ChunkedOperations(chunks)),
        &BashExecutorOptions::default(),
    )
    .await
    .expect("execute");
    let path = encode_node_utf8(&result.full_output_path.expect("full output path"));
    let spill = fs::read(&path);
    fs::remove_file(&path).expect("remove spill file");
    let spill = spill.expect("read spill file");

    assert_eq!(result.exit_code, Some(0.0));
    assert!(!result.cancelled);
    assert!(result.truncated);
    assert!(result.output == expected_tail, "returned tail differs");
    assert!(spill == expected_spill.as_bytes(), "complete spill bytes differ");
}

#[tokio::test]
async fn streams_sanitized_chunks_to_the_callback() {
    let chunks: Arc<Mutex<Vec<JsString>>> = Arc::new(Mutex::new(Vec::new()));
    let collector = Arc::clone(&chunks);
    let result = execute_bash_with_operations(
        &"printf 'one\\n'; printf 'two\\n'".into(),
        &cwd(),
        operations(),
        &BashExecutorOptions {
            on_chunk: Some(Arc::new(move |chunk: &JsString| {
                collector.lock().expect("chunks").push(chunk.to_owned());
                Ok(())
            })),
            signal: None,
        },
    )
    .await
    .expect("execute");
    assert_eq!(result.output, "one\ntwo\n");
    assert_eq!(JsString::join(chunks.lock().expect("chunks").iter(), ""), "one\ntwo\n");
}

#[tokio::test]
async fn reports_the_process_exit_code() {
    let result = execute_bash_with_operations(
        &"printf 'failed'; exit 3".into(),
        &cwd(),
        operations(),
        &BashExecutorOptions::default(),
    )
    .await
    .expect("execute");
    assert_eq!(result.exit_code, Some(3.0));
    assert_eq!(result.output, "failed");
    assert!(!result.cancelled);
}

#[tokio::test]
async fn reports_cancellation_without_an_exit_code() {
    let controller_signal = pi_js_compat::abort::AbortController::new();
    let signal = controller_signal.signal();
    let controller_cancel = controller_signal.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        controller_cancel.abort(None);
    });
    let result = execute_bash_with_operations(
        &"printf 'started\\n'; sleep 5".into(),
        &cwd(),
        operations(),
        &BashExecutorOptions {
            on_chunk: None,
            signal: Some(signal),
        },
    )
    .await
    .expect("execute");
    assert!(result.cancelled);
    assert_eq!(result.exit_code, None);
    assert!(result.output.contains("started"));
}

#[tokio::test]
async fn keeps_output_below_the_truncation_threshold_untouched() {
    let result = execute_bash_with_operations(
        &"printf 'small output'".into(),
        &cwd(),
        operations(),
        &BashExecutorOptions::default(),
    )
    .await
    .expect("execute");
    assert_eq!(result.output, "small output");
    assert!(!result.truncated);
    assert_eq!(result.full_output_path, None);
}

#[test]
fn bash_gap_executor_spill_faults_return_exact_tail_without_path() {
    let temp = tempfile::tempdir().unwrap();
    let library = temp.path().join("bash-spill-fault.so");
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/bash_spill_fault.c");
    let compile = std::process::Command::new("cc")
        .args(["-shared", "-fPIC"])
        .arg(source)
        .args(["-o"])
        .arg(&library)
        .arg("-ldl")
        .output()
        .unwrap();
    assert!(compile.status.success(), "{}", String::from_utf8_lossy(&compile.stderr));
    for mode in ["open", "write", "close"] {
        let spill_dir = temp.path().join(mode);
        if mode != "open" {
            fs::create_dir(&spill_dir).unwrap();
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "bash_executor::spill_failure_child",
                "--nocapture",
            ])
            .env("TMPDIR", spill_dir)
            .env("PI_TEST_BASH_SPILL_FAULT", mode)
            .env("LD_PRELOAD", &library)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{mode}: stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[tokio::test]
#[ignore = "isolated spill failure"]
async fn spill_failure_child() {
    let input = format!("{}tail", "x".repeat(12_000));
    let result = execute_bash_with_operations(
        &"probe".into(),
        &cwd(),
        Arc::new(ChunkedOperations(vec![input])),
        &BashExecutorOptions::default(),
    )
    .await
    .unwrap();
    assert!(result.truncated);
    assert_eq!(result.output, format!("{}tail", "x".repeat(10_236)));
    assert_eq!(result.full_output_path, None);
    assert_eq!(result.exit_code, Some(0.0));
}

struct RetainedSpillCallback {
    callback: Arc<Mutex<Option<pi_coding_agent::core::tools::bash::BashDataCallback>>>,
    controller: Option<pi_js_compat::abort::AbortController>,
    reject: bool,
}
impl BashOperations for RetainedSpillCallback {
    fn exec<'a>(
        &'a self,
        _: &'a JsString,
        _: &'a JsString,
        options: BashExecOptions,
    ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
        Box::pin(async move {
            let input = format!("{}tail", "x".repeat(12_000));
            (options.on_data)(input.as_bytes()).map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
            *self.callback.lock().unwrap() = Some(options.on_data);
            if let Some(controller) = &self.controller {
                controller.abort(None);
            }
            if self.reject {
                return Err(BashOperationError::new("ordinary failure"));
            }
            Ok(BashExecResult {
                exit_code: Some(0.0),
                detached: None,
            })
        })
    }
}

#[test]
fn bash_gap_executor_spill_descriptors_close_on_every_settlement() {
    let temp = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "bash_executor::spill_settlement_child",
            "--nocapture",
        ])
        .env("TMPDIR", temp.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
#[ignore = "isolated spill descriptor lifecycle"]
async fn spill_settlement_child() {
    let temp = std::env::temp_dir();
    for (cancel, reject) in [(false, false), (true, false), (false, true)] {
        let controller = cancel.then(pi_js_compat::abort::AbortController::new);
        let callback = Arc::new(Mutex::new(None));
        let result = execute_bash_with_operations(
            &"probe".into(),
            &cwd(),
            Arc::new(RetainedSpillCallback {
                callback: callback.clone(),
                controller: controller.clone(),
                reject,
            }),
            &BashExecutorOptions {
                on_chunk: None,
                signal: controller.as_ref().map(pi_js_compat::abort::AbortController::signal),
            },
        )
        .await;
        let entries: Vec<_> = fs::read_dir(&temp)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("pi-bash-"))
            .collect();
        assert_eq!(entries.len(), 1);
        let path = &entries[0];
        assert!(
            fs::read_dir("/proc/self/fd")
                .unwrap()
                .filter_map(|entry| fs::read_link(entry.ok()?.path()).ok())
                .all(|target| target != *path)
        );
        let expected = format!("{}tail", "x".repeat(12_000));
        assert_eq!(fs::read_to_string(path).unwrap(), expected);
        callback.lock().unwrap().take().unwrap()(b"late").unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), expected);
        if reject {
            assert_eq!(result.unwrap_err().message, "ordinary failure");
        } else {
            let result = result.unwrap();
            assert_eq!(result.cancelled, cancel);
            assert_eq!(result.full_output_path.unwrap(), path.to_str().unwrap());
            assert_eq!(result.output, format!("{}tail", "x".repeat(10_236)));
        }
        fs::remove_file(path).unwrap();
    }
}
