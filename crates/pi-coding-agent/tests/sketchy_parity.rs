//! Local differential against the installed Sketchy wrapper and pinned engine.
//! Run via `cargo test -p pi-coding-agent --test sketchy_parity compare_installed -- --ignored --exact`.

use pi_coding_agent::core::extensions::types::{NotifyType, SessionShutdownEvent, SessionShutdownReason};
use pi_coding_agent::core::extensions::{Extension, ExtensionRegistry, ExtensionRunner};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_js_compat::js_json::{self, JsString};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{ChildStdout, Command as AsyncCommand};
use url::Url;

#[path = "support/bundled_extensions.rs"]
pub mod shared_bundled_extensions;
use shared_bundled_extensions as support;

const ENGINE: &str = "/home/osso/Repos/sketchy";
const FROZEN_PI: &str = "/home/osso/.worktrees/pi-rust-source-57306b4d8";
const CHILD_ARTIFACTS: &str = "SKETCHY_TEST_ARTIFACTS";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn sandbox(root: &Path, output: &Path) -> Command {
    let engine = root.join("target/sketchy-reference/engine");
    let mut command = Command::new("bwrap");
    command
        .args([
            "--die-with-parent",
            "--unshare-user",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
        ])
        // The cargo runner hides /home and provides read-only reference mounts.
        // Recreate only the isolated namespace home to add the installed engine path.
        .args(["--tmpfs", "/home/osso", "--ro-bind"])
        .arg(root)
        .arg(root)
        .args(["--ro-bind", FROZEN_PI, FROZEN_PI])
        .arg("--bind")
        .arg(output)
        .arg(output)
        .arg("--ro-bind")
        .arg(engine)
        .arg(ENGINE)
        .env("HOME", output.join("home"))
        .env("TMPDIR", output)
        .env("XDG_STATE_HOME", output.join("native-state"))
        .env("SKETCHY_EDITOR", "")
        .env("SKETCHY_TEST_MOUNT", "1")
        .env(CHILD_ARTIFACTS, output)
        .current_dir(root);
    command
}

