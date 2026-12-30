use super::*;

#[tokio::test]
async fn cached_cost_matches_a_fresh_render_without_intermediate_frames() {
    let session = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from("/tmp/project")), None).expect("session"),
    ));
    let runtime = create_extension_runtime();
    let mut options = HarnessOptions::new("/tmp/project");
    options.session_manager = Arc::clone(&session);
    let harness = Harness::new(Vec::new(), runtime, options).await;
    let footer_data = Arc::new(FooterDataProvider::new(JsString::from("/tmp/no-repository")));
    let create_footer = || {
        create_default_footer_component(DefaultFooterComponentInput {
            ctx: harness.context(),
            footer_data: Arc::clone(&footer_data),
            get_agent_counts: None,
            get_selected_agent: None,
            get_pull_request: None,
            get_reply_speed: None,
            theme: current_theme_if_initialized().expect("theme").into(),
        })
    };
    let append_reply = |cost| {
        session
            .lock()
            .unwrap()
            .append_message(assistant_message(1_000.0, 0.0, cost))
            .expect("append assistant reply");
    };

    let cached_footer = create_footer();
    append_reply(0.001);
    assert!(strip_ansi(&cached_footer.render(160)[1]).contains("cost $0.00"));
    append_reply(0.000501);
    append_reply(0.003499);

    let fresh_stats = strip_ansi(&create_footer().render(160)[1]);
    let cached_stats = strip_ansi(&cached_footer.render(160)[1]);
    assert!(fresh_stats.contains("cost $0.01"));
    assert_eq!(cached_stats, fresh_stats);
}

#[tokio::test]
async fn zero_counts_omit_agents_segment() {
    let fixture = fixture(
        session_with_usage(412_000.0, 33_000.0, 9.389),
        Some(ContextUsage {
            tokens: Some(1.0),
            context_window: 272_000.0,
            percent: Some(60.9),
        }),
        Some(test_model(false)),
    )
    .await;
    let footer = component(
        &fixture,
        Some(DefaultFooterAgentLifecycleCounts {
            running: 0,
            waiting_for_input: 0,
            steering_pending: 0,
            background_jobs: 0,
        }),
    );
    assert!(!strip_ansi(&footer.render(160)[1]).contains("agents"));
}

#[tokio::test]
async fn extension_status_lines_group_mission_and_goal_separately() {
    let fixture = fixture(
        session_with_usage(0.0, 0.0, 0.0),
        Some(ContextUsage {
            tokens: None,
            context_window: 272_000.0,
            percent: None,
        }),
        Some(test_model(false)),
    )
    .await;
    fixture.footer_data.set_extension_status(
        &JsString::from("bwrap"),
        Some(pi_coding_agent::core::footer_data_provider::ExtensionStatus::Text(
            JsString::from("bwrap ready"),
        )),
    );
    fixture.footer_data.set_extension_status(
        &JsString::from("goal"),
        Some(pi_coding_agent::core::footer_data_provider::ExtensionStatus::Text(
            JsString::from("goal: ship footer"),
        )),
    );
    fixture.footer_data.set_extension_status(
        &JsString::from("mission"),
        Some(pi_coding_agent::core::footer_data_provider::ExtensionStatus::Text(
            JsString::from("mission: maintain the project"),
        )),
    );
    fixture.footer_data.set_extension_status(
        &JsString::from("multi-agent-mode"),
        Some(pi_coding_agent::core::footer_data_provider::ExtensionStatus::Text(
            JsString::from("multi-agent: proactive"),
        )),
    );
    let footer = component(&fixture, None);
    let statuses = footer
        .render(160)
        .into_iter()
        .skip(2)
        .map(|line| strip_ansi(&line))
        .collect::<Vec<_>>();
    assert_eq!(
        statuses,
        vec![
            "bwrap ready multi-agent: proactive".to_owned(),
            "mission: maintain the project".to_owned(),
            "goal: ship footer".to_owned()
        ]
    );
}

