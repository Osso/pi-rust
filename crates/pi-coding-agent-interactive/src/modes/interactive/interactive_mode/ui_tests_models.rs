use super::ui_tests::{build_mode, build_mode_with_persisted_session, chat_text, start};
use super::*;
use crate::bundled_extensions::agents_core::session_factories::AgentSessionMutationTarget;
use crate::core::model_resolver::ScopedModel;
use std::time::Duration;

fn selector_frame(mode: &InteractiveMode) -> JsString {
    pi_tui::utils::strip_terminal_sequences(JsString::join(mode.editor_container.borrow_mut().render(100), "\n"))
}

async fn wait_for_frame(mode: &InteractiveMode, expected: &str) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if selector_frame(mode).contains(expected) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing {expected:?} in {:?}", selector_frame(mode)));
}

#[tokio::test(flavor = "current_thread")]
async fn model_command_distinguishes_exact_refs_from_selector_search() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for reference in ["faux-2", "faux/faux-2", "FAUX-2"] {
                let (mode, _, _, _temp) = build_mode().await;
                let _events = start(&mode).await;
                mode.handle_model_command(Some(reference.into())).await.unwrap();
                assert_eq!(mode.session().model().id, "faux-2");
                assert!(chat_text(&mode).contains("Model: faux-2"));
                assert!(!selector_frame(&mode).contains("Only showing models"));
                mode.stop().unwrap();
            }
            for (query, selected, key, final_model) in [
                (None, "→ faux-1 [faux]", "\x1b", "faux-1"),
                (Some(""), "→ faux-1 [faux]", "\x1b[B", "faux-2"),
                (Some("2"), "→ faux-2 [faux]", "\r", "faux-2"),
                (Some("Second"), "→ faux-2 [faux]", "\x1b", "faux-1"),
                (Some("missing"), "No matching models", "\x1b", "faux-1"),
            ] {
                let (mode, terminal, _, _temp) = build_mode().await;
                let _events = start(&mode).await;
                mode.editor().borrow_mut().set_text(&"draft message".into()).unwrap();
                mode.handle_model_command(query.map(JsString::from)).await.unwrap();
                wait_for_frame(&mode, selected).await;
                let frame = selector_frame(&mode);
                assert!(frame.contains("Only showing models from configured providers"));
                let input = JsString::from(format!("> {}", query.unwrap_or_default())).trim();
                assert!(frame.split('\n').any(|line| line.trim() == input), "{frame:?}");
                assert_eq!(mode.session().model().id, "faux-1");
                terminal.borrow_mut().send_input(key);
                mode.ui.process_events();
                if key == "\x1b[B" {
                    wait_for_frame(&mode, "→ faux-2 [faux]").await;
                    terminal.borrow_mut().send_input("\r");
                    mode.ui.process_events();
                }
                wait_for_frame(&mode, "draft message").await;
                assert!(!selector_frame(&mode).contains("Only showing models"));
                assert_eq!(mode.session().model().id, final_model, "{query:?}");
                assert_eq!(chat_text(&mode).contains("Model: faux-2"), final_model == "faux-2");
                mode.stop().unwrap();
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn model_selector_applies_query_typed_before_models_load() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _, _temp) = build_mode().await;
            let _events = start(&mode).await;
            // Synchronous open: the model list loads on a spawned task, so these keys arrive first.
            mode.show_model_selector(None).unwrap();
            terminal.borrow_mut().send_input("missing");
            mode.ui.process_events();
            // Let the spawned load task publish the models.
            tokio::time::sleep(Duration::from_millis(50)).await;
            mode.ui.process_events();
            let frame = selector_frame(&mode);
            assert!(frame.contains("No matching models"), "{frame:?}");
            assert!(!frame.contains("→ faux-"), "{frame:?}");
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            assert_eq!(mode.session().model().id, "faux-1");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn model_cycle_routes_to_live_target_and_reports_unavailable_child() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let child_id = JsString::from_utf16(vec![0xd800, 0x61]);
            let guidance = JsString::from("No other model in scope; use /scoped-models to choose models to cycle");
            let switched = JsString::from("Switched to Faux Second Model");
            for (target, scope, expected_model, expected_status) in [
                (
                    "missing",
                    0,
                    "faux-1",
                    js_format!("Error: Agent {} is not a live session mutation target", child_id),
                ),
                (
                    "core",
                    0,
                    "faux-1",
                    js_format!(
                        "Error: Agent {} does not support interactive session mutation",
                        child_id
                    ),
                ),
                ("live", 0, "faux-1", guidance.clone()),
                ("live", 1, "faux-1", guidance.clone()),
                ("live", 2, "faux-2", switched.clone()),
                ("main", 0, "faux-1", guidance),
                ("main", 2, "faux-2", switched),
            ] {
                let (mode, _, _, _temp) = build_mode().await;
                let _events = start(&mode).await;
                let (child, _, _, _child_temp) = build_mode_with_persisted_session().await;
                let child_session = child.session();
                let scoped = ["faux-1", "faux-2"]
                    .into_iter()
                    .take(scope)
                    .map(|id| ScopedModel {
                        model: mode.session().model_registry().find("faux", id).unwrap(),
                        thinking_level: None,
                    })
                    .collect::<Vec<_>>();
                let active_session = if target == "main" {
                    mode.session()
                } else {
                    child_session.clone()
                };
                active_session.set_scoped_models(scoped);
                if target != "main" {
                    *mode.child_view.borrow_mut() = Some(ChildAgentView {
                        transcript_path: None,
                        agent_id: child_id.clone(),
                        live_session: None,
                        live_event_subscription: None,
                        session_manager: Some(child_session.session_manager_handle()),
                        watcher: None,
                        watch_path: None,
                        reload_deadline: None,
                        watch_retry_deadline: None,
                        reload_retries: 0,
                    });
                }
                let child_target = Arc::new(AgentSessionMutationTarget::new(child_session.clone()));
                match target {
                    "core" => bind_interactive_mode_session_mutation_target_resolver(
                        &mode,
                        Arc::new(move || Ok(Some(ResolvedMutationTarget::Core(child_target.clone())))),
                    ),
                    "live" => bind_interactive_mode_session_mutation_target_resolver(
                        &mode,
                        Arc::new(move || Ok(Some(ResolvedMutationTarget::Interactive(child_target.clone())))),
                    ),
                    _ => (),
                }
                let default_model = || mode.session().settings_manager().get_default_model().cloned();
                let default_before = default_model();
                mode.cycle_model(CycleDirection::Forward).await;
                let expected_default = if (target, scope) == ("main", 2) {
                    Some(expected_model.into())
                } else {
                    default_before
                };
                assert_eq!(default_model(), expected_default, "{target}/{scope}");
                assert_eq!(active_session.model().id, expected_model, "{target}/{scope}");
                assert_eq!(
                    mode.session().model().id,
                    if target == "main" { expected_model } else { "faux-1" }
                );
                assert_eq!(
                    child_session.model().id,
                    if target == "main" { "faux-1" } else { expected_model }
                );
                let chat = chat_text(&mode);
                assert!(chat.contains(&expected_status), "{target}/{scope}: {chat:?}");
                mode.stop().unwrap();
            }
        })
        .await;
}