fn assert_success(command: &mut Command) {
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

fn write_browser_fake(dir: &Path) {
    let path = dir.join("browser-cli");
    // The fake writes the exact argument vector and has no browser side effects.
    fs::write(&path, "#!/usr/bin/python3\nimport json, os, sys\nwith open(os.environ['SKETCHY_TEST_ARTIFACTS'] + '/browser.jsonl', 'a') as log:\n    log.write(json.dumps(sys.argv[1:]) + '\\n')\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
#[ignore = "requires locally prepared, pinned Sketchy engine and wrapper plus bwrap and Node"]
fn compare_installed() {
    let root = repo();
    let reference = root.join("target/sketchy-reference");
    assert!(
        reference.join("engine/build/standalone.html").is_file(),
        "prepare the pinned engine first"
    );
    // The mandatory cargo runner makes the repository read-only and provides a private TMPDIR.
    let output = tempfile::tempdir().unwrap();
    let output = output.path();
    fs::create_dir(output.join("home")).unwrap();
    write_browser_fake(output);
    assert_success(
        sandbox(&root, output)
            .arg("--")
            .arg("node")
            .arg("oracle/sketchy-wrapper-oracle.mjs")
            .arg(output.join("ts")),
    );
    let path = format!("{}:{}", output.display(), std::env::var("PATH").unwrap());
    assert_success(
        sandbox(&root, output)
            .env("PATH", path)
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["native_scenarios", "--ignored", "--exact", "--nocapture"]),
    );
}

struct Fixture {
    extension: Extension,
    runner: ExtensionRunner,
    ui: Arc<support::RecordingUi>,
    session_id: String,
    artifact: PathBuf,
}

async fn discover_extension(output: &Path) -> pi_coding_agent::core::extensions::types::LoadExtensionsResult {
    let home = output.join("home");
    let agent_dir = home.join(".config/pi/agent");
    let extension_path = agent_dir.join("extensions/sketchy/index.ts");
    fs::create_dir_all(extension_path.parent().unwrap()).unwrap();
    fs::copy(
        repo().join("target/sketchy-reference/sketchy-installed.ts"),
        &extension_path,
    )
    .unwrap();
    let cwd = JsString::from(home.to_str().unwrap());
    let mut registry = ExtensionRegistry::new();
    pi_coding_agent_extensions::native_user_extensions::register(&mut registry);
    let loaded = registry
        .discover_and_load_extensions(&[], &cwd, &agent_dir.to_str().unwrap().into(), None, &[])
        .await
        .unwrap();
    assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
    assert_eq!(loaded.extensions.len(), 1);
    assert_eq!(loaded.extensions[0].read().path, extension_path.to_str().unwrap());
    loaded
}

impl Fixture {
    async fn discover(output: &Path) -> Self {
        let loaded = discover_extension(output).await;
        let extension = loaded.extensions[0].clone();
        let home = output.join("home");
        let cwd = JsString::from(home.to_str().unwrap());
        let sessions = SessionManager::in_memory(Some(&cwd), None).unwrap();
        let session_id = sessions.get_session_id().to_utf8().unwrap();
        let artifact = output
            .join("native-state/pi/sketchy")
            .join(format!("{session_id}.html"));
        let mut runner = ExtensionRunner::new(
            loaded.extensions,
            loaded.runtime,
            cwd,
            Arc::new(Mutex::new(sessions)),
            Arc::new(
                pi_coding_agent::core::model_registry::ModelRegistry::in_memory(
                    pi_coding_agent::core::auth_storage::AuthStorage::in_memory(serde_json::Map::new()),
                )
                .unwrap(),
            ),
            None,
        );
        let ui = Arc::new(support::RecordingUi::default());
        let calls = ui.calls();
        runner
            .bind_core(support::actions(&calls), support::context_actions(&calls, None), None)
            .unwrap();
        runner.bind_command_context(Some(support::command_actions(&calls)));
        runner.set_ui_context(
            Some(ui.clone()),
            pi_coding_agent::core::extensions::types::ExtensionMode::Tui,
        );
        Self {
            extension,
            runner,
            ui,
            session_id,
            artifact,
        }
    }

    async fn invoke(&self, name: &str, params: Value) -> Value {
        let tool = self.extension.read().tools[name].definition.clone();
        let params = js_json::to_value(&params).unwrap();
        match (tool.execute)("call".into(), params, None, None, Some(self.runner.create_context())).await {
            Ok(result) => {
                serde_json::from_str(&js_json::stringify_lossless(&js_json::to_value(&result).unwrap())).unwrap()
            }
            Err(error) => json!({"error": error.message.to_utf8().unwrap()}),
        }
    }

    async fn command(&self) {
        let handler = self.extension.read().commands[&JsString::from("sketchy")]
            .handler
            .clone();
        handler("".into(), self.runner.create_command_context()).await.unwrap();
    }

    async fn shutdown(&self) {
        let handler = self.extension.read().handlers.session_shutdown[0].clone();
        handler
            .call(
                SessionShutdownEvent {
                    reason: SessionShutdownReason::Quit,
                    target_session_file: None,
                    close_transcript: None,
                },
                self.runner.create_context(),
            )
            .await
            .unwrap();
    }

    fn normalize(&self, text: &str, url: &str) -> String {
        text.replace(url, "<VIEWER>")
            .replace(self.artifact.to_str().unwrap(), "<HTML>")
            .replace(&self.session_id, "sketchy-parity")
    }

    fn assert_result(&self, actual: &Value, expected: &Value, url: &str) {
        let normalized: Value = serde_json::from_str(&self.normalize(&actual.to_string(), url)).unwrap();
        assert_eq!(&normalized, expected);
    }
}

struct ViewerResponse {
    headers: String,
    body: String,
}

async fn fetch(url: &str) -> ViewerResponse {
    let result = AsyncCommand::new("curl")
        .args([
            "--silent",
            "--show-error",
            "--max-time",
            "5",
            "--include",
            "--noproxy",
            "*",
            url,
        ])
        .output()
        .await
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let raw = String::from_utf8(result.stdout).unwrap();
    let (headers, body) = raw.split_once("\r\n\r\n").unwrap();
    ViewerResponse {
        headers: headers.to_owned(),
        body: body.to_owned(),
    }
}

impl ViewerResponse {
    fn status(&self) -> u16 {
        self.headers.split_whitespace().nth(1).unwrap().parse().unwrap()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.lines().find_map(|line| {
            let (actual, value) = line.split_once(':')?;
            actual.eq_ignore_ascii_case(name).then_some(value.trim())
        })
    }
}

async fn assert_artifact(fixture: &Fixture, ts_output: &Path, filename: &str, expected: &Value, url: &str) {
    let actual = fs::read_to_string(&fixture.artifact).unwrap();
    let ts_html = fs::read_to_string(ts_output.join(format!("{filename}.html"))).unwrap();
    if actual != ts_html {
        let first_difference = actual.bytes().zip(ts_html.bytes()).position(|(a, b)| a != b);
        panic!(
            "standalone HTML for {filename}: native {} bytes, TS {} bytes, first differing byte {first_difference:?}",
            actual.len(),
            ts_html.len()
        );
    }
    let response = fetch(url).await;
    assert_eq!(response.status(), expected["status"].as_u64().unwrap() as u16);
    for (header, field) in [
        ("content-type", "contentType"),
        ("cache-control", "cacheControl"),
        ("content-security-policy", "csp"),
    ] {
        assert_eq!(response.header(header), expected[field].as_str(), "{header}");
    }
    let parsed = Url::parse(url).unwrap();
    let token = parsed.query_pairs().find(|(key, _)| key == "token").unwrap().1;
    let snippet = format!(
        r#"<script>(function(){{var es=new EventSource("/events?token={token}");es.onmessage=function(e){{if(e.data==="reload")location.reload();}};}})();</script>"#
    );
    assert_eq!(
        response.body,
        actual.replacen("</body>", &format!("{snippet}</body>"), 1),
        "viewer bytes for {filename}"
    );
}

async fn subscribe(url: &str) -> (tokio::process::Child, BufReader<ChildStdout>) {
    let mut endpoint = Url::parse(url).unwrap();
    endpoint.set_path("/events");
    let mut child = AsyncCommand::new("curl")
        .args([
            "--silent",
            "--show-error",
            "--no-buffer",
            "--noproxy",
            "*",
            endpoint.as_str(),
        ])
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let reader = BufReader::new(child.stdout.take().unwrap());
    (child, reader)
}

async fn assert_event(reader: &mut BufReader<ChildStdout>, expected: &Value) {
    let mut event = String::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        reader.read_line(&mut event).await.unwrap();
        reader.read_line(&mut event).await.unwrap();
    })
    .await
    .expect("viewer SSE message");
    assert_eq!(event, expected.as_str().unwrap());
}

