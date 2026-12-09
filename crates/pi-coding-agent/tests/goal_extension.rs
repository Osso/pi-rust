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

// ---------------------------------------------------------------------------
// Deterministic module cases
// ---------------------------------------------------------------------------

#[test]
fn parses_goal_args_like_the_command_parser() {
    assert_eq!(parse_goal_args(""), ParseGoalArgsResult::Parsed(ParsedGoalArgs::View));
    assert_eq!(
        parse_goal_args("set ship the thing"),
        ParseGoalArgsResult::Parsed(ParsedGoalArgs::Set {
            objective: "ship the thing".to_owned().into()
        })
    );
    assert_eq!(
        parse_goal_args("set"),
        ParseGoalArgsResult::Error("Use /goal set <objective> to set a goal".to_owned())
    );
    assert_eq!(
        parse_goal_args("pause"),
        ParseGoalArgsResult::Parsed(ParsedGoalArgs::Pause)
    );
    assert_eq!(
        parse_goal_args("pause now"),
        ParseGoalArgsResult::Error("Use /goal set <objective> to set a goal".to_owned())
    );
    assert_eq!(
        parse_goal_args("ship it"),
        ParseGoalArgsResult::Error("Use /goal set <objective> to set a goal".to_owned())
    );
    assert_eq!(
        parse_goal_args("--token-budget 10"),
        ParseGoalArgsResult::Error("/goal --token-budget is no longer supported".to_owned())
    );
    assert_eq!(
        parse_goal_args("--wall-clock-minutes=5"),
        ParseGoalArgsResult::Error("/goal --wall-clock-minutes is no longer supported".to_owned())
    );
    assert_eq!(
        parse_goal_args("--replace"),
        ParseGoalArgsResult::Error("Goal flags are no longer supported".to_owned())
    );
}

#[test]
fn parses_goal_json_and_drops_invalid_fields() {
    let goal = parse_goal(&json!({
        "objective": "  ship it  ",
        "branch": "main",
        "createdAt": "2026-01-01T00:00:00.000Z",
        "continuationTurns": 2,
        "pauseReason": "  blocked  ",
        "reviewEvidence": [
            {"kind": "user", "text": "hello"},
            {"kind": "end_turn", "reason": "  "},
            {"kind": "end_turn", "reason": "done"}
        ]
    }))
    .unwrap();
    assert_eq!(goal.objective, "ship it");
    assert_eq!(goal.continuation_turns, Some(2.0));
    assert_eq!(goal.pause_reason, Some(JsString::from("blocked")));
    assert_eq!(goal.review_evidence.unwrap().len(), 2);

    assert!(parse_goal(&json!({"branch": "main", "createdAt": "x"})).is_none());
    assert!(parse_goal(&json!({"objective": "x", "createdAt": "x"})).is_none());
    assert!(parse_goal_json(&JsString::from("not json")).is_none());
    assert!(parse_goal(&json!(["x"])).is_none());
}

#[test]
fn presents_goal_status_and_system_block() {
    let goal = Goal {
        objective: "ship it".to_owned().into(),
        branch: "main".to_owned().into(),
        created_at: "2026-01-01T00:00:00.000Z".to_owned().into(),
        completed_at: None,
        completion_reason: None,
        continuation_turns: Some(3.0),
        paused_at: None,
        pause_reason: None,
        review_evidence: None,
        mission: None,
    };
    assert_eq!(goal_footer_status(&goal), "goal: ship it");
    assert_eq!(goal_startup_message(&goal), "Active goal: ship it");
    assert_eq!(goal_view_message(&goal), "Goal: ship it");
    assert_eq!(
        goal_system_block(&goal),
        "<goal>\nLong-running objective: ship it\n(set on main at 2026-01-01T00:00:00.000Z)\nContinuation turns used: 3\n\nKeep working toward this objective across turns until it is achieved.\nWhen it is achieved, call the manage_goal tool with action \"complete\".\nDo not call manage_goal with action set for this objective; it is already active.\nIf you cannot make further progress, say what is blocking it rather than stopping silently.\n</goal>"
    );
    let mission = Goal {
        mission: Some(true),
        ..goal.clone()
    };
    let mission_block = goal_system_block(&mission);
    assert!(mission_block.contains("It is never complete; only the user stops it."));
    assert!(mission_block.contains("Keep choosing and doing the next useful work toward it across turns."));
    assert!(!mission_block.contains("action \"complete\""));
    let paused = Goal {
        paused_at: Some("2026-01-02T00:00:00.000Z".to_owned().into()),
        pause_reason: None,
        ..goal
    };
    assert_eq!(goal_footer_status(&paused), "goal paused: No pause reason recorded");
    assert_eq!(goal_view_message(&paused), "Goal paused: No pause reason recorded");
}

#[test]
fn deduplicates_restated_goal_scope() {
    assert_eq!(
        deduplicate_current_goal_scope(&JsString::from("Ship A; Ship B"), &JsString::from("Ship A")),
        "Ship A; Ship B"
    );
    assert_eq!(
        deduplicate_current_goal_scope(&JsString::from("Ship A; Ship A; Ship B"), &JsString::from("Ship A")),
        "Ship A; Ship B"
    );
    assert_eq!(
        deduplicate_current_goal_scope(&JsString::from("Ship A"), &JsString::from("Ship A")),
        "Ship A"
    );
    assert_eq!(
        deduplicate_current_goal_scope(
            &JsString::from("Fix login; Fix login timeout in Firefox"),
            &JsString::from("Fix login"),
        ),
        "Fix login; Fix login timeout in Firefox"
    );
    assert_eq!(
        deduplicate_current_goal_scope(&JsString::from("  other  "), &JsString::from("Ship A")),
        "other"
    );
    assert_eq!(
        deduplicate_current_goal_scope(&JsString::from("other"), &JsString::from("Ship A")),
        "other"
    );
}

#[test]
fn classifies_the_last_assistant_turn() {
    let event = AgentEndEvent {
        messages: vec![assistant_message("still working", "stop")],
        session_continuation: None,
    };
    assert!(!did_last_assistant_abort(&event));
    assert!(!did_last_assistant_return_empty(&event));
    assert_eq!(
        find_last_assistant_message(&event).unwrap().stop_reason,
        pi_ai::types::StopReason::Stop
    );

    let aborted = AgentEndEvent {
        messages: vec![assistant_message("", "aborted")],
        session_continuation: None,
    };
    assert!(did_last_assistant_abort(&aborted));
    assert!(!did_last_assistant_return_empty(&aborted));

    let empty = AgentEndEvent {
        messages: vec![assistant_message("   ", "stop")],
        session_continuation: None,
    };
    assert!(did_last_assistant_return_empty(&empty));
}

// ---------------------------------------------------------------------------
// Extension behavior
// ---------------------------------------------------------------------------

