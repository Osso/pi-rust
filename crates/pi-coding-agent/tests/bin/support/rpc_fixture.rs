use pi_ai::request::{BoxFuture, CallbackError};
use pi_coding_agent::core::extensions::types::{ExtensionContext, ExtensionMode, HandlerError, UserBashEventResult};
use pi_coding_agent::core::extensions::{
    ExtensionFactory, LoadExtensionsResult, create_extension_runtime, load_extension_from_factory,
};
use pi_coding_agent::core::footer_data_provider::ExtensionStatus;
use pi_coding_agent::core::resource_loader::{ResourceLoader, StaticResourceLoader};
use pi_coding_agent::core::tools::bash::{BashExecOptions, BashExecResult, BashOperationError, BashOperations};
use pi_js_compat::abort::AbortReason;
use pi_js_compat::js_json::{JsString, JsValue, parse_lossless, stringify_lossless};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

pub async fn resource_loader(cwd: &JsString) -> Arc<dyn ResourceLoader> {
    let encoded = std::env::var("PI_HARNESS_RPC_FIXTURE").unwrap();
    let config = parse_lossless(encoded).unwrap();
    let mode = config.get("status").and_then(JsValue::as_string).cloned();
    let bash_hook = config.get("bashHook").and_then(JsValue::as_bool) == Some(true);
    let bash_hook_result = config.get("bashHookResult").and_then(JsValue::as_bool) == Some(true);
    let bash_hook_operations = config.get("bashHookOperations").and_then(JsValue::as_bool) == Some(true);
    let bash_hook_throw = config.get("bashHookThrow").and_then(JsValue::as_bool) == Some(true);
    let bash_hook_invalid = config.get("bashHookInvalid").and_then(JsValue::as_bool) == Some(true);
    let startup_dialog = config.get("startupDialog").and_then(JsValue::as_bool) == Some(true);
    let images_probe = config.get("imagesProbe").and_then(JsValue::as_bool) == Some(true);
    let stdout_probe = config.get("stdoutProbe").and_then(JsValue::as_bool) == Some(true);
    let pending_shutdown = config.get("pendingShutdown").and_then(JsValue::as_bool) == Some(true);
    let shutdown_flood = config.get("shutdownFlood").and_then(JsValue::as_bool) == Some(true);
    let ui_probe = config.get("uiProbe").and_then(JsValue::as_bool) == Some(true);
    let approval_selector_probe = config.get("selectorProbe").and_then(JsValue::as_string) == Some(&"approval".into());
    let sandbox_selector_probe = config.get("selectorProbe").and_then(JsValue::as_string) == Some(&"sandbox".into());
    let questions_probe = config.get("questionsProbe").and_then(JsValue::as_bool) == Some(true);
    let questions_timeout = config.get("questionsTimeout").and_then(JsValue::as_f64);
    let questions_review = config.get("questionsReview").and_then(JsValue::as_bool) == Some(true);
    let questions_escalate = config.get("questionsEscalate").and_then(JsValue::as_bool) == Some(true);
    let state_probe = config.get("stateProbe").and_then(JsValue::as_bool) == Some(true);
    let fire_probe = config.get("fireProbe").and_then(JsValue::as_bool) == Some(true);
    let shutdown_command = config.get("shutdownCommand").and_then(JsValue::as_bool) == Some(true);
    let switch_probe = config.get("switchProbe").and_then(JsValue::as_bool) == Some(true);
    let ui_timeout = config.get("uiTimeout").and_then(JsValue::as_f64);
    let early_signal = config
        .get("earlySignal")
        .and_then(JsValue::as_string)
        .map(|signal| match signal {
            signal if signal == "SIGINT" => rustix::process::Signal::INT,
            signal if signal == "SIGTERM" => rustix::process::Signal::TERM,
            signal if signal == "SIGHUP" => rustix::process::Signal::HUP,
            _ => panic!("unsupported fixture signal"),
        });
    let root = PathBuf::from(std::env::var_os("PI_HARNESS_RPC_ROOT").unwrap());
    let ask_secret = config.get("askSecret").and_then(JsValue::as_bool) == Some(true);
    let detach_probe = config.get("detachProbe").and_then(JsValue::as_bool) == Some(true);
    let default_footer = config.get("defaultFooter").and_then(JsValue::as_bool) == Some(true);
    let session_autoname = config.get("sessionAutoname").and_then(JsValue::as_bool) == Some(true);
    let factory: ExtensionFactory = Arc::new(move |api| {
        register_rpc_bundled_and_detach_probes(api, ask_secret, default_footer, session_autoname, detach_probe);
        register_rpc_images_probe(api, &root, images_probe);
        register_rpc_shutdown_and_switch_commands(api, shutdown_flood, early_signal, shutdown_command, switch_probe);
        register_rpc_fire_probe(api, &root, fire_probe);
        register_rpc_selector_probes(api, approval_selector_probe, sandbox_selector_probe);
        register_rpc_ui_probe(api, &root, ui_probe, ui_timeout);
        register_rpc_state_probe(api, state_probe);
        register_rpc_questions_probe(
            api,
            &root,
            questions_probe,
            questions_timeout,
            questions_review,
            questions_escalate,
        );
        register_rpc_shutdown_trace(api, &root, early_signal, pending_shutdown);
        register_rpc_bash_probe(
            api,
            &root,
            bash_hook,
            bash_hook_result,
            bash_hook_operations,
            bash_hook_throw,
            bash_hook_invalid,
        );
        register_rpc_startup_probe(
            api,
            &root,
            mode.as_ref(),
            early_signal,
            shutdown_flood,
            stdout_probe,
            startup_dialog,
        );
        Box::pin(async { Ok(()) })
    });
    let runtime = create_extension_runtime();
    let extension = load_extension_from_factory(
        factory,
        cwd,
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"<rpc-fixture>".into(),
    )
    .await
    .unwrap();
    Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: vec![],
            runtime,
        }),
        ..Default::default()
    })
}