async fn assert_render(fixture: &Fixture, ts: &Path, actual: &Value, expected: &Value, file: &str, url: &str) {
    assert_eq!(actual["details"]["url"], url);
    fixture.assert_result(actual, &expected["result"], url);
    assert_artifact(fixture, ts, file, &expected["view"], url).await;
}

async fn exercise_edits(fixture: &Fixture, ts: &Path, cases: &Value, expected: &Value, url: &str) {
    let (mut child, mut events) = subscribe(url).await;
    assert_event(&mut events, &expected["connected"]).await;
    let edit = fixture.invoke("edit_sketch", json!({"changes": cases["edit"]})).await;
    assert_render(fixture, ts, &edit, &expected["edit"], "edit", url).await;
    assert_event(&mut events, &expected["reload"]).await;
    let bad_edit = fixture
        .invoke("edit_sketch", json!({"changes": cases["badEdit"]}))
        .await;
    assert_eq!(bad_edit, expected["badEdit"]);
    assert_artifact(fixture, ts, "unchanged", &expected["unchanged"], url).await;
    let next = fixture
        .invoke("edit_sketch", json!({"changes": cases["nextEdit"]}))
        .await;
    assert_render(fixture, ts, &next, &expected["nextEdit"], "next-edit", url).await;
    assert_event(&mut events, &expected["nextReload"]).await;
    let circuit = fixture.invoke("sketch", json!({"scene": cases["circuit"]})).await;
    assert_render(fixture, ts, &circuit, &expected["circuit"], "circuit", url).await;
    assert_event(&mut events, &expected["circuitReload"]).await;
    fixture.command().await;
    child.kill().await.unwrap();
}

