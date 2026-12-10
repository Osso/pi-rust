use super::*;

#[test]
fn boxed_before_provider_request_event_preserves_tagged_json_shape() {
    let payload = JsValue::from(json!({"model":"model-a","tools":[]}));
    let event = ExtensionEvent::BeforeProviderRequest(Box::new(BeforeProviderRequestEvent {
        payload: payload.clone(),
        model: test_model("model-a"),
    }));

    let serialized = serde_json::to_value(event).unwrap();
    assert_eq!(serialized["type"], "before_provider_request");
    assert_eq!(serialized["payload"], payload.to_serde().unwrap());
    assert_eq!(serialized["model"]["id"], "model-a");
}

#[tokio::test]
async fn keeps_the_first_registered_tool_and_definition() {
    let runtime = support::runtime();
    let a = support::extension(&runtime, "/tmp", "/tmp/a.ts", |api| {
        api.register_tool(tool_definition("shared", "first")).unwrap();
        api.register_tool(tool_definition("only_a", "a")).unwrap();
    })
    .await;
    let b = support::extension(&runtime, "/tmp", "/tmp/b.ts", |api| {
        api.register_tool(tool_definition("shared", "second")).unwrap();
    })
    .await;
    let runner = support::runner_for(vec![a, b], "/tmp", runtime, support::model_registry().await);

    let tools = runner.get_all_registered_tools();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].definition.description, "first");
    assert_eq!(tools[1].definition.name, "only_a");
    assert_eq!(runner.get_tool_definition("shared").unwrap().description, "first");
    assert!(runner.get_tool_definition("missing").is_none());
}

#[tokio::test]
async fn collects_renderers_in_load_order() {
    let runtime = support::runtime();
    let a = support::extension(&runtime, "/tmp", "/tmp/a.ts", |api| {
        api.register_message_renderer("my-type", Arc::new(|_, _, _| None))
            .unwrap();
        api.register_entry_renderer("my-entry", Arc::new(|_, _, _| None))
            .unwrap();
    })
    .await;
    let b = support::extension(&runtime, "/tmp", "/tmp/b.ts", |api| {
        api.register_message_renderer("other-type", Arc::new(|_, _, _| None))
            .unwrap();
    })
    .await;
    let runner = support::runner_for(vec![a, b], "/tmp", runtime, support::model_registry().await);

    assert!(runner.get_message_renderer("other-type").is_some());
    assert!(runner.get_message_renderer("my-type").is_some());
    assert!(runner.get_message_renderer("missing").is_none());
    assert!(runner.get_entry_renderer("my-entry").is_some());
    assert!(runner.get_entry_renderer("missing").is_none());
}

#[tokio::test]
async fn command_context_passes_fork_options_through() {
    let runtime = support::runtime();
    let runner = support::runner_for(Vec::new(), "/tmp", runtime, support::model_registry().await);
    let calls = Arc::new(Mutex::new(Vec::<(JsString, Option<ForkOptions>)>::new()));
    let fork_calls = Arc::clone(&calls);
    let mut runner = runner;
    runner.bind_command_context(Some(ExtensionCommandContextActions {
        show_approval_selector: Arc::new(|| Ok(())),
        show_sandbox_selector: Arc::new(|| Ok(())),
        wait_for_idle: Arc::new(|| Box::pin(async {})),
        new_session: Arc::new(|_| Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })),
        fork: Arc::new(move |entry_id, options| {
            fork_calls.lock().unwrap().push((entry_id, options));
            Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })
        }),
        navigate_tree: Arc::new(|_, _| Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })),
        switch_session: Arc::new(|_, _| Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })),
        reload: Arc::new(|| Box::pin(async { Ok(()) })),
        restart: Arc::new(|_| Box::pin(async { Ok(()) })),
    }));

    let context = runner.create_command_context();
    context.fork(JsString::from("entry-1"), None).await.unwrap();
    let options = ForkOptions {
        position: Some(ForkPosition::At),
        with_session: None,
    };
    context.fork(JsString::from("entry-2"), Some(options)).await.unwrap();

    let calls = calls.lock().unwrap();
    assert_eq!(calls[0].0, "entry-1");
    assert!(calls[0].1.is_none());
    assert_eq!(calls[1].0, "entry-2");
    assert_eq!(calls[1].1.as_ref().unwrap().position, Some(ForkPosition::At));
}

