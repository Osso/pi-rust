#[path = "support/oracle.rs"]
mod oracle;

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use indexmap::IndexMap;
use pi_coding_agent::cli::server_command::{AnsweredDirectQuestion, DirectQuestion};
use pi_coding_agent::cli::server_question_utils::{
    WorkerQuestionView, control_center, make_question_summary, question_store_host, question_summaries,
    question_updates, same_answers,
};
use pi_coding_agent::config::{env_agent_dir, env_state_dir};
use pi_coding_agent::core::session_control_db::{
    PostSupervisorRequestInput, SupervisorReplyRoute, SupervisorRequestKind, claim_next_supervisor_request,
    complete_supervisor_request, get_control_db_path, post_supervisor_request,
};
use pi_coding_agent::questions::question_center::{AgentQuestionEntry, AgentQuestionState, SessionAddress};
use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8, parse_lossless, stringify_lossless};
use serde_json::{Value, json};
use tempfile::TempDir;

static ENVIRONMENT_LOCK: Mutex<()> = Mutex::new(());

struct EnvironmentRestore {
    agent_name: String,
    state_name: String,
    agent_dir: Option<JsString>,
    state_dir: Option<JsString>,
}

impl Drop for EnvironmentRestore {
    fn drop(&mut self) {
        restore_environment(&self.agent_name, self.agent_dir.take());
        restore_environment(&self.state_name, self.state_dir.take());
    }
}

struct QuestionEnvironment {
    _restore: EnvironmentRestore,
    _temp: TempDir,
    agent_dir: PathBuf,
    state_dir: PathBuf,
    agent_env: String,
    state_env: String,
}

impl QuestionEnvironment {
    fn new() -> Self {
        let temp = TempDir::new().expect("temporary question environment");
        let agent_dir = temp.path().join("agent");
        let state_dir = temp.path().join("state");
        fs::create_dir_all(&agent_dir).expect("create temporary agent directory");
        fs::create_dir_all(&state_dir).expect("create temporary state directory");
        let agent_env = env_agent_dir();
        let state_env = env_state_dir();
        let restore = EnvironmentRestore {
            agent_name: agent_env.clone(),
            state_name: state_env.clone(),
            agent_dir: pi_js_compat::process_env::get_native(&agent_env),
            state_dir: pi_js_compat::process_env::get_native(&state_env),
        };
        pi_js_compat::process_env::set(&agent_env, agent_dir.to_string_lossy().as_ref());
        pi_js_compat::process_env::set(&state_env, state_dir.to_string_lossy().as_ref());
        Self {
            _restore: restore,
            _temp: temp,
            agent_dir,
            state_dir,
            agent_env,
            state_env,
        }
    }

    fn write_settings(&self, settings: Value) {
        fs::write(self.agent_dir.join("settings.json"), settings.to_string()).expect("write isolated settings");
    }

    fn control_db_path(&self) -> JsString {
        get_control_db_path(self.state_dir.to_string_lossy().as_ref())
    }

    fn source(&self) -> oracle::TsOracle {
        let agent_dir = self.agent_dir.to_string_lossy().into_owned();
        let state_dir = self.state_dir.to_string_lossy().into_owned();
        oracle::TsOracle::spawn_with_environment(
            "server-question-utils-oracle.ts",
            "packages/coding-agent/src/cli/server-question-utils.ts",
            &[
                (self.agent_env.as_str(), OsString::from(agent_dir)),
                (self.state_env.as_str(), OsString::from(state_dir)),
            ],
        )
    }
}

fn restore_environment(name: &str, previous: Option<JsString>) {
    match previous {
        Some(value) => pi_js_compat::process_env::set(name, &encode_node_utf8(&value)),
        None => pi_js_compat::process_env::remove(name),
    }
}

fn frame(value: Value) -> JsValue {
    parse_lossless(value.to_string()).expect("fixture is valid JSON")
}

fn js_object(value: Value) -> JsObject {
    frame(value).as_object().expect("fixture is an object").clone()
}

