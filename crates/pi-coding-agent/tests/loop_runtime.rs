use crate::shared_bundled as bundled;

use bundled::{Harness, HarnessOptions};
use pi_coding_agent::core::extensions::types::{
    AgentEndEvent, AgentEndSessionContinuation, AgentSettledEvent, ExtensionEvent, MessageEndEvent, NotifyType,
    SessionShutdownEvent, SessionStartEvent, SessionStartReason, SessionTreeEvent,
};
use pi_coding_agent::core::extensions::{create_extension_runtime, load_extension_from_factory};
use pi_coding_agent::core::session_manager::{NewSessionOptions, SessionManager, lock_session_manager};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue as Value};
use std::sync::{Arc, Mutex, atomic::Ordering};
use std::time::Duration;

const SESSION_ONE: &str = "00000000-0000-4000-8000-000000000001";

fn loop_prompt_message(sends: &[Value], old: bool) -> Option<pi_agent_core::agent::AgentMessage> {
    let sent = if old { sends.first() } else { sends.last() }?;
    let mut message = sent[0].as_object()?.clone();
    message.insert("role".into(), json!("custom"));
    Some(pi_agent_core::agent::AgentMessage::Custom(message))
}

async fn run_case(ops: &Value) -> Value {
    let runtime = create_extension_runtime();
    let extension = load_extension_from_factory(
        Arc::new(|pi| {
            let result = pi_coding_agent::bundled_extensions::r#loop::loop_extension(pi);
            Box::pin(async move { result })
        }),
        &"/repo".into(),
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"<first-party:loop>".into(),
    )
    .await
    .expect("extension");
    let manager = Arc::new(Mutex::new(
        SessionManager::in_memory(
            Some(&"/repo".into()),
            Some(NewSessionOptions {
                id: Some(SESSION_ONE.into()),
                ..Default::default()
            }),
        )
        .expect("session"),
    ));
    let mut options = HarnessOptions::new("/repo");
    options.session_manager = manager.clone();
    let harness = Harness::new(vec![extension.clone()], runtime.clone(), options).await;
    let sends = Arc::new(Mutex::new(Vec::<Value>::new()));
    let mut actions = runtime.actions();
    actions.send_message = {
        let sends = sends.clone();
        Arc::new(move |message, options| {
            sends.lock().unwrap().push(json!([message, options]));
            Ok(())
        })
    };
    runtime.set_actions(actions);
    let command = extension
        .read()
        .commands
        .get(&JsString::from("loop"))
        .expect("command")
        .handler
        .clone();
    let handlers = extension.read().handlers.clone();
    let mut steps = Vec::new();
    for op in ops.as_array().expect("ops") {
        let result = match op["kind"].as_string().expect("kind").to_utf8().unwrap().as_str() {
            "command" => {
                command(
                    op["args"].as_string().cloned().unwrap_or_default(),
                    harness.command_context(),
                )
                .await
            }
            "tick" => {
                tokio::task::yield_now().await;
                tokio::time::advance(std::time::Duration::from_secs(1)).await;
                for _ in 0..4 {
                    tokio::task::yield_now().await;
                }
                Ok(())
            }
            "state" => {
                apply_loop_state(op, &harness, &manager);
                Ok(())
            }
            "message_end" => {
                let message = {
                    let sends = sends.lock().unwrap();
                    loop_prompt_message(&sends, op["old"].as_bool() == Some(true))
                };
                if let Some(message) = message {
                    harness.runner.emit_message_end(MessageEndEvent { message }).await;
                }
                Ok(())
            }
            "end" => emit_loop_terminal_event(op, &harness, &handlers, &sends).await,
            "shutdown" => emit_loop_shutdown(&harness, &handlers).await,
            _ => panic!("unknown op"),
        };
        steps.push(json!({"sent": sends.lock().unwrap().len(), "error": result.err().map(|error| error.message)}));
    }
    let sends = sends.lock().unwrap().clone();
    emit_loop_shutdown(&harness, &handlers).await.expect("cleanup");
    json!({"steps": steps, "sends": sends})
}

