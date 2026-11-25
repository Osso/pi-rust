use crate::shared_oracle as oracle;
use pi_coding_agent::cli::file_processor::process_file_arguments;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsString;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const PIPE_READ_TIMEOUT: Duration = Duration::from_secs(2);
const PIPE_CONTENT: &str = "diff --git a/x b/x\n+hello from pipe\n";

fn spawn_pipe_writer(payload: &Path, pipe: &Path) -> Child {
    Command::new("dd")
        .arg(format!("if={}", payload.display()))
        .arg(format!("of={}", pipe.display()))
        .stderr(Stdio::null())
        .spawn()
        .expect("start named-pipe writer")
}

fn stop_pipe_writer(writer: &mut Child) {
    if writer.try_wait().expect("check named-pipe writer").is_none() {
        writer.kill().expect("stop named-pipe writer");
    }
    writer.wait().expect("reap named-pipe writer");
}

#[tokio::test]
async fn file_processor_reads_size_zero_pipe_once_like_the_pinned_source() {
    let root = tempfile::tempdir().unwrap();
    let pipe = root.path().join("diff.pipe");
    let payload = root.path().join("payload.txt");
    std::fs::write(&payload, PIPE_CONTENT).unwrap();
    let status = Command::new("mkfifo").arg(&pipe).status().expect("create named pipe");
    assert!(status.success(), "mkfifo failed with {status}");
    assert_eq!(std::fs::metadata(&pipe).unwrap().len(), 0);

    let paths = vec![JsString::from(format!("@{}", pipe.display()))];
    let cwd = JsString::from(root.path().to_str().expect("temporary path is UTF-8"));
    let mut source_writer = spawn_pipe_writer(&payload, &pipe);
    let mut source = oracle::TsOracle::spawn(
        "file-processor-mime-errors-oracle.ts",
        "packages/coding-agent/src/cli/file-processor.ts",
    );
    let expected = source.request(&json!({"id": 44, "paths": paths}));
    stop_pipe_writer(&mut source_writer);
    assert_eq!(expected["ok"], json!(true), "{expected:?}");

    let mut native_writer = spawn_pipe_writer(&payload, &pipe);
    let mut processing = Box::pin(process_file_arguments(&paths, None, &cwd));
    let (result, completed_with_one_read) = match tokio::time::timeout(PIPE_READ_TIMEOUT, &mut processing).await {
        Ok(result) => (result, true),
        Err(_) => {
            let second_payload = root.path().join("second-payload.txt");
            std::fs::write(&second_payload, "a second read would see different bytes").unwrap();
            let mut second_writer = spawn_pipe_writer(&second_payload, &pipe);
            let result = tokio::time::timeout(PIPE_READ_TIMEOUT, &mut processing)
                .await
                .expect("second writer must release a duplicate pipe read");
            stop_pipe_writer(&mut second_writer);
            (result, false)
        }
    };
    stop_pipe_writer(&mut native_writer);

    assert!(
        completed_with_one_read,
        "native processing opened the pipe more than once"
    );
    let actual = match result {
        Ok(result) => json!({"result": {"text": result.text, "images": result.images}}),
        Err(error) => json!({"error": error.message()}),
    };
    assert_eq!(actual, expected["output"]);
}
