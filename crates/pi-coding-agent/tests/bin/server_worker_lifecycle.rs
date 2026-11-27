use std::io::{BufRead, Write};

use pi_coding_agent::cli::server_command::SharedWorker;
use pi_coding_agent::cli::server_worker::{rpc_command, start_worker};
use pi_js_compat::js_json::{JsObject, JsString, JsValue, parse_lossless, stringify_lossless};
use tokio::runtime::Builder;

fn main() {
    if std::env::args().any(|argument| argument == "--mode") {
        run_worker();
    } else {
        Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("test runtime builds")
            .block_on(run_test());
    }
}

async fn run_test() {
    let _test_env = ProcessEnvironment::set("PI_SERVER_WORKER_TEST_VALUE", "from-overlay");
    let cwd = tempfile::tempdir().expect("worker cwd");
    let resume_path = JsString::from("/sessions/resume.jsonl");
    let name = JsString::from("worker-name");
    let worker = start_worker(
        JsString::from(cwd.path().display().to_string()),
        Some(resume_path.clone()),
        Some(name.clone()),
    )
    .await
    .expect("native worker starts");
    let response = rpc_command(&worker, command("get_state"))
        .await
        .expect("worker responds");
    assert_eq!(response.get("success").and_then(JsValue::as_bool), Some(true));
    let data = response.get("data").expect("worker launch metadata");
    assert_eq!(
        data.get("cwd").and_then(JsValue::as_string),
        Some(&JsString::from(cwd.path().display().to_string()))
    );
    assert_eq!(data.get("resumePath").and_then(JsValue::as_string), Some(&resume_path));
    assert_eq!(data.get("name").and_then(JsValue::as_string), Some(&name));
    assert_eq!(
        data.get("testEnv").and_then(JsValue::as_string),
        Some(&JsString::from("from-overlay"))
    );
    assert_eq!(
        data.get("request")
            .and_then(|request| request.get("id"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("server-1"))
    );
    rpc_command(&worker, command("stderr"))
        .await
        .expect("stderr fixture responds");
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if worker.lock().await.stderr.len() == 16_384 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("stderr reader retains its UTF-16 tail");
    assert_eq!(worker.lock().await.stderr, JsString::from("💥".repeat(8_192)));
    stop_worker(&worker).await;

    let missing_cwd = cwd.path().join("missing");
    let failed = start_worker(JsString::from(missing_cwd.display().to_string()), None, None)
        .await
        .expect("spawn failure remains a worker result");
    let error = rpc_command(&failed, command("get_state"))
        .await
        .expect_err("closed stdin rejects the command");
    assert_eq!(error, JsString::from("RPC worker stdin is closed"));
}

fn command(kind: &str) -> JsObject {
    let mut command = JsObject::new();
    command.insert("type".into(), JsValue::String(kind.into()));
    command
}

async fn stop_worker(worker: &SharedWorker) {
    let child = worker.lock().await.child.clone().expect("worker process handle");
    assert!(child.kill(), "worker termination request is accepted");
}

struct ProcessEnvironment {
    name: &'static str,
    previous: Option<String>,
}

impl ProcessEnvironment {
    fn set(name: &'static str, value: &str) -> Self {
        let previous = pi_js_compat::process_env::get(name);
        pi_js_compat::process_env::set(name, value);
        Self { name, previous }
    }
}

impl Drop for ProcessEnvironment {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => pi_js_compat::process_env::set(self.name, value),
            None => pi_js_compat::process_env::remove(self.name),
        }
    }
}

fn run_worker() {
    let arguments = std::env::args().collect::<Vec<_>>();
    let resume_path = argument_value(&arguments, "--session");
    let name = argument_value(&arguments, "--name");
    let cwd = std::env::current_dir().expect("worker current directory");
    let test_env = std::env::var("PI_SERVER_WORKER_TEST_VALUE").unwrap_or_default();
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line.expect("read worker request");
        let request = parse_lossless(line).expect("worker request is JSON");
        if request.get("type").and_then(JsValue::as_string) == Some(&JsString::from("stderr")) {
            let mut stderr = std::io::stderr();
            stderr
                .write_all("💥".repeat(10_000).as_bytes())
                .expect("write worker stderr");
            stderr.flush().expect("flush worker stderr");
        }
        let response = JsValue::object([
            ("type", JsValue::String("response".into())),
            ("id", request.get("id").cloned().unwrap_or(JsValue::Null)),
            (
                "command",
                request
                    .get("type")
                    .cloned()
                    .unwrap_or_else(|| JsValue::String("undefined".into())),
            ),
            ("success", JsValue::Bool(true)),
            (
                "data",
                JsValue::object([
                    ("cwd", JsValue::String(cwd.display().to_string().into())),
                    (
                        "resumePath",
                        resume_path
                            .as_ref()
                            .map(|value| JsValue::String(value.clone().into()))
                            .unwrap_or(JsValue::Null),
                    ),
                    (
                        "name",
                        name.as_ref()
                            .map(|value| JsValue::String(value.clone().into()))
                            .unwrap_or(JsValue::Null),
                    ),
                    ("testEnv", JsValue::String(test_env.clone().into())),
                    ("request", request),
                ]),
            ),
        ]);
        writeln!(std::io::stdout(), "{}", stringify_lossless(&response)).expect("write worker response");
        std::io::stdout().flush().expect("flush worker response");
    }
}

fn argument_value(arguments: &[String], flag: &str) -> Option<String> {
    arguments
        .iter()
        .position(|argument| argument == flag)
        .and_then(|index| arguments.get(index + 1))
        .cloned()
}