fn register_rpc_bundled_and_detach_probes(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    ask_secret: bool,
    default_footer: bool,
    session_autoname: bool,
    detach_probe: bool,
) {
    if ask_secret {
        pi_coding_agent::bundled_extensions::ask_secret::ask_secret_extension(api).unwrap();
    }
    if default_footer {
        pi_coding_agent::bundled_extensions::default_footer::default_footer_extension(api, &Default::default())
            .unwrap();
    }
    if session_autoname {
        pi_coding_agent::bundled_extensions::session_autoname::session_autoname_extension(api).unwrap();
    }
    if detach_probe {
        api.register_command(
            "rpc-detach-fixture",
            None,
            None,
            Arc::new(|_, context| {
                Box::pin(async move {
                    let registry = context.tool_detach_registry()?.expect("fixture detach registry");
                    let detached = Arc::new(DetachProbe(tokio::sync::Notify::new()));
                    let _subscription = registry.register(detached.clone());
                    context.ui()?.notify(&"ready to detach".into(), None)?;
                    detached.0.notified().await;
                    Ok(())
                })
            }),
        )
        .unwrap();
    }
}

fn register_rpc_images_probe(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    root: &std::path::Path,
    images_probe: bool,
) {
    if images_probe {
        use pi_coding_agent::core::extensions::types::{InputEvent, InputEventResult};
        let root = root.to_path_buf();
        api.on_input(move |event: InputEvent, _context| {
            let root = root.clone();
            Box::pin(async move {
                let images = event.images.map_or(serde_json::json!("absent"), |images| {
                    serde_json::to_value(images).unwrap()
                });
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(root.join("images-report.jsonl"))
                    .unwrap();
                writeln!(file, "{images}").unwrap();
                Ok(Some(InputEventResult::Handled))
            }) as BoxFuture<'static, Result<Option<InputEventResult>, HandlerError>>
        })
        .unwrap();
    }
}

