//! Behavioral tests for the bundled `<first-party:goal>` extension.
//!
//! Ports the observable cases from
//! `packages/coding-agent/test/goal-extension.test.ts` against the real
//! `ExtensionRunner` boundary.

use pi_js_compat::js_json::JsString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pi_agent_core::AgentToolResult;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_coding_agent::bundled_extensions::goal::goal_args::{ParseGoalArgsResult, ParsedGoalArgs, parse_goal_args};
use pi_coding_agent::bundled_extensions::goal::goal_objective::deduplicate_current_goal_scope;
use pi_coding_agent::bundled_extensions::goal::goal_parsing::{parse_goal, parse_goal_json};
use pi_coding_agent::bundled_extensions::goal::goal_presentation::{
    goal_footer_status, goal_startup_message, goal_system_block, goal_view_message,
};
use pi_coding_agent::bundled_extensions::goal::goal_turn::{
    did_last_assistant_abort, did_last_assistant_return_empty, find_last_assistant_message,
};
use pi_coding_agent::bundled_extensions::goal::goal_types::{
    Goal, GoalExtensionOptions, GoalReviewInput, GoalSupervisorResponse, GoalSupervisorReview,
};
use pi_coding_agent::bundled_extensions::goal::goal_work::GENERIC_GOAL_CONTINUATION;
use pi_coding_agent::bundled_extensions::goal::install_goal_extension;
use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
use pi_coding_agent::core::extensions::types::{
    AgentEndEvent, AgentStartEvent, CustomMessagePayload, ExtensionEvent, ExtensionStatus, ExtensionUiContext,
    HandlerError, InputSource, NotifyType, SessionStartEvent, SessionStartReason, ToolResultEvent, UserMessageContent,
    UserMessageDelivery,
};
use pi_coding_agent::core::extensions::{
    ExtensionActions, ExtensionContextActions, ExtensionRunner, create_extension_runtime, load_extension_from_factory,
};
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::core::session_manager::{SessionManager, SharedSessionManager, lock_session_manager};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsValue as Value;

#[derive(Default)]
struct Records {
    fail_notification: bool,
    user_messages: Vec<UserMessageContent>,
    user_message_deliveries: Vec<Option<UserMessageDelivery>>,
    messages: Vec<CustomMessagePayload>,
    entries: Vec<(JsString, Option<Value>)>,
    statuses: Vec<(JsString, Option<JsString>)>,
    notifications: Vec<(JsString, Option<NotifyType>)>,
    call_tools: Vec<(String, Value)>,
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
        let mut records = self.records.lock().unwrap();
        if records.fail_notification {
            return Err(pi_js_compat::callback_error::CallbackError::new("notification failed"));
        }
        records.notifications.push((message.to_owned(), notify_type));
        Ok(())
    }

    fn set_status(&self, key: &JsString, text: Option<ExtensionStatus>) -> Result<(), pi_ai::request::CallbackError> {
        let text = text.map(|text| text.evaluate(None)).transpose()?.flatten();
        self.records.lock().unwrap().statuses.push((key.to_owned(), text));
        Ok(())
    }
}

struct Harness {
    runner: ExtensionRunner,
    session: SharedSessionManager,
    records: Arc<Mutex<Records>>,
    review_payloads: Arc<Mutex<Vec<(String, Value)>>>,
    review_decision: Arc<Mutex<GoalSupervisorResponse>>,
    idle: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
    retry_cancellation: RetryCancellationSlot,
    active_agents: Arc<Mutex<f64>>,
    listed_agents: Arc<Mutex<Vec<Value>>>,
    list_agents_error: Arc<Mutex<Option<String>>>,
    cwd: String,
}

fn event_bus() -> Arc<dyn EventBus> {
    Arc::new(EventBusController::new())
}

async fn model_registry() -> Arc<ModelRegistry> {
    Arc::new(
        ModelRegistry::in_memory(pi_coding_agent::core::auth_storage::AuthStorage::in_memory(
            serde_json::Map::new(),
        ))
        .unwrap(),
    )
}