#[tokio::test]
async fn mission_status_line_truncates_to_footer_width() {
    let fixture = fixture(session_with_usage(0.0, 0.0, 0.0), None, Some(test_model(false))).await;
    fixture.footer_data.set_extension_status(
        &JsString::from("goal"),
        Some(pi_coding_agent::core::footer_data_provider::ExtensionStatus::Text(
            JsString::from("goal: ship footer"),
        )),
    );
    fixture.footer_data.set_extension_status(
        &JsString::from("mission"),
        Some(pi_coding_agent::core::footer_data_provider::ExtensionStatus::Text(
            JsString::from("mission: maintain the project"),
        )),
    );
    let footer = component(&fixture, None);

    let statuses = footer
        .render(18)
        .into_iter()
        .skip(2)
        .map(|line| strip_ansi(&line))
        .collect::<Vec<_>>();
    assert_eq!(statuses.len(), 2, "{statuses:?}");
    assert!(statuses[0].contains("mission:"), "{statuses:?}");
    assert!(statuses.iter().all(|line| visible_width(line) <= 18), "{statuses:?}");
}

#[tokio::test]
async fn pwd_line_uses_override_and_restores_main_session() {
    let mut child = SessionManager::in_memory(Some(&JsString::from("/tmp/child")), None).expect("child session");
    child
        .append_message(assistant_message(23.0, 19.0, 2.0))
        .expect("child assistant");
    child
        .set_session_name(Some(&JsString::from("child")), None)
        .expect("session name");
    let override_session: Arc<Mutex<SessionManager>> = Arc::new(Mutex::new(child));

    let fixture = fixture(
        session_with_usage(11.0, 7.0, 1.0),
        Some(ContextUsage {
            tokens: Some(1.0),
            context_window: 272_000.0,
            percent: Some(60.9),
        }),
        Some(test_model(false)),
    )
    .await;
    fixture.footer_data.set_extension_status(
        &JsString::from("goal"),
        Some(pi_coding_agent::core::footer_data_provider::ExtensionStatus::Text(
            JsString::from("goal: ship footer"),
        )),
    );
    fixture.footer_data.set_extension_status(
        &JsString::from("mission"),
        Some(pi_coding_agent::core::footer_data_provider::ExtensionStatus::Text(
            JsString::from("mission: maintain the project"),
        )),
    );
    let footer = component(&fixture, None);

    fixture.footer_data.set_session_override(FooterSessionOverride {
        cwd: JsString::from("/tmp/child"),
        session_manager: Some(
            pi_coding_agent::core::readonly_session_manager::create_readonly_session_manager(Arc::clone(
                &override_session,
            )),
        ),
        model: Some(test_model(true)),
        thinking_level: JsString::from("high"),
        context_usage: Some(pi_coding_agent::core::footer_data_provider::ContextUsage {
            tokens: Some(25_000.0),
            context_window: 100_000.0,
            percent: Some(25.0),
        }),
    });
    let child_output = JsString::join(footer.render(160), "\n");
    let child_output = strip_ansi(&child_output);
    assert!(child_output.contains("/tmp/child • child"), "{child_output:?}");
    assert!(
        child_output.contains("mission: maintain the project\ngoal: ship footer"),
        "{child_output:?}"
    );
    assert!(!child_output.contains("/tmp/child (main)"));
    assert!(child_output.contains("cost $2.00 ctx 25.0%/100k"));
    assert!(!child_output.contains("in 23 out 19"));
    assert!(child_output.contains("reasoner • effort high"));

    fixture.footer_data.clear_session_override();
    let main_output = strip_ansi(&JsString::join(footer.render(160), "\n"));
    assert!(main_output.contains("/tmp/project (main)"), "{main_output:?}");
    assert!(main_output.contains("reasoner"));
    assert!(!main_output.contains("child"));
}

#[tokio::test]
async fn effort_only_shown_for_reasoning_models() {
    let fixture = fixture(
        session_with_usage(0.0, 0.0, 0.0),
        Some(ContextUsage {
            tokens: None,
            context_window: 200_000.0,
            percent: None,
        }),
        Some(test_model(true)),
    )
    .await;
    let footer = component(&fixture, None);
    assert!(strip_ansi(&footer.render(120)[1]).contains("reasoner • effort high"));
}