fn array_wire(values: impl IntoIterator<Item = JsObject>) -> JsValue {
    JsValue::Array(values.into_iter().map(JsValue::Object).collect())
}

fn question_entry(
    id: i64,
    state: AgentQuestionState,
    ref_id: &str,
    answers: Option<JsObject>,
    answered_by: Option<JsValue>,
) -> AgentQuestionEntry {
    AgentQuestionEntry {
        ref_id: ref_id.into(),
        id,
        created_at: "2026-11-27T12:00:00.000Z".to_owned(),
        session: SessionAddress {
            session_id: "agent-session".into(),
            host: None,
        },
        tool_call_id: "tool-call-1".into(),
        blocking: true,
        inbox: false,
        questions: Some(frame(json!([{"question":"Choose a test runner?","header":"Runner"}]))),
        state,
        answers,
        answered_by,
        revised_at: None,
    }
}

fn direct_worker_views<'a>(
    session_id: &'a JsString,
    direct_questions: &'a IndexMap<JsString, DirectQuestion>,
    answered_direct_questions: &'a IndexMap<JsString, AnsweredDirectQuestion>,
) -> [WorkerQuestionView<'a>; 1] {
    [WorkerQuestionView {
        session_id,
        direct_questions,
        answered_direct_questions,
    }]
}

fn worker_fixture() -> Value {
    json!([{
        "sessionId":"direct-session",
        "directQuestions":[["direct-session:dialog-1",{
            "dialogId":"dialog-1","toolCallId":"direct-tool","blocking":false,
            "createdAt":"2026-11-27T12:01:00.000Z",
            "questions":[{"question":"Answer directly?","header":"Direct"}],"review":"supervisor"
        }],["direct-session:dialog-2",{
            "dialogId":"dialog-2","toolCallId":"escalated-tool","blocking":true,
            "createdAt":"2026-11-27T12:02:00.000Z",
            "questions":[{"question":"Choose now?","header":"Escalated"}],"review":"escalated"
        }]],
        "answeredDirectQuestions":[["direct-session:dialog-0",{
            "answers":{"Already answered?":"yes"},"question":{
                "questionId":"direct-session:dialog-0","sessionId":"direct-session","originSessionId":"direct-session",
                "agentId":null,"toolCallId":"answered-tool","blocking":true,
                "questions":[{"question":"Already answered?","header":"Done"}],
                "createdAt":"2026-11-27T12:00:00.000Z","state":"answered","review":"none","answerable":false,
                "answers":{"Already answered?":"yes"},"answeredBy":"user","delivery":"accepted"
            }
        }]]
    }])
}

fn direct_worker_views_owned() -> (
    JsString,
    IndexMap<JsString, DirectQuestion>,
    IndexMap<JsString, AnsweredDirectQuestion>,
) {
    let session_id = JsString::from("direct-session");
    let mut direct = IndexMap::new();
    direct.insert(
        "direct-session:dialog-1".into(),
        DirectQuestion {
            dialog_id: "dialog-1".into(),
            tool_call_id: "direct-tool".into(),
            blocking: false,
            created_at: "2026-11-27T12:01:00.000Z".into(),
            questions: frame(json!([{"question":"Answer directly?","header":"Direct"}])),
            supervisor_review: true,
            supervisor_escalated: false,
        },
    );
    direct.insert(
        "direct-session:dialog-2".into(),
        DirectQuestion {
            dialog_id: "dialog-2".into(),
            tool_call_id: "escalated-tool".into(),
            blocking: true,
            created_at: "2026-11-27T12:02:00.000Z".into(),
            questions: frame(json!([{"question":"Choose now?","header":"Escalated"}])),
            supervisor_review: false,
            supervisor_escalated: true,
        },
    );
    let answered_question = js_object(json!({
        "questionId":"direct-session:dialog-0","sessionId":"direct-session","originSessionId":"direct-session",
        "agentId":null,"toolCallId":"answered-tool","blocking":true,
        "questions":[{"question":"Already answered?","header":"Done"}],
        "createdAt":"2026-11-27T12:00:00.000Z","state":"answered","review":"none","answerable":false,
        "answers":{"Already answered?":"yes"},"answeredBy":"user","delivery":"accepted"
    }));
    let mut answered = IndexMap::new();
    answered.insert(
        "direct-session:dialog-0".into(),
        AnsweredDirectQuestion {
            answers: js_object(json!({"Already answered?":"yes"})),
            question: answered_question,
        },
    );
    (session_id, direct, answered)
}