fn assert_browser_calls(fixture: &Fixture, output: &Path, expected: &Value, url: &str) {
    let browser_log = fs::read_to_string(output.join("browser.jsonl")).unwrap();
    let actual: Vec<Value> = browser_log
        .lines()
        .map(|line| serde_json::from_str(&fixture.normalize(line, url)).unwrap())
        .collect();
    let expected_calls: Vec<Value> = expected["browserCalls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|call| call["args"].clone())
        .collect();
    assert_eq!(
        actual, expected_calls,
        "open only on first sketch and explicit command; edit reloads existing viewer"
    );
    let recorded = fixture.ui.calls();
    let notices: Vec<Value> = recorded
        .lock()
        .unwrap()
        .notify
        .iter()
        .map(|(text, level)| {
            assert_eq!(*level, Some(NotifyType::Info));
            json!({"text": fixture.normalize(&text.to_utf8().unwrap(), url), "level":"info"})
        })
        .collect();
    assert_eq!(json!(notices), expected["notifications"]);
}

#[tokio::test]
#[ignore = "run through isolated compare_installed parent"]
async fn native_scenarios() {
    assert_eq!(std::env::var("SKETCHY_TEST_MOUNT").as_deref(), Ok("1"));
    let output = PathBuf::from(std::env::var(CHILD_ARTIFACTS).unwrap());
    let ts = output.join("ts");
    let expected: Value = serde_json::from_slice(&fs::read(ts.join("transcript.json")).unwrap()).unwrap();
    let cases: Value =
        serde_json::from_slice(&fs::read(repo().join("oracle/fixtures/sketchy-cases.json")).unwrap()).unwrap();
    let fixture = Fixture::discover(&output).await;
    fixture.command().await;
    let before = fixture.invoke("edit_sketch", json!({"changes": cases["edit"]})).await;
    assert_eq!(before, expected["editBeforeSketch"]);
    for (query, result) in cases["partQueries"]
        .as_array()
        .unwrap()
        .iter()
        .zip(expected["parts"].as_array().unwrap())
    {
        assert_eq!(
            &fixture.invoke("sketch_search_parts", json!({"query": query})).await,
            result
        );
    }
    let sketch = fixture.invoke("sketch", json!({"scene": cases["scene"]})).await;
    let url = sketch["details"]["url"]
        .as_str()
        .unwrap_or_else(|| panic!("sketch failed: {sketch}"));
    assert_render(&fixture, &ts, &sketch, &expected["sketch"], "sketch", url).await;
    let mut forbidden = Url::parse(url).unwrap();
    forbidden.set_query(None);
    let forbidden = fetch(forbidden.as_str()).await;
    assert_eq!(
        json!({"status": forbidden.status(), "text": forbidden.body}),
        expected["forbidden"]
    );
    exercise_edits(&fixture, &ts, &cases, &expected, url).await;
    assert_browser_calls(&fixture, &output, &expected, url);
    fixture.shutdown().await;
}

async fn wait_for_signal(path: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
    while !path.exists() {
        assert!(std::time::Instant::now() < deadline, "no signal {}", path.display());
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Live browser proof driver, run by hand outside the cargo runner (which has no host
/// network): `bwrap` with the `sandbox` mounts but a shared network, then the real
/// `browser-cli` opens the viewer. Publishes the fixture scene and writes `url`; after
/// `edit` exists it applies the fixture edit and writes `edited`; after `stop`, shuts down.
#[tokio::test]
#[ignore = "manual live viewer proof; see docs/porting/traceability/native-sketchy.md"]
async fn live_viewer_child() {
    assert_eq!(std::env::var("SKETCHY_TEST_MOUNT").as_deref(), Ok("1"));
    let output = PathBuf::from(std::env::var(CHILD_ARTIFACTS).unwrap());
    let cases: Value =
        serde_json::from_slice(&fs::read(repo().join("oracle/fixtures/sketchy-cases.json")).unwrap()).unwrap();
    let fixture = Fixture::discover(&output).await;
    let sketch = fixture.invoke("sketch", json!({"scene": cases["scene"]})).await;
    let url = sketch["details"]["url"].as_str().unwrap_or_else(|| panic!("{sketch}"));
    fs::write(output.join("url"), url).unwrap();
    wait_for_signal(&output.join("edit")).await;
    let edit = fixture.invoke("edit_sketch", json!({"changes": cases["edit"]})).await;
    assert_eq!(edit["details"]["url"], url, "{edit}");
    fs::write(output.join("edited"), "").unwrap();
    wait_for_signal(&output.join("stop")).await;
    fixture.shutdown().await;
}