#[test]
fn counts_only_running_waiting_and_steering_agents() {
    let store = MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(|| Ok("2026-06-27T00:00:00.000Z".into()))),
    });
    spawn_agent(&store, "Running", None);
    assert_eq!(
        count_default_footer_agents(&store),
        DefaultFooterAgentLifecycleCounts {
            running: 1,
            waiting_for_input: 0,
            steering_pending: 0,
            background_jobs: 0,
        }
    );
}

#[tokio::test]
async fn selected_agent_shows_slot_and_state() {
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(|| Ok("2026-06-27T00:00:00.000Z".into()))),
    }));
    spawn_agent(&store, "First", Some(1));
    let second = spawn_agent(&store, "Second", Some(2));
    let mut snapshot = store.get_agent(&JsString::from(&second)).expect("second agent");
    snapshot.lifecycle = AgentLifecycle::WaitingForInput;
    snapshot.revision += 1;
    store.publish_lifecycle_coordinator_snapshot(&snapshot).unwrap();
    store.select_agent_slot(2).expect("select slot");

    let fixture = fixture(
        session_with_usage(0.0, 0.0, 0.0),
        Some(ContextUsage {
            tokens: None,
            context_window: 272_000.0,
            percent: None,
        }),
        Some(test_model(false)),
    )
    .await;
    let store_for_counts = Arc::clone(&store);
    let store_for_selected = Arc::clone(&store);
    let footer = create_default_footer_component(DefaultFooterComponentInput {
        ctx: fixture.harness.context(),
        footer_data: Arc::clone(&fixture.footer_data),
        get_agent_counts: Some(Arc::new(move || Some(count_default_footer_agents(&store_for_counts)))),
        get_selected_agent: Some(Arc::new(move || {
            let selected_id = store_for_selected.get_selected_agent_id()?;
            let agent = store_for_selected.get_agent(&selected_id)?;
            Some(
                pi_coding_agent::bundled_extensions::default_footer::DefaultFooterSelectedAgent {
                    display_name: agent.display_name.clone(),
                    lifecycle: agent.lifecycle,
                    slot_index: agent.slot.as_ref().map(|slot| slot.index),
                },
            )
        })),
        get_pull_request: None,
        get_reply_speed: None,
        theme: current_theme_if_initialized().expect("theme").into(),
    });
    let line = strip_ansi(&footer.render(160)[1]);
    assert!(line.contains("selected #2 Second waiting for input"), "{line:?}");
}