fn seed_agent_question(path: &JsString, session_id: &str, inbox: bool) -> i64 {
    let mut payload = JsObject::new();
    payload.insert(
        "questions".into(),
        frame(json!([{"question":"Which runner?","header":"Runner","options":[{"label":"vitest"}]}])),
    );
    payload.insert("toolCallId".into(), JsValue::String("stored-tool".into()));
    payload.insert("blocking".into(), JsValue::Bool(true));
    if inbox {
        payload.insert("inbox".into(), JsValue::Bool(true));
    }
    let reply_to = pi_js_compat::js_json::to_value(&SupervisorReplyRoute {
        session_id: session_id.into(),
        agent_id: None,
        request_id: format!("request-{session_id}").into(),
        host: None,
    })
    .expect("serialize reply route");
    let request_id = post_supervisor_request(
        path,
        &PostSupervisorRequestInput {
            sender_session_id: session_id.into(),
            project_id: "server-question-utils-test".into(),
            kind: SupervisorRequestKind::Question,
            payload,
            reply_to: Some(reply_to),
            deadline_at: "9999-12-31T23:59:59.999Z".to_owned(),
        },
    )
    .expect("store agent question");
    let claim = JsString::from(format!("claim-{session_id}"));
    let claimed = claim_next_supervisor_request(path.clone(), &claim)
        .expect("claim agent question")
        .expect("new question is claimable");
    assert_eq!(claimed.id, request_id);
    let response = pi_js_compat::js_json::to_value(&json!({"kind":"escalate","reason":"The user decides."}))
        .expect("serialize escalation response");
    complete_supervisor_request(path.clone(), request_id, &claim, &response).expect("mark agent question escalated");
    request_id
}

fn source_state(source: &mut oracle::TsOracle) -> JsValue {
    source.request(&frame(json!({"id":1,"operation":"state"})))
}

#[test]
fn question_store_host_and_control_center_match_frozen_settings() {
    let _environment_guard = ENVIRONMENT_LOCK.lock().expect("question environment lock");
    let environment = QuestionEnvironment::new();
    let hostname = encode_node_utf8(&pi_js_compat::node_fs::decode_node_path(
        gethostname::gethostname().as_os_str(),
    ));
    environment.write_settings(json!({"supervisor":{"sessionId":"supervisor-local"}}));
    let mut source = environment.source();
    let local = source_state(&mut source);
    assert_eq!(
        question_store_host().expect("local question host"),
        JsString::from(hostname.as_str())
    );
    assert_eq!(
        local.get("host").and_then(JsValue::as_string),
        Some(&JsString::from(hostname.as_str()))
    );
    let center = control_center()
        .expect("open local question center")
        .expect("local hostname owns the center");
    let source_center = local.get("center").expect("source question center");
    assert_eq!(
        source_center.get("controlDbPath").and_then(JsValue::as_string),
        Some(&center.control_db_path)
    );
    assert_eq!(
        source_center.get("supervisorSessionId").and_then(JsValue::as_string),
        center.supervisor_session_id.as_ref()
    );

    let remote_host_text = format!("{hostname}-remote");
    let remote_host = JsString::from(remote_host_text.clone());
    environment.write_settings(json!({"supervisor":{"host":remote_host_text,"sessionId":"supervisor-remote"}}));
    let remote = source_state(&mut source);
    assert_eq!(question_store_host().expect("remote question host"), remote_host);
    assert!(control_center().expect("remote question store check").is_none());
    assert_eq!(remote.get("host").and_then(JsValue::as_string), Some(&remote_host));
    assert_eq!(remote.get("center"), Some(&JsValue::Null));
}