#[tokio::test]
async fn command_context_wait_for_idle_awaits_the_bound_session_action() {
    let runtime = support::runtime();
    let mut runner = support::runner_for(Vec::new(), "/tmp", runtime, support::model_registry().await);
    let release = Arc::new(tokio::sync::Notify::new());
    let wait_for_release = Arc::clone(&release);
    runner.bind_command_context(Some(ExtensionCommandContextActions {
        show_approval_selector: Arc::new(|| Ok(())),
        show_sandbox_selector: Arc::new(|| Ok(())),
        wait_for_idle: Arc::new(move || {
            let wait_for_release = Arc::clone(&wait_for_release);
            Box::pin(async move { wait_for_release.notified().await })
        }),
        new_session: Arc::new(|_| Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })),
        fork: Arc::new(|_, _| Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })),
        navigate_tree: Arc::new(|_, _| Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })),
        switch_session: Arc::new(|_, _| Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })),
        reload: Arc::new(|| Box::pin(async { Ok(()) })),
        restart: Arc::new(|_| Box::pin(async { Ok(()) })),
    }));

    let wait = runner
        .create_command_context()
        .wait_for_idle()
        .expect("active command context has the bound idle action");
    let task = tokio::spawn(wait);
    tokio::task::yield_now().await;
    assert!(!task.is_finished());

    release.notify_one();
    task.await.expect("idle action completes");
}

#[tokio::test]
async fn stale_contexts_reject_actions() {
    let runtime = support::runtime();
    let runner = support::runner_for(Vec::new(), "/tmp", runtime, support::model_registry().await);
    runner.invalidate(Some("stale ctx"));
    assert_eq!(runner.get_active_tools().unwrap_err().message, "stale ctx");
    let error = runner.create_command_context().new_session(None).await.unwrap_err();
    assert_eq!(error.message, "stale ctx");
}

#[tokio::test]
async fn context_members_read_live_runner_state() {
    let runtime = support::runtime();
    let model: Arc<Mutex<Option<Model>>> = Arc::new(Mutex::new(None));
    let getter = Arc::clone(&model);
    let mut runner = ExtensionRunner::new(
        Vec::new(),
        runtime,
        "/tmp",
        support::session_manager("/tmp"),
        support::model_registry().await,
        None,
    );
    let ctx = runner.create_context();
    let command = runner.create_command_context();
    assert_eq!(ctx.cwd().unwrap(), "/tmp");
    assert_eq!(ctx.mode().unwrap(), ExtensionMode::Print);
    assert!(!ctx.has_ui().unwrap());
    assert!(ctx.model().unwrap().is_none());

    runner
        .bind_core(
            support::actions(),
            ExtensionContextActions {
                get_model: Arc::new(move || getter.lock().unwrap().clone()),
                ..support::context_actions()
            },
            None,
        )
        .unwrap();
    *model.lock().unwrap() = Some(test_model("model-a"));
    runner.set_cwd("/tmp/moved");
    runner.set_ui_context(None, ExtensionMode::Json);

    assert_eq!(ctx.cwd().unwrap(), "/tmp/moved");
    assert_eq!(ctx.mode().unwrap(), ExtensionMode::Json);
    assert!(!ctx.has_ui().unwrap());
    // Frozen createContext captures getModel, unlike its other live callback members.
    assert!(ctx.model().unwrap().is_none());
    assert_eq!(command.cwd().unwrap(), "/tmp/moved");
    assert!(command.model().unwrap().is_none());
    let bound_context = runner.create_context();
    assert_eq!(bound_context.model().unwrap().unwrap().id, "model-a");
    *model.lock().unwrap() = Some(test_model("model-b"));
    assert_eq!(bound_context.model().unwrap().unwrap().id, "model-b");
}