#[tokio::test]
async fn registers_manage_goal_and_goal_command_without_budget_fields() {
    let harness = harness(
        "register",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    let tools = harness.runner.get_all_registered_tools();
    let names: Vec<_> = tools.iter().map(|tool| tool.definition.name.as_str()).collect();
    assert_eq!(names, vec!["manage_goal"]);
    let parameters = &tools[0].definition.parameters;
    assert!(parameters["properties"].get("action").is_some());
    assert!(parameters["properties"].get("objective").is_some());
    assert!(parameters["properties"].get("reason").is_some());
    assert!(parameters["properties"].get("completionReport").is_some());
    assert!(parameters["properties"].get("tokenBudget").is_none());
    assert!(parameters["properties"].get("wallClockMinutes").is_none());
    let command = harness.runner.get_command("goal").unwrap();
    assert!(command.description.unwrap().starts_with("Set, view, pause"));
    let _ = &harness.cwd;
}

#[tokio::test]
async fn reload_releases_self_capturing_extensions_and_goal_schedulers() {
    use pi_coding_agent::bundled_extensions::goal::goal_extension_factory;
    use pi_coding_agent::core::resource_loader::InlineExtension;
    use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};

    let directory = tempfile::tempdir().unwrap();
    let cwd = JsString::from(directory.path().to_str().unwrap());
    let session = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model_registry: Some(
            ModelRegistry::in_memory(pi_coding_agent::core::auth_storage::AuthStorage::in_memory(
                serde_json::Map::new(),
            ))
            .unwrap(),
        ),
        session_manager: Some(SessionManager::in_memory(Some(&cwd), None).unwrap()),
        extension_factories: vec![
            InlineExtension::Factory {
                extension_path: Some("<inline:registration-cycle>".into()),
                factory: Arc::new(|pi| {
                    let api = pi.clone();
                    let registration = pi.register_command(
                        "cycle-probe",
                        None,
                        None,
                        Arc::new(move |_, _| {
                            let api = api.clone();
                            Box::pin(async move { api.runtime.assert_active().map_err(HandlerError::new) })
                        }),
                    );
                    Box::pin(async move { registration.map_err(HandlerError::new) })
                }),
            },
            InlineExtension::Factory {
                extension_path: Some("<inline:goal-cycle>".into()),
                factory: goal_extension_factory(GoalExtensionOptions::default()),
            },
        ],
        ..Default::default()
    })
    .await
    .unwrap()
    .session;

    let loaded = session.resource_loader().get_extensions();
    assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
    let [registration, goal] = loaded.extensions.as_slice() else {
        panic!("expected both extension registrations");
    };
    let old_registration = registration.downgrade();
    let old_goal = goal.downgrade();
    drop(loaded);
    assert!(old_registration.upgrade().is_some());
    assert!(old_goal.upgrade().is_some());

    session.reload(None).await.unwrap();

    assert!(
        old_registration.upgrade().is_none(),
        "old self-capturing registration leaked"
    );
    assert!(old_goal.upgrade().is_none(), "old goal scheduler graph leaked");
    let runner = session.extension_runner();
    assert!(runner.get_command("goal").is_some());
    let command = runner.get_command("cycle-probe").unwrap();
    (command.handler)(JsString::default(), runner.create_command_context())
        .await
        .unwrap();
    session.dispose();
}

#[tokio::test]
async fn goal_continuation_prompt_uses_follow_up_delivery() {
    assert_eq!(
        GENERIC_GOAL_CONTINUATION,
        "Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text."
    );
    let harness = harness(
        "goal-follow-up-delivery",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;

    harness.run_command("set Ship it").await;

    assert_eq!(
        harness.records.lock().unwrap().user_message_deliveries,
        [Some(UserMessageDelivery::FollowUp)]
    );
}

#[tokio::test]
async fn sets_goal_from_command_and_continues_when_idle() {
    let harness = harness(
        "command-set",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;

    let goal = harness.stored_goal().expect("goal stored");
    assert_eq!(goal.objective, "Ship it");
    assert_eq!(goal.branch, "(no branch)");
    assert_eq!(goal.continuation_turns, Some(0.0));
    let records = harness.records.lock().unwrap();
    assert_eq!(
        records.user_messages,
        vec![UserMessageContent::Text(
            "Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text."
                .to_owned()
                .into()
        )]
    );
    assert_eq!(
        records.statuses.last().unwrap(),
        &("goal".into(), Some("goal: Ship it".into()))
    );
    assert_eq!(
        records.notifications.last().unwrap(),
        &("Goal set — starting work".into(), Some(NotifyType::Info))
    );
}

#[tokio::test]
async fn mission_command_persists_a_continuous_goal_and_starts_work_once() {
    let harness = harness(
        "mission-command",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;

    assert!(
        harness.run_named_command("mission", "set maintain the compiler").await,
        "mission command is registered"
    );
    let goal = harness.stored_goal().expect("mission copied into goal state");
    let goal_value = pi_js_compat::js_json::to_value(&goal).unwrap();
    assert_eq!(goal_value.get("mission"), Some(&Value::Bool(true)));
    let records = harness.records.lock().unwrap();
    assert_eq!(
        records.entries,
        vec![("mission".into(), Some(json!({"objective": "maintain the compiler"})))]
    );
    assert_eq!(
        records.user_messages,
        vec![UserMessageContent::Text(
            "Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text."
                .to_owned()
                .into()
        )]
    );
    assert_eq!(records.user_message_deliveries, [Some(UserMessageDelivery::FollowUp)]);
    assert!(
        records
            .statuses
            .contains(&("mission".into(), Some("mission: maintain the compiler".into())))
    );
    assert_eq!(
        records.notifications.last().unwrap(),
        &("Mission set: maintain the compiler".into(), Some(NotifyType::Info))
    );
}

const IMPROVEMENT_OBJECTIVE: &str = "Continuously improve this repository. Fix bugs, improve readability, and refactor without separate approval. Preserve intended behavior. Before adding a feature or changing intended behavior, use ask_questions to get user approval.";

#[tokio::test]
async fn mission_improve_starts_a_continuous_mission_with_set_payload() {
    let harness = harness(
        "mission-improve",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "work remains".into(),
        },
    )
    .await;
    assert!(harness.run_named_command("mission", " \t improve \n").await);
    let goal = harness.stored_goal().expect("improve creates a mission goal");
    assert_eq!(goal.objective, IMPROVEMENT_OBJECTIVE);
    assert_eq!(goal.mission, Some(true));
    {
        let records = harness.records.lock().unwrap();
        assert_eq!(
            records.entries,
            [("mission".into(), Some(json!({"objective": IMPROVEMENT_OBJECTIVE})))]
        );
        assert_eq!(
            records.notifications,
            [(
                format!("Mission set: {IMPROVEMENT_OBJECTIVE}").into(),
                Some(NotifyType::Info)
            )]
        );
        assert!(records.statuses.contains(&(
            "mission".into(),
            Some(format!("mission: {IMPROVEMENT_OBJECTIVE}").into())
        )));
        assert_eq!(
            records.user_messages,
            [UserMessageContent::Text(GENERIC_GOAL_CONTINUATION.into())]
        );
        assert_eq!(records.user_message_deliveries, [Some(UserMessageDelivery::FollowUp)]);
        assert!(records.messages.is_empty());
    }
    let command = harness.runner.get_command("mission").unwrap();
    assert_eq!(
        command.description.unwrap(),
        "Set, view, pause, resume, or clear the user-owned continuous mission (/mission set <objective> | /mission improve | /mission | /mission pause | /mission resume | /mission clear)"
    );
    let combined = harness
        .runner
        .emit_before_agent_start(
            &"prompt".into(),
            None,
            &"base prompt".into(),
            pi_coding_agent::core::system_prompt::BuildSystemPromptOptions::default(),
        )
        .await
        .expect("system prompt modified");
    let prompt = combined.system_prompt.unwrap();
    assert!(prompt.contains(IMPROVEMENT_OBJECTIVE));
    assert!(prompt.contains("It is never complete; only the user stops it."));
    assert!(harness.run_named_command("mission", "clear").await);
    assert!(harness.stored_goal().is_none());
}

#[tokio::test]
async fn mission_improve_rejects_extra_arguments_without_changing_mission() {
    let harness = harness(
        "mission-improve-arguments",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "work remains".into(),
        },
    )
    .await;
    let usage = (
        "Use /mission set <objective> to set a mission".into(),
        Some(NotifyType::Error),
    );
    assert!(harness.run_named_command("mission", "improve extra").await);
    assert!(harness.stored_goal().is_none());
    {
        let records = harness.records.lock().unwrap();
        assert_eq!(records.notifications.as_slice(), std::slice::from_ref(&usage));
        assert!(records.entries.is_empty());
        assert!(records.user_messages.is_empty());
    }
    assert!(
        harness
            .run_named_command("mission", " set  maintain\t the\n compiler ")
            .await
    );
    let existing = harness.stored_goal().expect("set creates a mission goal");
    assert_eq!(existing.objective, "maintain the compiler");
    harness.run_agent_start().await;
    assert!(harness.run_named_command("mission", "improve extra").await);
    assert!(harness.run_named_command("mission", "set").await);
    assert_eq!(harness.stored_goal(), Some(existing));
    {
        let records = harness.records.lock().unwrap();
        assert_eq!(
            records.entries,
            [("mission".into(), Some(json!({"objective": "maintain the compiler"})))]
        );
        assert_eq!(&records.notifications[2..], &[usage.clone(), usage]);
        assert_eq!(records.user_messages.len(), 1);
        assert!(records.messages.is_empty());
    }
    assert!(harness.run_named_command("goal", "clear").await);
    assert_eq!(harness.stored_goal().unwrap().objective, "maintain the compiler");
}

#[tokio::test]
async fn mission_improve_replaces_a_mission_but_preserves_a_working_goal() {
    let harness = harness(
        "mission-improve-replacement",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "work remains".into(),
        },
    )
    .await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    assert!(harness.run_named_command("mission", "improve").await);
    assert_eq!(harness.stored_goal().unwrap().objective, IMPROVEMENT_OBJECTIVE);
    assert_eq!(harness.records.lock().unwrap().user_messages.len(), 1);
    harness.run_command("set Ship the parser").await;
    let working = harness.stored_goal().unwrap();
    assert_eq!(working.objective, "Ship the parser");
    assert!(harness.run_named_command("mission", "improve").await);
    assert_eq!(harness.stored_goal(), Some(working));
    assert_eq!(
        harness.records.lock().unwrap().entries.last().unwrap(),
        &("mission".into(), Some(json!({"objective": IMPROVEMENT_OBJECTIVE})))
    );
    assert!(harness.run_named_command("goal", "clear").await);
    assert_eq!(harness.stored_goal().unwrap().objective, IMPROVEMENT_OBJECTIVE);
}

