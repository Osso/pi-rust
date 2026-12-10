use super::*;

#[tokio::test]
async fn extension_event_bus_uses_shared_logging_without_runtime_reporter() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_str().unwrap();
    let runtime = support::runtime();
    let observed_errors = Arc::new(Mutex::new(Vec::new()));
    let capture_errors = Arc::clone(&observed_errors);
    let later_calls = Arc::new(Mutex::new(Vec::new()));
    let later_calls_for_handler = Arc::clone(&later_calls);
    let _extension = support::extension(&runtime, cwd, &path_in(cwd, "event-errors.ts"), move |api| {
        let channel = JsString::from("session");
        api.events
            .on(
                &channel,
                Arc::new(|_| {
                    Err(pi_ai::request::CallbackError::from(HandlerError::new(
                        "listener failed",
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
        *capture_errors.lock().unwrap() = api.events.emit(&channel, JsValue::Null).unwrap();
    })
    .await;

    let errors = observed_errors.lock().unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].channel, JsString::from("session"));
    assert_eq!(errors[0].error.message, JsString::from("listener failed"));
    assert_eq!(*later_calls.lock().unwrap(), ["later"]);
}

#[tokio::test]
async fn failed_factory_rolls_back_flags_providers_and_event_listeners() {
    let cwd = JsString::from("/tmp");
    let runtime = support::runtime();
    runtime.set_flag_value("existing-flag", FlagValue::String("kept".to_owned()));
    runtime
        .register_provider(
            "existing-provider",
            provider_config(),
            Some(&JsString::from("<existing>")),
        )
        .unwrap();
    let bus = Arc::new(pi_coding_agent::core::event_bus::EventBusController::new());
    let existing_calls = Arc::new(Mutex::new(Vec::new()));
    let existing_sink = Arc::clone(&existing_calls);
    bus.on_handler(&JsString::from("factory-channel"), move |_| {
        existing_sink.lock().unwrap().push("existing".to_owned());
        Ok(())
    });
    let factory_calls = Arc::new(Mutex::new(Vec::new()));
    let factory_sink = Arc::clone(&factory_calls);
    let factory: ExtensionFactory = Arc::new(move |api| {
        register_factory_side_effects(api, Arc::clone(&factory_sink));
        Box::pin(async { Err(HandlerError::new("factory failed")) })
    });

    let error = match load_extension_from_factory(
        factory,
        &cwd,
        bus.clone(),
        runtime.clone(),
        &JsString::from("<failed-factory>"),
    )
    .await
    {
        Ok(_) => panic!("factory must fail"),
        Err(error) => error,
    };

    assert_eq!(error.message, JsString::from("factory failed"));
    assert_eq!(
        runtime.flag_values().into_iter().collect::<Vec<_>>(),
        vec![("existing-flag".to_owned(), FlagValue::String("kept".to_owned()))]
    );
    let providers = runtime.pending_provider_registrations();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].name, "existing-provider");
    assert!(bus.emit(&JsString::from("factory-channel"), JsValue::Null).is_empty());
    assert_eq!(*existing_calls.lock().unwrap(), ["existing"]);
    assert!(factory_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn failed_path_factory_rolls_back_shared_registrations() {
    let cwd = JsString::from("/tmp");
    let extension_path = JsString::from("/tmp/failed-path-extension.ts");
    let runtime = support::runtime();
    let bus = Arc::new(pi_coding_agent::core::event_bus::EventBusController::new());
    let listener_calls = Arc::new(Mutex::new(Vec::new()));
    let listener_sink = Arc::clone(&listener_calls);
    let factory: ExtensionFactory = Arc::new(move |api| {
        register_factory_side_effects(api, Arc::clone(&listener_sink));
        Box::pin(async { Err(HandlerError::new("path factory failed")) })
    });
    let mut registry = ExtensionRegistry::new();
    registry.register(extension_path.clone(), factory);

    let result = registry
        .load_extensions(&[extension_path], &cwd, Some(bus.clone()), Some(runtime.clone()))
        .await
        .unwrap();

    assert!(result.extensions.is_empty());
    assert_eq!(result.errors.len(), 1);
    assert_eq!(runtime.flag_value("factory-flag"), None);
    assert!(runtime.pending_provider_registrations().is_empty());
    assert!(bus.emit(&JsString::from("factory-channel"), JsValue::Null).is_empty());
    assert!(listener_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn successful_factory_keeps_flags_providers_and_event_listeners() {
    let cwd = JsString::from("/tmp");
    let runtime = support::runtime();
    let bus = Arc::new(pi_coding_agent::core::event_bus::EventBusController::new());
    let listener_calls = Arc::new(Mutex::new(Vec::new()));
    let listener_sink = Arc::clone(&listener_calls);
    let factory: ExtensionFactory = Arc::new(move |api| {
        register_factory_side_effects(api, Arc::clone(&listener_sink));
        Box::pin(async { Ok(()) })
    });

    load_extension_from_factory(
        factory,
        &cwd,
        bus.clone(),
        runtime.clone(),
        &JsString::from("<successful-factory>"),
    )
    .await
    .expect("factory succeeds");

    assert_eq!(runtime.flag_value("factory-flag"), Some(FlagValue::Boolean(true)));
    let providers = runtime.pending_provider_registrations();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].name, "factory-provider");
    assert!(bus.emit(&JsString::from("factory-channel"), JsValue::Null).is_empty());
    assert_eq!(*listener_calls.lock().unwrap(), ["factory"]);
}

#[tokio::test]
async fn first_flag_registration_owns_default_even_without_a_value() {
    let runtime = support::runtime();
    let _first = support::extension(&runtime, "/tmp", "<first-flag>", |api| {
        api.register_flag("owned-flag", None, FlagType::Boolean, None).unwrap();
    })
    .await;
    let _second = support::extension(&runtime, "/tmp", "<second-flag>", |api| {
        api.register_flag("owned-flag", None, FlagType::Boolean, Some(FlagValue::Boolean(true)))
            .unwrap();
    })
    .await;

    assert_eq!(runtime.flag_value("owned-flag"), None);
}

#[tokio::test]
async fn failed_factory_releases_flag_name_ownership() {
    let runtime = support::runtime();
    let bus = Arc::new(pi_coding_agent::core::event_bus::EventBusController::new());
    let failed: ExtensionFactory = Arc::new(|api| {
        api.register_flag(
            "rolled-back-flag",
            None,
            FlagType::Boolean,
            Some(FlagValue::Boolean(true)),
        )
        .unwrap();
        Box::pin(async { Err(HandlerError::new("factory failed")) })
    });
    let error = load_extension_from_factory(
        failed,
        &JsString::from("/tmp"),
        bus.clone(),
        runtime.clone(),
        &JsString::from("<failed-flag-factory>"),
    )
    .await;
    assert!(error.is_err());

    let succeeded: ExtensionFactory = Arc::new(|api| {
        api.register_flag(
            "rolled-back-flag",
            None,
            FlagType::Boolean,
            Some(FlagValue::Boolean(false)),
        )
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let result = load_extension_from_factory(
        succeeded,
        &JsString::from("/tmp"),
        bus,
        runtime.clone(),
        &JsString::from("<successful-flag-factory>"),
    )
    .await;
    assert!(result.is_ok());

    assert_eq!(runtime.flag_value("rolled-back-flag"), Some(FlagValue::Boolean(false)));
}

#[tokio::test]
async fn flag_defaults_recompute_first_owner_and_delete_absent_defaults() {
    let runtime = support::runtime();
    runtime.set_flag_value("ordered-flag", FlagValue::Boolean(true));
    runtime.set_flag_value("unrelated-flag", FlagValue::String("kept".to_owned()));
    let first = support::extension(&runtime, "/tmp", "<first-default>", |api| {
        api.register_flag("ordered-flag", None, FlagType::Boolean, None)
            .unwrap();
    })
    .await;
    let second = support::extension(&runtime, "/tmp", "<second-default>", |api| {
        api.register_flag("ordered-flag", None, FlagType::Boolean, Some(FlagValue::Boolean(true)))
            .unwrap();
    })
    .await;

    apply_flag_defaults_in_order(&[first.clone(), second.clone()], &runtime);
    assert_eq!(runtime.flag_value("ordered-flag"), None);
    assert_eq!(
        runtime.flag_value("unrelated-flag"),
        Some(FlagValue::String("kept".to_owned()))
    );

    runtime.set_flag_value("ordered-flag", FlagValue::Boolean(true));
    apply_flag_defaults_in_order(&[first, second.clone()], &runtime);
    assert_eq!(runtime.flag_value("ordered-flag"), None);

    apply_flag_defaults_in_order(&[second], &runtime);
    assert_eq!(runtime.flag_value("ordered-flag"), Some(FlagValue::Boolean(true)));
}

#[tokio::test]
async fn repin_shortcut_conflicts_use_canonical_key_ids() {
    let runtime = support::runtime();
    let extension = support::extension(&runtime, "/tmp", "<canonical-shortcuts>", |api| {
        for key in ["shift+ctrl+x", "return"] {
            api.register_shortcut(
                key.into(),
                None,
                Arc::new(|_ctx: ExtensionContext| {
                    Box::pin(async { Ok(()) }) as BoxFuture<'static, Result<(), HandlerError>>
                }),
            )
            .unwrap();
        }
    })
    .await;
    let runner = support::runner_for(vec![extension], "/tmp", runtime, support::model_registry().await);
    let keybindings = vec![
        ("app.clear".into(), vec!["ctrl+shift+x".into()]),
        ("tui.input.submit".into(), vec!["return".into()]),
    ];

    assert!(runner.get_shortcuts(&keybindings).is_empty());
    let diagnostics = runner.get_shortcut_diagnostics();
    assert_eq!(diagnostics.len(), 2);
    assert!(encode_node_utf8(&diagnostics[0].message).contains("'shift+ctrl+x'"));
    assert!(encode_node_utf8(&diagnostics[1].message).contains("'return'"));
}

#[tokio::test]
async fn repin_relocation_methods_are_absent_until_bound() {
    let mut runner = support::runner_for(Vec::new(), "/tmp", support::runtime(), support::model_registry().await);
    let direct = runner.create_context();
    assert!(!direct.has_relocate());
    assert!(!direct.has_relocate_after_tool_result());
    let error = runner
        .prepare_working_directory_relocation(&"/srv/project".into())
        .await
        .unwrap_err();
    assert_eq!(
        error.message,
        "Tool-result working-directory changes are not available in this session mode"
    );

    let calls = Arc::new(Mutex::new(Vec::new()));
    let relocate_calls = Arc::clone(&calls);
    runner.set_relocate_handler(Arc::new(move |cwd: &JsString| {
        relocate_calls
            .lock()
            .unwrap()
            .push(format!("relocate:{}", encode_node_utf8(cwd)));
        Box::pin(async { Ok(()) })
    }));
    let prepare_calls = Arc::clone(&calls);
    let activate_calls = Arc::clone(&calls);
    runner.set_tool_result_relocation_handlers(
        Arc::new(move |cwd: &JsString| {
            prepare_calls
                .lock()
                .unwrap()
                .push(format!("prepare:{}", encode_node_utf8(cwd)));
            Box::pin(async { Ok(()) })
        }),
        Arc::new(move || {
            activate_calls.lock().unwrap().push("activate".to_owned());
            Box::pin(async { Ok(()) })
        }),
    );

    assert!(!direct.has_relocate());
    assert!(direct.relocate(&"/srv/project".into()).unwrap().is_none());
    assert!(
        direct
            .relocate_after_tool_result("old-call", &"/srv/project".into())
            .unwrap()
            .is_none()
    );
    let hosted = runner.create_context();
    assert!(hosted.has_relocate());
    assert!(hosted.has_relocate_after_tool_result());
    hosted.relocate(&"/srv/project".into()).unwrap().unwrap().await.unwrap();
    hosted
        .relocate_after_tool_result("call-1", &"/srv/project".into())
        .unwrap()
        .unwrap();
    runner.deliver_tool_result_relocation("call-1").await.unwrap();
    runner.activate_tool_result_relocation().await.unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        ["relocate:/srv/project", "prepare:/srv/project", "activate"]
    );
}

#[tokio::test]
async fn repin_agent_settled_handlers_are_reported() {
    let runtime = support::runtime();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let handler_calls = Arc::clone(&calls);
    let extension = support::extension(&runtime, "/tmp", "<agent-settled>", move |api| {
        api.on_agent_settled(h!(AgentSettledEvent, [handler_calls], |_event, _ctx| {
            handler_calls.lock().unwrap().push("settled".to_owned());
            Ok(None)
        }))
        .unwrap();
    })
    .await;
    let runner = support::runner_for(vec![extension], "/tmp", runtime, support::model_registry().await);

    assert!(runner.has_handlers("agent_settled"));
    runner
        .emit(&mut ExtensionEvent::AgentSettled(AgentSettledEvent {}))
        .await;
    assert_eq!(*calls.lock().unwrap(), ["settled"]);
}

#[tokio::test]
async fn repin_flag_defaults_must_match_the_declared_type() {
    let runtime = support::runtime();
    let factory: ExtensionFactory = Arc::new(|api| {
        let registration = api.register_flag(
            "safe-mode",
            None,
            FlagType::Boolean,
            Some(FlagValue::String("false".to_owned())),
        );
        Box::pin(async move { registration.map_err(HandlerError::new) })
    });
    let error = match load_extension_from_factory(
        factory,
        &JsString::from("/tmp"),
        support::event_bus(),
        runtime.clone(),
        &JsString::from("<invalid-flag-default>"),
    )
    .await
    {
        Ok(_) => panic!("invalid flag default must fail"),
        Err(error) => error,
    };

    assert_eq!(
        error.message,
        "Invalid default for flag \"safe-mode\": expected boolean, got string"
    );
    assert_eq!(runtime.flag_value("safe-mode"), None);
    let valid: ExtensionFactory = Arc::new(|api| {
        let registration = api.register_flag("safe-mode", None, FlagType::Boolean, Some(FlagValue::Boolean(false)));
        Box::pin(async move { registration.map_err(HandlerError::new) })
    });
    load_extension_from_factory(
        valid,
        &JsString::from("/tmp"),
        support::event_bus(),
        runtime.clone(),
        &JsString::from("<valid-flag-default>"),
    )
    .await
    .unwrap();
    assert_eq!(runtime.flag_value("safe-mode"), Some(FlagValue::Boolean(false)));
}

#[tokio::test]
async fn repin_tool_execution_events_carry_typed_results() {
    let runtime = support::runtime();
    let updates = Arc::new(Mutex::new(Vec::new()));
    let ends = Arc::new(Mutex::new(Vec::new()));
    let update_sink = Arc::clone(&updates);
    let end_sink = Arc::clone(&ends);
    let extension = support::extension(&runtime, "/tmp", "<tool-results>", move |api| {
        api.on_tool_execution_update(h!(ToolExecutionUpdateEvent, [update_sink], |event, _ctx| {
            update_sink.lock().unwrap().push(event);
            Ok(None)
        }))
        .unwrap();
        api.on_tool_execution_end(h!(ToolExecutionEndEvent, [end_sink], |event, _ctx| {
            end_sink.lock().unwrap().push(event);
            Ok(None)
        }))
        .unwrap();
    })
    .await;
    let runner = support::runner_for(vec![extension], "/tmp", runtime, support::model_registry().await);
    let partial = AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new("partial"))],
        details: Some(json!({"step": 1}).into()),
        is_error: Some(false),
        terminate: None,
    };
    let result = AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new("done"))],
        details: Some(json!({"steps": 2}).into()),
        is_error: Some(false),
        terminate: Some(true),
    };

    runner
        .emit(&mut ExtensionEvent::ToolExecutionUpdate(ToolExecutionUpdateEvent {
            tool_call_id: "call-1".into(),
            tool_name: "fixture".into(),
            args: json!({"input": true}).into(),
            partial_result: partial.clone(),
        }))
        .await;
    runner
        .emit(&mut ExtensionEvent::ToolExecutionEnd(ToolExecutionEndEvent {
            tool_call_id: "call-1".into(),
            tool_name: "fixture".into(),
            result: result.clone(),
            is_error: false,
        }))
        .await;

    let updates = updates.lock().unwrap();
    let ends = ends.lock().unwrap();
    assert_eq!(updates[0].partial_result, partial);
    assert_eq!(ends[0].result, result);
    assert_eq!(
        serde_json::to_value(&updates[0]).unwrap()["partialResult"],
        json!({"content": [{"type": "text", "text": "partial"}], "details": {"step": 1}, "isError": false})
    );
    assert_eq!(
        serde_json::to_value(&ends[0]).unwrap()["result"],
        json!({"content": [{"type": "text", "text": "done"}], "details": {"steps": 2}, "isError": false, "terminate": true})
    );
}