#[test]
fn stored_and_direct_question_updates_match_frozen_source() {
    let _environment_guard = ENVIRONMENT_LOCK.lock().expect("question environment lock");
    let environment = QuestionEnvironment::new();
    environment.write_settings(json!({"supervisor":{"sessionId":"supervisor-local"}}));
    let server_request_id = seed_agent_question(&environment.control_db_path(), "server-session", false);
    let tui_request_id = seed_agent_question(&environment.control_db_path(), "tui-session", true);
    let mut source = environment.source();
    let (session_id, direct, answered) = direct_worker_views_owned();
    let workers = direct_worker_views(&session_id, &direct, &answered);
    let expected: JsValue = source.request(&frame(json!({
        "id":2,"operation":"updates","workers":worker_fixture()
    })));
    let actual_updates = array_wire(question_updates(&workers).expect("stored and direct updates"));
    let actual_pending = array_wire(question_summaries(&workers).expect("pending question summaries"));
    let entries = actual_pending.as_array().unwrap();
    let reviewed = entries
        .iter()
        .find(|entry| entry["questionId"] == JsValue::String("direct-session:dialog-1".into()))
        .unwrap();
    assert_eq!(reviewed["review"], JsValue::String("supervisor".into()));
    let escalated = entries
        .iter()
        .find(|entry| entry["questionId"] == JsValue::String("direct-session:dialog-2".into()))
        .unwrap();
    assert_eq!(escalated["review"], JsValue::String("escalated".into()));
    assert_eq!(escalated["answerable"], JsValue::Bool(true));
    assert!(
        entries
            .iter()
            .any(|entry| entry["questionId"] == JsValue::String(format!("a{tui_request_id}").into()))
    );
    assert!(
        !entries
            .iter()
            .any(|entry| entry["questionId"] == JsValue::String(format!("a{server_request_id}").into()))
    );
    assert_eq!(
        stringify_lossless(&actual_updates),
        stringify_lossless(expected.get("updates").expect("frozen updates"))
    );
    assert_eq!(
        stringify_lossless(&actual_pending),
        stringify_lossless(expected.get("summaries").expect("frozen summaries"))
    );

    let hostname = encode_node_utf8(&pi_js_compat::node_fs::decode_node_path(
        gethostname::gethostname().as_os_str(),
    ));
    let remote_host_text = format!("{hostname}-remote");
    environment.write_settings(json!({"supervisor":{"host":remote_host_text,"sessionId":"supervisor-remote"}}));
    let remote_expected: JsValue = source.request(&frame(json!({
        "id":3,"operation":"updates","workers":worker_fixture()
    })));
    let remote_updates = array_wire(question_updates(&workers).expect("remote direct updates"));
    let remote_pending = array_wire(question_summaries(&workers).expect("remote pending summaries"));
    assert_eq!(
        stringify_lossless(&remote_updates),
        stringify_lossless(remote_expected.get("updates").expect("remote frozen updates"))
    );
    assert_eq!(
        stringify_lossless(&remote_pending),
        stringify_lossless(remote_expected.get("summaries").expect("remote frozen summaries"))
    );
}

