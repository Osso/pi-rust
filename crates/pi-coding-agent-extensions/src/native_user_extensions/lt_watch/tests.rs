use super::*;
use crate::core::{
    auth_storage::AuthStorage, extensions::*, model_registry::ModelRegistry, session_manager::SessionManager,
};
use crate::lt_cli::LtOutput;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{sleep, timeout};

type LtResult = Result<LtOutput, String>;
type LtCall = (Vec<String>, oneshot::Sender<LtResult>);

/// Hands each `lt` call to the test, which answers it.
fn lt_from_test() -> (LtRunner, mpsc::UnboundedReceiver<LtCall>) {
    let (calls, receiver) = mpsc::unbounded_channel();
    let lt: LtRunner = Arc::new(move |args| {
        let (answer, result) = oneshot::channel();
        calls.send((args, answer)).unwrap();
        Box::pin(async move { result.await.unwrap() })
    });
    (lt, receiver)
}

struct Ui(Mutex<Vec<(JsString, Option<NotifyType>)>>);
impl ExtensionUiContext for Ui {
    fn notify(&self, message: &JsString, level: Option<NotifyType>) -> Result<(), pi_ai::request::CallbackError> {
        self.0.lock().unwrap().push((message.clone(), level));
        Ok(())
    }
}

/// Loads the lt-watch extension with its config directory at `dir`.
async fn load_lt_watch(dir: PathBuf, cwd: &JsString, lt: LtRunner) -> LoadExtensionsResult {
    let mut registry = ExtensionRegistry::new();
    registry.register_hidden(
        "<native:lt-watch>",
        Arc::new(move |api| {
            let result = install(api, dir.clone(), lt.clone());
            Box::pin(async move { result })
        }),
    );
    let loaded = registry
        .load_extensions(&["<native:lt-watch>".into()], cwd, None, None)
        .await
        .unwrap();
    assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
    loaded
}

/// Records every `send_message` call as `[message, options]`.
fn capture_sent_messages(loaded: &LoadExtensionsResult) -> Arc<Mutex<Vec<Value>>> {
    let messages = Arc::new(Mutex::new(Vec::new()));
    let sink = messages.clone();
    let mut actions = loaded.runtime.actions();
    actions.send_message = Arc::new(move |msg, options| {
        sink.lock().unwrap().push(json!([msg, options]));
        Ok(())
    });
    loaded.runtime.set_actions(actions);
    messages
}

struct Fixture {
    home: TempDir,
    id: String,
    calls: tokio::sync::Mutex<mpsc::UnboundedReceiver<LtCall>>,
    runner: ExtensionRunner,
    extension: Extension,
    messages: Arc<Mutex<Vec<Value>>>,
    ui: Arc<Ui>,
}

impl Fixture {
    async fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".config/llm-tasks");
        std::fs::create_dir_all(&dir).unwrap();
        let cwd: JsString = home.path().to_str().unwrap().into();
        let (lt, calls) = lt_from_test();
        let loaded = load_lt_watch(dir, &cwd, lt).await;
        let extension = loaded.extensions[0].clone();
        let messages = capture_sent_messages(&loaded);
        let session = SessionManager::in_memory(Some(&cwd), None).unwrap();
        let id = session.get_session_id().to_utf8().unwrap();
        let models = ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap();
        let mut runner = ExtensionRunner::new(
            loaded.extensions,
            loaded.runtime,
            cwd,
            Arc::new(Mutex::new(session)),
            Arc::new(models),
            None,
        );
        let ui = Arc::new(Ui(Mutex::new(Vec::new())));
        runner.set_ui_context(Some(ui.clone()), ExtensionMode::Tui);
        Self {
            home,
            id,
            calls: tokio::sync::Mutex::new(calls),
            runner,
            extension,
            messages,
            ui,
        }
    }

    fn dir(&self) -> PathBuf {
        self.home.path().join(".config/llm-tasks")
    }

    fn configure(&self, interval: f64) {
        let config = json!({(&self.id): {"actor": "ours", "intervalSeconds": interval}});
        std::fs::write(self.dir().join("watch.json"), config.to_string()).unwrap();
    }

    fn cursor_path(&self) -> PathBuf {
        self.dir().join(format!("watch-cursor-{}", self.id))
    }

    async fn start(&self) -> Result<Option<()>, HandlerError> {
        let start = self.extension.read().handlers.session_start[0].clone();
        start
            .call(
                SessionStartEvent {
                    reason: SessionStartReason::Startup,
                    previous_session_file: None,
                },
                self.runner.create_context(),
            )
            .await
    }

    async fn stop(&self) {
        self.runner
            .emit(&mut ExtensionEvent::SessionShutdown(SessionShutdownEvent {
                reason: SessionShutdownReason::Reload,
                target_session_file: None,
                close_transcript: None,
            }))
            .await;
    }

    async fn accept(&self, after: u64) -> oneshot::Sender<LtResult> {
        let mut calls = self.calls.lock().await;
        let (args, answer) = timeout(Duration::from_secs(5), calls.recv())
            .await
            .expect("lt is called")
            .unwrap();
        assert_eq!(args, ["--json", "events", "--after", &after.to_string()]);
        answer
    }

    async fn serve(&self, after: u64, result: LtResult) {
        self.accept(after).await.send(result).unwrap();
    }

    async fn assert_no_call(&self) {
        let mut calls = self.calls.lock().await;
        assert!(timeout(Duration::from_millis(110), calls.recv()).await.is_err());
    }
}