#[tokio::test]
async fn session_start_restores_the_latest_mission_history_entry() {
    let harness = harness(
        "mission-restore",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    lock_session_manager(&harness.session)
        .append_custom_entry(&"mission".into(), Some(json!({"objective": "older objective"})))
        .unwrap();
    lock_session_manager(&harness.session)
        .append_custom_entry(&"mission".into(), Some(json!({"objective": "maintain the compiler"})))
        .unwrap();

    harness.run_session_start().await;

    assert_eq!(
        harness.stored_goal().expect("mission restored into goal").objective,
        "maintain the compiler"
    );
    assert!(
        harness
            .records
            .lock()
            .unwrap()
            .statuses
            .contains(&("mission".into(), Some("mission: maintain the compiler".into())))
    );
}

#[tokio::test]
async fn mission_pause_resume_and_clear_keep_the_goal_and_status_in_sync() {
    let harness = harness(
        "mission-lifecycle",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;

    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    assert!(harness.run_named_command("mission", "pause").await);
    let paused = harness.stored_goal().expect("paused mission goal");
    assert_eq!(paused.pause_reason, Some("Mission paused by user.".into()));
    assert!(paused.paused_at.is_some());
    assert!(harness.run_named_command("mission", "resume").await);
    let resumed = harness.stored_goal().expect("resumed mission goal");
    assert_eq!(resumed.objective, "maintain the compiler");
    assert!(resumed.paused_at.is_none());
    assert!(harness.run_named_command("mission", "clear").await);
    assert!(harness.stored_goal().is_none());

    let records = harness.records.lock().unwrap();
    assert_eq!(records.entries.len(), 4);
    assert_eq!(records.entries[0].0, "mission");
    assert_eq!(
        records.entries[0].1.as_ref().unwrap()["objective"],
        Value::String("maintain the compiler".into())
    );
    assert!(records.entries[1].1.as_ref().unwrap().get("pausedAt").is_some());
    assert_eq!(records.entries[3].1, Some(json!({})));
    assert_eq!(records.user_messages.len(), 1);
    assert!(
        records
            .statuses
            .contains(&("mission".into(), Some("mission paused: maintain the compiler".into())))
    );
    assert!(records.statuses.contains(&("mission".into(), None)));
}

/// `/mission set` amends the mission: the user-paused mission goal takes the new objective,
/// keeps its history, resumes, and starts one run (user decision 2026-12-07).
#[tokio::test]
async fn mission_set_amends_and_resumes_a_user_paused_mission_goal() {
    let harness = harness(
        "mission-amend-paused",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    harness.run_agent_start().await;
    harness.idle.store(true, Ordering::SeqCst);
    harness.run_command("pause").await;
    let paused = harness.stored_goal().expect("paused mission goal");
    assert!(paused.paused_at.is_some());
    {
        let mut records = harness.records.lock().unwrap();
        records.user_messages.clear();
        records.user_message_deliveries.clear();
    }
    // A replacement goal would get a later millisecond `created_at`.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    assert!(
        harness
            .run_named_command("mission", "set maintain the compiler and its docs")
            .await
    );

    let amended = harness.stored_goal().expect("amended mission goal");
    assert_eq!(amended.objective, "maintain the compiler and its docs");
    assert_eq!(amended.paused_at, None);
    assert_eq!(amended.pause_reason, None);
    assert_eq!(amended.created_at, paused.created_at);
    assert_eq!(amended.continuation_turns, paused.continuation_turns);
    assert_eq!(amended.mission, Some(true));
    let records = harness.records.lock().unwrap();
    assert_eq!(records.user_message_deliveries, [Some(UserMessageDelivery::FollowUp)]);
}

#[tokio::test]
async fn clearing_the_goal_command_starts_the_active_mission_again() {
    let harness = harness(
        "mission-goal-clear-command",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    let first = harness.stored_goal().expect("mission goal");
    harness.run_agent_start().await;
    harness.idle.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    {
        let mut records = harness.records.lock().unwrap();
        records.user_messages.clear();
        records.user_message_deliveries.clear();
    }

    assert!(harness.run_named_command("goal", "clear").await);

    let restarted = harness.stored_goal().expect("mission copied back into the goal");
    assert_eq!(restarted.objective, "maintain the compiler");
    assert_eq!(restarted.mission, Some(true));
    assert_ne!(restarted.created_at, first.created_at);
    let records = harness.records.lock().unwrap();
    assert_eq!(records.user_messages.len(), 1);
    assert_eq!(records.user_message_deliveries, [Some(UserMessageDelivery::FollowUp)]);
}

#[tokio::test]
async fn supervisor_completion_keeps_a_mission_running_and_records_continuation() {
    let harness = harness(
        "mission-supervisor-complete",
        GoalSupervisorResponse::Complete {
            display_id: None,
            reason: "looks done".into(),
        },
    )
    .await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    let before = harness.stored_goal().expect("mission goal");
    harness.run_agent_start().await;
    {
        let mut records = harness.records.lock().unwrap();
        records.user_messages.clear();
        records.user_message_deliveries.clear();
    }

    harness.run_agent_end(vec![assistant_message("done", "stop")]).await;

    let after = harness.stored_goal().expect("mission remains active");
    assert_eq!(after.created_at, before.created_at);
    assert_eq!(after.continuation_turns, Some(1.0));
    assert_eq!(after.completed_at, None);
    let records = harness.records.lock().unwrap();
    assert_eq!(records.user_messages.len(), 1);
    assert_eq!(records.user_message_deliveries, [Some(UserMessageDelivery::FollowUp)]);
}

#[tokio::test]
async fn mission_goals_reject_model_completion() {
    let harness = harness(
        "mission-completion",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    let before = harness.stored_goal().expect("mission goal");

    let result = harness
        .run_tool(json!({"action": "complete", "completionReport": "all tests pass"}))
        .await;

    assert_eq!(
        text_of(&result),
        "Mission goals are continuous; only the user stops a mission."
    );
    assert_eq!(harness.stored_goal(), Some(before));
}

#[tokio::test]
async fn goal_work_sends_one_pending_prompt_until_agent_start() {
    let harness = harness(
        "goal-work-deduplicates",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set First goal").await;
    harness.run_command("set Second goal").await;
    assert_eq!(harness.records.lock().unwrap().user_messages.len(), 1);

    harness.run_agent_start().await;
    harness.idle.store(true, Ordering::SeqCst);
    harness.run_command("pause").await;
    harness.run_command("resume").await;
    assert_eq!(harness.records.lock().unwrap().user_messages.len(), 2);
}

#[tokio::test]
async fn mission_history_restores_from_a_compacted_reopened_transcript() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap().to_owned();
    let session_dir = JsString::from(directory.path().join("sessions").display().to_string());
    std::fs::create_dir_all(session_dir.to_utf8().unwrap()).unwrap();
    let mut manager = SessionManager::create(&cwd.clone().into(), Some(&session_dir), None).unwrap();
    manager.append_message(assistant_message("start", "stop")).unwrap();
    manager.persist_for_recovery().unwrap();
    let decision = GoalSupervisorResponse::Continue {
        display_id: None,
        instructions: "continue".to_owned().into(),
        reason: "work remains".to_owned().into(),
    };
    let harness = harness_with_session(cwd.clone(), decision.clone(), manager).await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    lock_session_manager(&harness.session)
        .clear_session_goal_json()
        .unwrap();
    let kept_message = serde_json::from_value(serde_json::json!({
        "role": "user",
        "content": "kept after compaction",
        "timestamp": 2,
    }))
    .unwrap();
    let kept_id = lock_session_manager(&harness.session)
        .append_message(kept_message)
        .unwrap();
    lock_session_manager(&harness.session)
        .append_compaction(&"summary".into(), &kept_id, 100.0, Default::default())
        .unwrap();
    lock_session_manager(&harness.session).persist_for_recovery().unwrap();
    let session_file = lock_session_manager(&harness.session)
        .get_session_file()
        .cloned()
        .expect("persisted session path");
    let reopened = SessionManager::open(&session_file, Some(&session_dir), None).unwrap();
    let restarted = harness_with_session(cwd, decision, reopened).await;

    restarted.run_session_start().await;

    assert_eq!(
        restarted.stored_goal().expect("mission restored into goal").objective,
        "maintain the compiler"
    );
}

#[tokio::test]
async fn paused_and_cleared_missions_survive_a_compacted_reopen() {
    for action in ["pause", "clear"] {
        let directory = tempfile::tempdir().unwrap();
        let cwd = directory.path().to_str().unwrap().to_owned();
        let session_dir = JsString::from(directory.path().join("sessions").display().to_string());
        std::fs::create_dir_all(session_dir.to_utf8().unwrap()).unwrap();
        let mut manager = SessionManager::create(&cwd.clone().into(), Some(&session_dir), None).unwrap();
        manager.append_message(assistant_message("start", "stop")).unwrap();
        manager.persist_for_recovery().unwrap();
        let decision = GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        };
        let harness = harness_with_session(cwd.clone(), decision.clone(), manager).await;
        assert!(harness.run_named_command("mission", "set maintain the compiler").await);
        if action == "pause" {
            assert!(harness.run_named_command("mission", "pause").await);
        } else {
            assert!(harness.run_named_command("mission", "clear").await);
        }
        lock_session_manager(&harness.session)
            .clear_session_goal_json()
            .unwrap();
        let kept_message = serde_json::from_value(serde_json::json!({
            "role": "user",
            "content": "kept after compaction",
            "timestamp": 2,
        }))
        .unwrap();
        let kept_id = lock_session_manager(&harness.session)
            .append_message(kept_message)
            .unwrap();
        lock_session_manager(&harness.session)
            .append_compaction(&"summary".into(), &kept_id, 100.0, Default::default())
            .unwrap();
        lock_session_manager(&harness.session).persist_for_recovery().unwrap();
        let session_file = lock_session_manager(&harness.session)
            .get_session_file()
            .cloned()
            .expect("persisted session path");
        let reopened = SessionManager::open(&session_file, Some(&session_dir), None).unwrap();
        let restarted = harness_with_session(cwd, decision, reopened).await;

        restarted.run_session_start().await;

        assert_eq!(restarted.stored_goal(), None, "{action} mission must not restart");
        let mission_status = if action == "pause" {
            Some("mission paused: maintain the compiler")
        } else {
            None
        };
        assert!(
            restarted
                .records
                .lock()
                .unwrap()
                .statuses
                .contains(&("mission".into(), mission_status.map(Into::into)))
        );
    }
}

#[tokio::test]
async fn restored_mission_does_not_replace_a_running_working_goal() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap().to_owned();
    let session_dir = JsString::from(directory.path().join("sessions").display().to_string());
    std::fs::create_dir_all(session_dir.to_utf8().unwrap()).unwrap();
    let mut manager = SessionManager::create(&cwd.clone().into(), Some(&session_dir), None).unwrap();
    manager.append_message(assistant_message("start", "stop")).unwrap();
    let control_db = JsString::from(directory.path().join("control.sqlite").display().to_string());
    manager
        .set_metadata_control_db_path(
            Some(&control_db),
            pi_coding_agent::core::session_manager::SetMetadataControlDbPathOptions::default(),
        )
        .unwrap();
    manager
        .set_session_goal_json(
            &r#"{"objective":"Ship the parser","branch":"main","createdAt":"2026-11-24T00:00:00.000Z","continuationTurns":0}"#.into(),
        )
        .unwrap();
    manager
        .append_custom_entry(&"mission".into(), Some(json!({"objective": "maintain the compiler"})))
        .unwrap();
    manager.persist_for_recovery().unwrap();
    let decision = GoalSupervisorResponse::Continue {
        display_id: None,
        instructions: "continue".to_owned().into(),
        reason: "work remains".to_owned().into(),
    };
    let mut reopened = SessionManager::open(
        &manager.get_session_file().cloned().expect("session path"),
        Some(&session_dir),
        None,
    )
    .unwrap();
    reopened
        .set_metadata_control_db_path(
            Some(&control_db),
            pi_coding_agent::core::session_manager::SetMetadataControlDbPathOptions::default(),
        )
        .unwrap();
    let restarted = harness_with_session(cwd, decision, reopened).await;

    restarted.run_session_start().await;

    let goal = restarted.stored_goal().expect("working goal remains active");
    assert_eq!(goal.objective, "Ship the parser");
    assert_eq!(goal.mission, None);
}

#[tokio::test(start_paused = true)]
async fn completion_wait_keeps_report_visible_and_prevents_idle_review_replacement() {
    let harness = harness(
        "completion-wait-agent-end",
        GoalSupervisorResponse::Wait {
            display_id: None,
            reason: "deployment is still rolling out".into(),
        },
    )
    .await;
    harness.run_command("set Ship the parser").await;
    harness.run_agent_start().await;
    harness
        .run_tool(json!({"action": "complete", "completionReport": "Parser shipped and tested."}))
        .await;
    assert_eq!(harness.review_payloads.lock().unwrap().len(), 1);
    {
        let records = harness.records.lock().unwrap();
        let (_, status) = records
            .entries
            .iter()
            .rev()
            .find(|(kind, _)| kind == "supervisor-status")
            .expect("completion wait status");
        let status = status.as_ref().unwrap();
        assert_eq!(
            status["message"],
            pi_js_compat::js_json!(
                "Waiting: deployment is still rolling out\n\nSubmitted report:\nParser shipped and tested."
            )
        );
        assert!(status["reviewAt"].is_string());
    }

    harness.idle.store(true, Ordering::SeqCst);
    harness
        .run_agent_end(vec![assistant_message("done for now", "stop")])
        .await;

    assert_eq!(
        harness.review_payloads.lock().unwrap().len(),
        1,
        "agent_end must leave the scheduled completion review in place"
    );

    *harness.review_decision.lock().unwrap() = GoalSupervisorResponse::Wait {
        display_id: None,
        reason: "the smoke test is still running".into(),
    };
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(55 * 60)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(harness.review_payloads.lock().unwrap().len(), 2);
    let records = harness.records.lock().unwrap();
    let (_, status) = records
        .entries
        .iter()
        .rev()
        .find(|(kind, _)| kind == "supervisor-status")
        .expect("renewed completion wait status");
    let status = status.as_ref().unwrap();
    assert_eq!(
        status["message"],
        json!("Waiting: the smoke test is still running\n\nSubmitted report:\nParser shipped and tested.")
    );
    assert!(status["reviewAt"].is_string());
}

#[tokio::test]
async fn manage_goal_clear_and_pause_return_to_running_mission() {
    let cleared = harness(
        "mission-after-tool-clear",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "work remains".into(),
        },
    )
    .await;
    assert!(cleared.run_named_command("mission", "set maintain the compiler").await);
    cleared.run_tool(json!({"action": "clear"})).await;
    assert_eq!(cleared.stored_goal().unwrap().objective, "maintain the compiler");
    assert_eq!(cleared.stored_goal().unwrap().mission, Some(true));

    let paused = harness(
        "mission-after-tool-pause",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".into(),
            reason: "work remains".into(),
        },
    )
    .await;
    assert!(paused.run_named_command("mission", "set maintain the compiler").await);
    paused
        .run_tool(json!({"action": "pause", "reason": "Need the user to decide."}))
        .await;
    let goal = paused.stored_goal().expect("mission remains active");
    assert_eq!(goal.objective, "maintain the compiler");
    assert_eq!(goal.mission, Some(true));
    assert!(goal.paused_at.is_none());
}