#[test]
fn stored_question_projection_and_answer_comparison_match_frozen_source() {
    let mut source = oracle::TsOracle::spawn(
        "server-question-utils-oracle.ts",
        "packages/coding-agent/src/cli/server-question-utils.ts",
    );
    let open = question_entry(1, AgentQuestionState::Open, "a1", None, None);
    let answers = js_object(json!({"Choose a test runner?":"vitest"}));
    let answered = question_entry(
        2,
        AgentQuestionState::Answered,
        "a2",
        Some(answers.clone()),
        Some(JsValue::String("user".into())),
    );
    let expected: JsValue = source.request(&frame(json!({
        "id":4,
        "operation":"projection",
        "entries":[
            {
                "ref":"a1","id":1,"createdAt":"2026-11-27T12:00:00.000Z",
                "session":{"sessionId":"agent-session","host":null},"toolCallId":"tool-call-1",
                "blocking":true,"questions":[{"question":"Choose a test runner?","header":"Runner"}],"state":"open"
            },
            {
                "ref":"a2","id":2,"createdAt":"2026-11-27T12:00:00.000Z",
                "session":{"sessionId":"agent-session","host":null},"toolCallId":"tool-call-1",
                "blocking":true,"questions":[{"question":"Choose a test runner?","header":"Runner"}],
                "state":"answered","answers":{"Choose a test runner?":"vitest"},"answeredBy":"user"
            }
        ],
        "answerChecks":[
            {"left":{"second":"2","first":"1"},"right":{"first":"1","second":"2"}},
            {"left":{"question":"vitest"},"right":{"question":"jest"}},
            {"right":{"question":"vitest"}}
        ]
    })));
    let actual = array_wire([make_question_summary(&open), make_question_summary(&answered)]);
    assert_eq!(
        stringify_lossless(&actual),
        stringify_lossless(expected.get("summaries").expect("frozen projections"))
    );
    let left = js_object(json!({"second":"2","first":"1"}));
    let right = js_object(json!({"first":"1","second":"2"}));
    let mismatch_left = js_object(json!({"question":"vitest"}));
    let mismatch_right = js_object(json!({"question":"jest"}));
    let actual_checks = JsValue::Array(vec![
        JsValue::Bool(same_answers(Some(&left), &right)),
        JsValue::Bool(same_answers(Some(&mismatch_left), &mismatch_right)),
        JsValue::Bool(same_answers(None, &answers)),
    ]);
    assert_eq!(
        stringify_lossless(&actual_checks),
        stringify_lossless(expected.get("answerChecks").expect("frozen answer comparisons"))
    );
}

#[test]
fn answered_user_history_stays_hidden_but_still_reports_invalid_rows() {
    use pi_coding_agent::core::session_control_db::list_user_questions;
    let _guard = ENVIRONMENT_LOCK.lock().unwrap();
    let environment = QuestionEnvironment::new();
    environment.write_settings(json!({"supervisor":{"sessionId":"local"}}));
    let path = environment.control_db_path();
    let agent = seed_agent_question(&path, "visible-session", true);
    let db = rusqlite::Connection::open(encode_node_utf8(&path)).unwrap();
    db.execute_batch(
        "INSERT INTO user_questions (target_session_id, question, status, answer, created_at, answered_at)
         VALUES ('session', 'Use the local copy?', 'answered', 'yes', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP);",
    )
    .unwrap();
    let updates = question_updates(&[]).unwrap();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["questionId"], JsValue::String(format!("a{agent}").into()));
    assert_eq!(list_user_questions(&path).unwrap().len(), 1);

    for invalid in [
        "target_host = X'41'",
        "target_session_id = X'41'",
        "question = X'41'",
        "answer = X'41'",
        "created_at = CAST(X'FF' AS TEXT)",
        "answered_at = CAST(X'FF' AS TEXT)",
        "parent_id = 'not an integer'",
        "question = X'41', answer = X'42'",
    ] {
        db.execute(&format!("UPDATE user_questions SET {invalid}"), []).unwrap();
        let expected = list_user_questions(&path).unwrap_err();
        assert_eq!(
            question_updates(&[]).unwrap_err().message(),
            expected.message(),
            "{invalid}"
        );
        db.execute_batch(
            "UPDATE user_questions SET target_host = NULL, target_session_id = 'session', question = 'Q',
            answer = 'yes', created_at = CURRENT_TIMESTAMP, answered_at = CURRENT_TIMESTAMP, parent_id = NULL",
        )
        .unwrap();
    }
    assert_eq!(question_updates(&[]).unwrap(), updates);
}