fn actions() -> ExtensionActions {
    ExtensionActions {
        send_message: Arc::new(|_, _| Ok(())),
        send_user_message: Arc::new(|_, _| Ok(())),
        append_entry: Arc::new(|_, _| Ok(())),
        request_resume_continuation: Arc::new(|| Ok(())),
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
        call_tool: Arc::new(|_, _, _, _| {
            Box::pin(async {
                Ok(AgentToolResult {
                    content: Vec::new(),
                    details: None,
                    is_error: None,
                    terminate: None,
                })
            })
        }),
        call_command: Arc::new(|_, _| Box::pin(async { Ok(None) })),
        refresh_tools: Arc::new(|| Ok(())),
        get_commands: Arc::new(|| Ok(Vec::new())),
        set_model: Arc::new(|_| Box::pin(async { Ok(false) })),
        get_thinking_level: Arc::new(|| Ok(pi_agent_core::harness::types::ThinkingLevel::Off)),
        set_thinking_level: Arc::new(|_| Ok(())),
    }
}

fn context_actions() -> ExtensionContextActions {
    ExtensionContextActions {
        get_model: Arc::new(|| None),
        get_thinking_level: None,
        set_thinking_level: None,
        get_scoped_models: None,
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

fn temp_dir(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!(
        "pi-goal-ext-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir.to_str().expect("utf-8 test path").to_owned()
}

async fn harness(name: &str, default_decision: GoalSupervisorResponse) -> Harness {
    let cwd = temp_dir(name);
    let session = SessionManager::in_memory(Some(&JsString::from(&cwd)), None).unwrap();
    harness_with_session(cwd, default_decision, session).await
}

async fn harness_with_session(
    cwd: String,
    default_decision: GoalSupervisorResponse,
    session_manager: SessionManager,
) -> Harness {
    let records = Arc::new(Mutex::new(Records::default()));
    let review_payloads = Arc::new(Mutex::new(Vec::new()));
    let idle = Arc::new(AtomicBool::new(true));
    let pending = Arc::new(AtomicBool::new(false));
    let active_agents = Arc::new(Mutex::new(0.0));
    let listed_agents = Arc::new(Mutex::new(Vec::new()));
    let list_agents_error = Arc::new(Mutex::new(None));
    let review_payloads_for_review = Arc::clone(&review_payloads);
    let review_decision = Arc::new(Mutex::new(default_decision));
    let decision_for_review = Arc::clone(&review_decision);
    let review_goal: GoalSupervisorReview = Arc::new(move |input: GoalReviewInput| {
        review_payloads_for_review
            .lock()
            .unwrap()
            .push((input.kind.as_str().to_owned(), Value::Object(input.payload)));
        let decision = decision_for_review.lock().unwrap().clone();
        Box::pin(async move { Ok(decision) })
            as pi_coding_agent::core::extensions::types::BoxFuture<
                'static,
                Result<GoalSupervisorResponse, pi_coding_agent::core::extensions::types::HandlerError>,
            >
    });
    let runtime = create_extension_runtime();
    let setup_cwd = cwd.clone();
    let factory: pi_coding_agent::core::extensions::ExtensionFactory =
        Arc::new(move |api: &pi_coding_agent::core::extensions::ExtensionApi| {
            let result = install_goal_extension(
                api,
                GoalExtensionOptions {
                    review_goal: Some(Arc::clone(&review_goal)),
                },
            );
            let _ = setup_cwd;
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
        &JsString::from("goal"),
    )
    .await
    .unwrap();
    let session = Arc::new(Mutex::new(session_manager));
    let registry = model_registry().await;
    let mut runner = ExtensionRunner::new(
        vec![extension],
        runtime,
        cwd.clone(),
        Arc::clone(&session),
        registry,
        None,
    );
    runner.set_ui_context(
        Some(Arc::new(TestUi {
            records: Arc::clone(&records),
        })),
        pi_coding_agent::core::extensions::types::ExtensionMode::Tui,
    );

    let actions = recording_goal_actions(&records, &session, &active_agents, &listed_agents, &list_agents_error);
    let mut context_actions = context_actions();
    let idle_for_context = Arc::clone(&idle);
    context_actions.is_idle = Arc::new(move || idle_for_context.load(Ordering::SeqCst));
    let pending_for_context = Arc::clone(&pending);
    context_actions.has_pending_messages = Arc::new(move || pending_for_context.load(Ordering::SeqCst));
    let retry_cancellation = bind_retry_cancellation(&mut context_actions);
    runner.bind_core(actions, context_actions, None).unwrap();

    Harness {
        runner,
        session,
        records,
        review_payloads,
        review_decision,
        idle,
        pending,
        retry_cancellation,
        active_agents,
        listed_agents,
        list_agents_error,
        cwd,
    }
}

type RetryCancellationSlot =
    Arc<Mutex<Option<pi_coding_agent::core::extensions::types::SupervisorReviewCancellationHandler>>>;

fn bind_retry_cancellation(actions: &mut ExtensionContextActions) -> RetryCancellationSlot {
    let slot: RetryCancellationSlot = Arc::new(Mutex::new(None));
    let register_slot = Arc::clone(&slot);
    actions.register_supervisor_review_cancellation = Some(Arc::new(move |callback| {
        *register_slot.lock().unwrap() = Some(Arc::clone(&callback));
        let slot = Arc::clone(&register_slot);
        Ok(Arc::new(move || {
            let mut active = slot.lock().unwrap();
            if active.as_ref().is_some_and(|handler| Arc::ptr_eq(handler, &callback)) {
                *active = None;
            }
        }))
    }));
    slot
}

fn recording_goal_actions(
    records: &Arc<Mutex<Records>>,
    session: &SharedSessionManager,
    active_agents: &Arc<Mutex<f64>>,
    listed_agents: &Arc<Mutex<Vec<Value>>>,
    list_agents_error: &Arc<Mutex<Option<String>>>,
) -> ExtensionActions {
    let records_for_actions = Arc::clone(records);
    let mut actions = actions();
    actions.send_message = Arc::new(move |message, _| {
        records_for_actions.lock().unwrap().messages.push(message);
        Ok(())
    });
    let records_for_user = Arc::clone(records);
    actions.send_user_message = Arc::new(move |content, options| {
        let mut records = records_for_user.lock().unwrap();
        records.user_messages.push(content);
        records
            .user_message_deliveries
            .push(options.and_then(|options| options.deliver_as));
        Ok(())
    });
    let records_for_entries = Arc::clone(records);
    let session_for_entries = Arc::clone(session);
    actions.append_entry = Arc::new(move |custom_type, data| {
        records_for_entries
            .lock()
            .unwrap()
            .entries
            .push((custom_type.to_owned(), data.clone()));
        lock_session_manager(&session_for_entries)
            .append_custom_entry(custom_type, data)
            .map_err(|error| HandlerError::new(error.message().clone()))?;
        Ok(())
    });
    let records_for_tools = Arc::clone(records);
    let active_agents_for_tools = Arc::clone(active_agents);
    let listed_agents_for_tools = Arc::clone(listed_agents);
    let list_agents_error_for_tools = Arc::clone(list_agents_error);
    actions.call_tool = Arc::new(move |name, params, _signal, _id| {
        records_for_tools
            .lock()
            .unwrap()
            .call_tools
            .push((name.clone(), params));
        let active = *active_agents_for_tools.lock().unwrap();
        let agents = listed_agents_for_tools.lock().unwrap().clone();
        let list_error = list_agents_error_for_tools.lock().unwrap().clone();
        Box::pin(async move {
            if name == "list_agents" {
                if let Some(error) = list_error {
                    return Ok(AgentToolResult {
                        content: vec![TextOrImageContent::Text(TextContent::new(error))],
                        details: None,
                        is_error: Some(true),
                        terminate: None,
                    });
                }
                return Ok(AgentToolResult {
                    content: vec![TextOrImageContent::Text(TextContent::new("ok"))],
                    details: Some(json!({"activeCount": active, "agents": agents})),
                    is_error: None,
                    terminate: None,
                });
            }
            Ok(AgentToolResult {
                content: vec![TextOrImageContent::Text(TextContent::new("ok"))],
                details: Some(json!({"activeCount": active, "agents": []})),
                is_error: None,
                terminate: None,
            })
        })
    });
    actions
}

fn assistant_message(text: &str, stop_reason: &str) -> pi_agent_core::agent::AgentMessage {
    let value = json!({
        "role": "assistant",
        "content": [{"type": "text", "text": text}],
        "api": "openai-completions",
        "provider": "test",
        "model": "test-model",
        "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                  "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}},
        "stopReason": stop_reason,
        "timestamp": 1
    });
    pi_js_compat::js_json::from_value(&value).unwrap()
}

impl Harness {
    fn stored_goal(&self) -> Option<Goal> {
        lock_session_manager(&self.session)
            .get_session_goal_json()
            .unwrap()
            .and_then(|json| parse_goal_json(&json))
    }

    async fn run_command(&self, args: &str) {
        let command = self.runner.get_command("goal").expect("goal command");
        let ctx = self.runner.create_command_context();
        (command.handler)(args.to_owned().into(), ctx).await.unwrap();
    }

    async fn run_named_command(&self, name: &str, args: &str) -> bool {
        let Some(command) = self.runner.get_command(name) else {
            return false;
        };
        let ctx = self.runner.create_command_context();
        (command.handler)(args.to_owned().into(), ctx).await.unwrap();
        true
    }

    async fn run_tool(&self, params: Value) -> AgentToolResult {
        let tool = self
            .runner
            .get_tool_definition("manage_goal")
            .expect("manage_goal tool");
        (tool.execute)(
            "call-1".to_owned(),
            params,
            None,
            None,
            Some(self.runner.create_context()),
        )
        .await
        .unwrap()
    }

    async fn run_session_start(&self) {
        let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
            reason: SessionStartReason::Resume,
            previous_session_file: None,
        });
        self.runner.emit(&mut event).await;
    }

    async fn run_agent_start(&self) {
        self.idle.store(false, Ordering::SeqCst);
        let mut event = ExtensionEvent::AgentStart(AgentStartEvent {});
        self.runner.emit(&mut event).await;
    }

    async fn run_agent_end(&self, messages: Vec<pi_agent_core::agent::AgentMessage>) {
        let mut event = ExtensionEvent::AgentEnd(AgentEndEvent {
            messages,
            session_continuation: None,
        });
        self.runner.emit(&mut event).await;
    }

    async fn run_input(&self, text: &str) {
        self.runner
            .emit_input(&JsString::from(text), None, InputSource::Interactive, None)
            .await;
    }

    async fn run_end_turn(&self, reason: &str, is_error: bool) {
        let mut input = pi_js_compat::js_json::JsObject::new();
        input.insert(JsString::from("reason"), Value::String(reason.to_owned().into()));
        let _ = self
            .runner
            .emit_tool_result(ToolResultEvent {
                tool_name: pi_coding_agent::core::extensions::types::ToolName::parse("end_turn"),
                tool_call_id: "end-turn-1".to_owned(),
                input,
                content: vec![TextOrImageContent::Text(TextContent::new("Turn ended"))],
                is_error,
                usage: None,
                details: Some(json!({"reason": reason})),
            })
            .await;
    }
}