#[tokio::test]
async fn completed_user_goal_starts_the_mission_during_agent_end() {
    let harness = harness(
        "mission-handoff",
        GoalSupervisorResponse::Complete {
            display_id: None,
            reason: "verified".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship the parser").await;
    assert!(harness.run_named_command("mission", "set maintain the compiler").await);
    assert_eq!(harness.stored_goal().unwrap().objective, "Ship the parser");
    harness.run_agent_start().await;
    {
        let mut records = harness.records.lock().unwrap();
        records.user_messages.clear();
        records.user_message_deliveries.clear();
    }

    harness.run_agent_end(vec![assistant_message("done", "stop")]).await;

    let goal = harness.stored_goal().expect("mission replaced completed goal");
    assert_eq!(goal.objective, "maintain the compiler");
    assert_eq!(
        pi_js_compat::js_json::to_value(&goal).unwrap().get("mission"),
        Some(&Value::Bool(true))
    );
    let records = harness.records.lock().unwrap();
    assert_eq!(records.user_messages.len(), 1);
    assert_eq!(records.user_message_deliveries, [Some(UserMessageDelivery::FollowUp)]);
}

#[tokio::test]
async fn rejects_bare_and_reserved_objectives() {
    let harness = harness(
        "reject",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("Ship it").await;
    assert!(harness.stored_goal().is_none());
    assert_eq!(
        harness.records.lock().unwrap().notifications.last().unwrap(),
        &(
            "Use /goal set <objective> to set a goal".into(),
            Some(NotifyType::Error)
        )
    );

    let result = harness.run_tool(json!({"action": "set", "objective": "pause"})).await;
    assert_eq!(text_of(&result), "Objective cannot be a goal control command: pause");
    assert!(harness.stored_goal().is_none());
}

#[tokio::test]
async fn rejects_objectives_longer_than_ten_thousand_utf16_units() {
    let harness = harness(
        "long",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    let accepted = "x".repeat(10_000);
    harness.run_command(&format!("set {accepted}")).await;
    assert_eq!(harness.stored_goal().unwrap().objective.len(), 10_000);

    let rejected = "y".repeat(10_001);
    harness.run_command(&format!("set {rejected}")).await;
    let records = harness.records.lock().unwrap();
    assert!(
        records
            .notifications
            .iter()
            .any(|(message, _)| message == "Objective too long (10001 > 10000 chars)")
    );
}

#[tokio::test]
async fn injects_the_running_objective_into_the_system_prompt() {
    let harness = harness(
        "inject",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    let combined = harness
        .runner
        .emit_before_agent_start(
            &JsString::from("prompt"),
            None,
            &JsString::from("base prompt"),
            pi_coding_agent::core::system_prompt::BuildSystemPromptOptions::default(),
        )
        .await
        .expect("system prompt modified");
    let prompt = combined.system_prompt.unwrap();
    assert!(prompt.starts_with("base prompt\n\n<goal>\n"));
    assert!(prompt.contains("Long-running objective: Ship it"));
    assert!(!prompt.contains("budget"));
}

#[tokio::test]
async fn continues_after_agent_end_with_supervisor_instructions() {
    let harness = harness(
        "agent-end",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "Continue working toward this objective until it is achieved: Ship it"
                .to_owned()
                .into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    harness.records.lock().unwrap().messages.clear();
    harness
        .run_agent_end(vec![assistant_message("still working", "stop")])
        .await;

    assert_eq!(harness.stored_goal().unwrap().continuation_turns, Some(1.0));
    let records = harness.records.lock().unwrap();
    assert_eq!(records.messages.len(), 1);
    assert_eq!(records.messages[0].custom_type, "supervisor");
    assert_eq!(
        records.messages[0].content,
        pi_coding_agent::core::extensions::types::CustomMessageContent::Text(
            "<supervisor-instruction>\nContinue working toward this objective until it is achieved: Ship it\n</supervisor-instruction>".to_owned().into()
        )
    );
}

#[tokio::test]
async fn pause_requires_reason_and_resume_clears_paused_state() {
    let harness = harness(
        "pause",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;

    let result = harness.run_tool(json!({"action": "pause"})).await;
    assert_eq!(text_of(&result), "Reason is required to pause a goal.");
    assert!(harness.stored_goal().unwrap().paused_at.is_none());

    let result = harness.run_tool(json!({"action": "pause", "reason": "blocked"})).await;
    assert_eq!(text_of(&result), "Goal paused: blocked");
    let goal = harness.stored_goal().unwrap();
    assert!(goal.paused_at.is_some());
    assert_eq!(goal.pause_reason.clone(), Some(JsString::from("blocked")));

    let result = harness.run_tool(json!({"action": "resume"})).await;
    assert_eq!(text_of(&result), "Goal resumed: Ship it");
    let goal = harness.stored_goal().unwrap();
    assert!(goal.paused_at.is_none());
    assert!(goal.pause_reason.is_none());
}

#[tokio::test]
async fn completion_requires_a_report_and_marks_the_goal_complete() {
    let harness = harness(
        "complete",
        GoalSupervisorResponse::Complete {
            display_id: None,
            reason: "verified".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;

    let result = harness.run_tool(json!({"action": "complete"})).await;
    assert_eq!(text_of(&result), "Completion report is required.");
    assert!(harness.stored_goal().unwrap().completed_at.is_none());

    let result = harness
        .run_tool(json!({"action": "complete", "completionReport": "tests pass"}))
        .await;
    assert_eq!(text_of(&result), "Goal marked complete: tests pass");
    let goal = harness.stored_goal().unwrap();
    assert!(goal.completed_at.is_some());
    assert_eq!(goal.completion_reason, Some(JsString::from("tests pass")));
}

#[tokio::test(start_paused = true)]
async fn completion_pause_clears_prior_wait_and_suppresses_stale_review() {
    let harness = harness(
        "completion-pause-clears-wait",
        GoalSupervisorResponse::Wait {
            display_id: None,
            reason: "child still running".into(),
        },
    )
    .await;
    harness.run_command("set Verify the release").await;
    harness.records.lock().unwrap().user_messages.clear();
    let first = harness
        .run_tool(json!({"action": "complete", "completionReport": "Tests passed."}))
        .await;
    assert_eq!(text_of(&first), "Goal remains active: child still running");

    *harness.review_decision.lock().unwrap() = GoalSupervisorResponse::Pause {
        display_id: None,
        reason: "The user must approve deployment.".into(),
    };
    let paused = harness
        .run_tool(json!({"action": "complete", "completionReport": "Approval is pending."}))
        .await;
    assert_eq!(
        text_of(&paused),
        "Goal remains active: The user must approve deployment."
    );
    assert_eq!(paused.details, Some(json!({"completionPaused": true})));

    *harness.review_decision.lock().unwrap() = GoalSupervisorResponse::Continue {
        display_id: None,
        instructions: "Continue.".into(),
        reason: "stale completion wait".into(),
    };
    harness.run_agent_end(vec![assistant_message("waiting", "stop")]).await;
    assert_eq!(harness.review_payloads.lock().unwrap().len(), 2);

    tokio::time::advance(std::time::Duration::from_secs(55 * 60)).await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert_eq!(harness.review_payloads.lock().unwrap().len(), 2);
    assert!(harness.records.lock().unwrap().user_messages.is_empty());
}

#[tokio::test]
async fn completion_pause_does_not_suppress_review_for_a_replacement_goal() {
    let harness = harness(
        "completion-pause-replacement",
        GoalSupervisorResponse::Pause {
            display_id: None,
            reason: "The user must approve deployment.".into(),
        },
    )
    .await;
    harness.run_command("set Deploy the release").await;
    harness.run_agent_start().await;
    harness
        .run_tool(json!({"action": "complete", "completionReport": "Ready to deploy."}))
        .await;
    harness.run_command("set Run the standalone tests").await;
    harness.idle.store(true, Ordering::SeqCst);

    harness
        .run_agent_end(vec![assistant_message("tests finished", "stop")])
        .await;

    let payloads = harness.review_payloads.lock().unwrap();
    assert_eq!(payloads.len(), 2);
    assert_eq!(payloads[0].0, "goal_completion_review");
    assert_eq!(payloads[0].1["objective"], json!("Deploy the release"));
    assert_eq!(payloads[1].0, "goal_idle_review");
    assert_eq!(payloads[1].1["objective"], json!("Run the standalone tests"));
}

#[tokio::test]
async fn review_evidence_accumulates_and_is_sent_to_completion_review() {
    let harness = harness(
        "evidence",
        GoalSupervisorResponse::Complete {
            display_id: None,
            reason: "verified".to_owned().into(),
        },
    )
    .await;
    *harness.listed_agents.lock().unwrap() = vec![json!({
        "id": "agent_7",
        "displayName": "fix-footer",
        "agentType": "implement",
        "lifecycle": "running"
    })];
    harness.run_command("set Ship it").await;
    harness.run_input("hello").await;
    harness.run_end_turn("step done", false).await;
    harness.run_end_turn("failed", true).await;

    let goal = harness.stored_goal().unwrap();
    let evidence = goal.review_evidence.unwrap();
    assert_eq!(evidence.len(), 2);
    assert_eq!(
        evidence[0],
        pi_coding_agent::bundled_extensions::goal::goal_types::GoalReviewEvidenceEvent::User {
            text: "hello".to_owned().into()
        }
    );
    assert_eq!(
        evidence[1],
        pi_coding_agent::bundled_extensions::goal::goal_types::GoalReviewEvidenceEvent::EndTurn {
            reason: "step done".to_owned().into()
        }
    );

    let result = harness
        .run_tool(json!({"action": "complete", "completionReport": "done"}))
        .await;
    assert_eq!(text_of(&result), "Goal marked complete: done");
    let payloads = harness.review_payloads.lock().unwrap();
    let (kind, payload) = payloads.last().unwrap();
    assert_eq!(kind, "goal_completion_review");
    assert_eq!(payload["objective"], pi_js_compat::js_json!("Ship it"));
    assert_eq!(payload["completionReport"], pi_js_compat::js_json!("done"));
    assert_eq!(
        payload["conversationEvents"][0]["text"],
        pi_js_compat::js_json!("hello")
    );
    assert_eq!(
        payload["conversationEvents"][1]["reason"],
        pi_js_compat::js_json!("step done")
    );
    let keys: Vec<String> = payload
        .as_object()
        .unwrap()
        .keys()
        .map(pi_js_compat::js_json::JsString::to_utf8_lossy)
        .collect();
    assert_eq!(
        keys[keys.len() - 3..],
        ["userMessages", "activeAgents", "conversationEvents"],
        "frozen spread order"
    );
    drop(payloads);

    let goal = harness.stored_goal().unwrap();
    assert!(goal.review_evidence.is_none());
}

#[tokio::test]
async fn status_and_clear_report_and_remove_the_goal() {
    let harness = harness(
        "status-clear",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    harness.run_command("").await;
    assert_eq!(
        harness.records.lock().unwrap().notifications.last().unwrap(),
        &("Goal: Ship it".into(), Some(NotifyType::Info))
    );
    harness.run_command("clear").await;
    assert!(harness.stored_goal().is_none());
    assert_eq!(
        harness.records.lock().unwrap().notifications.last().unwrap(),
        &("Goal cleared".into(), Some(NotifyType::Info))
    );
    harness.run_command("clear").await;
    assert_eq!(
        harness.records.lock().unwrap().notifications.last().unwrap(),
        &("No active goal".into(), Some(NotifyType::Info))
    );
}

#[tokio::test]
async fn session_start_restores_running_goal_and_requests_continuation() {
    let harness = harness(
        "session-start",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
        reason: SessionStartReason::Resume,
        previous_session_file: None,
    });
    harness.runner.emit(&mut event).await;
    assert_eq!(
        harness.records.lock().unwrap().notifications.last().unwrap(),
        &("Active goal: Ship it".into(), Some(NotifyType::Info))
    );
    let _ = (&harness.idle, &harness.pending, &harness.active_agents);
}

#[tokio::test]
async fn goal_reviews_include_active_agents_and_report_listing_errors() {
    let harness = harness(
        "active-agent-evidence",
        GoalSupervisorResponse::Pause {
            display_id: None,
            reason: "checked".into(),
        },
    )
    .await;
    *harness.listed_agents.lock().unwrap() = vec![
        json!({
            "id": "agent_7",
            "displayName": "fix-footer",
            "agentType": "implement",
            "lifecycle": "running"
        }),
        json!({
            "id": "agent_3",
            "displayName": "old-probe",
            "agentType": "implement",
            "lifecycle": "completed"
        }),
    ];
    harness.run_command("set wait for footer fix").await;
    harness.run_agent_end(vec![assistant_message("waiting", "stop")]).await;

    let active_agents = harness.review_payloads.lock().unwrap().last().unwrap().1["activeAgents"].clone();
    assert_eq!(
        active_agents,
        json!([{
            "id": "agent_7",
            "name": "fix-footer",
            "type": "implement",
            "lifecycle": "running"
        }])
    );

    *harness.list_agents_error.lock().unwrap() = Some("store locked".to_owned());
    harness.run_command("resume").await;
    harness.run_agent_end(vec![assistant_message("waiting", "stop")]).await;

    let payloads = harness.review_payloads.lock().unwrap();
    let failed_payload = &payloads.last().unwrap().1;
    assert_eq!(failed_payload["activeAgentsError"], json!("store locked"));
    assert!(failed_payload.get("activeAgents").is_none());
}

#[tokio::test]
async fn idle_review_with_wait_schedules_a_fifty_five_minute_review_status() {
    let harness = harness(
        "wait",
        GoalSupervisorResponse::Wait {
            display_id: None,
            reason: "agents running".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    *harness.active_agents.lock().unwrap() = 0.0;
    harness
        .run_agent_end(vec![assistant_message("still working", "stop")])
        .await;
    let records = harness.records.lock().unwrap();
    assert_eq!(
        records.call_tools,
        vec![
            ("list_agents".to_owned(), json!({"parentId": "main"})),
            ("list_agents".to_owned(), json!({"parentId": "main"})),
        ]
    );
    let statuses: Vec<_> = records
        .entries
        .iter()
        .filter(|(custom_type, _)| custom_type == "supervisor-status")
        .collect();
    assert!(!statuses.is_empty());
    let (_, data) = statuses.last().unwrap();
    assert_eq!(
        data.as_ref().unwrap()["message"],
        pi_js_compat::js_json!("Waiting: agents running")
    );
    assert!(data.as_ref().unwrap()["reviewAt"].is_string());
}

#[tokio::test]
async fn emits_abort_and_error_skips_without_reviewing() {
    let harness = harness(
        "abort",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    let before = harness.review_payloads.lock().unwrap().len();
    harness.run_agent_end(vec![assistant_message("", "aborted")]).await;
    assert_eq!(harness.review_payloads.lock().unwrap().len(), before);
    let records = harness.records.lock().unwrap();
    assert!(records.entries.iter().any(|(custom_type, data)| {
        custom_type == "supervisor-status"
            && data.as_ref().unwrap()["message"]
                == pi_js_compat::js_json!("Goal continuation skipped: the model turn was aborted.")
    }));
}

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

#[tokio::test(start_paused = true)]
async fn goal_provider_retry_waits_for_reported_delay_then_continues() {
    let harness = retry_harness("provider-retry-delay").await;
    harness
        .run_agent_end(vec![provider_error("429 rate_limit_error", Some(240_000.0))])
        .await;
    assert_retry_status(
        &harness,
        "Goal continuation paused: provider rate limited; retrying in 4m 0s",
    );
    advance_retry_seconds(239).await;
    assert_retry_count(&harness, 0);
    advance_retry_seconds(1).await;
    assert_retry_count(&harness, 1);
    assert_eq!(
        harness.records.lock().unwrap().user_messages[0],
        UserMessageContent::Text(GENERIC_GOAL_CONTINUATION.into())
    );
    assert!(harness.review_payloads.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn goal_provider_retry_doubles_to_cap_across_continuation_turns() {
    let harness = retry_harness("provider-retry-backoff").await;
    for (index, delay) in [30, 60, 120, 240, 480, 960, 1800, 1800].into_iter().enumerate() {
        harness
            .run_agent_end(vec![provider_error("503 overloaded_error", None)])
            .await;
        advance_retry_seconds(delay - 1).await;
        assert_retry_count(&harness, index);
        advance_retry_seconds(1).await;
        assert_retry_count(&harness, index + 1);
        harness
            .runner
            .emit_input(&GENERIC_GOAL_CONTINUATION.into(), None, InputSource::Extension, None)
            .await;
        harness
            .runner
            .emit_before_agent_start(
                &GENERIC_GOAL_CONTINUATION.into(),
                None,
                &"system".into(),
                pi_coding_agent::core::system_prompt::BuildSystemPromptOptions::default(),
            )
            .await;
        harness.run_agent_start().await;
        harness.idle.store(true, Ordering::SeqCst);
    }
    harness.run_agent_end(vec![assistant_message("worked", "stop")]).await;
    // A successful turn clears the backoff without replacing the active goal.
    harness.run_agent_start().await;
    harness.idle.store(true, Ordering::SeqCst);
    harness.records.lock().unwrap().user_messages.clear();
    harness
        .run_agent_end(vec![provider_error("503 overloaded_error", None)])
        .await;
    advance_retry_seconds(29).await;
    assert_retry_count(&harness, 0);
    advance_retry_seconds(1).await;
    assert_retry_count(&harness, 1);
}

#[tokio::test]
async fn session_goal_reports_permanent_provider_error_when_retry_disabled() {
    use pi_ai::providers::faux::{
        FauxAssistantMessageOptions, RegisterFauxProviderOptions, faux_assistant_message, faux_provider,
    };
    use pi_coding_agent::bundled_extensions::goal::goal_extension_factory;
    use pi_coding_agent::bundled_extensions::goal::goal_state::{create_goal, save_goal};
    use pi_coding_agent::core::agent_session::PromptOptions;
    use pi_coding_agent::core::resource_loader::InlineExtension;
    use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
    use pi_coding_agent::core::session_manager::KnownSessionEntry;
    use pi_coding_agent::core::settings_manager::SettingsManager;
    use std::time::Duration;

    let directory = tempfile::tempdir().unwrap();
    let cwd: JsString = directory.path().to_str().unwrap().into();
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let registry = ModelRegistry::in_memory(pi_coding_agent::core::auth_storage::AuthStorage::in_memory([(
        "faux",
        serde_json::json!({"type":"api_key","key":"test-key"}),
    )]))
    .unwrap();
    crate::shared_scripted_registry::register_scripted_provider(&registry, Arc::clone(&faux.provider));
    let settings = SettingsManager::in_memory(
        serde_json::from_value(serde_json::json!({"retry":{"enabled":false}})).unwrap(),
        Default::default(),
    );
    let session = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model_registry: Some(registry),
        model: faux.get_model(None),
        settings_manager: Some(Arc::new(Mutex::new(settings))),
        session_manager: Some(SessionManager::in_memory(Some(&cwd), None).unwrap()),
        extension_factories: vec![InlineExtension::Factory {
            extension_path: Some("<inline:goal-error-status>".into()),
            factory: goal_extension_factory(GoalExtensionOptions::default()),
        }],
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    session.bind_extensions(Default::default()).await.unwrap();
    let context = session.extension_runner().create_context();
    save_goal(
        &context.session_manager().unwrap(),
        &create_goal("Ship it".into(), &cwd),
    )
    .unwrap();
    let error = "400: invalid request";
    faux.set_responses(vec![
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::Error),
                error_message: Some(error.into()),
                ..Default::default()
            },
        )
        .into(),
    ]);
    session
        .prompt("Work on the goal", PromptOptions::default())
        .await
        .unwrap();
    let messages = session.messages();
    let Some(pi_agent_core::agent::AgentMessage::Assistant(reply)) = messages.last() else {
        panic!("expected the provider error assistant message");
    };
    assert_eq!(reply.stop_reason, pi_ai::types::StopReason::Error);
    assert_eq!(reply.error_message.as_ref(), Some(&error.into()));
    let expected = json!("Goal continuation skipped: the model turn ended with an error.");
    let has_skip_status = || {
        session.session_manager().get_entries().iter().any(|entry| {
            let known = entry.known();
            let Some(KnownSessionEntry::Custom(custom)) = known.as_deref() else {
                return false;
            };
            custom.custom_type == "supervisor-status"
                && custom.data.as_ref().is_some_and(|data| data["message"] == expected)
        })
    };
    tokio::time::timeout(Duration::from_secs(1), async {
        while !has_skip_status() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("goal skip status appears after permanent provider error with retry disabled");
    session.dispose();
}

#[tokio::test(start_paused = true)]
async fn goal_provider_retry_non_capacity_error_still_skips() {
    let harness = retry_harness("provider-retry-permanent").await;
    harness
        .run_agent_end(vec![provider_error("401 invalid_api_key", None)])
        .await;
    advance_retry_seconds(1).await;
    assert_retry_status(
        &harness,
        "Goal continuation skipped: the model turn ended with an error.",
    );
    advance_retry_seconds(1800).await;
    assert_retry_count(&harness, 0);
}

#[tokio::test(start_paused = true)]
async fn goal_provider_retry_user_input_cancels_wait() {
    let harness = retry_harness("provider-retry-input").await;
    harness
        .run_agent_end(vec![provider_error("429 rate_limit_error", None)])
        .await;
    advance_retry_seconds(1).await;
    assert_retry_status(
        &harness,
        "Goal continuation paused: provider rate limited; retrying in 0m 30s",
    );
    harness.run_input("Change of plan").await;
    advance_retry_seconds(60).await;
    assert_retry_count(&harness, 0);
}

#[tokio::test(start_paused = true)]
async fn goal_provider_retry_cooldown_text_and_escape() {
    let harness = retry_harness("provider-retry-cooldown").await;
    harness
        .run_agent_end(vec![provider_error(
            "auth_unavailable: no account available (reset after 5m)",
            None,
        )])
        .await;
    assert_retry_status(
        &harness,
        "Goal continuation paused: provider rate limited; retrying in 5m 0s",
    );
    advance_retry_seconds(299).await;
    assert_retry_count(&harness, 0);
    let cancel = harness
        .retry_cancellation
        .lock()
        .unwrap()
        .take()
        .expect("Escape cancellation registered");
    cancel();
    advance_retry_seconds(1).await;
    assert_retry_count(&harness, 0);
}

#[tokio::test(start_paused = true)]
async fn goal_provider_retry_pending_messages_cancel_wait() {
    let harness = retry_harness("provider-retry-pending").await;
    harness
        .run_agent_end(vec![provider_error("429 rate_limit_error", None)])
        .await;
    advance_retry_seconds(1).await;
    harness.pending.store(true, Ordering::SeqCst);
    advance_retry_seconds(29).await;
    harness.pending.store(false, Ordering::SeqCst);
    advance_retry_seconds(1800).await;
    assert_retry_count(&harness, 0);
}

#[tokio::test]
async fn does_not_continue_when_session_continuation_is_set() {
    let harness = harness(
        "continuation",
        GoalSupervisorResponse::Continue {
            display_id: None,
            instructions: "continue".to_owned().into(),
            reason: "work remains".to_owned().into(),
        },
    )
    .await;
    harness.run_command("set Ship it").await;
    harness.records.lock().unwrap().messages.clear();
    let mut event = ExtensionEvent::AgentEnd(AgentEndEvent {
        messages: vec![assistant_message("still working", "stop")],
        session_continuation: Some(
            pi_coding_agent::core::extensions::types::AgentEndSessionContinuation::CwdRelocation,
        ),
    });
    harness.runner.emit(&mut event).await;
    assert!(harness.records.lock().unwrap().messages.is_empty());
    assert_eq!(harness.stored_goal().unwrap().continuation_turns, Some(0.0));
}

#[tokio::test]
async fn goal_commands_propagate_notification_errors() {
    for args in ["", "pause", "resume", "clear", "set Ship it", "--invalid"] {
        let harness = harness(
            "command-errors",
            GoalSupervisorResponse::Complete {
                reason: "ok".into(),
                display_id: None,
            },
        )
        .await;
        harness.records.lock().unwrap().fail_notification = true;
        let command = harness.runner.get_command("goal").unwrap();
        let error = (command.handler)(args.into(), harness.runner.create_command_context())
            .await
            .expect_err(args);
        assert_eq!(error.message, "notification failed");
    }
}
