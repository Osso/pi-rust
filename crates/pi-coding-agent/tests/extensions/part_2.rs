use super::*;

#[test]
fn package_manifest_entries_keep_declared_order() {
    let dir = discovery_temp_dir("manifest");
    let package = dir.join(".pi").join("extensions").join("bundle");
    write(
        &package.join("package.json"),
        r#"{"pi":{"extensions":["second.ts","first.ts","missing.ts"]}}"#,
    );
    write(&package.join("first.ts"), "export default function() {}");
    write(&package.join("second.ts"), "export default function() {}");

    let paths = discover_extension_paths(
        &[],
        &JsString::from(dir.to_str().unwrap()),
        &JsString::from(dir.to_str().unwrap()),
    )
    .unwrap();
    let names: Vec<String> = paths
        .iter()
        .map(|path| {
            Path::new(&encode_node_utf8(path))
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, vec!["second.ts", "first.ts"]);
    fs::remove_dir_all(dir).ok();
}

#[test]
fn configured_directories_use_manifest_or_index() {
    let dir = discovery_temp_dir("configured");
    let configured = dir.join("external");
    write(&configured.join("index.js"), "export default function() {}");
    let other = dir.join("other");
    write(&other.join("a.ts"), "export default function() {}");

    let paths = discover_extension_paths(
        &[
            JsString::from(configured.to_string_lossy().into_owned()),
            JsString::from(other.to_string_lossy().into_owned()),
        ],
        &JsString::from(dir.to_str().unwrap()),
        &JsString::from(dir.to_str().unwrap()),
    )
    .unwrap();
    let names: Vec<String> = paths
        .iter()
        .map(|path| {
            Path::new(&encode_node_utf8(path))
                .strip_prefix(&dir)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, vec!["external/index.js", "other/a.ts"]);
    fs::remove_dir_all(dir).ok();
}

#[test]
fn disabled_extension_names_filter_paths_and_inline_ids() {
    let disabled = vec![
        JsString::from(" foo.ts "),
        JsString::from("<first-party:goal>"),
        JsString::default(),
    ];
    assert!(is_extension_path_disabled(
        &disabled,
        &JsString::from("/tmp/foo.ts"),
        &JsString::from("/tmp/foo.ts")
    ));
    assert!(is_extension_path_disabled(
        &disabled,
        &JsString::from("foo.ts"),
        &JsString::from("/tmp/foo.ts")
    ));
    assert!(!is_extension_path_disabled(
        &disabled,
        &JsString::from("/tmp/bar.ts"),
        &JsString::from("/tmp/bar.ts")
    ));
    assert!(is_extension_factory_disabled(
        &disabled,
        &JsString::from("<first-party:goal>")
    ));
    assert!(!is_extension_factory_disabled(
        &disabled,
        &JsString::from("<first-party:loop>")
    ));
    assert_eq!(
        inline_extension_name(&JsString::from("<first-party:goal>")),
        Some(JsString::from("goal".to_owned()))
    );
    assert_eq!(
        inline_extension_name(&JsString::from("<inline:1>")),
        Some(JsString::from("inline:1".to_owned()))
    );
    assert_eq!(inline_extension_name(&JsString::from("/tmp/a.ts")), None);
}

#[tokio::test]
async fn registry_loads_enabled_factories_in_registration_order() {
    let dir = discovery_temp_dir("registry");
    let extensions = dir.join(".pi").join("extensions");
    write(&extensions.join("a.ts"), "export default function() {}");
    write(&extensions.join("b.ts"), "export default function() {}");
    let paths = discover_extension_paths(
        &[],
        &JsString::from(dir.to_str().unwrap()),
        &JsString::from(dir.to_str().unwrap()),
    )
    .unwrap();
    assert_eq!(paths.len(), 2);

    let mut registry = ExtensionRegistry::new();
    for path in &paths {
        registry.register(path.clone(), factory());
    }
    let result = registry
        .discover_and_load_extensions(
            &[],
            &JsString::from(dir.to_str().unwrap()),
            &JsString::from(dir.to_str().unwrap()),
            None,
            &[JsString::from(
                Path::new(&encode_node_utf8(&paths[1]))
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            )],
        )
        .await
        .unwrap();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.extensions.len(), 1);
    assert_eq!(
        Path::new(&encode_node_utf8(&result.extensions[0].read().path))
            .file_name()
            .unwrap()
            .to_string_lossy(),
        "a.ts"
    );
    fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn registry_reports_missing_and_failing_factories() {
    let dir = discovery_temp_dir("errors");
    let mut registry = ExtensionRegistry::new();
    let missing = format!("{}/missing.ts", dir.to_string_lossy());
    let result = registry
        .load_extensions(
            std::slice::from_ref(&JsString::from(&missing)),
            &JsString::from(dir.to_str().unwrap()),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.extensions.len(), 0);
    assert_eq!(
        result.errors[0].error,
        format!("Extension does not export a valid factory function: {missing}")
    );

    let failing_path = dir.join("failing.ts").to_string_lossy().into_owned();
    registry.register(
        failing_path.clone(),
        Arc::new(|_api| Box::pin(async { Err(HandlerError::new("boom")) })),
    );
    let result = registry
        .load_extensions(
            &[JsString::from(failing_path)],
            &JsString::from(dir.to_str().unwrap()),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.errors[0].error, "Failed to load extension: boom");
    fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn registered_extensions_honor_hidden_and_disabled_ids() {
    let mut registry = ExtensionRegistry::new();
    registry.register("<first-party:a>", factory());
    registry.register_hidden("<first-party:b>", factory());
    let runtime = support::runtime();
    let (extensions, errors) = registry
        .load_registered(
            &[JsString::from("<first-party:b>")],
            &JsString::from("/tmp"),
            support::event_bus(),
            runtime,
        )
        .await;
    assert!(errors.is_empty());
    assert_eq!(extensions.len(), 1);
    assert_eq!(extensions[0].read().path, "<first-party:a>");
    assert_eq!(extensions[0].read().hidden, Some(false));
    assert_eq!(extensions[0].read().source_info.source, "first-party");
}

#[tokio::test]
async fn context_session_manager_is_a_live_readonly_view() {
    let temp = tempfile::tempdir().expect("temp dir");
    let cwd = temp.path().display().to_string();
    let session_dir = temp.path().join("sessions").display().to_string();
    let control_db = temp.path().join("control.db").display().to_string();
    let manager = Arc::new(Mutex::new(
        pi_coding_agent::core::session_manager::SessionManager::create(
            &JsString::from(&cwd),
            Some(&JsString::from(&session_dir)),
            None,
        )
        .expect("session manager"),
    ));
    lock_session_manager(&manager)
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let runner = support::runner_for_session(
        &cwd,
        support::runtime(),
        Arc::clone(&manager),
        support::model_registry().await,
    );
    let context = runner.create_context();
    let extension_handle = context.session_manager().expect("session manager");
    assert_eq!(
        extension_handle.get_session_id(),
        lock_session_manager(&manager).get_session_id().clone()
    );
    extension_handle
        .set_session_goal_json(&JsString::from("{\"objective\":\"shared\"}"))
        .expect("extension goal write");
    assert_eq!(
        lock_session_manager(&manager)
            .get_session_goal_json()
            .expect("session goal read"),
        Some(JsString::from("{\"objective\":\"shared\"}".to_owned()))
    );

    lock_session_manager(&manager)
        .append_message(pi_agent_core::agent::AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(JsString::from("appended by session")),
            input_source: None,
            provider_native: None,
            timestamp: 1_700_000_000_000.0,
        }))
        .expect("session append");
    let entries = extension_handle.get_entries();
    assert_eq!(
        entries.len(),
        1,
        "the appended message is visible through the extension handle"
    );
    assert!(matches!(
        entries[0],
        SessionEntry::Known(pi_coding_agent::core::session_manager::KnownSessionEntry::Message(_))
    ));
}

#[tokio::test]
async fn wrapped_definitions_inject_execution_identity_and_cap_output() {
    use pi_agent_core::harness::AgentToolExecutionContext;
    use pi_coding_agent::core::extensions::wrapper::wrap_definition_tool;

    let observed_started_at = Arc::new(Mutex::new(None::<f64>));
    let observed_agent_id = Arc::new(Mutex::new(None::<Option<String>>));
    let started_at_hook = Arc::clone(&observed_started_at);
    let agent_id_hook = Arc::clone(&observed_agent_id);
    let definition = text_definition(Arc::new(move |_id, _params, _signal, on_update, context| {
        let started_at_hook = Arc::clone(&started_at_hook);
        let agent_id_hook = Arc::clone(&agent_id_hook);
        Box::pin(async move {
            *started_at_hook.lock().unwrap() = context.as_ref().unwrap().tool_execution_started_at;
            *agent_id_hook.lock().unwrap() = Some(context.as_ref().unwrap().tool_execution_agent_id.clone());
            if let Some(on_update) = on_update {
                on_update(wrapped_text_result("partial".to_owned()))?;
            }
            Ok(wrapped_text_result("x".repeat(50_000)))
        })
    }));
    let mut runner = support::runner_for(Vec::new(), "/tmp", support::runtime(), support::model_registry().await);
    support::bind(&mut runner);
    let tool = wrap_definition_tool(definition, &runner);

    let updates = Arc::new(Mutex::new(Vec::new()));
    let update_hook = Arc::clone(&updates);
    let result = tool
        .execute(
            "call-1".to_owned(),
            JsValue::from(json!({})),
            None,
            Arc::new(move |result| {
                update_hook.lock().unwrap().push(result);
                Ok(())
            }),
            Some(AgentToolExecutionContext {
                agent_id: Some("known-agent".to_owned()),
                started_at: 1234.0,
            }),
        )
        .await
        .expect("wrapped execution");

    assert_eq!(*observed_started_at.lock().unwrap(), Some(1234.0));
    assert_eq!(
        observed_agent_id.lock().unwrap().clone(),
        Some(Some("known-agent".to_owned()))
    );
    assert_eq!(updates.lock().unwrap().len(), 1);
    let details = result.details.expect("capped details");
    let full_output_path = encode_node_utf8(details["fullOutputPath"].as_string().expect("spill path"));
    assert!(
        std::fs::read_to_string(&full_output_path)
            .expect("spill file")
            .starts_with('x')
    );
    let _ = std::fs::remove_file(full_output_path);
}

#[tokio::test]
async fn wrapped_definitions_forward_prepare_arguments_and_prepare_execution() {
    use pi_coding_agent::core::extensions::wrapper::wrap_definition_tool;

    let observed_context_started_at = Arc::new(Mutex::new(None::<f64>));
    let hook = Arc::clone(&observed_context_started_at);
    let mut definition = text_definition(Arc::new(|_id, _params, _signal, _on_update, _context| {
        Box::pin(async { Ok(wrapped_text_result("done".to_owned())) })
    }));
    definition.prepare_arguments = Some(Arc::new(|args: &JsValue| {
        let mut args = args.clone();
        if let JsValue::Object(object) = &mut args {
            object.insert("prepared".into(), JsValue::Bool(true));
        }
        Ok(args)
    }));
    definition.prepare_execution = Some(Arc::new(move |_id, _signal, context| {
        let hook = Arc::clone(&hook);
        Box::pin(async move {
            *hook.lock().unwrap() = context.as_ref().unwrap().tool_execution_started_at;
            Ok(Some(pi_ai::types::ToolCallExecution {
                agent_id: "prepared-agent".to_owned(),
            }))
        })
    }));
    let mut runner = support::runner_for(Vec::new(), "/tmp", support::runtime(), support::model_registry().await);
    support::bind(&mut runner);
    let tool = wrap_definition_tool(definition, &runner);

    assert_eq!(
        tool.prepare_arguments(JsValue::from(json!({"value": 1})))
            .expect("prepared arguments"),
        JsValue::from(json!({"value": 1, "prepared": true}))
    );
    let prepared = tool.prepare_execution().expect("prepare hook")("call-1".to_owned(), None)
        .await
        .expect("prepare execution")
        .expect("execution metadata");
    assert_eq!(prepared.agent_id, "prepared-agent");
    assert_eq!(*observed_context_started_at.lock().unwrap(), None);
}

#[tokio::test]
async fn wrapped_definitions_propagate_prepare_execution_errors() {
    use pi_coding_agent::core::extensions::wrapper::wrap_definition_tool;

    let mut definition = text_definition(Arc::new(|_id, _params, _signal, _on_update, _context| {
        Box::pin(async { Ok(wrapped_text_result("done".to_owned())) })
    }));
    definition.prepare_execution = Some(Arc::new(|_id, _signal, _context| {
        Box::pin(async { Err(HandlerError::new("prepare failed")) })
    }));
    let mut runner = support::runner_for(Vec::new(), "/tmp", support::runtime(), support::model_registry().await);
    support::bind(&mut runner);
    let tool = wrap_definition_tool(definition, &runner);

    let error = tool.prepare_execution().expect("prepare hook")("call-1".to_owned(), None)
        .await
        .expect_err("prepare execution must fail");
    assert_eq!(error.message, "prepare failed");
}

#[tokio::test]
async fn runtime_registration_from_command_is_visible_to_runner() {
    let runtime = support::runtime();
    let extension = support::extension(&runtime, "/tmp", "<runtime-registration>", |api| {
        let live = api.clone();
        api.register_command(
            "install",
            None,
            None,
            command_handler(move |_, _| {
                let live = live.clone();
                Box::pin(async move {
                    live.register_tool(tool_definition("late", "registered after load"))?;
                    live.register_command(
                        "late-command",
                        None,
                        None,
                        command_handler(|_, ctx| {
                            Box::pin(async move {
                                ctx.ui()?.notify(&JsString::from("late command ran"), None)?;
                                Ok(())
                            })
                        }),
                    )?;
                    live.register_flag("late-flag", None, FlagType::Boolean, Some(FlagValue::Boolean(true)))?;
                    live.register_shortcut("ctrl+9".into(), None, shortcut_handler(|_| Box::pin(async { Ok(()) })))?;
                    live.register_message_renderer("late", Arc::new(|_, _, _| None))?;
                    live.register_entry_renderer("late", Arc::new(|_, _, _| None))?;
                    live.register_tool_gate(Arc::new(|mut event: ToolCallEvent, _: ExtensionContext| {
                        event.input.insert("late_gate".into(), JsValue::from(json!(true)));
                        Box::pin(async move {
                            Ok(Some(ToolCallEventResult {
                                input: Some(event.input),
                                ..Default::default()
                            }))
                        })
                            as BoxFuture<'static, Result<Option<ToolCallEventResult>, HandlerError>>
                    }))?;
                    live.register_approval_reviewer(Arc::new(|_: ToolCallEvent, _: ExtensionContext| {
                        Box::pin(async {
                            Ok(Some(ApprovalReviewerResult::Allow {
                                updated_input: Some(
                                    Map::from_iter([("late_review".into(), json!(true))])
                                        .into_iter()
                                        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                                        .collect::<pi_js_compat::js_json::JsObject>(),
                                ),
                            }))
                        })
                            as BoxFuture<'static, Result<Option<ApprovalReviewerResult>, HandlerError>>
                    }))?;
                    live.on_agent_start(h!(AgentStartEvent, |_event, ctx| {
                        ctx.ui()?.notify(&JsString::from("late handler ran"), None)?;
                        Ok(None)
                    }))?;
                    Ok(())
                })
            }),
        )
        .unwrap();
    })
    .await;
    let mut runner = support::runner_for(vec![extension], "/tmp", runtime, support::model_registry().await);
    support::bind(&mut runner);
    let command = runner.get_prompt_command("install").unwrap();
    (command.handler)(JsString::default(), runner.create_command_context())
        .await
        .unwrap();
    assert_eq!(runner.get_all_registered_tools()[0].definition.name, "late");
    assert_eq!(
        runner.get_tool_definition("late").unwrap().description,
        "registered after load"
    );
    let command = runner.get_prompt_command("late-command").unwrap();
    (command.handler)(JsString::default(), runner.create_command_context())
        .await
        .unwrap();
    assert!(runner.get_flags().contains_key("late-flag"));
    assert!(runner.get_shortcuts(&Default::default()).contains_key("ctrl+9"));
    assert!(runner.get_message_renderer("late").is_some());
    assert!(runner.get_entry_renderer("late").is_some());
    assert!(runner.has_handlers("agent_start"));
    runner.emit(&mut ExtensionEvent::AgentStart(AgentStartEvent {})).await;
    assert!(runner.has_tool_gates());
    assert!(runner.has_approval_reviewers());
    let mut event = ToolCallEvent {
        tool_name: ToolName::Bash,
        tool_call_id: "late".into(),
        bypass_permissions: false,
        input: Map::new()
            .into_iter()
            .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
            .collect::<pi_js_compat::js_json::JsObject>(),
    };
    runner.emit_tool_gates(&mut event).await.unwrap();
    assert_eq!(event.input["late_gate"], JsValue::Bool(true));
    runner.emit_approval_reviewers(&mut event).await.unwrap();
    assert_eq!(event.input["late_review"], JsValue::Bool(true));
}

#[tokio::test]
async fn handlers_appended_during_dispatch_run_in_the_same_event() {
    let runtime = support::runtime();
    let observed = Arc::new(Mutex::new(Vec::<String>::new()));
    let output = observed.clone();
    let extension = support::extension(&runtime, "/tmp", "<append-handler>", move |api| {
        let live = api.clone();
        api.on_agent_start(move |_: AgentStartEvent, _: ExtensionContext| {
            let live = live.clone();
            let output = output.clone();
            Box::pin(async move {
                output.lock().unwrap().push("first".into());
                live.on_agent_start(move |_: AgentStartEvent, _: ExtensionContext| {
                    let output = output.clone();
                    Box::pin(async move {
                        output.lock().unwrap().push("appended".into());
                        Ok(None)
                    }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
                })?;
                Ok(None)
            }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
    })
    .await;
    let mut runner = support::runner_for(vec![extension], "/tmp", runtime, support::model_registry().await);
    support::bind(&mut runner);
    runner.emit(&mut ExtensionEvent::AgentStart(AgentStartEvent {})).await;
    assert_eq!(*observed.lock().unwrap(), ["first", "appended"]);
}

#[tokio::test]
async fn extension_event_bus_reports_listener_errors_and_continues_dispatch() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_str().unwrap();
    let extension_path = path_in(cwd, "event-errors.ts");
    let runtime = support::runtime();
    let captured_bus: Arc<Mutex<Option<pi_coding_agent::core::extensions::ExtensionEventBus>>> =
        Arc::new(Mutex::new(None));
    let capture_bus = Arc::clone(&captured_bus);
    let later_calls = Arc::new(Mutex::new(Vec::new()));
    let later_calls_for_handler = Arc::clone(&later_calls);
    let extension = support::extension(&runtime, cwd, &extension_path, move |api| {
        let channel = JsString::from("session");
        api.events
            .on(
                &channel,
                Arc::new(|_| {
                    Err(pi_ai::request::CallbackError::from(HandlerError::with_stack(
                        "listener failed",
                        "listener stack",
                    )))
                }),
            )
            .expect("register failing listener");
        api.events
            .on(
                &channel,
                Arc::new(move |_| {
                    later_calls_for_handler.lock().unwrap().push("later".to_owned());
                    Ok(())
                }),
            )
            .expect("register later listener");
        *capture_bus.lock().unwrap() = Some(api.events.clone());
    })
    .await;

    let mut runner = support::runner_for(vec![extension], cwd, runtime, support::model_registry().await);
    let errors = error_log(&runner);
    support::bind(&mut runner);
    let event_bus = captured_bus.lock().unwrap().clone().expect("captured extension bus");
    let channel = JsString::from("session");
    let handler_errors = event_bus.emit(&channel, JsValue::Null).unwrap();

    assert!(
        handler_errors.is_empty(),
        "reported errors must not reach the shared logger"
    );
    assert_eq!(*later_calls.lock().unwrap(), ["later"]);
    assert_eq!(
        errors_value(&errors),
        json!([{
            "extensionPath": extension_path,
            "event": "events:session",
            "error": "listener failed",
            "stack": "listener stack"
        }])
    );
}