#[tokio::test]
async fn context_set_thinking_level_invokes_the_session_setter() {
    let runtime = support::runtime();
    let current = Arc::new(Mutex::new(ThinkingLevel::Off));
    let getter = Arc::clone(&current);
    let setter_target = Arc::clone(&current);
    let mut runner = ExtensionRunner::new(
        Vec::new(),
        runtime,
        "/tmp",
        support::session_manager("/tmp"),
        support::model_registry().await,
        None,
    );
    runner
        .bind_core(
            support::actions(),
            ExtensionContextActions {
                get_thinking_level: Some(Arc::new(move || *getter.lock().unwrap())),
                set_thinking_level: Some(Arc::new(move |level| {
                    *setter_target.lock().unwrap() = level;
                    Ok(())
                })),
                ..support::context_actions()
            },
            None,
        )
        .unwrap();
    let ctx = runner.create_context();

    ctx.set_thinking_level(ThinkingLevel::Ultra).unwrap();

    assert_eq!(ctx.get_thinking_level().unwrap(), ThinkingLevel::Ultra);
    runner.invalidate(None);
    assert_eq!(
        ctx.set_thinking_level(ThinkingLevel::Low).unwrap_err().message,
        STALE_CONTEXT_MESSAGE
    );
}

#[tokio::test]
async fn stale_context_reads_throw_the_typescript_error_text() {
    let runtime = support::runtime();
    let runner = support::runner_for(Vec::new(), "/tmp", runtime, support::model_registry().await);
    let ctx = runner.create_context();
    let command = runner.create_command_context();
    runner.invalidate(None);

    for error in [
        ctx.cwd().unwrap_err(),
        ctx.mode().unwrap_err(),
        ctx.model().unwrap_err(),
        ctx.is_idle().unwrap_err(),
        ctx.get_system_prompt().unwrap_err(),
        command.cwd().unwrap_err(),
        command.get_system_prompt_options().unwrap_err(),
    ] {
        assert_eq!(error.message, STALE_CONTEXT_MESSAGE);
    }
}

#[tokio::test]
async fn gates_and_reviewers_patch_tool_input() {
    let runtime = support::runtime();
    let a = support::extension(&runtime, "/tmp", "/tmp/a.ts", |api| {
        api.register_tool_gate(Arc::new(|event: ToolCallEvent, _ctx: ExtensionContext| {
            Box::pin(async move {
                let mut input = event.input.clone();
                input.insert(JsString::from("gate"), JsValue::from(json!(true)));
                Ok(Some(ToolCallEventResult {
                    input: Some(input),
                    ..Default::default()
                }))
            }) as BoxFuture<'static, Result<Option<ToolCallEventResult>, HandlerError>>
        }))
        .unwrap();
        api.register_approval_reviewer(Arc::new(|_event: ToolCallEvent, _ctx: ExtensionContext| {
            Box::pin(async {
                Ok(Some(ApprovalReviewerResult::Allow {
                    updated_input: Some(
                        Map::from_iter([("approved".to_owned(), json!(true))])
                            .into_iter()
                            .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                            .collect::<pi_js_compat::js_json::JsObject>(),
                    ),
                }))
            }) as BoxFuture<'static, Result<Option<ApprovalReviewerResult>, HandlerError>>
        }))
        .unwrap();
    })
    .await;
    let mut runner = support::runner_for(vec![a], "/tmp", runtime, support::model_registry().await);
    support::bind(&mut runner);

    let mut event = ToolCallEvent {
        tool_name: ToolName::Bash,
        tool_call_id: "call".to_owned(),
        bypass_permissions: false,
        input: Map::from_iter([("command".to_owned(), json!("pwd"))])
            .into_iter()
            .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
            .collect::<pi_js_compat::js_json::JsObject>(),
    };
    runner.emit_tool_gates(&mut event).await.unwrap();
    assert_eq!(event.input.get("gate"), Some(&JsValue::Bool(true)));

    runner.emit_approval_reviewers(&mut event).await.unwrap();
    assert_eq!(event.input.get("approved"), Some(&JsValue::Bool(true)));
    assert!(event.input.get("command").is_none());
}