#[tokio::test]
async fn repin_user_bash_rejects_operations_and_result_together() {
    let runtime = support::runtime();
    let extension = support::extension(&runtime, "/tmp", "<invalid-user-bash>", |api| {
        api.on_user_bash(h!(UserBashEvent, |_event, _ctx| {
            Ok(Some(UserBashEventResult {
                operations: Some(Arc::new(
                    pi_coding_agent::core::tools::bash::create_local_bash_operations(None),
                )),
                result: Some(
                    json!({
                        "output": "handled",
                        "exitCode": 0,
                        "cancelled": false,
                        "truncated": false,
                    })
                    .into(),
                ),
            }))
        }))
        .unwrap();
    })
    .await;
    let runner = support::runner_for(vec![extension], "/tmp", runtime, support::model_registry().await);
    let errors = error_log(&runner);
    let error = match runner
        .emit_user_bash(&UserBashEvent {
            command: "pwd".into(),
            exclude_from_context: false,
            cwd: "/tmp".into(),
        })
        .await
    {
        Ok(_) => panic!("both user_bash branches must fail"),
        Err(error) => error,
    };

    assert_eq!(
        error.message,
        "Invalid user_bash handler result: return undefined for local execution or exactly one valid { operations } or { result } object"
    );
    assert_eq!(
        errors_value(&errors),
        json!([{
            "extensionPath": "<invalid-user-bash>",
            "event": "user_bash",
            "error": error.message,
        }])
    );
}