async fn emit_loop_shutdown(
    harness: &Harness,
    handlers: &pi_coding_agent::core::extensions::types::ExtensionHandlers,
) -> Result<(), pi_coding_agent::core::extensions::types::HandlerError> {
    handlers.session_shutdown[0]
        .call(
            SessionShutdownEvent {
                reason: pi_coding_agent::core::extensions::types::SessionShutdownReason::Quit,
                target_session_file: None,
                close_transcript: None,
            },
            harness.context(),
        )
        .await
        .map(|_| ())
}

fn apply_loop_state(
    op: &Value,
    harness: &Harness,
    manager: &pi_coding_agent::core::session_manager::SharedSessionManager,
) {
    if let Some(idle) = op["idle"].as_bool() {
        harness.idle.store(idle, Ordering::SeqCst);
    }
    if let Some(pending) = op["pending"].as_bool() {
        harness.pending.store(pending, Ordering::SeqCst);
    }
    if let Some(id) = op["sessionId"].as_string() {
        lock_session_manager(manager)
            .new_session(Some(NewSessionOptions {
                id: Some(id.clone()),
                ..Default::default()
            }))
            .expect("session switch");
    }
}

async fn emit_loop_terminal_event(
    op: &Value,
    harness: &Harness,
    handlers: &pi_coding_agent::core::extensions::types::ExtensionHandlers,
    sends: &Mutex<Vec<Value>>,
) -> Result<(), pi_coding_agent::core::extensions::types::HandlerError> {
    let message = if op["include"].as_bool() == Some(true) {
        let sends = sends.lock().unwrap();
        loop_prompt_message(&sends, op["old"].as_bool() == Some(true))
    } else {
        None
    };
    if let Some(message) = message.as_ref() {
        harness
            .runner
            .emit_message_end(MessageEndEvent {
                message: message.clone(),
            })
            .await;
    }
    if op["continuation"].as_bool() == Some(true) {
        if let Some(handler) = handlers.agent_end.first() {
            handler
                .call(
                    AgentEndEvent {
                        messages: message.into_iter().collect(),
                        session_continuation: Some(AgentEndSessionContinuation::CwdRelocation),
                    },
                    harness.context(),
                )
                .await
                .map(|_| ())
        } else {
            Ok(())
        }
    } else if let Some(handler) = handlers.agent_settled.first() {
        handler.call(AgentSettledEvent {}, harness.context()).await.map(|_| ())
    } else {
        Ok(())
    }
}