#[tokio::test]
async fn wrapper_does_not_inject_old_added_tool_names() {
    let runtime = support::runtime();
    let active_tools = Arc::new(Mutex::new(vec!["existing".to_owned()]));
    let tool_active = Arc::clone(&active_tools);
    let mut definition = tool_definition("ext", "ext");
    definition.execute = Arc::new(move |_id, _params, _signal, _on_update, _ctx| {
        let active = Arc::clone(&tool_active);
        Box::pin(async move {
            active.lock().unwrap().push("added".to_owned());
            Ok(pi_agent_core::AgentToolResult {
                content: Vec::new(),
                details: None,
                is_error: None,
                terminate: None,
            })
        })
    });
    let a = support::extension(&runtime, "/tmp", "/tmp/a.ts", move |api| {
        api.register_tool(definition).unwrap();
    })
    .await;
    let mut runner = support::runner_for(vec![a], "/tmp", runtime, support::model_registry().await);
    let mut actions = support::actions();
    let get_active = Arc::clone(&active_tools);
    actions.get_active_tools = Arc::new(move || Ok(get_active.lock().unwrap().clone()));
    runner.bind_core(actions, support::context_actions(), None).unwrap();

    let registered = runner.get_all_registered_tools();
    let tools = wrap_registered_tools(registered, &runner);
    let result = tools[0]
        .execute(
            "call".to_owned(),
            JsValue::from(json!({})),
            None,
            Arc::new(|_| Ok(())),
            None,
        )
        .await
        .unwrap();
    assert_eq!(serde_json::to_value(result).unwrap().get("addedToolNames"), None);
}

#[tokio::test]
async fn session_shutdown_helper_reports_handler_presence() {
    let runtime = support::runtime();
    let a = support::extension(&runtime, "/tmp", "/tmp/a.ts", |api| {
        api.on_session_shutdown(|_event: SessionShutdownEvent, _ctx: ExtensionContext| {
            Box::pin(async { Ok(None) }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
    })
    .await;
    let runner = support::runner_for(vec![a], "/tmp", runtime, support::model_registry().await);
    assert!(runner.has_handlers("session_shutdown"));
    assert!(
        emit_session_shutdown_event(
            &runner,
            SessionShutdownEvent {
                reason: SessionShutdownReason::Quit,
                target_session_file: None,
                close_transcript: None,
            }
        )
        .await
    );
    assert!(
        !emit_session_shutdown_event(
            &support::runner_for(Vec::new(), "/tmp", support::runtime(), support::model_registry().await),
            SessionShutdownEvent {
                reason: SessionShutdownReason::Quit,
                target_session_file: None,
                close_transcript: None,
            }
        )
        .await
    );
}

#[tokio::test]
async fn handler_count_is_the_number_of_events_with_handlers() {
    let runtime = support::runtime();
    let empty = support::extension(&runtime, "/tmp", "/tmp/empty.ts", |_api| {}).await;
    let a = support::extension(&runtime, "/tmp", "/tmp/a.ts", |api| {
        api.on_tool_call(h!(ToolCallEvent, |_e, _c| Ok(None))).unwrap();
        api.on_tool_call(h!(ToolCallEvent, |_e, _c| Ok(None))).unwrap();
        api.on_input(h!(InputEvent, |_e, _c| Ok(None))).unwrap();
    })
    .await;
    {
        let empty = empty.read();
        assert_eq!((empty.handlers.len(), empty.handlers.is_empty()), (0, true));
    }
    {
        let a = a.read();
        assert_eq!((a.handlers.len(), a.handlers.is_empty()), (2, false));
    }
}

#[tokio::test]
async fn cancelled_context_signal_aborts_dispatch() {
    let runtime = support::runtime();
    let a = support::extension(&runtime, "/tmp", "/tmp/a.ts", |api| {
        api.on_context(|_event: ContextEvent, _ctx: ExtensionContext| {
            Box::pin(async { Ok(None) }) as BoxFuture<'static, Result<Option<ContextEventResult>, HandlerError>>
        })
        .unwrap();
    })
    .await;
    let mut runner = support::runner_for(vec![a], "/tmp", runtime, support::model_registry().await);
    let controller_token = pi_js_compat::abort::AbortController::new();
    let token = controller_token.signal();
    controller_token.abort(None);
    let mut actions = support::context_actions();
    let signal = token.clone();
    actions.get_signal = Arc::new(move || Some(signal.clone()));
    runner.bind_core(support::actions(), actions, None).unwrap();

    let error = runner.emit_context(Vec::new()).await.unwrap_err();
    assert_eq!(error.message, "Agent run aborted");
}

#[tokio::test]
async fn reports_invalid_queued_provider_registration() {
    let runtime = support::runtime();
    let a = support::extension(&runtime, "/tmp", "/tmp/a.ts", |api| {
        api.register_provider(
            "broken-provider",
            ProviderConfig {
                stream_simple: Some(Arc::new(|_model, _context, _options| panic!("should not run"))),
                ..Default::default()
            },
        )
        .unwrap();
    })
    .await;
    let mut runner = support::runner_for(vec![a], "/tmp", runtime, support::model_registry().await);
    let errors = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&errors);
    runner.on_error(Arc::new(move |error| sink.lock().unwrap().push(error.clone())));
    runner
        .bind_core(support::actions(), support::context_actions(), None)
        .unwrap();
    let errors = errors.lock().unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].event, "register_provider");
    assert_eq!(
        errors[0].error,
        "Provider broken-provider: \"api\" is required when registering streamSimple."
    );
}

