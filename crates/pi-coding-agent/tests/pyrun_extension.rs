//! Behavioral tests for the bundled Pyrun runner, eval tool, and extension.

use crate::shared_executable_script as executable_script;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::shared_extensions::model_registry;
use pi_agent_core::AgentToolResult;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_coding_agent::bundled_extensions::pyrun::eval_tool::{
    PyrunEvalExecutorOptions, PyrunEvalParams, PyrunProgressReporter, STREAMED_CONSOLE_BYTE_LIMIT,
    append_capped_console_text, cap_console_history, cap_console_text, create_pyrun_eval_executor,
    create_pyrun_progress_reporter, format_canonical_pyrun_eval_result, format_progress_text, format_result_value,
    format_streamed_pyrun_eval_result,
};
use pi_coding_agent::bundled_extensions::pyrun::index::{
    PyrunExtensionOptions, create_pyrun_pi_dispatcher, create_pyrun_tool_definition, install_pyrun_extension,
};
use pi_coding_agent::bundled_extensions::pyrun::runner::{
    CanonicalPyrunConsoleEntry, CanonicalPyrunEvalParams, CanonicalPyrunEvalResult, CanonicalPyrunProgressUpdate,
    PiRequest, PyrunProgressCallback, PyrunRunner, PyrunRunnerOptions, resolve_pyrun_runner_options,
};
use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
use pi_coding_agent::core::extensions::types::{
    ExtensionActions, ExtensionContextActions, ExtensionMode, ExtensionStatus, ExtensionUiContext, NotifyType,
    UserMessageContent,
};
use pi_coding_agent::core::extensions::{ExtensionRunner, create_extension_runtime, load_extension_from_factory};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString, JsValue as Value};