fn sent_counts(output: &Value) -> Vec<f64> {
    output["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| {
            assert_eq!(step["error"], Value::Null);
            step["sent"].as_f64().unwrap()
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn native_loop_delivers_one_prompt_with_exact_utf16_and_wire_details() {
    let prompt = JsString::from_utf16(vec![0xd800, 0x61, 0xdc00]);
    let output = run_case(&json!([
        {"kind":"command", "args": JsString::from("1s ") + &prompt},
        {"kind":"tick"}, {"kind":"tick"}, {"kind":"end", "include": true}, {"kind":"tick"}
    ]))
    .await;
    assert_eq!(sent_counts(&output), [0., 1., 1., 1., 2.]);
    let sent = json!([
        {"customType":"loop", "content":prompt, "display":true, "details":{"generation":1,"sessionId":SESSION_ONE}},
        {"deliverAs":"followUp", "triggerTurn":true}
    ]);
    assert_eq!(output["sends"], json!([sent.clone(), sent]));
}

#[tokio::test(start_paused = true)]
async fn native_loop_defers_pending_and_busy_ticks_and_ignores_stale_events() {
    let pending = run_case(&json!([
        {"kind":"command","args":"1s pending"}, {"kind":"state","pending":true}, {"kind":"tick"}, {"kind":"end"},
        {"kind":"state","pending":false}, {"kind":"end"}, {"kind":"tick"}
    ]))
    .await;
    assert_eq!(sent_counts(&pending), [0., 0., 0., 0., 0., 1., 1.]);
    let busy = run_case(&json!([
        {"kind":"command","args":"1s busy"}, {"kind":"state","idle":false}, {"kind":"tick"},
        {"kind":"end","continuation":true}, {"kind":"end"}, {"kind":"tick"}
    ]))
    .await;
    assert_eq!(sent_counts(&busy), [0., 0., 0., 0., 1., 1.]);
    let stale = run_case(&json!([
        {"kind":"command","args":"1s first"}, {"kind":"tick"}, {"kind":"command","args":"1s next"}, {"kind":"tick"},
        {"kind":"end","include":true,"old":true}, {"kind":"tick"}, {"kind":"end","include":true}, {"kind":"tick"},
        {"kind":"state","sessionId":"00000000-0000-4000-8000-000000000002"}, {"kind":"tick"}, {"kind":"end","include":true}, {"kind":"tick"}
    ])).await;
    assert_eq!(sent_counts(&stale), [0., 1., 1., 2., 2., 2., 2., 3., 3., 3., 3., 3.]);
    assert_eq!(stale["sends"][0][0]["details"]["generation"], json!(1));
    assert_eq!(stale["sends"][1][0]["details"]["generation"], json!(2));
}

struct PersistedLoopHarness {
    harness: Harness,
    extension: pi_coding_agent::core::extensions::Extension,
    manager: pi_coding_agent::core::session_manager::SharedSessionManager,
    file: JsString,
}

impl PersistedLoopHarness {
    async fn load(manager: SessionManager, reason: SessionStartReason) -> Self {
        let file = manager.get_session_file().unwrap().clone();
        let cwd = manager.get_cwd().to_utf8().unwrap();
        let manager = Arc::new(Mutex::new(manager));
        let runtime = create_extension_runtime();
        let extension = load_extension_from_factory(
            Arc::new(|api| {
                let result = pi_coding_agent::bundled_extensions::r#loop::loop_extension(api);
                Box::pin(async move { result })
            }),
            &cwd.as_str().into(),
            Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
            runtime.clone(),
            &"<first-party:loop>".into(),
        )
        .await
        .unwrap();
        let mut options = HarnessOptions::new(&cwd);
        options.session_manager = manager.clone();
        let harness = Harness::new(vec![extension.clone()], runtime.clone(), options).await;
        let mut actions = runtime.actions();
        let entries = manager.clone();
        actions.append_entry = Arc::new(move |kind, data| {
            lock_session_manager(&entries)
                .append_custom_entry(kind, data)
                .map(|_| ())
                .map_err(|error| pi_coding_agent::core::extensions::HandlerError::new(error.message()))
        });
        runtime.set_actions(actions);
        let handlers = extension.read().handlers.session_start.clone();
        for handler in handlers {
            handler
                .call(
                    SessionStartEvent {
                        reason,
                        previous_session_file: None,
                    },
                    harness.context(),
                )
                .await
                .unwrap();
        }
        Self {
            harness,
            extension,
            manager,
            file,
        }
    }

    async fn command(&self, args: impl Into<JsString>) {
        let handler = self.extension.read().commands[&JsString::from("loop")].handler.clone();
        handler(args.into(), self.harness.command_context()).await.unwrap();
    }

    async fn tool(&self, params: Value) -> Value {
        let execute = self
            .extension
            .read()
            .tools
            .values()
            .find(|tool| tool.definition.name == "loop")
            .unwrap()
            .definition
            .execute
            .clone();
        execute("loop-call".into(), params, None, None, Some(self.harness.context()))
            .await
            .unwrap()
            .details
            .unwrap()
    }

    async fn close(self) -> JsString {
        let handlers = self.extension.read().handlers.clone();
        emit_loop_shutdown(&self.harness, &handlers).await.unwrap();
        self.file
    }

    async fn assert_inactive(&self) {
        assert!(self.harness.ui.notifications().is_empty());
        assert_eq!(
            self.tool(json!({"action":"status"})).await,
            json!({"action":"status", "active":false})
        );
        tokio::time::advance(Duration::from_secs(10)).await;
        tokio::task::yield_now().await;
        assert!(self.harness.actions.messages.lock().unwrap().is_empty());
    }
}

fn persisted_session(temp: &tempfile::TempDir) -> SessionManager {
    let cwd = JsString::from(temp.path().to_str().unwrap());
    let mut manager = SessionManager::create(&cwd, Some(&cwd), None).unwrap();
    manager.persist_for_recovery().unwrap();
    manager
}

async fn reopen_loop(file: &JsString, reason: SessionStartReason) -> PersistedLoopHarness {
    PersistedLoopHarness::load(SessionManager::open(file, None, None).unwrap(), reason).await
}

#[tokio::test(start_paused = true)]
async fn loop_restores_command_and_tool_after_same_session_reopen() {
    let prompt = JsString::from_utf16(vec![0xd800, 0x61, 0xdc00]);
    for reason in [
        SessionStartReason::Restart,
        SessionStartReason::Startup,
        SessionStartReason::Resume,
        SessionStartReason::Reload,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let original = PersistedLoopHarness::load(persisted_session(&temp), SessionStartReason::Startup).await;
        original.command("8s replaced").await;
        if reason == SessionStartReason::Restart {
            original.command(JsString::from("1125ms ") + &prompt).await;
        } else {
            original
                .tool(json!({"action":"start", "intervalSeconds":1.125, "prompt":prompt}))
                .await;
        }
        let file = original.close().await;
        let reopened = reopen_loop(&file, reason).await;
        assert_eq!(
            reopened.harness.ui.notifications(),
            vec![(
                JsString::from("Loop restored: every 1125ms: ") + &prompt,
                Some(NotifyType::Info)
            )]
        );
        assert_eq!(
            reopened.tool(json!({"action":"status"})).await,
            json!({"action":"status", "active":true, "intervalMs":1125, "prompt":prompt})
        );
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(1124)).await;
        tokio::task::yield_now().await;
        assert!(reopened.harness.actions.messages.lock().unwrap().is_empty());
        tokio::time::advance(Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            reopened.harness.actions.messages.lock().unwrap()[0].content,
            pi_coding_agent::core::extensions::types::CustomMessageContent::Text(prompt.clone())
        );
        reopened.close().await;
    }
}

#[tokio::test(start_paused = true)]
async fn stopped_loop_does_not_restore_after_reopen() {
    for use_tool in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let original = PersistedLoopHarness::load(persisted_session(&temp), SessionStartReason::Startup).await;
        original.command("2s check").await;
        if use_tool {
            original.tool(json!({"action":"stop"})).await;
        } else {
            original.command("stop").await;
        }
        let file = original.close().await;
        let reopened = reopen_loop(&file, SessionStartReason::Restart).await;
        reopened.assert_inactive().await;
        reopened.close().await;
    }
}