#[tokio::test]
async fn project_trust_collects_handler_errors_and_keeps_scanning() {
    let runtime = support::runtime();
    let a = support::extension(&runtime, "/tmp", "/tmp/a.ts", |api| {
        api.on_project_trust(|_event: ProjectTrustEvent, _ctx: ProjectTrustContext| {
            Box::pin(async { Err(HandlerError::new("trust boom")) })
                as BoxFuture<'static, Result<ProjectTrustEventResult, HandlerError>>
        })
        .unwrap();
    })
    .await;
    let b = support::extension(&runtime, "/tmp", "/tmp/b.ts", |api| {
        api.on_project_trust(|_event: ProjectTrustEvent, _ctx: ProjectTrustContext| {
            Box::pin(async {
                Ok(ProjectTrustEventResult {
                    trusted: ProjectTrustEventDecision::Yes,
                    remember: None,
                })
            }) as BoxFuture<'static, Result<ProjectTrustEventResult, HandlerError>>
        })
        .unwrap();
    })
    .await;
    let result = LoadExtensionsResult {
        extensions: vec![a, b],
        errors: Vec::new(),
        runtime,
    };
    let ctx = ProjectTrustContext {
        cwd: JsString::from("/tmp"),
        mode: ExtensionMode::Print,
        has_ui: false,
        ui: Arc::new(NoOpUiContext),
    };
    let (decision, errors) = emit_project_trust_event(
        &result,
        ProjectTrustEvent {
            cwd: JsString::from("/tmp"),
        },
        &ctx,
    )
    .await;
    assert_eq!(decision.unwrap().trusted, ProjectTrustEventDecision::Yes);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].error, "trust boom");
}

#[tokio::test]
async fn tool_result_usage_is_not_forwarded() {
    let runtime = support::runtime();
    let a = support::extension(&runtime, "/tmp", "/tmp/a.ts", |api| {
        api.on_tool_result(|_event: ToolResultEvent, _ctx: ExtensionContext| {
            Box::pin(async {
                Ok(Some(ToolResultEventResult {
                    is_error: Some(true),
                    ..Default::default()
                }))
            }) as BoxFuture<'static, Result<Option<ToolResultEventResult>, HandlerError>>
        })
        .unwrap();
    })
    .await;
    let mut runner = support::runner_for(vec![a], "/tmp", runtime, support::model_registry().await);
    support::bind(&mut runner);
    let result = runner
        .emit_tool_result(ToolResultEvent {
            tool_name: ToolName::Custom("x".to_owned()),
            tool_call_id: "c".to_owned(),
            input: Map::new()
                .into_iter()
                .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                .collect::<pi_js_compat::js_json::JsObject>(),
            content: Vec::new(),
            details: None,
            is_error: false,
            usage: None,
        })
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true));
    assert!(result.usage.is_none());
}

#[test]
fn discovers_direct_files_and_index_entries() {
    let dir = discovery_temp_dir("direct");
    let extensions = dir.join(".pi").join("extensions");
    write(&extensions.join("foo.ts"), "export default function() {}");
    write(&extensions.join("bar.js"), "export default function() {}");
    write(
        &extensions.join("my-extension").join("index.ts"),
        "export default function() {}",
    );
    write(
        &extensions.join("my-package").join("index.js"),
        "export default function() {}",
    );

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
                .strip_prefix(&dir)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        vec![
            ".pi/extensions/bar.js",
            ".pi/extensions/foo.ts",
            ".pi/extensions/my-extension/index.ts",
            ".pi/extensions/my-package/index.js",
        ]
    );
    assert_eq!(names.len(), 4);
    fs::remove_dir_all(dir).ok();
}
