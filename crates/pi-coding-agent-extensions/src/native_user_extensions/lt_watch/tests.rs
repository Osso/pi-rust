use super::*;
use crate::core::{
    auth_storage::AuthStorage, extensions::*, model_registry::ModelRegistry, session_manager::SessionManager,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};

struct Ui(Mutex<Vec<(JsString, Option<NotifyType>)>>);
impl ExtensionUiContext for Ui {
    fn notify(&self, message: &JsString, level: Option<NotifyType>) -> Result<(), pi_ai::request::CallbackError> {
        self.0.lock().unwrap().push((message.clone(), level));
        Ok(())
    }
}

/// Loads the lt-watch extension with its config directory at `dir`.
async fn load_lt_watch(dir: PathBuf, cwd: &JsString) -> LoadExtensionsResult {
    let mut registry = ExtensionRegistry::new();
    registry.register_hidden(
        "<native:lt-watch>",
        Arc::new(move |api| {
            let result = install(api, dir.clone());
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
    url: String,
    server: TcpListener,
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
        let loaded = load_lt_watch(dir, &cwd).await;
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
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        Self {
            home,
            id,
            url,
            server,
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
        let config = json!({(&self.id): {"url": self.url, "actor": "ours", "intervalSeconds": interval}});
        std::fs::write(self.dir().join("watch.json"), config.to_string()).unwrap();
        std::fs::write(self.dir().join("token"), "  fixture-token\n").unwrap();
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

    async fn accept(&self, after: u64) -> TcpStream {
        timeout(Duration::from_secs(5), async {
            let (stream, _) = self.server.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            assert_eq!(line, format!("GET /events?after={after} HTTP/1.1\r\n"));
            let mut headers = Vec::new();
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                headers.push(line.trim_end().to_owned());
            }
            assert!(
                headers
                    .iter()
                    .any(|h| h.eq_ignore_ascii_case("Authorization: Bearer fixture-token"))
            );
            assert!(headers.iter().any(|h| h.eq_ignore_ascii_case("User-Agent: lt-watch")));
            reader.into_inner()
        })
        .await
        .expect("loopback request")
    }

    async fn serve(&self, after: u64, status: u16, body: &str) {
        respond(self.accept(after).await, status, body).await;
    }
}

async fn respond(mut stream: TcpStream, status: u16, body: &str) {
    stream.write_all(format!("HTTP/1.1 {status} test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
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
async fn only_configured_session_reads_token_and_starts_polling() {
    let f = Fixture::new().await;
    f.start().await.unwrap();
    std::fs::write(f.dir().join("watch.json"), r#"{"other-session":{"actor":"other"}}"#).unwrap();
    f.start().await.unwrap();
    assert!(!f.cursor_path().exists());
    assert!(f.ui.0.lock().unwrap().is_empty());
    f.configure(60.0);
    std::fs::remove_file(f.dir().join("token")).unwrap();
    assert!(f.start().await.unwrap_err().message.contains("ENOENT"));
}

#[tokio::test]
async fn timer_skips_busy_ticks_shutdown_leaves_current_poll_alive() {
    let f = Fixture::new().await;
    f.configure(0.025);
    let (started, ()) = tokio::join!(
        f.start(),
        f.serve(
            0,
            200,
            r#"[{"id":2,"actor":"peer","action":"claimed","task_id":"old"}]"#
        )
    );
    started.unwrap();
    assert!(f.messages.lock().unwrap().is_empty());
    f.serve(
        2,
        200,
        r#"[{"id":4,"actor":"ours","action":"changed","task_id":"self"}]"#,
    )
    .await;
    let busy = f.accept(4).await;
    assert!(f.messages.lock().unwrap().is_empty());
    assert!(timeout(Duration::from_millis(110), f.server.accept()).await.is_err());
    f.stop().await;
    respond(
        busy,
        200,
        r#"[{"id":5,"actor":"peer","action":"closed","task_id":"x"}]"#,
    )
    .await;
    wait_cursor(&f.cursor_path(), "5\n").await;
    assert_eq!(f.messages.lock().unwrap().len(), 1);
    assert!(timeout(Duration::from_millis(110), f.server.accept()).await.is_err());
}

#[tokio::test]
async fn stalled_initial_request_times_out_after_fifteen_seconds_without_seeding_cursor() {
    let f = Fixture::new().await;
    f.configure(60.0);
    let start = f.start();
    tokio::pin!(start);
    let _stalled = tokio::select! { stream = f.accept(0) => stream, early = &mut start => panic!("completed before response: {early:?}") };
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(14)).await;
    assert!(futures_util::poll!(&mut start).is_pending());
    tokio::time::advance(Duration::from_secs(1)).await;
    timeout(Duration::from_millis(10), start).await.unwrap().unwrap();
    assert_eq!(
        f.ui.0.lock().unwrap()[0],
        (
            "lt-watch: The operation was aborted due to timeout".into(),
            Some(NotifyType::Warning)
        )
    );
    assert!(!f.cursor_path().exists());
    f.stop().await;
}

#[tokio::test]
async fn warn_once_per_error_until_success_then_warn_again() {
    let f = Fixture::new().await;
    f.configure(0.025);
    let (started, ()) = tokio::join!(f.start(), f.serve(0, 503, ""));
    started.unwrap();
    assert!(!f.cursor_path().exists());
    f.serve(0, 503, "").await;
    f.serve(0, 403, "").await;
    f.serve(0, 200, "[]").await;
    f.serve(0, 403, "").await;
    let busy = f.accept(0).await;
    f.stop().await;
    respond(busy, 200, "[]").await;
    assert_eq!(std::fs::read(f.cursor_path()).unwrap(), b"0\n");
    let warning = |status| {
        (
            format!("lt-watch: GET /events: HTTP {status}").into(),
            Some(NotifyType::Warning),
        )
    };
    assert_eq!(
        *f.ui.0.lock().unwrap(),
        vec![
            warning(503),
            (
                format!("lt-watch: watching {} as ours", f.url).into(),
                Some(NotifyType::Info)
            ),
            warning(403),
            warning(403)
        ]
    );
    assert!(f.messages.lock().unwrap().is_empty());
}