#[tokio::test(start_paused = true)]
async fn forked_loop_does_not_restore_even_on_later_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let original = PersistedLoopHarness::load(persisted_session(&temp), SessionStartReason::Startup).await;
    original.command("2s parent only").await;
    let file = original.close().await;
    let cwd = JsString::from(temp.path().to_str().unwrap());
    for reason in [SessionStartReason::Fork, SessionStartReason::Startup] {
        let fork = SessionManager::fork_from(&file, &cwd, Some(&cwd), None, None).unwrap();
        let child = PersistedLoopHarness::load(fork, reason).await;
        child.assert_inactive().await;
        let child_file = child.close().await;
        let reopened = reopen_loop(&child_file, SessionStartReason::Restart).await;
        reopened.assert_inactive().await;
        reopened.close().await;
    }
    let parent = reopen_loop(&file, SessionStartReason::Restart).await;
    assert_eq!(parent.tool(json!({"action":"status"})).await["active"], json!(true));
    parent.close().await;
}

#[tokio::test(start_paused = true)]
async fn tree_navigation_runs_only_the_loop_of_the_selected_branch() {
    let temp = tempfile::tempdir().unwrap();
    let mut manager = persisted_session(&temp);
    let before = manager.append_custom_entry(&"mark".into(), None).unwrap();
    let session = PersistedLoopHarness::load(manager, SessionStartReason::Startup).await;
    session.command("2s check").await;
    let with_loop = lock_session_manager(&session.manager).get_leaf_id().cloned().unwrap();
    for (leaf, active) in [(before, false), (with_loop, true)] {
        lock_session_manager(&session.manager).branch(&leaf).unwrap();
        session
            .harness
            .runner
            .emit(&mut ExtensionEvent::SessionTree(SessionTreeEvent {
                new_leaf_id: Some(leaf),
                old_leaf_id: None,
                summary_entry: None,
                from_extension: None,
            }))
            .await;
        assert_eq!(session.tool(json!({"action":"status"})).await["active"], json!(active));
    }
    session.close().await;
}

#[tokio::test(start_paused = true)]
async fn legacy_session_without_loop_entry_opens_inactive() {
    let temp = tempfile::tempdir().unwrap();
    let file = persisted_session(&temp).get_session_file().unwrap().clone();
    let reopened = reopen_loop(&file, SessionStartReason::Startup).await;
    reopened.assert_inactive().await;
    reopened.close().await;
}