fn text_of(result: &AgentToolResult) -> JsString {
    JsString::join(
        result.content.iter().filter_map(|item| match item {
            TextOrImageContent::Text(text) => Some(text.text.clone()),
            TextOrImageContent::Image(_) => None,
        }),
        "\n",
    )
}

const IMPROVEMENT_OBJECTIVE: &str = "Continuously improve this repository. Fix bugs, improve readability, and refactor without separate approval. Preserve intended behavior. Before adding a feature or changing intended behavior, use ask_questions to get user approval.";

fn provider_error(message: &str, retry_after_ms: Option<f64>) -> pi_agent_core::agent::AgentMessage {
    let mut assistant = pi_ai::types::AssistantMessage::empty("anthropic-messages", "test", "test-model", 1.0);
    assistant.stop_reason = pi_ai::types::StopReason::Error;
    assistant.error_message = Some(message.into());
    assistant.retry_after_ms = retry_after_ms;
    pi_js_compat::js_json::from_value(&pi_js_compat::js_json::to_value(&assistant).unwrap()).unwrap()
}

async fn retry_harness(name: &str) -> Harness {
    let harness = harness(
        name,
        GoalSupervisorResponse::Pause {
            display_id: None,
            reason: "done".into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    harness.run_agent_start().await;
    harness.idle.store(true, Ordering::SeqCst);
    harness.records.lock().unwrap().user_messages.clear();
    harness
}

async fn advance_retry_seconds(seconds: u64) {
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(seconds)).await;
    tokio::task::yield_now().await;
}

fn assert_retry_count(harness: &Harness, count: usize) {
    assert_eq!(harness.records.lock().unwrap().user_messages.len(), count);
}

fn assert_retry_status(harness: &Harness, expected: &str) {
    assert!(
        harness.records.lock().unwrap().entries.iter().any(|(kind, data)| {
            kind == "supervisor-status" && data.as_ref().unwrap()["message"] == json!(expected)
        }),
        "missing status: {expected}"
    );
}

#[path = "goal_extension/part_1.rs"]
mod part_1;

#[path = "goal_extension/part_2.rs"]
mod part_2;

#[path = "goal_extension/part_3.rs"]
mod part_3;
