use std::sync::{Arc, Mutex};

use crate::shared_tool_context as tool_context;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::extensions::types::{
    BoxFuture, ContextTool, ExtensionContext, ToolRenderContext, ToolRenderResultOptions, WorkerTransport,
};
use pi_coding_agent::core::session_control_db::{
    PostUserQuestionInput, UserQuestionStatus, post_user_question, read_user_question,
};
use pi_coding_agent::core::settings_manager::{Settings, SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent::core::tools::answer_user_question::{AnswerUserQuestionTool, NAME};
use pi_coding_agent::modes::interactive::theme::ThemeColor;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use pi_js_compat::number::js_number_to_string;

async fn run_tool(
    context: Option<ExtensionContext>,
    id: f64,
    answer: JsString,
) -> Result<pi_agent_core::AgentToolResult, pi_agent_core::ToolError> {
    AnswerUserQuestionTool::new()
        .execute(
            "call".to_owned(),
            pi_js_compat::js_json!({"id":id,"answer":answer}),
            None,
            None,
            context,
            None,
        )
        .await
}

fn assert_recorded_result(result: &pi_agent_core::AgentToolResult, id: f64, answer: &JsString) {
    let details = result.details.as_ref().expect("tool result details");
    assert_eq!(details.get("id").and_then(JsValue::as_f64), Some(id));
    assert_eq!(details.get("answer").and_then(JsValue::as_string), Some(answer));
    let [TextOrImageContent::Text(text)] = result.content.as_slice() else {
        panic!("expected one text result, got {:?}", result.content);
    };
    assert_eq!(
        text.text.to_utf8().expect("result text is scalar"),
        format!("Recorded answer to user question {}.", js_number_to_string(id))
    );
}

#[tokio::test]
async fn local_answers_are_recorded_revised_and_unknown_ids_are_rejected() {
    let directory = tempfile::tempdir().expect("temporary control database directory");
    let path = JsString::from(directory.path().join("control.sqlite").to_str().expect("UTF-8 path"));
    let id = post_user_question(
        path.clone(),
        &PostUserQuestionInput {
            target_host: None,
            target_session_id: "target-session".into(),
            question: "Which database?".into(),
            parent_id: None,
        },
    )
    .expect("post user question");
    let session = tool_context::in_memory_session("/tmp", "answer-user-question-session");
    let (_runner, context) = tool_context::TestContextBuilder::new("/tmp", session)
        .control_db_path(path.clone())
        .build()
        .await;

    let first_answer = JsString::from("SQLite");
    let first = run_tool(Some(context.clone()), id as f64, first_answer.clone())
        .await
        .expect("record first answer");
    assert_recorded_result(&first, id as f64, &first_answer);

    let revision = JsString::from("SQLite in production");
    let revised = run_tool(Some(context.clone()), id as f64, revision.clone())
        .await
        .expect("revise answer");
    assert_recorded_result(&revised, id as f64, &revision);
    let row = read_user_question(path.clone(), id)
        .expect("read question")
        .expect("question exists");
    assert_eq!(row.status, UserQuestionStatus::Answered);
    assert_eq!(row.answer, Some(revision));

    let error = run_tool(Some(context.clone()), id as f64 + 0.5, "unknown".into())
        .await
        .expect_err("fractional ID must not be truncated to the existing row");
    assert_eq!(
        error.message.to_utf8().unwrap(),
        format!("Unknown user question {}", js_number_to_string(id as f64 + 0.5))
    );
    let error = run_tool(Some(context), i64::MAX as f64, "unknown".into())
        .await
        .expect_err("missing row must be rejected");
    assert_eq!(
        error.message.to_utf8().unwrap(),
        format!("Unknown user question {}", js_number_to_string(i64::MAX as f64))
    );
}

struct HostStore;

impl WorkerTransport for HostStore {
    fn request<'a>(&'a self, method: &'a str, payload: JsValue) -> BoxFuture<'a, Result<JsValue, JsString>> {
        assert_eq!(method, NAME);
        let known = payload == pi_js_compat::js_json!({"id":7,"answer":"Yes"});
        Box::pin(async move {
            known
                .then_some(JsValue::Null)
                .ok_or_else(|| "Unknown user question 8".into())
        })
    }

    fn subscribe(&self, _: JsString) -> tokio::sync::mpsc::UnboundedReceiver<JsValue> {
        panic!("unexpected subscription")
    }

    fn unregister(&self, _: &JsString) {
        panic!("unexpected subscription")
    }
}

#[tokio::test]
async fn a_managed_project_sends_its_answer_to_the_question_store_of_the_host() {
    let session = tool_context::in_memory_session("/tmp", "managed-answer-session");
    let (mut runner, context) = tool_context::TestContextBuilder::new("/tmp", session).build().await;
    runner.set_worker_rpc(Some(Arc::new(HostStore)));

    let answer = JsString::from("Yes");
    let result = run_tool(Some(context.clone()), 7.0, answer.clone())
        .await
        .expect("host records the answer");
    assert_recorded_result(&result, 7.0, &answer);
    let error = run_tool(Some(context), 8.0, answer)
        .await
        .expect_err("host refuses the ID");
    assert_eq!(error.message.to_utf8().unwrap(), "Unknown user question 8");
}

#[test]
fn user_questions_are_listed_by_date_then_descending_id() {
    use pi_coding_agent::core::session_control_db::list_user_questions;
    use rusqlite::{Connection, params};

    let directory = tempfile::tempdir().unwrap();
    let db_path = directory.path().join("control.sqlite");
    let path = JsString::from(db_path.to_str().unwrap());
    let post = |question: &str| {
        post_user_question(
            path.clone(),
            &PostUserQuestionInput {
                target_host: None,
                target_session_id: "target-session".into(),
                question: question.into(),
                parent_id: None,
            },
        )
        .unwrap()
    };
    let first = post("first");
    let second = post("second");
    let third = post("third");
    let db = Connection::open(&db_path).unwrap();
    // Dates stay inside the three-day question retention window.
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    let hour_ago = pi_coding_agent::utils::iso_time::format_iso_millis(now - 3_600_000);
    let two_hours_ago = pi_coding_agent::utils::iso_time::format_iso_millis(now - 7_200_000);
    for (id, date) in [(first, &hour_ago), (second, &two_hours_ago), (third, &hour_ago)] {
        db.execute(
            "UPDATE user_questions SET created_at = ? WHERE id = ?",
            params![date, id],
        )
        .unwrap();
    }
    let rows = list_user_questions(path.clone()).unwrap();
    assert_eq!(
        rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        [third, first, second]
    );
    assert_eq!(
        read_user_question(path.clone(), second).unwrap().unwrap().question,
        "second"
    );
    assert!(read_user_question(path, third + 100).unwrap().is_none());
}

#[tokio::test]
async fn answer_validation_precedes_database_lookup_and_non_ecmascript_whitespace_is_answer_text() {
    let session = tool_context::in_memory_session("/tmp", "answer-user-question-validation");
    let (_runner, context) = tool_context::TestContextBuilder::new("/tmp", session).build().await;
    let error = run_tool(Some(context.clone()), 1.0, "\u{FEFF}\u{00A0}\t".into())
        .await
        .expect_err("whitespace-only answer must fail first");
    assert_eq!(
        error.message.to_utf8().unwrap(),
        "answer_user_question answer must be nonblank"
    );
    let error = run_tool(Some(context), 1.0, "answer".into())
        .await
        .expect_err("missing database must fail");
    assert_eq!(
        error.message.to_utf8().unwrap(),
        "answer_user_question requires a control database"
    );

    let directory = tempfile::tempdir().expect("temporary control database directory");
    let path = JsString::from(directory.path().join("control.sqlite").to_str().expect("UTF-8 path"));
    let id = post_user_question(
        path.clone(),
        &PostUserQuestionInput {
            target_host: None,
            target_session_id: "target-session".into(),
            question: "Whitespace?".into(),
            parent_id: None,
        },
    )
    .expect("post user question");
    let session = tool_context::in_memory_session("/tmp", "answer-user-question-nel");
    let (_runner, context) = tool_context::TestContextBuilder::new("/tmp", session)
        .control_db_path(path.clone())
        .build()
        .await;
    let answer = JsString::from("\u{0085}");
    run_tool(Some(context), id as f64, answer.clone())
        .await
        .expect("U+0085 is not ECMAScript trim whitespace");
    assert_eq!(read_user_question(path, id).unwrap().unwrap().answer, Some(answer));
}

#[tokio::test]
async fn remote_answers_require_a_supervisor_session() {
    let directory = tempfile::tempdir().expect("temporary control database directory");
    let path = JsString::from(directory.path().join("control.sqlite").to_str().expect("UTF-8 path"));
    let local_host = pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str());
    let supervisor_host = js_format!("{}-remote", local_host);
    let settings = supervisor_settings(supervisor_host, None);
    let session = tool_context::in_memory_session("/tmp", "answer-user-question-no-supervisor-session");
    let (_runner, context) = tool_context::TestContextBuilder::new("/tmp", session)
        .control_db_path(path)
        .settings_manager(settings)
        .build()
        .await;

    let error = run_tool(Some(context), 1.0, "answer".into())
        .await
        .expect_err("remote answers require a Supervisor session");
    assert_eq!(
        error.message.to_utf8().unwrap(),
        "A Supervisor session is required for remote user questions"
    );
}

