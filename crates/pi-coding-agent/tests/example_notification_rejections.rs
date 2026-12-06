//! Local command notification rejection boundaries.
#[path = "../examples/extensions/doom_overlay/index.rs"]
mod doom_overlay;
#[path = "../examples/extensions/tool_override.rs"]
mod tool_override;

use crate::shared_extensions as support;
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::extensions::*;
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_js_compat::abort::AbortReason;
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::node_error::NativeNodeError;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

struct RejectingUi {
    messages: Mutex<Vec<(JsString, Option<NotifyType>)>>,
    responses: Mutex<VecDeque<Result<(), CallbackError>>>,
}

impl RejectingUi {
    fn new(responses: impl IntoIterator<Item = Result<(), CallbackError>>) -> Arc<Self> {
        Arc::new(Self {
            messages: Mutex::new(Vec::new()),
            responses: Mutex::new(responses.into_iter().collect()),
        })
    }
}

impl ExtensionUiContext for RejectingUi {
    fn notify(&self, text: &JsString, kind: Option<NotifyType>) -> Result<(), CallbackError> {
        self.messages.lock().unwrap().push((text.clone(), kind));
        self.responses.lock().unwrap().pop_front().expect("unexpected notice")
    }
}

async fn run_command(factory: ExtensionFactory, command: &str, ui: Arc<RejectingUi>) -> Result<(), HandlerError> {
    let runtime = create_extension_runtime();
    let path = JsString::from("<example:notify>");
    let extension = load_extension_from_factory(
        factory,
        &"/fixture".into(),
        support::event_bus(),
        runtime.clone(),
        &path,
    )
    .await
    .unwrap();
    let registry = Arc::new(ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap());
    let mut runner = support::runner_for(vec![extension], "/fixture", runtime, registry);
    runner
        .bind_core(support::actions(), support::context_actions(), None)
        .unwrap();
    runner.set_ui_context(Some(ui), ExtensionMode::Tui);
    (runner.get_command(command).unwrap().handler)(JsString::default(), runner.create_command_context()).await
}

fn raw_failure() -> CallbackError {
    CallbackError::from_rejection(AbortReason::Value(JsValue::String(JsString::from_utf16(vec![0xdfff]))))
}

#[tokio::test]
async fn read_log_retries_notice_and_propagates_fallback_rejection() {
    let key = pi_coding_agent::config::env_agent_dir();
    if std::env::var_os("PI_READ_LOG_REJECTION_PROBE").is_none() {
        let directory = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "example_notification_rejections::read_log_retries_notice_and_propagates_fallback_rejection",
                "--nocapture",
            ])
            .env("PI_READ_LOG_REJECTION_PROBE", "1")
            .env(&key, directory.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }
    let log = std::path::PathBuf::from(std::env::var_os(&key).unwrap()).join("read-access.log");
    let factory: ExtensionFactory = Arc::new(|api| {
        let result = tool_override::tool_override_extension(api);
        Box::pin(async move { result })
    });
    let failure = raw_failure();
    // A read failure goes straight to the fallback notice.
    let ui = RejectingUi::new([Err(failure.clone())]);
    let error = run_command(factory.clone(), "read-log", ui.clone()).await.unwrap_err();
    assert_eq!(CallbackError::from(error).thrown_value(), failure.thrown_value());
    assert_eq!(
        *ui.messages.lock().unwrap(),
        vec![("No access log found".into(), Some(NotifyType::Info))]
    );
    // The first notice can fail even when reading the log succeeds.
    std::fs::write(&log, "  entry one\nentry two\n").unwrap();
    for fallback in [Ok(()), Err(failure.clone())] {
        let ui = RejectingUi::new([Err(CallbackError::new("first notice failed")), fallback.clone()]);
        let result = run_command(factory.clone(), "read-log", ui.clone()).await;
        match fallback {
            Ok(()) => result.unwrap(),
            Err(error) => assert_eq!(
                CallbackError::from(result.unwrap_err()).thrown_value(),
                error.thrown_value()
            ),
        }
        assert_eq!(
            *ui.messages.lock().unwrap(),
            vec![
                (
                    "Recent file access:\nentry one\nentry two".into(),
                    Some(NotifyType::Info)
                ),
                ("No access log found".into(), Some(NotifyType::Info)),
            ]
        );
    }
}

#[tokio::test]
async fn doom_catch_stringifies_notification_error_and_propagates_rejection() {
    let factory: ExtensionFactory = Arc::new(|api| {
        let result = doom_overlay::doom_overlay_extension(
            api,
            Arc::new(|| Box::pin(async { Some("fixture.wad".into()) })),
            Arc::new(|_| Box::pin(async { panic!("loading notice rejected before engine load") })),
        );
        Box::pin(async move { result })
    });
    let first = CallbackError::from_rejection(AbortReason::Error(NativeNodeError::new(
        "TypeError",
        "loading rejected",
    )));
    let failure = raw_failure();
    let ui = RejectingUi::new([Ok(()), Err(first), Err(failure.clone())]);
    let error = run_command(factory, "doom-overlay", ui.clone()).await.unwrap_err();
    assert_eq!(CallbackError::from(error).thrown_value(), failure.thrown_value());
    assert_eq!(
        *ui.messages.lock().unwrap(),
        vec![
            ("Loading DOOM...".into(), Some(NotifyType::Info)),
            ("Loading DOOM from fixture.wad...".into(), Some(NotifyType::Info)),
            (
                "Failed to load DOOM: TypeError: loading rejected".into(),
                Some(NotifyType::Error)
            ),
        ]
    );
}