fn register_rpc_shutdown_and_switch_commands(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    shutdown_flood: bool,
    early_signal: Option<rustix::process::Signal>,
    shutdown_command: bool,
    switch_probe: bool,
) {
    if shutdown_flood {
        let signal = early_signal.expect("flood fixture requires signal");
        api.register_command(
            "rpc-flood-signal",
            None,
            None,
            Arc::new(move |_, context| {
                Box::pin(async move {
                    context.ui()?.notify(&"x".repeat(512 * 1024).into(), None)?;
                    tokio::spawn(async move {
                        rustix::process::kill_process(
                            rustix::process::Pid::from_raw(std::process::id() as i32).unwrap(),
                            signal,
                        )
                        .unwrap();
                    });
                    Ok(())
                })
            }),
        )
        .unwrap();
    }
    if shutdown_command {
        api.register_command(
            "rpc-shutdown-fixture",
            None,
            None,
            Arc::new(|_, context| {
                Box::pin(async move {
                    context.shutdown()?;
                    Ok(())
                })
            }),
        )
        .unwrap();
    }
    if switch_probe {
        api.register_command(
            "rpc-switch-fixture",
            None,
            None,
            Arc::new(|path, context| {
                Box::pin(async move {
                    context.switch_session(path, None).await?;
                    Ok(())
                })
            }),
        )
        .unwrap();
    }
}

fn register_rpc_fire_probe(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    root: &std::path::Path,
    fire_probe: bool,
) {
    if fire_probe {
        let root = root.to_path_buf();
        api.register_command(
            "rpc-fire-fixture",
            None,
            None,
            Arc::new(move |_, context| {
                let root = root.clone();
                Box::pin(async move {
                    let ui = context.ui()?;
                    let high = JsString::from_utf16(vec![0xd800]);
                    let low = JsString::from_utf16(vec![0xdc00]);
                    ui.set_working_message(Some(&"working".into()));
                    ui.set_working_message(None);
                    ui.notify(&(JsString::from("notice-") + &high), None)?;
                    ui.notify(
                        &"warning".into(),
                        Some(pi_coding_agent::core::extensions::types::NotifyType::Warning),
                    )?;
                    ui.set_status(&"clear".into(), None)?;
                    ui.set_status(
                        &"text".into(),
                        Some(ExtensionStatus::Text(JsString::from("status-") + &low)),
                    )?;
                    ui.set_widget(&"clear".into(), None, None)?;
                    let options = pi_coding_agent::core::extensions::types::ExtensionWidgetOptions {
                        placement: Some(pi_coding_agent::core::extensions::types::WidgetPlacement::BelowEditor),
                    };
                    ui.set_widget(
                        &"lines".into(),
                        Some(&["one".into(), JsString::from("two-") + &high]),
                        Some(&options),
                    )?;
                    ui.set_title(&(JsString::from("title-") + &low))?;
                    ui.set_editor_text(&(JsString::from("editor-") + &high))?;
                    ui.paste_to_editor(&(JsString::from("paste-") + &low))?;
                    std::fs::write(
                        root.join("fire-report.json"),
                        stringify_lossless(&pi_js_compat::js_json!({"editor":ui.get_editor_text()?})),
                    )
                    .unwrap();
                    Ok(())
                })
            }),
        )
        .unwrap();
    }
}

fn register_rpc_selector_probes(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    approval_selector_probe: bool,
    sandbox_selector_probe: bool,
) {
    if approval_selector_probe {
        api.register_command(
            "rpc-selectors-fixture",
            None,
            None,
            Arc::new(|_, context| {
                Box::pin(async move {
                    context.show_approval_selector()?;
                    Ok(())
                })
            }),
        )
        .unwrap();
    }
    if sandbox_selector_probe {
        api.register_command(
            "rpc-selectors-fixture",
            None,
            None,
            Arc::new(|_, context| {
                Box::pin(async move {
                    context.show_sandbox_selector()?;
                    Ok(())
                })
            }),
        )
        .unwrap();
    }
}