fn temp_dir(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!(
        "pi-pyrun-test-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir.to_str().expect("utf-8 test path").to_owned()
}

fn write_runner(dir: &str, name: &str, body: &str) -> String {
    let path = std::path::Path::new(dir).join(name);
    executable_script::write_executable_script(&path, &format!("#!/usr/bin/env python3\n{body}"));
    path.display().to_string()
}

fn runner_for(dir: &str) -> PyrunRunner {
    PyrunRunner::new(PyrunRunnerOptions {
        command: Some(format!("{dir}/fake-pyrun").into()),
        args: Some(Vec::new()),
        env: Some(
            [(
                "PATH".into(),
                format!("{dir}:{}", std::env::var("PATH").unwrap_or_default()).into(),
            )]
            .into(),
        ),
        inherit_env: Some(true),
        detached: Some(false),
        cwd: None,
        inherited_process_group_id: None,
    })
}

fn params(code: &str) -> CanonicalPyrunEvalParams {
    CanonicalPyrunEvalParams {
        code: code.into(),
        pi: None,
        pi_bridge: Some(false),
        stream_console: Some(true),
    }
}

// ---------------------------------------------------------------------------
// Extension boundary
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Records {
    entries: Vec<(JsString, Option<Value>)>,
    user_messages: Vec<UserMessageContent>,
    statuses: Vec<(JsString, Option<JsString>)>,
    notifications: Vec<(JsString, Option<NotifyType>)>,
    calls: Vec<(String, Value)>,
}

struct TestUi {
    records: Arc<Mutex<Records>>,
}

impl ExtensionUiContext for TestUi {
    fn notify(
        &self,
        message: &JsString,
        notify_type: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.records
            .lock()
            .unwrap()
            .notifications
            .push((message.into(), notify_type));
        Ok(())
    }

    fn set_status(&self, key: &JsString, text: Option<ExtensionStatus>) -> Result<(), pi_ai::request::CallbackError> {
        let text = text.map(|text| text.evaluate(None)).transpose()?.flatten();
        self.records.lock().unwrap().statuses.push((key.into(), text));
        Ok(())
    }
}

fn event_bus() -> Arc<dyn EventBus> {
    Arc::new(EventBusController::new())
}

fn actions() -> ExtensionActions {
    ExtensionActions {
        send_message: Arc::new(|_, _| Ok(())),
        send_user_message: Arc::new(|_, _| Ok(())),
        append_entry: Arc::new(|_, _| Ok(())),
        request_resume_continuation: Arc::new(|_| Ok(())),
        set_session_name: Arc::new(|_, _| {
            Ok(pi_coding_agent::core::session_control_db::SessionNameWriteResult {
                name: None,
                has_stored_value: false,
                written: false,
                revision: None,
            })
        }),
        get_session_name: Arc::new(|| Ok(None)),
        set_label: Arc::new(|_, _| Ok(())),
        get_active_tools: Arc::new(|| Ok(Vec::new())),
        get_all_tools: Arc::new(|| Ok(Vec::new())),
        set_active_tools: Arc::new(|_| Ok(())),
        call_tool: Arc::new(|name, params, _, _| {
            Box::pin(async move {
                Ok(AgentToolResult {
                    content: vec![TextOrImageContent::Text(TextContent::new(name))],
                    details: Some(params),
                    is_error: None,
                    terminate: None,
                })
            })
        }),
        call_command: Arc::new(|name, args| Box::pin(async move { Ok(Some(json!({"name": name, "args": args}))) })),
        refresh_tools: Arc::new(|| Ok(())),
        get_commands: Arc::new(|| {
            Ok(vec![pi_coding_agent::core::slash_commands::SlashCommandInfo {
                name: "goal".into(),
                description: Some("Goal".into()),
                source: pi_coding_agent::core::slash_commands::SlashCommandSource::Extension,
                source_info: pi_coding_agent::core::source_info::create_synthetic_source_info(
                    &JsString::from("<test>"),
                    &pi_coding_agent::core::source_info::SyntheticSourceInfoOptions {
                        source: "extension".into(),
                        scope: None,
                        origin: None,
                        base_dir: None,
                    },
                ),
            }])
        }),
        set_model: Arc::new(|_| Box::pin(async { Ok(true) })),
        get_thinking_level: Arc::new(|| Ok(pi_agent_core::harness::types::ThinkingLevel::Off)),
        set_thinking_level: Arc::new(|_| Ok(())),
    }
}

fn context_actions() -> ExtensionContextActions {
    ExtensionContextActions {
        get_model: Arc::new(|| None),
        get_thinking_level: None,
        set_thinking_level: None,
        get_scoped_models: Some(Arc::new(Vec::new)),
        get_footer_data: None,
        is_idle: Arc::new(|| true),
        has_active_retry: Arc::new(|| false),
        is_project_trusted: Arc::new(|| true),
        get_signal: Arc::new(|| None),
        abort: Arc::new(|| {}),
        has_pending_messages: Arc::new(|| false),
        shutdown: Arc::new(|| {}),
        restart: Arc::new(|_| Box::pin(async { Ok(()) })),
        get_control_db_path: None,
        get_context_usage: Arc::new(|| None),
        get_multi_agent_agent_id: None,
        get_multi_agent_parent_session_id: None,
        register_supervisor_review_cancellation: None,
        get_no_supervisor: None,
        get_multi_agent_requires_agent_id: None,
        get_multi_agent_store: None,
        get_tool_detach_registry: None,
        compact: Arc::new(|_| {}),
        get_system_prompt: Arc::new(JsString::default),
        get_system_prompt_options: None,
    }
}

struct Harness {
    runner: ExtensionRunner,
    api: pi_coding_agent::core::extensions::ExtensionApi,
    dispatcher: pi_coding_agent::bundled_extensions::pyrun::eval_tool::PyrunPiRequestDispatcher,
    records: Arc<Mutex<Records>>,
    compacted: Arc<AtomicBool>,
    restarted: Arc<AtomicBool>,
}

async fn harness() -> Harness {
    let cwd = temp_dir("extension");
    let records = Arc::new(Mutex::new(Records::default()));
    let compacted = Arc::new(AtomicBool::new(false));
    let restarted = Arc::new(AtomicBool::new(false));
    let runtime = create_extension_runtime();
    let captured: Arc<Mutex<Option<pi_coding_agent::bundled_extensions::pyrun::eval_tool::PyrunPiRequestDispatcher>>> =
        Arc::new(Mutex::new(None));
    let captured_for_factory = Arc::clone(&captured);
    let captured_api: Arc<Mutex<Option<pi_coding_agent::core::extensions::ExtensionApi>>> = Arc::new(Mutex::new(None));
    let captured_api_for_factory = Arc::clone(&captured_api);
    let factory: pi_coding_agent::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let options = PyrunExtensionOptions::default();
        *captured_for_factory.lock().unwrap() = Some(create_pyrun_pi_dispatcher(api, &options));
        *captured_api_for_factory.lock().unwrap() = Some(api.clone());
        let result = install_pyrun_extension(api, options);
        Box::pin(async move { result })
            as pi_coding_agent::core::extensions::types::BoxFuture<
                'static,
                Result<(), pi_coding_agent::core::extensions::types::HandlerError>,
            >
    });
    let extension = load_extension_from_factory(
        factory,
        &JsString::from(&cwd),
        event_bus(),
        runtime.clone(),
        &JsString::from("pyrun"),
    )
    .await
    .unwrap();
    let session = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from(&cwd)), None).unwrap(),
    ));
    let registry = model_registry().await;
    let mut runner = ExtensionRunner::new(vec![extension], runtime, cwd, session, registry, None);
    runner.set_ui_context(
        Some(Arc::new(TestUi {
            records: Arc::clone(&records),
        })),
        ExtensionMode::Tui,
    );
    let mut actions = actions();
    let records_for_entries = Arc::clone(&records);
    actions.append_entry = Arc::new(move |custom_type, data| {
        records_for_entries
            .lock()
            .unwrap()
            .entries
            .push((custom_type.into(), data));
        Ok(())
    });
    let records_for_user = Arc::clone(&records);
    actions.send_user_message = Arc::new(move |content, _| {
        records_for_user.lock().unwrap().user_messages.push(content);
        Ok(())
    });
    let records_for_calls = Arc::clone(&records);
    actions.call_tool = Arc::new(move |name, params, _, _| {
        records_for_calls.lock().unwrap().calls.push((name.clone(), params));
        Box::pin(async move {
            Ok(AgentToolResult {
                content: vec![TextOrImageContent::Text(TextContent::new("tool-output"))],
                details: Some(json!({"tool": name})),
                is_error: None,
                terminate: None,
            })
        })
    });
    let mut context_actions = context_actions();
    let compacted_for_context = Arc::clone(&compacted);
    context_actions.compact = Arc::new(move |_| compacted_for_context.store(true, Ordering::SeqCst));
    let restarted_for_context = Arc::clone(&restarted);
    context_actions.restart = Arc::new(move |_| {
        restarted_for_context.store(true, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    });
    runner.bind_core(actions, context_actions, None).unwrap();
    Harness {
        runner,
        api: captured_api.lock().unwrap().take().expect("api captured"),
        dispatcher: captured.lock().unwrap().take().expect("dispatcher captured"),
        records,
        compacted,
        restarted,
    }
}

