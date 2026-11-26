use std::sync::{Arc, Mutex};

use crate::shared_oracle as oracle;
use crate::shared_tool_context as tool_context;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::extensions::types::{
    ContextTool, ExtensionContext, ToolRenderContext, ToolRenderResultOptions,
};
use pi_coding_agent::core::session_control_db::{
    PostUserQuestionInput, UserQuestionStatus, post_user_question, read_user_question,
};
use pi_coding_agent::core::settings_manager::{Settings, SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent::core::tools::answer_user_question::{AnswerUserQuestionTool, NAME};
use pi_coding_agent::modes::interactive::theme::{ColorMode, Theme, ThemeColor, load_theme_from_path};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use pi_js_compat::number::js_number_to_string;
use rusqlite::Connection;
use serde::Deserialize;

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

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMailboxRow {
    session_path: String,
    message_id: String,
    data: String,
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

fn read_raw_mailbox_rows(path: &JsString) -> Vec<RawMailboxRow> {
    let connection = Connection::open(path.to_utf8().expect("database path is scalar")).expect("open control database");
    let mut statement = connection
        .prepare(
            "SELECT session_path AS sessionPath, message_id AS messageId, data
             FROM multi_agent_mailbox_messages WHERE session_path = ? ORDER BY rowid ASC",
        )
        .expect("prepare mailbox wire query");
    statement
        .query_map(["user-questions"], |row| {
            Ok(RawMailboxRow {
                session_path: row.get(0)?,
                message_id: row.get(1)?,
                data: row.get(2)?,
            })
        })
        .expect("query mailbox wire rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("read mailbox wire rows")
}

fn assert_remote_wire_rows(rows: &[RawMailboxRow], host: &JsString, expected_bodies: &[JsString]) {
    let local_host = pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str());
    assert_eq!(rows.len(), expected_bodies.len());
    for (row, expected_body) in rows.iter().zip(expected_bodies) {
        assert_eq!(row.session_path, "user-questions");
        let payload = js_json::parse_lossless(&row.data).expect("valid mailbox JSON");
        assert_remote_routing(&payload, host);
        assert_eq!(payload.get("body").and_then(JsValue::as_string), Some(expected_body));
        assert_eq!(
            payload.get("id").and_then(JsValue::as_string),
            Some(&JsString::from(row.message_id.as_str()))
        );
        assert_remote_message_time(&payload);
        assert_remote_message_id(row, &local_host);
    }
    assert_ne!(
        rows[0].message_id, rows[1].message_id,
        "revisions use unique message IDs"
    );
}

fn assert_remote_routing(payload: &JsValue, host: &JsString) {
    assert_eq!(payload.get("recipientHost").and_then(JsValue::as_string), Some(host));
    assert_eq!(
        payload.get("recipientSessionId").and_then(JsValue::as_string),
        Some(&JsString::from("supervisor-session"))
    );
    assert_eq!(payload.get("recipientAgentId"), Some(&JsValue::Null));
    assert_eq!(
        payload.get("senderSessionId").and_then(JsValue::as_string),
        Some(&JsString::from("pi-questions"))
    );
    assert_eq!(payload.get("senderAgentId"), Some(&JsValue::Null));
    assert_eq!(
        payload.get("fromAgentId").and_then(JsValue::as_string),
        Some(&JsString::from("main"))
    );
    assert_eq!(
        payload.get("toAgentId").and_then(JsValue::as_string),
        Some(&JsString::from("main"))
    );
    assert_eq!(
        payload.get("kind").and_then(JsValue::as_string),
        Some(&JsString::from("message"))
    );
    assert_eq!(
        payload.get("status").and_then(JsValue::as_string),
        Some(&JsString::from("pending"))
    );
}

fn assert_remote_message_time(payload: &JsValue) {
    let created_at = payload
        .get("createdAt")
        .and_then(JsValue::as_string)
        .expect("message creation time");
    assert_eq!(created_at.units().len(), 24);
    assert!(created_at.units().last().is_some_and(|unit| *unit == b'Z' as u16));
}

fn assert_remote_message_id(row: &RawMailboxRow, local_host: &JsString) {
    let prefix = js_format!("user_question_answer:{}:42:", local_host);
    let uuid = row
        .message_id
        .strip_prefix(&prefix.to_utf8().expect("hostname is scalar"))
        .expect("message ID contains the local host and question ID");
    assert!(is_uuid_v4(uuid), "invalid UUID in {uuid}");
}

fn is_uuid_v4(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && [8, 13, 18, 23].iter().all(|index| bytes[*index] == b'-')
        && bytes[14] == b'4'
        && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| [8, 13, 18, 23].contains(&index) || byte.is_ascii_hexdigit())
}

fn normalized_mailbox_rows(rows: Vec<RawMailboxRow>) -> Vec<(String, String, String)> {
    rows.into_iter()
        .map(|mut row| {
            let mut payload = js_json::parse_lossless(&row.data).expect("valid mailbox JSON");
            let object = payload.as_object_mut().expect("mailbox object");
            for field in ["id", "messageId"] {
                let key = JsString::from(field);
                if object.contains_key(&key) {
                    object.insert(key, JsValue::String("<message-id>".into()));
                }
            }
            for field in ["createdAt", "updatedAt"] {
                let key = JsString::from(field);
                if object.contains_key(&key) {
                    object.insert(key, JsValue::String("<timestamp>".into()));
                }
            }
            row.message_id = "<message-id>".to_owned();
            let data = js_json::stringify_lossless(&payload)
                .to_utf8()
                .expect("mailbox wire data is scalar");
            (row.session_path, row.message_id, data)
        })
        .collect()
}

#[tokio::test]
async fn remote_tool_queue_matches_frozen_wire_for_revisions_and_raw_utf16() {
    let native_directory = tempfile::tempdir().expect("native control database directory");
    let native_path = JsString::from(
        native_directory
            .path()
            .join("control.sqlite")
            .to_str()
            .expect("UTF-8 path"),
    );
    let source_directory = tempfile::tempdir().expect("source control database directory");
    let source_path = JsString::from(
        source_directory
            .path()
            .join("control.sqlite")
            .to_str()
            .expect("UTF-8 path"),
    );
    let local_host = pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str());
    let supervisor_host = js_format!("{}-remote", local_host);
    let session_id = JsString::from("supervisor-session");
    let settings = supervisor_settings(supervisor_host.clone(), Some(session_id.clone()));
    let session = tool_context::in_memory_session("/tmp", "answer-user-question-remote");
    let (_runner, context) = tool_context::TestContextBuilder::new("/tmp", session)
        .control_db_path(native_path.clone())
        .settings_manager(settings)
        .build()
        .await;

    let raw_answer = JsString::from_utf16(vec![b'A' as u16, 0xd800, b'B' as u16]);
    let revision = JsString::from("Revised answer");
    for answer in [&raw_answer, &revision] {
        let result = run_tool(Some(context.clone()), 42.0, answer.clone())
            .await
            .expect("queue remote answer");
        assert_recorded_result(&result, 42.0, answer);
    }

    let mut source = oracle::TsOracle::spawn(
        "answer-user-question-oracle.mts",
        "packages/coding-agent/src/core/tools/answer-user-question.ts",
    );
    let source_response: JsValue = source.request(&pi_js_compat::js_json!({
        "id":1,
        "controlDbPath":source_path,
        "host":supervisor_host.clone(),
        "sessionId":session_id,
        "answers":[
            {"id":42.0,"answer":raw_answer.clone()},
            {"id":42.0,"answer":revision.clone()}
        ]
    }));
    assert_eq!(
        source_response.get("ok"),
        Some(&JsValue::Bool(true)),
        "{source_response:?}"
    );
    let source_rows: Vec<RawMailboxRow> =
        js_json::from_value(source_response.get("output").expect("oracle output")).expect("source mailbox rows");
    let native_rows = read_raw_mailbox_rows(&native_path);
    assert_remote_wire_rows(&source_rows, &supervisor_host, &[raw_answer_body(), revision_body()]);
    assert_remote_wire_rows(&native_rows, &supervisor_host, &[raw_answer_body(), revision_body()]);
    assert_eq!(
        normalized_mailbox_rows(native_rows),
        normalized_mailbox_rows(source_rows)
    );
}

fn raw_answer_body() -> JsString {
    r#"{"id":42,"answer":"A\ud800B"}"#.into()
}

fn revision_body() -> JsString {
    r#"{"id":42,"answer":"Revised answer"}"#.into()
}

fn render_theme() -> Arc<Theme> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json");
    Arc::new(
        load_theme_from_path(
            &JsString::from(path.to_str().expect("theme path is UTF-8")),
            Some(ColorMode::Truecolor),
        )
        .expect("built-in dark theme"),
    )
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
    let theme = render_theme();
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