fn register_rpc_ui_probe(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    root: &std::path::Path,
    ui_probe: bool,
    ui_timeout: Option<f64>,
) {
    if ui_probe {
        let root = root.to_path_buf();
        api.register_command(
            "rpc-ui-fixture",
            None,
            None,
            Arc::new(move |_, context| {
                let root = root.clone();
                Box::pin(async move {
                    let ui = context.ui()?;
                    let options = pi_coding_agent::core::extensions::types::ExtensionUiDialogOptions {
                        timeout: ui_timeout,
                        ..Default::default()
                    };
                    let selected = ui
                        .select(&"select".into(), &["one".into(), "two".into()], Some(&options))
                        .await
                        .map_err(HandlerError::from)?;
                    std::fs::write(
                        root.join("ui-selected.json"),
                        stringify_lossless(&pi_js_compat::js_json!({"value":selected})),
                    )
                    .unwrap();
                    let confirmed = ui
                        .confirm(&"confirm".into(), &"message".into(), None)
                        .await
                        .map_err(HandlerError::from)?;
                    let input = ui
                        .input(&"input".into(), None, None)
                        .await
                        .map_err(HandlerError::from)?;
                    let editor = ui.editor(&"editor".into(), None).await.map_err(HandlerError::from)?;
                    let report = pi_js_compat::js_json!({"values":[selected,confirmed,input,editor]});
                    std::fs::write(root.join("ui-report.json"), stringify_lossless(&report)).unwrap();
                    Ok(())
                })
            }),
        )
        .unwrap();
    }
}

fn register_rpc_state_probe(api: &pi_coding_agent::core::extensions::ExtensionApi, state_probe: bool) {
    if state_probe {
        let state_api = api.clone();
        api.register_command(
            "rpc-state-fixture",
            None,
            None,
            Arc::new(move |_, context| {
                let state_api = state_api.clone();
                Box::pin(async move {
                    let ui = context.ui()?;
                    ui.set_status(
                        &"goal".into(),
                        Some(ExtensionStatus::Text("Goal: fix the footer".into())),
                    )?;
                    ui.set_status(&"bwrap".into(), Some(ExtensionStatus::Text("bwrap: workspace".into())))?;
                    ui.set_status(&"old".into(), Some(ExtensionStatus::Text("remove me".into())))?;
                    ui.set_status(&"old".into(), None)?;
                    state_api.append_entry(
                        &"supervisor-status".into(),
                        Some(pi_js_compat::js_json!({"message":"Waiting for Supervisor…","displayId":"d1"})),
                    )?;
                    state_api.append_entry(&"other-entry".into(), Some(pi_js_compat::js_json!({"value":1})))?;
                    state_api.append_entry(
                        &"supervisor-status".into(),
                        Some(pi_js_compat::js_json!({"message":"Continue.","displayId":"d1"})),
                    )?;
                    Ok(())
                })
            }),
        )
        .unwrap();
    }
}