#[tokio::test]
async fn default_footer_factory_numbers_unpinned_agents_by_active_order() {
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(|| Ok("2026-06-27T00:00:00.000Z".into()))),
    }));
    let first_id = spawn_agent(&store, "First", None);
    let second_id = spawn_agent(&store, "Second", None);
    for (agent_id, lifecycle) in [
        (first_id, AgentLifecycle::Completed),
        (second_id.clone(), AgentLifecycle::WaitingForInput),
    ] {
        let mut agent = store.get_agent(&agent_id).expect("agent");
        agent.lifecycle = lifecycle;
        agent.revision += 1;
        store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    }
    assert_eq!(store.select_agent_slot(1).unwrap().id, second_id);

    let store_for_extension = Arc::clone(&store);
    let runtime = create_extension_runtime();
    let extension = support::extension(&runtime, "/tmp/project", "<first-party:default-footer>", move |pi| {
        default_footer_extension(
            pi,
            &DefaultFooterExtensionOptions {
                multi_agent_store: Some(Arc::clone(&store_for_extension)),
            },
        )
        .expect("default footer extension")
    })
    .await;
    let mut options = HarnessOptions::new("/tmp/project");
    options.model = Some(test_model(true));
    options.thinking_level = ThinkingLevel::High;
    let mut harness = Harness::new(vec![extension], runtime, options).await;
    harness.runner.set_ui_context(
        Some(harness.ui.clone()),
        pi_coding_agent::core::extensions::types::ExtensionMode::Tui,
    );
    let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
        reason: SessionStartReason::Startup,
        previous_session_file: None,
    });
    harness.runner.emit(&mut event).await;

    let mut request_start =
        ExtensionEvent::ModelRequestStart(pi_coding_agent::core::extensions::types::ModelRequestStartEvent {});
    harness.runner.emit(&mut request_start).await;
    let update_message = assistant_message(0.0, 0.0, 0.0);
    let partial = match &update_message {
        pi_agent_core::AgentMessage::Assistant(partial) => partial.as_ref().clone(),
        _ => panic!("assistant update expected"),
    };
    let mut update_event = ExtensionEvent::MessageUpdate(Box::new(MessageUpdateEvent {
        message: update_message,
        assistant_message_event: pi_ai::types::AssistantMessageEvent::Start { partial },
    }));
    harness.runner.emit(&mut update_event).await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    harness
        .runner
        .emit_message_end(MessageEndEvent {
            message: assistant_message(0.0, 100.0, 0.0),
        })
        .await;

    let factory = harness
        .ui
        .footer_factories
        .lock()
        .unwrap()
        .first()
        .cloned()
        .expect("footer factory");
    let footer_data = FooterDataProvider::with_git_runner(
        JsString::from(git_fixture_dir().to_str().expect("fixture path must be UTF-8")),
        Arc::new(StubGit),
    );
    let component = factory(ExtensionUiFooterContext {
        tui: ExtensionUiTui::new(Arc::new(StubTui {
            renders: Arc::new(Mutex::new(0)),
        })),
        theme: current_theme_if_initialized().expect("theme").into(),
        footer_data,
    });
    let line = strip_ansi(&component.render(160)[1]);
    assert!(line.contains("reasoner • effort high"), "{line:?}");
    assert!(line.contains("tok/s"), "{line:?}");
    assert!(line.contains("selected #1 Second waiting for input"), "{line:?}");
}

#[tokio::test]
async fn footer_redraws_when_agent_counts_change() {
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(|| Ok("2026-06-27T00:00:00.000Z".into()))),
    }));
    let session = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from("/tmp/project")), None).expect("session"),
    ));
    let (_harness, component, renders) = footer_extension_harness(Arc::clone(&store), session).await;
    let before = *renders.lock().unwrap();
    let agent_id = spawn_agent(&store, "Worker", None);
    let after_spawn = *renders.lock().unwrap();
    assert!(after_spawn > before, "a new running agent changes the counts");
    let mut agent = store.get_agent(&agent_id).expect("agent");
    agent.display_name = "Renamed".into();
    agent.revision += 1;
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    assert_eq!(*renders.lock().unwrap(), after_spawn, "unchanged counts do not redraw");
    component.dispose();
}

#[tokio::test]
async fn footer_cost_recounts_every_entry_after_tree_navigation() {
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let session = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from("/tmp/project")), None).expect("session"),
    ));
    let (harness, component, _renders) = footer_extension_harness(store, Arc::clone(&session)).await;
    let first = {
        let mut session = session.lock().unwrap();
        session.append_message(assistant_message(0.0, 0.0, 1.0)).unwrap();
        session.get_leaf_id().cloned().unwrap()
    };
    assert!(strip_ansi(&component.render(160)[1]).contains("cost $1.00"));
    let old_leaf = {
        let mut session = session.lock().unwrap();
        session.append_message(assistant_message(0.0, 0.0, 2.0)).unwrap();
        let old_leaf = session.get_leaf_id().cloned();
        session.branch(&first).unwrap();
        session.append_message(assistant_message(0.0, 0.0, 3.0)).unwrap();
        old_leaf
    };
    harness
        .runner
        .emit(&mut ExtensionEvent::SessionTree(
            pi_coding_agent::core::extensions::types::SessionTreeEvent {
                new_leaf_id: Some(first),
                old_leaf_id: old_leaf,
                summary_entry: None,
                from_extension: None,
            },
        ))
        .await;
    let stats = strip_ansi(&component.render(160)[1]);
    assert!(stats.contains("cost $6.00"), "{stats:?}");
    component.dispose();
}