fn events(json: &str) -> LtResult {
    Ok(LtOutput {
        exit_code: Some(0),
        stdout: json.into(),
        stderr: String::new(),
    })
}

fn failure(message: &str) -> LtResult {
    Ok(LtOutput {
        exit_code: Some(1),
        stdout: String::new(),
        stderr: message.into(),
    })
}

async fn wait_cursor(path: &Path, value: &str) {
    timeout(Duration::from_secs(3), async {
        while std::fs::read_to_string(path).ok().as_deref() != Some(value) {
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn only_configured_session_starts_polling() {
    let f = Fixture::new().await;
    f.start().await.unwrap();
    std::fs::write(f.dir().join("watch.json"), r#"{"other-session":{"actor":"other"}}"#).unwrap();
    f.start().await.unwrap();
    f.assert_no_call().await;
    assert!(!f.cursor_path().exists());
    assert!(f.ui.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn timer_skips_busy_ticks_shutdown_leaves_current_poll_alive() {
    let f = Fixture::new().await;
    f.configure(0.025);
    let (started, ()) = tokio::join!(
        f.start(),
        f.serve(
            0,
            events(r#"[{"id":2,"actor":"peer","action":"claimed","task_id":"old"}]"#)
        )
    );
    started.unwrap();
    assert!(f.messages.lock().unwrap().is_empty());
    f.serve(
        2,
        events(r#"[{"id":4,"actor":"ours","action":"changed","task_id":"self"}]"#),
    )
    .await;
    let busy = f.accept(4).await;
    assert!(f.messages.lock().unwrap().is_empty());
    f.assert_no_call().await;
    f.stop().await;
    busy.send(events(r#"[{"id":5,"actor":"peer","action":"closed","task_id":"x"}]"#))
        .unwrap();
    wait_cursor(&f.cursor_path(), "5\n").await;
    assert_eq!(f.messages.lock().unwrap().len(), 1);
    f.assert_no_call().await;
}

#[tokio::test]
async fn warn_once_per_error_until_success_then_warn_again() {
    let f = Fixture::new().await;
    f.configure(0.025);
    let (started, ()) = tokio::join!(f.start(), f.serve(0, failure("Error: HTTP 503")));
    started.unwrap();
    assert!(!f.cursor_path().exists());
    f.serve(0, failure("Error: HTTP 503")).await;
    f.serve(0, Err("lt did not end in 15 s".into())).await;
    f.serve(0, events("[]")).await;
    f.serve(0, Err("lt did not end in 15 s".into())).await;
    let busy = f.accept(0).await;
    f.stop().await;
    busy.send(events("[]")).unwrap();
    assert_eq!(std::fs::read(f.cursor_path()).unwrap(), b"0\n");
    let warning = |message: &str| (format!("lt-watch: {message}").into(), Some(NotifyType::Warning));
    assert_eq!(
        *f.ui.0.lock().unwrap(),
        vec![
            warning("lt events failed: Error: HTTP 503"),
            ("lt-watch: watching as ours".into(), Some(NotifyType::Info)),
            warning("lt did not end in 15 s"),
            warning("lt did not end in 15 s")
        ]
    );
    assert!(f.messages.lock().unwrap().is_empty());
}