fn register_rpc_questions_probe(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    root: &std::path::Path,
    questions_probe: bool,
    questions_timeout: Option<f64>,
    questions_review: bool,
    questions_escalate: bool,
) {
    if questions_probe {
        let root = root.to_path_buf();
        api.register_command(
            "rpc-questions-fixture",
            None,
            None,
            Arc::new(move |_, context| {
                let root = root.clone();
                Box::pin(async move {
                    let ui = context.ui()?;
                    let questions = [pi_coding_agent::core::extensions::types::ExtensionUiQuestion {
                        question: "Favorite color?".into(),
                        header: Some("Color".into()),
                        options: Some(vec![
                            pi_coding_agent::core::extensions::types::ExtensionUiQuestionOption {
                                label: "Blue".into(),
                                description: Some("Cool".into()),
                                preview: Some("#0000ff".into()),
                            },
                        ]),
                        multi_select: Some(false),
                    }];
                    let escalated = if questions_escalate {
                        let signal = Arc::new(tokio::sync::Notify::new());
                        let notify = Arc::clone(&signal);
                        tokio::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                            notify.notify_one();
                        });
                        Some(signal)
                    } else {
                        None
                    };
                    let options = pi_coding_agent::core::extensions::types::ExtensionUiDialogOptions {
                        timeout: questions_timeout,
                        blocking: Some(true),
                        tool_call_id: Some("tool-42".into()),
                        review: questions_review
                            .then_some(pi_coding_agent::core::extensions::types::ExtensionUiQuestionReview::Supervisor),
                        escalated,
                        ..Default::default()
                    };
                    let result = ui
                        .questions(&questions, Some(&options))
                        .await
                        .map_err(HandlerError::from)?;
                    let report = JsValue::object([
                        ("answers", JsValue::Object(result.answers)),
                        ("cancelled", JsValue::Bool(result.cancelled)),
                    ]);
                    std::fs::write(root.join("questions-report.json"), stringify_lossless(&report)).unwrap();
                    Ok(())
                })
            }),
        )
        .unwrap();
    }
}

fn register_rpc_shutdown_trace(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    root: &std::path::Path,
    early_signal: Option<rustix::process::Signal>,
    pending_shutdown: bool,
) {
    if early_signal.is_some() {
        let root = root.to_path_buf();
        api.on_session_shutdown(move |_, _| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let root = root.clone();
            Box::pin(async move {
                std::fs::write(root.join("rpc-shutdown.json"), "{\"disposed\":true}").unwrap();
                if pending_shutdown {
                    let ready = pi_js_compat::js_json!({"pid":std::process::id()});
                    std::fs::write(root.join("rpc-shutdown-ready.json"), stringify_lossless(&ready)).unwrap();
                    std::future::pending::<()>().await;
                }
                Ok(None)
            })
        })
        .unwrap();
    }
}

fn register_rpc_bash_probe(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    root: &std::path::Path,
    bash_hook: bool,
    bash_hook_result: bool,
    bash_hook_operations: bool,
    bash_hook_throw: bool,
    bash_hook_invalid: bool,
) {
    if bash_hook || bash_hook_result || bash_hook_operations || bash_hook_throw || bash_hook_invalid {
        let root = root.to_path_buf();
        api.on_user_bash(
            move |event: pi_coding_agent::core::extensions::types::UserBashEvent,
                  _: ExtensionContext|
                  -> BoxFuture<'static, Result<Option<UserBashEventResult>, HandlerError>> {
                let root = root.clone();
                Box::pin(async move {
                    let mut log = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(root.join("bash-hook.jsonl"))
                        .unwrap();
                    let event = pi_js_compat::js_json!({
                        "command":event.command,
                        "excludeFromContext":event.exclude_from_context,
                        "cwd":event.cwd,
                    });
                    writeln!(log, "{}", stringify_lossless(&event)).unwrap();
                    if bash_hook_throw {
                        return Err(HandlerError::new("rpc bash hook failed"));
                    }
                    if bash_hook_invalid {
                        return Ok(Some(UserBashEventResult {
                            operations: None,
                            result: Some(pi_js_compat::js_json!({
                                "output":17,"exitCode":0,"cancelled":false,"truncated":false
                            })),
                        }));
                    }
                    if bash_hook_result {
                        return Ok(Some(UserBashEventResult {
                            operations: None,
                            result: Some(pi_js_compat::js_json!({
                                "output":"handled output","exitCode":17,"cancelled":false,"truncated":false
                            })),
                        }));
                    }
                    if bash_hook_operations {
                        return Ok(Some(UserBashEventResult {
                            operations: Some(Arc::new(RpcFixtureBashOperations { root: root.clone() })),
                            result: None,
                        }));
                    }
                    Ok(None)
                })
            },
        )
        .unwrap();
    }
}