fn supervisor_settings(host: JsString, session_id: Option<JsString>) -> Arc<Mutex<SettingsManager>> {
    let mut supervisor = JsObject::new();
    supervisor.insert("host".into(), JsValue::String(host));
    if let Some(session_id) = session_id {
        supervisor.insert("sessionId".into(), JsValue::String(session_id));
    }
    let mut settings = Settings::new();
    settings.insert("supervisor".into(), JsValue::Object(supervisor));
    Arc::new(Mutex::new(SettingsManager::in_memory(
        settings,
        SettingsManagerCreateOptions::default(),
    )))
}

fn render_context() -> ToolRenderContext {
    ToolRenderContext {
        args: pi_js_compat::js_json!({}),
        tool_call_id: "answer-call".to_owned(),
        invalidate: Arc::new(|| {}),
        last_component: None,
        call_component: None,
        state: pi_coding_agent::core::extensions::types::ToolRenderState::new(),
        cwd: "/tmp".into(),
        execution_started: false,
        args_complete: true,
        is_partial: false,
        expanded: true,
        show_images: true,
        is_error: false,
    }
}

#[test]
fn renderers_show_question_id_and_answer_and_reuse_the_text_component() {
    let theme = crate::render_theme::dark_theme();
    let call = pi_coding_agent::core::tools::answer_user_question::render_call(
        &pi_js_compat::js_json!({"id":42}),
        &theme,
        &render_context(),
    )
    .expect("call renderer");
    let call_text = call.borrow_mut().render(80);
    let expected_call = js_format!(
        "{} {}",
        theme.fg(ThemeColor::ToolTitle, theme.bold(NAME)),
        theme.fg(ThemeColor::Accent, "42")
    );
    assert_eq!(call_text[0].trim_end(), expected_call);

    let mut result_context = render_context();
    result_context.last_component = Some(call.clone());
    let result = pi_agent_core::AgentToolResult {
        content: Vec::new(),
        details: Some(pi_js_compat::js_json!({"answer":"SQLite"})),
        is_error: None,
        terminate: None,
    };
    let component = pi_coding_agent::core::tools::answer_user_question::render_result(
        &result,
        &ToolRenderResultOptions {
            expanded: true,
            is_partial: false,
        },
        &theme,
        &result_context,
    )
    .expect("result renderer");
    assert!(std::rc::Rc::ptr_eq(&call, &component));
    let result_text = component.borrow_mut().render(80);
    assert_eq!(result_text[0].trim_end(), theme.fg(ThemeColor::Accent, "→ SQLite"));
}
