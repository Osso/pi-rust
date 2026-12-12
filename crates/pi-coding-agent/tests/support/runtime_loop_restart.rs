use super::*;
use pi_coding_agent::core::agent_session::ExtensionBindings;
use pi_coding_agent::core::extensions::types::{ExtensionMode, ExtensionUiContext, NotifyType};

#[derive(Default)]
struct LoopNotices(Mutex<Vec<JsString>>);

impl ExtensionUiContext for LoopNotices {
    fn notify(&self, message: &JsString, _: Option<NotifyType>) -> Result<(), pi_ai::request::CallbackError> {
        self.0.lock().unwrap().push(message.clone());
        Ok(())
    }
}

async fn create_loop_runtime(cwd: &JsString) -> AgentSessionRuntime {
    let (faux, registry) = create_runtime_harness_provider();
    let db = Arc::new(format!("{}/control.db", cwd.to_utf8().unwrap()));
    let factory: CreateAgentSessionRuntimeFactory = Arc::new(move |request| {
        let faux = faux.clone();
        let registry = registry.clone();
        let db = db.clone();
        Box::pin(async move {
            let runtime = create_extension_runtime();
            let extension = load_extension(&runtime, &request.cwd.to_utf8().unwrap(), "<first-party:loop>", |api| {
                pi_coding_agent::bundled_extensions::r#loop::loop_extension(api).unwrap();
            })
            .await;
            let loader = Arc::new(StaticResourceLoader {
                extensions: Some(LoadExtensionsResult {
                    extensions: vec![extension],
                    errors: vec![],
                    runtime,
                }),
                ..Default::default()
            });
            create_runtime_harness_session(request, loader, faux, registry, db, vec![]).await
        })
    });
    let manager = SessionManager::create(cwd, Some(cwd), None).unwrap();
    create_agent_session_runtime(factory, cwd, cwd, manager, None, None)
        .await
        .unwrap()
}

async fn bind_loop_ui(runtime: &AgentSessionRuntime) -> Arc<LoopNotices> {
    let notices = Arc::new(LoopNotices::default());
    runtime
        .session()
        .bind_extensions(ExtensionBindings {
            ui_context: Some(notices.clone()),
            mode: Some(ExtensionMode::Rpc),
            ..Default::default()
        })
        .await
        .unwrap();
    notices
}

async fn run_loop_command(runtime: &AgentSessionRuntime, args: &str) {
    let runner = runtime.session().extension_runner();
    let command = runner.get_command("loop").unwrap();
    (command.handler)(args.into(), runner.create_command_context())
        .await
        .unwrap();
}

#[tokio::test]
async fn loop_survives_runtime_restart_before_first_message() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = JsString::from(temp.path().to_str().unwrap());
    let runtime = create_loop_runtime(&cwd).await;
    bind_loop_ui(&runtime).await;
    run_loop_command(&runtime, "1h check progress").await;
    let file = runtime.session().session_file().unwrap();
    assert!(
        exists_sync(&file),
        "starting a loop must persist even before the first message"
    );
    runtime.restart(None, false).await.unwrap();
    assert_eq!(runtime.session().session_file(), Some(file));
    let notices = bind_loop_ui(&runtime).await;
    run_loop_command(&runtime, "status").await;
    assert_eq!(
        *notices.0.lock().unwrap(),
        vec![
            JsString::from("Loop restored: every 1h: check progress"),
            JsString::from("Loop active every 1h: check progress")
        ]
    );
    run_loop_command(&runtime, "stop").await;
    runtime.restart(None, false).await.unwrap();
    let notices = bind_loop_ui(&runtime).await;
    run_loop_command(&runtime, "status").await;
    assert_eq!(*notices.0.lock().unwrap(), vec![JsString::from("No active loop")]);
}

#[tokio::test]
async fn compacted_loop_restores_the_latest_start_or_stop_on_restart() {
    for stopped in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let cwd = JsString::from(temp.path().to_str().unwrap());
        let runtime = create_loop_runtime(&cwd).await;
        bind_loop_ui(&runtime).await;
        run_loop_command(&runtime, "1h old prompt").await;
        run_loop_command(&runtime, if stopped { "stop" } else { "2h new prompt" }).await;
        let loop_id = {
            let handle = runtime.session().session_manager_handle();
            let mut manager = lock_session_manager(&handle);
            let loop_id = manager.get_leaf_id().unwrap().clone();
            let message = serde_json::from_value(json!({"role":"user","content":"keep","timestamp":1})).unwrap();
            let kept = manager.append_message(message).unwrap();
            manager
                .append_compaction(&"summary".into(), &kept, 100.0, Default::default())
                .unwrap();
            loop_id
        };
        runtime.restart(None, false).await.unwrap();
        assert!(runtime.session().session_manager().get_entry(&loop_id).is_none());
        let notices = bind_loop_ui(&runtime).await;
        run_loop_command(&runtime, "status").await;
        let expected = if stopped {
            vec![JsString::from("No active loop")]
        } else {
            vec![
                JsString::from("Loop restored: every 2h: new prompt"),
                JsString::from("Loop active every 2h: new prompt"),
            ]
        };
        assert_eq!(*notices.0.lock().unwrap(), expected);
        if !stopped {
            run_loop_command(&runtime, "stop").await;
        }
    }
}

#[tokio::test]
async fn active_loop_keeps_empty_session_available_for_resume() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = JsString::from(temp.path().to_str().unwrap());
    let runtime = create_loop_runtime(&cwd).await;
    bind_loop_ui(&runtime).await;
    run_loop_command(&runtime, "1h check progress").await;
    let file = runtime.session().session_file().unwrap();
    runtime.new_session(NewSessionOptions::default()).await.unwrap();
    assert!(exists_sync(&file), "an active loop is not an abandoned empty session");
    runtime.switch_session(&file, Default::default()).await.unwrap();
    let notices = bind_loop_ui(&runtime).await;
    run_loop_command(&runtime, "status").await;
    assert_eq!(
        *notices.0.lock().unwrap(),
        vec![
            JsString::from("Loop restored: every 1h: check progress"),
            JsString::from("Loop active every 1h: check progress")
        ]
    );
    run_loop_command(&runtime, "stop").await;
    runtime.new_session(NewSessionOptions::default()).await.unwrap();
    assert!(
        !exists_sync(&file),
        "stopped empty session remains eligible for cleanup"
    );
}