async fn assert_builtin_command_dispatch(
    dispatcher: &pi_coding_agent::bundled_extensions::pyrun::eval_tool::PyrunPiRequestDispatcher,
    ctx: &pi_coding_agent::core::extensions::ExtensionContext,
) {
    let result = dispatcher(
        PiRequest {
            method: "commands.run".into(),
            params: json!({"name": "goal", "args": "status"}),
        },
        ctx.clone(),
        None,
        None,
    )
    .await
    .unwrap()
    .expect("handled");
    assert_eq!(result, json!({"name": "goal", "args": "status"}));
    let result = dispatcher(
        PiRequest {
            method: "commands.run".into(),
            params: json!({"name":"grants","args":"list"}),
        },
        ctx.clone(),
        None,
        None,
    )
    .await;
    assert!(result.unwrap_err().to_string().contains("interactive"));

    let result = dispatcher(
        PiRequest {
            method: "commands.list".into(),
            params: json!({}),
        },
        ctx.clone(),
        None,
        None,
    )
    .await
    .unwrap()
    .expect("handled");
    assert_eq!(result[0]["name"], json!("goal"));
}

fn futures_lite_block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

#[path = "pyrun_extension/part_1.rs"]
mod part_1;

#[path = "pyrun_extension/part_2.rs"]
mod part_2;