fn register_rpc_startup_probe(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    root: &std::path::Path,
    mode: Option<&JsString>,
    early_signal: Option<rustix::process::Signal>,
    shutdown_flood: bool,
    stdout_probe: bool,
    startup_dialog: bool,
) {
    let root = root.to_path_buf();
    let mode = mode.cloned();
    api.on_session_start(
        move |_, context: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let root = root.clone();
            let mode = mode.clone();
            Box::pin(async move {
                if context.mode()? != ExtensionMode::Rpc {
                    return Ok(None);
                }
                if let Some(signal) = early_signal.filter(|_|!shutdown_flood) {
                    tokio::spawn(async move {
                        rustix::process::kill_process(rustix::process::Pid::from_raw(std::process::id() as i32).unwrap(), signal).unwrap();
                    });
                }
                if stdout_probe {
                    let probe = pi_js_compat::js_json!({"takenOver":pi_coding_agent::core::output_guard::is_stdout_taken_over()});
                    std::fs::write(root.join("stdout-probe.json"), stringify_lossless(&probe)).unwrap();
                }
                if startup_dialog {
                    let selected = context
                        .ui()?
                        .select(&"startup select".into(), &["one".into(), "two".into()], None)
                        .await
                        .map_err(HandlerError::from)?;
                    let report = pi_js_compat::js_json!({"value":selected});
                    std::fs::write(root.join("startup-dialog.json"), stringify_lossless(&report)).unwrap();
                }
                let Some(mode) = mode else { return Ok(None); };
                let calls_root = root.clone();
                let result = context.ui()?.set_status(
                    &"callable-status".into(),
                    Some(ExtensionStatus::Callback(Arc::new(move |view| {
                        let mut calls = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(calls_root.join("status-calls.jsonl"))
                            .unwrap();
                        writeln!(
                            calls,
                            "{}",
                            stringify_lossless(
                                &view.map_or(JsValue::Null, |view| pi_js_compat::js_json!({"cwd":view.cwd}))
                            )
                        )
                        .unwrap();
                        if mode == "throw" {
                            return Err(NativeNodeError::from_constructor(
                                NativeErrorClass::TypeError,
                                JsString::from("rpc-status-") + JsString::from_utf16(vec![0xd800]),
                            )
                            .with_property("code", JsValue::String("ESTATUS".into()))
                            .into());
                        }
                        Ok((mode != "omit")
                            .then(|| JsString::from("rpc-value-") + JsString::from_utf16(vec![0xdc00])))
                    }))),
                );
                let report = match &result {
                    Ok(()) => pi_js_compat::js_json!({"returned":true}),
                    Err(error) => pi_js_compat::js_json!({"rejected":error_value(error)}),
                };
                std::fs::write(root.join("status-report.json"), stringify_lossless(&report)).unwrap();
                result?;
                Ok(None)
            })
        },
    )
    .unwrap();
}

struct DetachProbe(tokio::sync::Notify);

impl pi_coding_agent::core::tool_detach_registry::ToolDetachHandle for DetachProbe {
    fn detach(&self) -> Result<bool, CallbackError> {
        self.0.notify_one();
        Ok(true)
    }
}

struct RpcFixtureBashOperations {
    root: PathBuf,
}

impl BashOperations for RpcFixtureBashOperations {
    fn exec<'a>(
        &'a self,
        command: &'a JsString,
        cwd: &'a JsString,
        options: BashExecOptions,
    ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
        Box::pin(async move {
            let report = pi_js_compat::js_json!({"command":command,"cwd":cwd});
            std::fs::write(self.root.join("bash-operations.json"), stringify_lossless(&report)).unwrap();
            (options.on_data)(b"operations output\n").map_err(|error| BashOperationError::new(error.message))?;
            Ok(BashExecResult {
                exit_code: Some(7.0),
                detached: None,
            })
        })
    }
}

fn error_value(error: &CallbackError) -> JsValue {
    match error.thrown_value() {
        AbortReason::Error(error) | AbortReason::DomException(error) => error.value(),
        AbortReason::Value(value) => value,
    }
}
